use std::collections::HashMap;

use massorca_core_agents::KindDecl;
use massorca_core_store::BotRow;
use massorca_protocol::codes;
use massorca_protocol::methods::usage::{
    AccountUsage, HOST_ACCOUNT, UsageState, UsageWindow, WindowKind,
};

use super::{
    BATCH_LOAD_PENALTY_PCT, BotCandidate, KEPT_MS, KindCandidate, MAX_RUN_HISTORY_PENALTY_PCT,
    RUN_HISTORY_PENALTY_PCT, STALE_FALLBACK_UTILIZATION_PCT, TaskLevel, TaskProfile, TaskTier,
    TeamworkBalance, decide_for_bots, decide_for_kinds, decide_for_kinds_with_balance,
    decide_for_kinds_with_loads, decide_for_kinds_with_profile, decision_note,
    select_model_and_effort, select_teamwork_model_and_effort, teamwork_rotation_seed,
};

const NOW: i64 = 1_000_000_000;

fn win(kind: WindowKind, pct: f64) -> UsageWindow {
    UsageWindow {
        used_percent: Some(pct),
        limited: pct >= 100.0,
        ..UsageWindow::new(kind)
    }
}

fn usage_ok(kind: &str, account: &str, windows: Vec<UsageWindow>) -> AccountUsage {
    AccountUsage {
        kind: kind.to_owned(),
        account: account.to_owned(),
        state: UsageState::Ok,
        windows,
        windows_read_at_ms: Some(NOW - 1_000),
        fetched_at_ms: Some(NOW - 1_000),
        ..AccountUsage::default()
    }
}

fn kind_cand(kind: &str, account: Option<&str>) -> KindCandidate {
    KindCandidate {
        kind: kind.to_owned(),
        account: account.map(str::to_owned),
    }
}

#[test]
fn picks_lowest_worst_of_5h_and_weekly_with_30d_fallback() {
    let snapshots = vec![
        // worst(20, 75) = 75% weekly
        usage_ok(
            "claude",
            "a1",
            vec![
                win(WindowKind::Session, 20.0),
                win(WindowKind::Weekly, 75.0),
            ],
        ),
        // worst(45, 30) = 45% 5h -> wins!
        usage_ok(
            "codex",
            "a2",
            vec![
                win(WindowKind::Session, 45.0),
                win(WindowKind::Weekly, 30.0),
            ],
        ),
        // only 30d window -> 55% 30d
        usage_ok(
            "gentle-shell",
            HOST_ACCOUNT,
            vec![win(WindowKind::Monthly, 55.0)],
        ),
    ];
    let candidates = vec![
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
        kind_cand("gentle-shell", None),
    ];

    let decision =
        decide_for_kinds(&candidates, "claude", "claude", &snapshots, NOW).expect("routed");
    assert_eq!(decision.chosen_kind, "codex");
    assert_eq!(decision.utilization_pct, 45.0);
    assert_eq!(decision.window.as_deref(), Some("5h"));
    assert!(!decision.stale_fallback);
    assert_eq!(decision.tie_break_used, None);
    assert_eq!(decision.candidates.len(), 3);
    assert_eq!(decision.candidates[1].window.as_deref(), Some("30d"));
    assert_eq!(decision.candidates[2].window.as_deref(), Some("weekly"));
}

#[test]
fn stale_absent_and_error_without_recent_score_60_with_flag() {
    let mut stale = usage_ok("claude", "a1", vec![win(WindowKind::Session, 5.0)]);
    stale.windows_read_at_ms = Some(NOW - KEPT_MS - 1);

    let err_no_recent = AccountUsage {
        kind: "codex".to_owned(),
        account: "a2".to_owned(),
        state: UsageState::Error,
        windows: vec![win(WindowKind::Session, 10.0)],
        windows_read_at_ms: Some(NOW - KEPT_MS - 10),
        ..AccountUsage::default()
    };
    let fresh = usage_ok(
        "antigravity",
        HOST_ACCOUNT,
        vec![win(WindowKind::Weekly, 40.0)],
    );

    let snapshots = vec![stale, err_no_recent, fresh];
    let candidates = vec![
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("gentle-shell", None), // absent
    ];

    let decision =
        decide_for_kinds(&candidates, "claude", "claude", &snapshots, NOW).expect("routed");
    assert_eq!(decision.chosen_kind, "antigravity");
    assert_eq!(decision.utilization_pct, 40.0);
    assert!(!decision.stale_fallback);

    // When only stale/absent/error-without-recent exist, all score 60% and tie-break applies.
    let fallback_only = vec![
        kind_cand("codex", Some("a2")),
        kind_cand("gentle-shell", None),
    ];
    let fallback = decide_for_kinds(&fallback_only, "claude", "codex", &snapshots, NOW)
        .expect("fallback routed");
    assert_eq!(fallback.chosen_kind, "codex");
    assert_eq!(fallback.utilization_pct, STALE_FALLBACK_UTILIZATION_PCT);
    assert!(fallback.stale_fallback);
    assert_eq!(fallback.window, None);
    assert_eq!(fallback.tie_break_used.as_deref(), Some("default_kind"));
}

#[test]
fn error_with_recent_kept_reading_uses_kept_percentage() {
    let kept_err = AccountUsage {
        kind: "claude".to_owned(),
        account: "a1".to_owned(),
        state: UsageState::Error,
        windows: vec![win(WindowKind::Session, 15.0)],
        windows_read_at_ms: Some(NOW - 60_000),
        ..AccountUsage::default()
    };
    let candidates = vec![kind_cand("claude", Some("a1")), kind_cand("codex", None)];
    let decision =
        decide_for_kinds(&candidates, "codex", "codex", &[kept_err], NOW).expect("routed");
    assert_eq!(decision.chosen_kind, "claude");
    assert_eq!(decision.utilization_pct, 15.0);
    assert!(!decision.stale_fallback);
}

