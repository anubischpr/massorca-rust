use std::collections::HashMap;

use massorca_core_agents::KindDecl;
use massorca_core_store::BotRow;
use massorca_protocol::codes;
use massorca_protocol::methods::usage::{
    AccountUsage, HOST_ACCOUNT, UsageState, UsageWindow, WindowKind,
};

use super::{
    BotCandidate, KEPT_MS, KindCandidate, STALE_FALLBACK_UTILIZATION_PCT, TaskLevel, TaskProfile,
    TaskTier, decide_for_bots, decide_for_kinds, decide_for_kinds_with_loads,
    select_model_and_effort,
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