#[test]
fn rejects_all_candidates_at_or_above_90_percent() {
    let snapshots = vec![
        usage_ok("claude", "a1", vec![win(WindowKind::Session, 90.0)]),
        usage_ok("codex", "a2", vec![win(WindowKind::Weekly, 95.0)]),
    ];
    let candidates = vec![
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
    ];

    let err = decide_for_kinds(&candidates, "claude", "claude", &snapshots, NOW)
        .expect_err("all candidates >= 90% must fail");
    assert_eq!(err.code, codes::AGENT_NO_ELIGIBLE_AGENT);
    let data = err.data.expect("structured error data");
    assert_eq!(data["cutoff_pct"], 90.0);
    assert_eq!(data["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(data["candidates"][0]["eligible"], false);
}

#[test]
fn tie_breaks_parent_then_default_then_alphabetical() {
    let snapshots = vec![
        usage_ok(
            "antigravity",
            HOST_ACCOUNT,
            vec![win(WindowKind::Session, 25.0)],
        ),
        usage_ok("claude", "a1", vec![win(WindowKind::Session, 25.0)]),
        usage_ok("codex", "a2", vec![win(WindowKind::Session, 25.0)]),
    ];
    let candidates = vec![
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
    ];

    let by_parent =
        decide_for_kinds(&candidates, "codex", "claude", &snapshots, NOW).expect("parent wins");
    assert_eq!(by_parent.chosen_kind, "codex");
    assert_eq!(by_parent.tie_break_used.as_deref(), Some("parent_kind"));

    let by_default =
        decide_for_kinds(&candidates, "fake", "claude", &snapshots, NOW).expect("default wins");
    assert_eq!(by_default.chosen_kind, "claude");
    assert_eq!(by_default.tie_break_used.as_deref(), Some("default_kind"));

    let by_alpha =
        decide_for_kinds(&candidates, "fake", "other", &snapshots, NOW).expect("alpha wins");
    assert_eq!(by_alpha.chosen_kind, "antigravity");
    assert_eq!(by_alpha.tie_break_used.as_deref(), Some("alphabetical"));
}

#[test]
fn team_bots_route_by_quota_then_kind_tie_break_then_competence_and_name() {
    let bot = |name: &str, kind: &str, matches: usize| BotCandidate {
        bot: BotRow {
            id: format!("id-{name}"),
            team_id: "team-1".to_owned(),
            name: name.to_owned(),
            job: "worker".to_owned(),
            kind: kind.to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 0,
        },
        account: Some(format!("acc-{kind}")),
        competence_matches: matches,
    };
    let snapshots = vec![
        usage_ok("claude", "acc-claude", vec![win(WindowKind::Session, 20.0)]),
        usage_ok("codex", "acc-codex", vec![win(WindowKind::Session, 80.0)]),
    ];
    let pool = vec![
        bot("Zed", "codex", 5),
        bot("Ada", "claude", 1),
        bot("Mara", "claude", 3),
    ];
    let (chosen, decision) =
        decide_for_bots(&pool, "codex", "codex", &snapshots, NOW).expect("routed");
    assert_eq!(chosen.name, "Mara");
    assert_eq!(decision.chosen_kind, "claude");
    assert_eq!(decision.tie_break_used.as_deref(), Some("competence"));
}

#[test]
fn task_profile_and_model_selection_adapt_to_complexity_impact_and_ambiguity() {
    let decl: KindDecl = serde_json::from_value(serde_json::json!({
        "id": "claude",
        "name": "Claude",
        "program": ["claude"],
        "model": {
            "flag": "--model",
            "choices": [
                { "id": "sonnet", "label": "Sonnet", "default": true },
                { "id": "opus", "label": "Opus" },
                { "id": "haiku", "label": "Haiku", "efforts": [] }
            ]
        },
        "effort": {
            "flag": "--effort",
            "levels": [
                { "id": "low", "label": "Low" },
                { "id": "medium", "label": "Medium" },
                { "id": "high", "label": "High" },
                { "id": "xhigh", "label": "Extra high" }
            ]
        }
    }))
    .expect("valid kind");

    // 1. Lightweight, clear, reversible task selects haiku with no effort.
    let light = TaskProfile::assess("summarize crates/cli/README.md", Some("helper"), true);
    assert_eq!(light.tier(), TaskTier::Lightweight);
    let (model, effort) = select_model_and_effort(&decl, light, None, None);
    assert_eq!(model.as_deref(), Some("haiku"));
    assert_eq!(effort, None);

    // 2. High-impact architectural / security change selects opus + xhigh.
    let heavy = TaskProfile::assess(
        "Refactor auth protocol migration and fix race condition in database security layer",
        Some("architect"),
        false,
    );
    assert_eq!(heavy.complexity, TaskLevel::High);
    assert_eq!(heavy.error_impact, TaskLevel::High);
    assert_eq!(heavy.tier(), TaskTier::Heavy);
    let (model, effort) = select_model_and_effort(&decl, heavy, None, None);
    assert_eq!(model.as_deref(), Some("opus"));
    assert_eq!(effort.as_deref(), Some("xhigh"));

    // 3. Balanced read-only exploration picks balanced default model + high/medium effort depending on ambiguity.
    let balanced_vague = TaskProfile::assess("explora por qué falla esto?", None, true);
    assert_eq!(balanced_vague.ambiguity, TaskLevel::High);
    let (model, effort) = select_model_and_effort(&decl, balanced_vague, None, None);
    assert_eq!(model.as_deref(), Some("sonnet"));
    assert_eq!(effort.as_deref(), Some("high"));

    // 4. Explicit caller model/effort are preserved when valid.
    let (explicit_m, explicit_e) =
        select_model_and_effort(&decl, heavy, Some("sonnet"), Some("medium"));
    assert_eq!(explicit_m.as_deref(), Some("sonnet"));
    assert_eq!(explicit_e.as_deref(), Some("medium"));
}

#[test]
fn routing_prefers_sooner_reset_and_distributes_batch_load_across_subscriptions() {
    let mut win_sooner = win(WindowKind::Session, 40.0);
    win_sooner.resets_at_ms = Some(NOW + 10 * 60 * 1000);
    let mut win_later = win(WindowKind::Session, 40.0);
    win_later.resets_at_ms = Some(NOW + 4 * 60 * 60 * 1000);

    let snapshots = vec![
        usage_ok("claude", "a1", vec![win_later]),
        usage_ok("codex", "a2", vec![win_sooner]),
    ];
    let candidates = vec![
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
    ];

    // Equal raw utilization -> sooner reset horizon gets lower effective pressure and wins.
    let (first, _decision) = decide_for_kinds_with_loads(
        &candidates,
        "claude",
        "claude",
        &snapshots,
        NOW,
        &HashMap::new(),
    )
    .expect("first pick");
    assert_eq!(first.kind, "codex");

    // Once codex already carries an active/queued load in the batch, pressure shifts to claude instead of exhausting codex.
    let mut loads = HashMap::new();
    loads.insert("codex".to_owned(), 1);
    let (second, _decision) =
        decide_for_kinds_with_loads(&candidates, "claude", "claude", &snapshots, NOW, &loads)
            .expect("second pick distributes");
    assert_eq!(second.kind, "claude");
}

#[test]
fn active_loads_include_working_sessions_reservations_and_mission_siblings_not_idle_chats() {
    use massorca_core_store::{
        AgentSessionRow, ProjectKind, ProjectRow, RunMode, Store, StoredActivity, WorkspaceKind,
        WorkspaceRow, WorkspaceState, WorkspaceSwarmMemberRow, WorkspaceSwarmMissionRow,
    };

    use std::sync::Arc;

    use massorca_core_agents::{
        Agents, AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
    };
    use massorca_core_git::Git;
    use massorca_core_terminal::{
        ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
    };
    use massorca_core_workspace::Workspaces;

    use super::{KindReservation, compute_active_loads};

    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open_in_memory().expect("in-memory store");
    let agents = Agents::new(AgentsConfig {
        store: store.clone(),
        terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
            EnvSnapshot::current(),
            "test",
        ))),
        workspaces: Arc::new(Workspaces::new(
            store.clone(),
            Git::with_binary("git"),
            dir.path().join("workspaces"),
        )),
        profile_dir: dir.path().join("profile"),
        massorca_bin: std::path::PathBuf::from("massorca"),
        conversations_default: dir.path().join("conversations"),
        env_provider: None,
        kind_packages: Arc::new(BuiltInPackages),
        vendor_env: None,
        vendor_search: VendorSearch::fixed(SearchEnv::current()),
        kind_settings: Some(KindSettingsStore::in_memory()),
    });

    store
        .insert_project(&ProjectRow {
            id: "p1".to_owned(),
            kind: ProjectKind::Folder,
            path: dir.path().display().to_string(),
            path_key: dir.path().display().to_string(),
            name: "p1".to_owned(),
            workspaces_root: dir.path().display().to_string(),
            added_at: 1_000,
            base_ref: None,
            icon: None,
        })
        .unwrap();
    store
        .insert_workspace(&WorkspaceRow {
            in_place: false,
            id: "ws-1".to_owned(),
            project_id: "p1".to_owned(),
            kind: WorkspaceKind::Folder,
            name: "ws-1".to_owned(),
            path: dir.path().display().to_string(),
            path_key: dir.path().display().to_string(),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: 1_000,
            comment: None,
            name_generated: false,
        })
        .unwrap();

    let insert_session = |id: &str, kind: &str, state: &str| {
        store
            .insert_agent_session(&AgentSessionRow {
                id: id.to_owned(),
                kind: kind.to_owned(),
                workspace_id: "ws-1".to_owned(),
                parent_id: None,
                title: None,
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: 1_000,
                exit: None,
                activity: Some(StoredActivity {
                    state: state.to_owned(),
                    outcome: None,
                    source: "hook".to_owned(),
                    at: 1_000,
                    seen_at: None,
                }),
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            })
            .unwrap();
    };

    insert_session("coord-1", "claude", "working");
    // Old idle/done chats must NOT inflate active load.
    insert_session("old-idle-1", "codex", "idle");
    insert_session("old-done-1", "codex", "done");

    let mission = WorkspaceSwarmMissionRow {
        id: "m1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        coordinator_session_id: "coord-1".to_owned(),
        title: "Swarm".to_owned(),
        goal: "Distribute".to_owned(),
        status: "active".to_owned(),
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        closed_at_ms: None,
    };
    store
        .init_workspace_swarm_mission(
            &mission,
            &WorkspaceSwarmMemberRow {
                id: "mc".to_owned(),
                mission_id: "m1".to_owned(),
                name: "coordinator".to_owned(),
                role: "coordinator".to_owned(),
                session_id: Some("coord-1".to_owned()),
                kind: Some("claude".to_owned()),
                model: None,
                effort: None,
                task_title: None,
                state: "working".to_owned(),
                created_at_ms: 1_000,
                updated_at_ms: 1_000,
            },
            &WorkspaceSwarmMemberRow {
                id: "mm".to_owned(),
                mission_id: "m1".to_owned(),
                name: "monitor".to_owned(),
                role: "monitor".to_owned(),
                session_id: None,
                kind: None,
                model: None,
                effort: None,
                task_title: None,
                state: "awake".to_owned(),
                created_at_ms: 1_001,
                updated_at_ms: 1_001,
            },
        )
        .unwrap();
    store
        .insert_workspace_swarm_member(&WorkspaceSwarmMemberRow {
            id: "mw1".to_owned(),
            mission_id: "m1".to_owned(),
            name: "lane-a".to_owned(),
            role: "worker".to_owned(),
            session_id: Some("s-w1".to_owned()),
            kind: Some("antigravity".to_owned()),
            model: None,
            effort: None,
            task_title: None,
            state: "waiting".to_owned(),
            created_at_ms: 1_002,
            updated_at_ms: 1_002,
        })
        .unwrap();

    let loads_before = compute_active_loads(&agents, &store, "coord-1");
    assert_eq!(loads_before.get("claude").copied(), Some(1));
    assert_eq!(loads_before.get("codex").copied(), None);
    assert_eq!(loads_before.get("antigravity").copied(), Some(1));

    // Holding an atomic reservation increments load while the guard is alive and releases on drop.
    let guard = KindReservation::acquire("codex");
    let loads_during = compute_active_loads(&agents, &store, "coord-1");
    assert_eq!(loads_during.get("codex").copied(), Some(1));
    drop(guard);
    let loads_after = compute_active_loads(&agents, &store, "coord-1");
    assert_eq!(loads_after.get("codex").copied(), None);
}

#[test]
fn live_discovered_models_select_tier_appropriate_models_for_gentle_shell_and_antigravity() {
    use massorca_protocol::methods::agents::{AgentModel, ModelSource, ModelVariant};

    let gentle: KindDecl = KindDecl::from_json(include_str!(
        "../../../../core-agents/kinds/gentle-shell.json"
    ))
    .expect("gentle-shell kind");
    let pi_models = vec![
        AgentModel {
            id: "nan/deepseek-v4-flash".into(),
            label: "deepseek-v4-flash".into(),
            default: false,
            efforts: None,
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
        AgentModel {
            id: "nan/glm5.3".into(),
            label: "glm5.3".into(),
            default: false,
            efforts: None,
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
        AgentModel {
            id: "nan/kimi-k3.1-pro".into(),
            label: "kimi-k3.1-pro".into(),
            default: false,
            efforts: None,
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
    ];

    let light = TaskProfile::assess("summarize docs/README.md", Some("worker"), true);
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &pi_models, light, None, None),
        (
            Some("nan/deepseek-v4-flash".to_owned()),
            Some("low".to_owned())
        )
    );
    let balanced = TaskProfile::assess(
        "implement retry helper in src/retry.rs",
        Some("worker"),
        false,
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &pi_models, balanced, None, None),
        (
            Some("nan/kimi-k3.1-pro".to_owned()),
            Some("medium".to_owned())
        )
    );
    let heavy = TaskProfile::assess(
        "Refactor auth protocol migration and fix race condition in security layer",
        Some("worker"),
        false,
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &pi_models, heavy, None, None),
        (
            Some("nan/kimi-k3.1-pro".to_owned()),
            Some("xhigh".to_owned())
        )
    );

    // Antigravity: grouped variant container row is skipped, native featured models (`gemini-*`) take
    // precedence over `More models` (`claude-opus-5-5` / `claude-sonnet-5-5`):
    // Heavy -> `gemini-4-neon` (`xhigh`) fallback `gemini-4-carbon` (`high`),
    // Balanced -> `gemini-4-neon` (`medium`) fallback `gemini-helium` (`high`) fallback `gemini-4-hydrogen` (`high`),
    // Lightweight -> `gemini-3-flash` (`None`) fallback `gemini-helium` (`low`) fallback `gemini-4-hydrogen` (`low`).
    let agy: KindDecl = KindDecl::from_json(include_str!(
        "../../../../core-agents/kinds/antigravity.json"
    ))
    .expect("antigravity kind");
    let agy_helium = AgentModel {
        id: "gemini-helium".into(),
        label: "Gemini Helium".into(),
        default: false,
        efforts: Some(vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
        ]),
        source: ModelSource::Discovered,
        variants: Vec::new(),
        default_effort: Some("high".into()),
    };
    let agy_hydrogen = AgentModel {
        id: "gemini-4-hydrogen".into(),
        label: "Gemini Hydrogen".into(),
        default: false,
        efforts: Some(vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
        ]),
        source: ModelSource::Discovered,
        variants: Vec::new(),
        default_effort: Some("high".into()),
    };
    let agy_base_models = vec![
        AgentModel {
            id: "gemini-4-neon".into(),
            label: "Gemini 4 Neon".into(),
            default: false,
            efforts: Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: Some("high".into()),
        },
        AgentModel {
            id: "gemini-4-carbon".into(),
            label: "Gemini 4 Carbon".into(),
            default: false,
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: Some("medium".into()),
        },
        AgentModel {
            id: "gemini-pro-orchestrator-neon".into(),
            label: "Orchestrator".into(),
            default: false,
            efforts: Some(Vec::new()),
            source: ModelSource::Discovered,
            variants: vec![ModelVariant {
                id: "gemini-pro-orchestrator-neon".into(),
                label: "Gemini 4 Neon".into(),
                planner: Some("gemini-4-neon".into()),
            }],
            default_effort: None,
        },
        AgentModel {
            id: "claude-opus-5-5".into(),
            label: "Claude Opus 5.5".into(),
            default: false,
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: Some("low".into()),
        },
        AgentModel {
            id: "claude-sonnet-5-5".into(),
            label: "Claude Sonnet 5.5".into(),
            default: false,
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: Some("low".into()),
        },
    ];

    // Both listing orders (Helium before Hydrogen AND Hydrogen before Helium) must select
    // `gemini-helium` deterministically for Lightweight (`low`) and Balanced fallback (`high`),
    // while Heavy still picks `gemini-4-neon` (`xhigh`) -> `gemini-4-carbon` (`high`).
    let mut agy_helium_first = agy_base_models.clone();
    agy_helium_first.insert(2, agy_helium.clone());
    agy_helium_first.insert(3, agy_hydrogen.clone());

    let mut agy_hydrogen_first = agy_base_models.clone();
    agy_hydrogen_first.insert(2, agy_hydrogen.clone());
    agy_hydrogen_first.insert(3, agy_helium);

    for (order_label, models) in [
        ("helium-before-hydrogen", &agy_helium_first),
        ("hydrogen-before-helium", &agy_hydrogen_first),
    ] {
        assert_eq!(
            super::select_model_and_effort_with_listed(&agy, models, light, None, None),
            (Some("gemini-helium".to_owned()), Some("low".to_owned())),
            "{order_label}: lightweight should prefer gemini-helium"
        );
        assert_eq!(
            super::select_model_and_effort_with_listed(&agy, models, balanced, None, None),
            (Some("gemini-4-neon".to_owned()), Some("medium".to_owned())),
            "{order_label}: balanced should prefer gemini-4-neon"
        );
        let without_neon: Vec<AgentModel> = models
            .iter()
            .filter(|m| m.id != "gemini-4-neon")
            .cloned()
            .collect();
        assert_eq!(
            super::select_model_and_effort_with_listed(&agy, &without_neon, balanced, None, None),
            (Some("gemini-helium".to_owned()), Some("high".to_owned())),
            "{order_label}: balanced without neon should fall back to gemini-helium at high"
        );
        assert_eq!(
            super::select_model_and_effort_with_listed(&agy, models, heavy, None, None),
            (Some("gemini-4-neon".to_owned()), Some("xhigh".to_owned())),
            "{order_label}: heavy should prefer gemini-4-neon"
        );
        assert_eq!(
            super::select_model_and_effort_with_listed(&agy, &without_neon, heavy, None, None),
            (Some("gemini-4-carbon".to_owned()), Some("high".to_owned())),
            "{order_label}: heavy without neon should fall back to gemini-4-carbon"
        );
    }

    // Fallback when `gemini-helium` is absent:
    // - Lightweight picks `gemini-4-hydrogen` (`low`, never `carbon`).
    // - Balanced without Neon falls back to `gemini-4-hydrogen` (`high`).
    // - Heavy without Neon still picks `gemini-4-carbon` (`high`, never `hydrogen`).
    let mut agy_models = agy_base_models;
    agy_models.insert(2, agy_hydrogen);
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_models, light, None, None),
        (Some("gemini-4-hydrogen".to_owned()), Some("low".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_models, balanced, None, None),
        (Some("gemini-4-neon".to_owned()), Some("medium".to_owned()))
    );
    let agy_without_neon: Vec<AgentModel> = agy_models
        .iter()
        .filter(|m| m.id != "gemini-4-neon")
        .cloned()
        .collect();
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_without_neon, balanced, None, None),
        (
            Some("gemini-4-hydrogen".to_owned()),
            Some("high".to_owned())
        )
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_models, heavy, None, None),
        (Some("gemini-4-neon".to_owned()), Some("xhigh".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_without_neon, heavy, None, None),
        (Some("gemini-4-carbon".to_owned()), Some("high".to_owned()))
    );

    // Partial-specification matrix: preserving caller model or effort while routing the omitted attribute.
    assert_eq!(
        super::select_model_and_effort_with_listed(
            &agy,
            &agy_models,
            heavy,
            Some("claude-opus-5-5"),
            None
        ),
        (Some("claude-opus-5-5".to_owned()), Some("high".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(
            &agy,
            &agy_models,
            light,
            Some("gemini-4-neon"),
            None
        ),
        (Some("gemini-4-neon".to_owned()), Some("low".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_models, heavy, None, Some("medium")),
        (Some("gemini-4-neon".to_owned()), Some("medium".to_owned()))
    );

    // When `gemini-3-flash` is also offered, Lightweight selects it with no effort.
    let mut agy_with_flash = agy_models;
    agy_with_flash.push(AgentModel {
        id: "gemini-3-flash".into(),
        label: "Gemini 3 Flash".into(),
        default: false,
        efforts: Some(Vec::new()),
        source: ModelSource::Discovered,
        variants: Vec::new(),
        default_effort: None,
    });
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_with_flash, light, None, None),
        (Some("gemini-3-flash".to_owned()), None)
    );

    // CodexAppServer: restrict selection to ModelSource::Discovered when live account models exist,
    // never picking unsupported Declared entries such as `gpt-6.3-astra`.
    let codex: KindDecl =
        KindDecl::from_json(include_str!("../../../../core-agents/kinds/codex.json"))
            .expect("codex kind");
    let codex_mixed = vec![
        AgentModel {
            id: "gpt-6.3-astra".into(),
            label: "GPT-6.3 Astra".into(),
            default: false,
            efforts: Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ]),
            source: ModelSource::Declared,
            variants: Vec::new(),
            default_effort: None,
        },
        AgentModel {
            id: "gpt-6.2-astra".into(),
            label: "GPT-6.2 Astra".into(),
            default: false,
            efforts: Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
        AgentModel {
            id: "gpt-6.1-sol".into(),
            label: "GPT-6.1 Sol".into(),
            default: false,
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
    ];
    assert_eq!(
        super::select_model_and_effort_with_listed(&codex, &codex_mixed, heavy, None, None),
        (Some("gpt-6.2-astra".to_owned()), Some("xhigh".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&codex, &codex_mixed, light, None, None),
        (Some("gpt-6.1-sol".to_owned()), Some("low".to_owned()))
    );
}

#[test]
fn simple_spanish_read_only_swarm_brief_classifies_as_lightweight_not_heavy() {
    let gitignore_brief = "Solo .atl/.gitignore: lee el archivo y explica la regla en una línea. Solo lectura en D:\\projects\\duwest. No edites archivos, no delegues. Comunica el resultado en español en tu respuesta final.";
    let profile = TaskProfile::assess(gitignore_brief, Some("worker"), true);
    assert_eq!(profile.error_impact, TaskLevel::Low);
    assert_eq!(profile.complexity, TaskLevel::Low);
    assert_eq!(profile.tier(), TaskTier::Lightweight);

    let html_brief = "Solo los 2 HTML de la raíz. Lee y describe en una línea por archivo el contenido principal.";
    let html_profile = TaskProfile::assess(html_brief, Some("worker"), true);
    assert_eq!(html_profile.tier(), TaskTier::Lightweight);
}

#[test]
fn kind_offers_model_filters_declared_choices_and_authoritative_codex_listings() {
    use std::sync::Arc;

    use massorca_core_agents::{
        Agents, AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
    };
    use massorca_core_git::Git;
    use massorca_core_store::Store;
    use massorca_core_terminal::{
        ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
    };
    use massorca_core_workspace::Workspaces;

    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open_in_memory().expect("in-memory store");
    let agents = Agents::new(AgentsConfig {
        store: store.clone(),
        terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
            EnvSnapshot::current(),
            "test",
        ))),
        workspaces: Arc::new(Workspaces::new(
            store,
            Git::with_binary("git"),
            dir.path().join("workspaces"),
        )),
        profile_dir: dir.path().join("profile"),
        massorca_bin: std::path::PathBuf::from("massorca"),
        conversations_default: dir.path().join("conversations"),
        env_provider: None,
        kind_packages: Arc::new(BuiltInPackages),
        vendor_env: None,
        vendor_search: VendorSearch::fixed(SearchEnv::current()),
        kind_settings: Some(KindSettingsStore::in_memory()),
    });

    assert!(super::kind_offers_model(&agents, "claude", None, "opus"));
    assert!(super::kind_offers_model(&agents, "claude", None, "haiku"));
    assert!(!super::kind_offers_model(
        &agents,
        "claude",
        None,
        "gemini-4-neon"
    ));
}

#[test]
fn rigorous_model_ranking_never_picks_gemma4_for_coding_and_respects_agent_tiers() {
    use massorca_protocol::methods::agents::{AgentModel, ModelSource};

    let model = |id: &str| AgentModel {
        id: id.to_owned(),
        label: id.strip_prefix("nan/").unwrap_or(id).to_owned(),
        default: false,
        efforts: None,
        source: ModelSource::Discovered,
        variants: Vec::new(),
        default_effort: None,
    };

    // 1. Full live 11-model Gentle Shell catalog:
    //    - Lightweight -> nan/deepseek-v4-flash · low
    //    - Balanced -> nan/kimi-k3.1-pro · medium (fallbacks: nan/qwen3.8-max · high -> nan/glm5.3 · high)
    //    - Heavy -> nan/kimi-k3.1-pro · high (fallback: nan/qwen3.8-max · high)
    let gentle: KindDecl = KindDecl::from_json(include_str!(
        "../../../../core-agents/kinds/gentle-shell.json"
    ))
    .expect("gentle-shell kind");
    let full_pi = vec![
        model("nan/deepseek-v4-flash"),
        model("nan/deepseek-v4-pro"),
        model("nan/gemma4"),
        model("nan/glm5.3"),
        model("nan/glm5.3-flash"),
        model("nan/hy4"),
        model("nan/kimi-k3.1-pro"),
        model("nan/mimo-v2.6-flash"),
        model("nan/qwen3.6"),
        model("nan/qwen3.8-flash"),
        model("nan/qwen3.8-max"),
    ];
    let light = TaskProfile::assess("summarize docs/README.md", Some("worker"), true);
    let balanced = TaskProfile::assess(
        "implement retry helper in src/retry.rs",
        Some("worker"),
        false,
    );
    let heavy = TaskProfile::assess(
        "Implementa completamente SW-01 con código funcional y tests en tu worktree independiente.",
        Some("worker"),
        false,
    );
    assert_eq!(light.tier(), TaskTier::Lightweight);
    assert_eq!(balanced.tier(), TaskTier::Balanced);
    assert_eq!(heavy.tier(), TaskTier::Heavy);

    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &full_pi, light, None, None),
        (
            Some("nan/deepseek-v4-flash".to_owned()),
            Some("low".to_owned())
        )
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &full_pi, balanced, None, None),
        (
            Some("nan/kimi-k3.1-pro".to_owned()),
            Some("medium".to_owned())
        )
    );
    let pi_no_kimi: Vec<AgentModel> = full_pi
        .iter()
        .filter(|m| m.id != "nan/kimi-k3.1-pro")
        .cloned()
        .collect();
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &pi_no_kimi, balanced, None, None),
        (Some("nan/qwen3.8-max".to_owned()), Some("high".to_owned()))
    );
    let pi_glm_fallback: Vec<AgentModel> = pi_no_kimi
        .iter()
        .filter(|m| m.id != "nan/qwen3.8-max")
        .cloned()
        .collect();
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &pi_glm_fallback, balanced, None, None),
        (Some("nan/glm5.3".to_owned()), Some("high".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &full_pi, heavy, None, None),
        (
            Some("nan/kimi-k3.1-pro".to_owned()),
            Some("high".to_owned())
        )
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&gentle, &pi_no_kimi, heavy, None, None),
        (Some("nan/qwen3.8-max".to_owned()), Some("high".to_owned()))
    );

    // 2. Full 4-model Codex declared catalog:
    //    - Lightweight -> gpt-6-luna · low (fallback gpt-6.1-terra · low, never Sol)
    //    - Balanced -> gpt-6.2-sol · medium (fallback gpt-6.1-terra · high)
    //    - Heavy -> gpt-6.3-astra · high
    let codex: KindDecl =
        KindDecl::from_json(include_str!("../../../../core-agents/kinds/codex.json"))
            .expect("codex kind");
    assert_eq!(
        super::select_model_and_effort_with_listed(&codex, &[], light, None, None),
        (Some("gpt-6-luna".to_owned()), Some("low".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&codex, &[], balanced, None, None),
        (Some("gpt-6.2-sol".to_owned()), Some("medium".to_owned()))
    );
    let codex_no_luna_or_sol = vec![model("gpt-6.3-astra"), model("gpt-6.1-terra")];
    assert_eq!(
        super::select_model_and_effort_with_listed(
            &codex,
            &codex_no_luna_or_sol,
            light,
            None,
            None
        ),
        (Some("gpt-6.1-terra".to_owned()), Some("low".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(
            &codex,
            &codex_no_luna_or_sol,
            balanced,
            None,
            None
        ),
        (Some("gpt-6.1-terra".to_owned()), Some("high".to_owned()))
    );
    assert_eq!(
        super::select_model_and_effort_with_listed(&codex, &[], heavy, None, None),
        (Some("gpt-6.3-astra".to_owned()), Some("high".to_owned()))
    );

    // Orchestrators / coordinators escalate to TaskTier::Heavy regardless of brief brevity.
    assert_eq!(
        TaskProfile::assess("Manage swarm workers", Some("coordinator"), false).tier(),
        TaskTier::Heavy
    );
    assert_eq!(
        TaskProfile::assess("Supervise run", Some("orchestrator"), false).tier(),
        TaskTier::Heavy
    );

    // 3. Capability tier routing: absent gentle-shell (60%) must NOT beat Frontier agents (62-65%) on
    // Heavy/Balanced writes, only winning Lightweight read-only exploration to save Frontier quota,
    // and acting as failover when all Frontier agents hit >= 90% cutoff.
    let snapshots = vec![
        usage_ok("claude", "a1", vec![win(WindowKind::Session, 65.0)]),
        usage_ok("codex", "a2", vec![win(WindowKind::Session, 62.0)]),
    ];
    let candidates = vec![
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
        kind_cand("gentle-shell", None),
    ];

    let (heavy_winner, _) = decide_for_kinds_with_profile(
        &candidates,
        "codex",
        "claude",
        &snapshots,
        NOW,
        &HashMap::new(),
        Some((TaskTier::Heavy, false)),
    )
    .expect("heavy routed");
    assert_eq!(heavy_winner.kind, "codex");

    let (balanced_winner, _) = decide_for_kinds_with_profile(
        &candidates,
        "codex",
        "claude",
        &snapshots,
        NOW,
        &HashMap::new(),
        Some((TaskTier::Balanced, false)),
    )
    .expect("balanced write routed");
    assert_eq!(balanced_winner.kind, "codex");

    let (light_winner, _) = decide_for_kinds_with_profile(
        &candidates,
        "codex",
        "claude",
        &snapshots,
        NOW,
        &HashMap::new(),
        Some((TaskTier::Lightweight, true)),
    )
    .expect("lightweight read-only offloads to gentle-shell");
    assert_eq!(light_winner.kind, "gentle-shell");

    let exhausted = vec![
        usage_ok("claude", "a1", vec![win(WindowKind::Session, 92.0)]),
        usage_ok("codex", "a2", vec![win(WindowKind::Session, 95.0)]),
    ];
    let (failover_winner, _) = decide_for_kinds_with_profile(
        &candidates,
        "codex",
        "claude",
        &exhausted,
        NOW,
        &HashMap::new(),
        Some((TaskTier::Heavy, false)),
    )
    .expect("gentle-shell still serves as failover when all Frontier agents exceed cutoff");
    assert_eq!(failover_winner.kind, "gentle-shell");
}

#[test]
fn teamwork_audit_roles_floor_at_balanced_and_success_auditor_escalates_heavy() {
    for role in ["auditor", "critic", "challenger"] {
        let short_audit = TaskProfile::assess("Verify tests", Some(role), true);
        assert_eq!(
            short_audit.tier(),
            TaskTier::Balanced,
            "role `{role}` must not downgrade to Lightweight on short briefs"
        );
        let deep_audit = TaskProfile::assess(
            "Verify end-to-end security race and root cause in crates/server",
            Some(role),
            true,
        );
        assert_eq!(deep_audit.tier(), TaskTier::Heavy);
    }

    for role in ["success_auditor", "success-auditor"] {
        let signoff = TaskProfile::assess("Final sign off", Some(role), true);
        assert_eq!(
            signoff.tier(),
            TaskTier::Heavy,
            "role `{role}` must escalate to Heavy"
        );
    }

    let lookup = TaskProfile::assess("Find Cargo.toml", Some("explorer"), true);
    assert_eq!(lookup.tier(), TaskTier::Lightweight);
}

#[test]
fn select_teamwork_model_and_effort_calibrates_explicit_kind_and_respects_overrides() {
    use std::sync::Arc;

    use massorca_core_agents::{
        Agents, AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
    };
    use massorca_core_git::Git;
    use massorca_core_store::Store;
    use massorca_core_terminal::{
        ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
    };
    use massorca_core_workspace::Workspaces;

    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open_in_memory().expect("in-memory store");
    let agents = Agents::new(AgentsConfig {
        store: store.clone(),
        terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
            EnvSnapshot::current(),
            "test",
        ))),
        workspaces: Arc::new(Workspaces::new(
            store,
            Git::with_binary("git"),
            dir.path().join("workspaces"),
        )),
        profile_dir: dir.path().join("profile"),
        massorca_bin: std::path::PathBuf::from("massorca"),
        conversations_default: dir.path().join("conversations"),
        env_provider: None,
        kind_packages: Arc::new(BuiltInPackages),
        vendor_env: None,
        vendor_search: VendorSearch::fixed(SearchEnv::current()),
        kind_settings: Some(KindSettingsStore::in_memory()),
    });

    assert_eq!(
        select_teamwork_model_and_effort(
            &agents,
            "codex",
            None,
            "explorer",
            "Find Cargo.toml",
            true,
            None,
            None,
        ),
        (Some("gpt-6-luna".to_owned()), Some("low".to_owned()))
    );
    assert_eq!(
        select_teamwork_model_and_effort(
            &agents,
            "codex",
            None,
            "auditor",
            "Verify tests",
            true,
            None,
            None,
        ),
        (Some("gpt-6.2-sol".to_owned()), Some("medium".to_owned()))
    );
    assert_eq!(
        select_teamwork_model_and_effort(
            &agents,
            "codex",
            None,
            "success_auditor",
            "Final sign off",
            true,
            None,
            None,
        ),
        (Some("gpt-6.3-astra".to_owned()), Some("high".to_owned()))
    );
    assert_eq!(
        select_teamwork_model_and_effort(
            &agents,
            "codex",
            None,
            "worker",
            "Implement feature",
            false,
            Some("gpt-6.3-astra"),
            Some("low"),
        ),
        (Some("gpt-6.3-astra".to_owned()), Some("low".to_owned()))
    );
}

#[test]
fn assess_teamwork_task_profile_prevents_routine_xhigh_escalation_and_calibrates_antigravity() {
    use massorca_protocol::methods::agents::{AgentModel, ModelSource};

    let agy: KindDecl = KindDecl::from_json(include_str!(
        "../../../../core-agents/kinds/antigravity.json"
    ))
    .expect("antigravity kind");
    let agy_models = vec![
        AgentModel {
            id: "gemini-4-neon".into(),
            label: "Gemini 4 Neon".into(),
            default: false,
            efforts: Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
        AgentModel {
            id: "gemini-4-carbon".into(),
            label: "Gemini 4 Carbon".into(),
            default: false,
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
        AgentModel {
            id: "gemini-4-hydrogen".into(),
            label: "Gemini Hydrogen".into(),
            default: false,
            efforts: Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
        AgentModel {
            id: "gemini-helium".into(),
            label: "Gemini Helium".into(),
            default: false,
            efforts: Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ]),
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        },
    ];

    // Routine multi-line Teamwork worker task mentioning lint/sql/auth/contract/merge must NOT
    // escalate to Heavy + xhigh.
    let routine_worker = super::assess_teamwork_task_profile(
        "FIX-04a: Fix module contract lint and auth middleware sql query\n\
         - Update guard helper in modules/core/auth.ts\n\
         - Run unit tests and prepare clean merge",
        "worker",
        false,
    );
    assert_eq!(routine_worker.tier(), TaskTier::Balanced);
    assert_eq!(routine_worker.desired_effort(), "medium");
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_models, routine_worker, None, None),
        (Some("gemini-4-neon".to_owned()), Some("medium".to_owned()))
    );

    // Explorer stays Lightweight + low (prefers gemini-helium · low even when listed after
    // Hydrogen, falling back to gemini-4-hydrogen · low when Helium is absent).
    let explorer = super::assess_teamwork_task_profile(
        "Inspect repository structure, sql schemas, and list modules",
        "explorer",
        true,
    );
    assert_eq!(explorer.tier(), TaskTier::Lightweight);
    assert_eq!(explorer.desired_effort(), "low");
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_models, explorer, None, None),
        (Some("gemini-helium".to_owned()), Some("low".to_owned()))
    );
    let agy_without_helium: Vec<AgentModel> = agy_models
        .iter()
        .filter(|m| m.id != "gemini-helium")
        .cloned()
        .collect();
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_without_helium, explorer, None, None),
        (Some("gemini-4-hydrogen".to_owned()), Some("low".to_owned()))
    );

    // Auditor / critic / challenger floor at Balanced + medium, never xhigh for routine reviews.
    for role in ["auditor", "critic", "challenger"] {
        let profile =
            super::assess_teamwork_task_profile("Verify milestone tests pass", role, true);
        assert_eq!(profile.tier(), TaskTier::Balanced, "{role}");
        assert_eq!(profile.desired_effort(), "medium", "{role}");
    }

    // Orchestrator and success_auditor escalate to Heavy + high (still NOT xhigh by default).
    for role in ["orchestrator", "success_auditor"] {
        let profile =
            super::assess_teamwork_task_profile("Coordinate milestone delivery", role, true);
        assert_eq!(profile.tier(), TaskTier::Heavy, "{role}");
        assert_eq!(profile.desired_effort(), "high", "{role}");
        assert_eq!(
            super::select_model_and_effort_with_listed(&agy, &agy_models, profile, None, None),
            (Some("gemini-4-neon".to_owned()), Some("high".to_owned())),
            "{role}"
        );
    }

    // Only genuinely critical, ambiguous security/deadlock/data-corruption work reaches xhigh.
    let critical = super::assess_teamwork_task_profile(
        "Investigate intermittent deadlock and race condition causing data corruption in auth boundary; root cause unknown",
        "worker",
        false,
    );
    assert_eq!(critical.tier(), TaskTier::Heavy);
    assert_eq!(critical.desired_effort(), "xhigh");
    assert_eq!(
        super::select_model_and_effort_with_listed(&agy, &agy_models, critical, None, None),
        (Some("gemini-4-neon".to_owned()), Some("xhigh".to_owned()))
    );
}

#[test]
fn teamwork_kind_reservation_distributes_concurrent_dispatches_across_frontier_kinds() {
    let candidates = vec![
        KindCandidate {
            kind: "antigravity".to_owned(),
            account: None,
        },
        KindCandidate {
            kind: "claude".to_owned(),
            account: None,
        },
        KindCandidate {
            kind: "codex".to_owned(),
            account: None,
        },
    ];
    let snapshots = vec![
        usage_ok(
            "antigravity",
            HOST_ACCOUNT,
            vec![win(WindowKind::Session, 30.0)],
        ),
        usage_ok("claude", HOST_ACCOUNT, vec![win(WindowKind::Session, 30.0)]),
        usage_ok("codex", HOST_ACCOUNT, vec![win(WindowKind::Session, 30.0)]),
    ];

    // Simulate 3 concurrent dispatches picking kinds while reservations are held before DB rows exist.
    let mut held = Vec::new();
    let mut picked = Vec::new();
    for _ in 0..3 {
        let loads = {
            let guard = super::ACTIVE_DELEGATE_RESERVATIONS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.clone()
        };
        let (winner, _) = super::decide_for_kinds_with_profile(
            &candidates,
            "antigravity",
            "claude",
            &snapshots,
            NOW,
            &loads,
            Some((TaskTier::Balanced, false)),
        )
        .expect("route");
        picked.push(winner.kind.clone());
        held.push(super::KindReservation::acquire(&winner.kind));
    }
    drop(held);

    // Every Frontier kind should get 1 worker instead of piling all 3 onto antigravity.
    let unique: std::collections::HashSet<&str> = picked.iter().map(String::as_str).collect();
    assert_eq!(
        unique.len(),
        3,
        "concurrent teamwork reservations must distribute across all 3 equal-usage Frontier kinds: {picked:?}"
    );
}

#[test]
fn sw02_three_way_wave_spreads_across_all_three_frontier_kinds_instead_of_piling_on_antigravity() {
    // Reproduces Obs 4: claude 1% weekly (resets in 6.5d), codex 0% weekly (resets in 6.5d),
    // antigravity 20% 5h (resets in 10m -> favorable -5% reset horizon). Parent kind is antigravity.
    let mut claude_w = win(WindowKind::Weekly, 1.0);
    claude_w.resets_at_ms = Some(NOW + 6 * 24 * 60 * 60 * 1000);
    let mut codex_w = win(WindowKind::Weekly, 0.0);
    codex_w.resets_at_ms = Some(NOW + 6 * 24 * 60 * 60 * 1000);
    let mut agy_w = win(WindowKind::Session, 20.0);
    agy_w.resets_at_ms = Some(NOW + 10 * 60 * 1000);

    let snapshots = vec![
        usage_ok("antigravity", HOST_ACCOUNT, vec![agy_w]),
        usage_ok("claude", "a1", vec![claude_w]),
        usage_ok("codex", "a2", vec![codex_w]),
    ];
    let candidates = vec![
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
    ];

    let mut active_loads: HashMap<String, usize> = HashMap::new();
    let mut run_history: HashMap<String, usize> = HashMap::new();
    let mut picked = Vec::new();
    let mut notes = Vec::new();

    for idx in 0..3 {
        let balance = TeamworkBalance {
            max_parallel: 3,
            run_history: run_history.clone(),
            rotation_seed: teamwork_rotation_seed("run-obs4", idx),
            ignored_session_ids: std::collections::HashSet::new(),
        };
        let (winner, decision) = decide_for_kinds_with_balance(
            &candidates,
            "antigravity",
            "antigravity",
            &snapshots,
            NOW,
            &active_loads,
            Some((TaskTier::Balanced, false)),
            Some(&balance),
        )
        .expect("balanced route");
        notes.push(decision_note(&decision));
        picked.push(winner.kind.clone());
        *active_loads.entry(winner.kind.clone()).or_insert(0) += 1;
        *run_history.entry(winner.kind).or_insert(0) += 1;
    }

    assert_eq!(picked, vec!["codex", "claude", "antigravity"]);
    assert!(
        notes
            .iter()
            .all(|n| n.contains("cap=1/kind") && n.contains("pressure=")),
        "decision notes must expose structured SW-02 balance metadata: {notes:?}"
    );
    const {
        assert!(
            BATCH_LOAD_PENALTY_PCT > 10.0,
            "BATCH_LOAD_PENALTY_PCT must cleanly dominate RESET_HORIZON_WEIGHT_PCT"
        );
    }
}

#[test]
fn sw02_per_kind_cap_enforces_wave_spread_and_overflows_gracefully_on_quota_exhaustion() {
    let candidates = vec![
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
        kind_cand("gentle-shell", None),
    ];

    // (1) Cap enforcement even when third Frontier kind has much higher utilization (80% < 90%):
    // max_parallel=3 with 3 eligible Frontier kinds -> cap = ceil(3/3) = 1.
    let snapshots_all_eligible = vec![
        usage_ok(
            "antigravity",
            HOST_ACCOUNT,
            vec![win(WindowKind::Session, 80.0)],
        ),
        usage_ok("claude", "a1", vec![win(WindowKind::Session, 1.0)]),
        usage_ok("codex", "a2", vec![win(WindowKind::Session, 0.0)]),
    ];
    let mut loads = HashMap::from([("codex".to_owned(), 1), ("claude".to_owned(), 1)]);
    let balance = TeamworkBalance {
        max_parallel: 3,
        run_history: loads.clone(),
        rotation_seed: teamwork_rotation_seed("run-cap", 2),
        ignored_session_ids: std::collections::HashSet::new(),
    };
    let (third, third_decision) = decide_for_kinds_with_balance(
        &candidates,
        "antigravity",
        "claude",
        &snapshots_all_eligible,
        NOW,
        &loads,
        Some((TaskTier::Heavy, false)),
        Some(&balance),
    )
    .expect("third slot enforces per-kind cap");
    assert_eq!(third.kind, "antigravity");
    assert!(third_decision.reason.contains("cap=1/kind"));

    // (2) When ALL 3 eligible Frontier kinds are already at cap=1 (overflow 4th concurrent task),
    // cap lifts gracefully and picks the lowest-pressure Frontier kind (never dumping Heavy write
    // onto Secondary gentle-shell).
    loads.insert("antigravity".to_owned(), 1);
    let overflow_balance = TeamworkBalance {
        max_parallel: 3,
        run_history: loads.clone(),
        rotation_seed: teamwork_rotation_seed("run-cap", 3),
        ignored_session_ids: std::collections::HashSet::new(),
    };
    let (fourth, fourth_decision) = decide_for_kinds_with_balance(
        &candidates,
        "antigravity",
        "claude",
        &snapshots_all_eligible,
        NOW,
        &loads,
        Some((TaskTier::Heavy, false)),
        Some(&overflow_balance),
    )
    .expect("fourth slot overflows gracefully across Frontier kinds");
    assert_eq!(fourth.kind, "codex");
    assert!(fourth_decision.reason.contains("cap=1/kind overflow"));

    // (3) When claude hits >= 90% quota cutoff, eligible_frontier_kinds drops to 2, so
    // cap = ceil(3/2) = 2 and the 3-way wave overflows gracefully across codex and antigravity.
    let snapshots_claude_exhausted = vec![
        usage_ok(
            "antigravity",
            HOST_ACCOUNT,
            vec![win(WindowKind::Session, 20.0)],
        ),
        usage_ok("claude", "a1", vec![win(WindowKind::Session, 95.0)]),
        usage_ok("codex", "a2", vec![win(WindowKind::Session, 0.0)]),
    ];
    let mut wave_loads: HashMap<String, usize> = HashMap::new();
    let mut wave_hist: HashMap<String, usize> = HashMap::new();
    let mut wave_picks = Vec::new();
    for idx in 0..3 {
        let b = TeamworkBalance {
            max_parallel: 3,
            run_history: wave_hist.clone(),
            rotation_seed: teamwork_rotation_seed("run-exhausted", idx),
            ignored_session_ids: std::collections::HashSet::new(),
        };
        let (w, d) = decide_for_kinds_with_balance(
            &candidates,
            "antigravity",
            "claude",
            &snapshots_claude_exhausted,
            NOW,
            &wave_loads,
            Some((TaskTier::Balanced, false)),
            Some(&b),
        )
        .expect("quota-exhausted overflow");
        assert!(
            d.reason.contains("cap=2/kind"),
            "expected cap=2/kind: {}",
            d.reason
        );
        wave_picks.push(w.kind.clone());
        *wave_loads.entry(w.kind.clone()).or_insert(0) += 1;
        *wave_hist.entry(w.kind).or_insert(0) += 1;
    }
    assert_eq!(wave_picks, vec!["codex", "antigravity", "codex"]);
}

#[test]
fn sw02_sequential_waves_and_auditors_rotate_fairly_via_run_history_without_parent_or_alpha_bias() {
    // Even with opposite reset horizons (-5% on antigravity, 0% on claude, +5% on codex) AND
    // parent_kind="antigravity" + alphabetical first="antigravity", sequential dispatches with
    // live_load=0 must rotate across all 3 Frontier kinds instead of snapping back to antigravity.
    let mut agy_w = win(WindowKind::Session, 20.0);
    agy_w.resets_at_ms = Some(NOW + 10 * 60 * 1000); // -5% reset adj
    let mut claude_w = win(WindowKind::Session, 20.0);
    claude_w.resets_at_ms = Some(NOW + 150 * 60 * 1000); // ~0% reset adj
    let mut codex_w = win(WindowKind::Session, 20.0);
    codex_w.resets_at_ms = Some(NOW + 295 * 60 * 1000); // ~+5% reset adj

    let snapshots = vec![
        usage_ok("antigravity", HOST_ACCOUNT, vec![agy_w]),
        usage_ok("claude", "a1", vec![claude_w]),
        usage_ok("codex", "a2", vec![codex_w]),
    ];
    let candidates = vec![
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
    ];

    let empty_loads = HashMap::new();
    let mut run_history: HashMap<String, usize> = HashMap::new();
    let mut seq_picks = Vec::new();
    for idx in 0..6 {
        let balance = TeamworkBalance {
            max_parallel: 3,
            run_history: run_history.clone(),
            rotation_seed: teamwork_rotation_seed("run-auditors", idx),
            ignored_session_ids: std::collections::HashSet::new(),
        };
        let (winner, _) = decide_for_kinds_with_balance(
            &candidates,
            "antigravity",
            "antigravity",
            &snapshots,
            NOW,
            &empty_loads,
            Some((TaskTier::Balanced, true)),
            Some(&balance),
        )
        .expect("sequential auditor routed");
        seq_picks.push(winner.kind.clone());
        *run_history.entry(winner.kind).or_insert(0) += 1;
    }

    assert_eq!(run_history.get("antigravity"), Some(&2), "{seq_picks:?}");
    assert_eq!(run_history.get("claude"), Some(&2), "{seq_picks:?}");
    assert_eq!(run_history.get("codex"), Some(&2), "{seq_picks:?}");

    // Pure tie-break order in balanced mode:
    // 1. Lowest run_history breaks equal effective_pressure ties.
    let tie_hist_snapshots = vec![
        usage_ok(
            "antigravity",
            HOST_ACCOUNT,
            vec![win(WindowKind::Session, 20.0)],
        ),
        usage_ok(
            "claude",
            "a1",
            vec![win(WindowKind::Session, 20.0 + RUN_HISTORY_PENALTY_PCT)],
        ),
    ];
    let two_cands = vec![
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("claude", Some("a1")),
    ];
    let hist_tie_balance = TeamworkBalance {
        max_parallel: 2,
        run_history: HashMap::from([("antigravity".to_owned(), 1), ("claude".to_owned(), 0)]),
        rotation_seed: 0,
        ignored_session_ids: std::collections::HashSet::new(),
    };
    let (hist_winner, hist_dec) = decide_for_kinds_with_balance(
        &two_cands,
        "antigravity",
        "antigravity",
        &tie_hist_snapshots,
        NOW,
        &empty_loads,
        Some((TaskTier::Balanced, false)),
        Some(&hist_tie_balance),
    )
    .expect("run_history tie-break");
    assert_eq!(hist_winner.kind, "claude");
    assert_eq!(hist_dec.tie_break_used.as_deref(), Some("run_history"));

    // 2. Lowest active_load breaks equal effective_pressure + equal run_history ties.
    let tie_load_snapshots = vec![
        usage_ok(
            "antigravity",
            HOST_ACCOUNT,
            vec![win(WindowKind::Session, 20.0)],
        ),
        usage_ok(
            "codex",
            "a2",
            vec![win(WindowKind::Session, 20.0 + BATCH_LOAD_PENALTY_PCT)],
        ),
    ];
    let load_cands = vec![
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("codex", Some("a2")),
    ];
    let load_tie_balance = TeamworkBalance {
        max_parallel: 4, // cap=2 so neither load=1 nor load=0 is capped
        run_history: HashMap::from([("antigravity".to_owned(), 1), ("codex".to_owned(), 1)]),
        rotation_seed: 0,
        ignored_session_ids: std::collections::HashSet::new(),
    };
    let (load_winner, load_dec) = decide_for_kinds_with_balance(
        &load_cands,
        "antigravity",
        "antigravity",
        &tie_load_snapshots,
        NOW,
        &HashMap::from([("antigravity".to_owned(), 1)]),
        Some((TaskTier::Balanced, false)),
        Some(&load_tie_balance),
    )
    .expect("active_load tie-break");
    assert_eq!(load_winner.kind, "codex");
    assert_eq!(load_dec.tie_break_used.as_deref(), Some("active_load"));

    // 3. Equal pressure, equal run_history, equal active_load breaks by deterministic rotation seed
    //    (ignoring parent_kind="antigravity" and alphabetical `"antigravity" < "claude" < "codex"`).
    let equal_snapshots = vec![
        usage_ok(
            "antigravity",
            HOST_ACCOUNT,
            vec![win(WindowKind::Session, 25.0)],
        ),
        usage_ok("claude", "a1", vec![win(WindowKind::Session, 25.0)]),
        usage_ok("codex", "a2", vec![win(WindowKind::Session, 25.0)]),
    ];
    let mut rotated = Vec::new();
    for seed in 0..3u64 {
        let b = TeamworkBalance {
            max_parallel: 3,
            run_history: HashMap::new(),
            rotation_seed: seed,
            ignored_session_ids: std::collections::HashSet::new(),
        };
        let (w, d) = decide_for_kinds_with_balance(
            &candidates,
            "antigravity",
            "antigravity",
            &equal_snapshots,
            NOW,
            &empty_loads,
            Some((TaskTier::Balanced, false)),
            Some(&b),
        )
        .expect("rotation tie-break");
        assert_eq!(d.tie_break_used.as_deref(), Some("rotation"));
        rotated.push(w.kind);
    }
    assert_eq!(rotated, vec!["antigravity", "claude", "codex"]);

    // 4. Long-run normalization: after 10 dispatches each on Frontier kinds, Frontier pressure stays
    //    at real quota (not +120%) and never loses Balanced writes to Secondary gentle-shell (0 hist).
    let with_secondary = vec![
        kind_cand("antigravity", Some(HOST_ACCOUNT)),
        kind_cand("claude", Some("a1")),
        kind_cand("codex", Some("a2")),
        kind_cand("gentle-shell", None),
    ];
    let long_run_balance = TeamworkBalance {
        max_parallel: 3,
        run_history: HashMap::from([
            ("antigravity".to_owned(), 10),
            ("claude".to_owned(), 10),
            ("codex".to_owned(), 15),
        ]),
        rotation_seed: 0,
        ignored_session_ids: std::collections::HashSet::new(),
    };
    let (long_winner, _) = decide_for_kinds_with_balance(
        &with_secondary,
        "antigravity",
        "claude",
        &equal_snapshots,
        NOW,
        &empty_loads,
        Some((TaskTier::Balanced, false)),
        Some(&long_run_balance),
    )
    .expect("long-run frontier stays ahead of secondary");
    assert_ne!(long_winner.kind, "gentle-shell");
    const {
        assert!(MAX_RUN_HISTORY_PENALTY_PCT >= 3.0 * RUN_HISTORY_PENALTY_PCT);
    }
}
