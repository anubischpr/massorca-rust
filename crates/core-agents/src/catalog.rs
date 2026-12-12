//! The kind registry (decisions 0050, 0059): the kinds packages provide, plus `<profile>/agents/kinds/*.json`.
//!
//! The registry is read again on every call, so editing a file or changing a package needs no restart.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_protocol::methods::agents::{self as wire, AgentKind, KindCredentials, PackageState};

use crate::check_retry::CheckRunner;
use crate::credentials;
use crate::kind::{
    EffortDecl, KindDecl, ListingFormat, ModelDecl, PermissionModeDecl, StatusMechanism,
};
use crate::packages::{
    BuiltInPackages, FIRST_PARTY_PREFIX, KindPackages, PackageKind, fallback_description,
};
use crate::paths;
use crate::provided_env::run_env_problems;
use crate::resolve::{SearchEnv, resolve_first};

/// Owner of the kinds first-party packages (`massorca.*`) provide.
pub const OWNER_CORE: &str = "core";
/// Owner of the kinds a profile declares.
pub const OWNER_USER: &str = "user";

/// The built-in kinds. They are checked by this crate's tests, so a broken one never ships.
pub fn built_ins() -> Vec<KindDecl> {
    BuiltInPackages
        .kinds()
        .into_iter()
        .map(|kind| {
            let text = kind
                .decl
                .expect("a built-in kind declaration is compiled in");
            KindDecl::from_json(&text).expect("a built-in kind declaration parses")
        })
        .collect()
}

/// One declared kind: valid, or listed with the problems that keep it from starting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub id: String,
    pub owner: String,
    /// Human-facing summary from its package manifest or built-in fallback.
    pub description: Option<String>,
    /// `None` when the declaration did not parse.
    pub decl: Option<KindDecl>,
    /// The file it came from; `None` for a package's kind.
    pub source: Option<PathBuf>,
    pub problems: Vec<String>,
    /// The package that provides it. A profile file has no package and counts as enabled.
    pub package: wire::KindPackage,
}

impl CatalogEntry {
    /// The declaration, when it has no problems.
    pub fn valid(&self) -> Option<&KindDecl> {
        self.decl.as_ref().filter(|_| self.problems.is_empty())
    }

    /// Whether its package is enabled (decision 0059): only then can it start or take an account.
    pub fn enabled(&self) -> bool {
        self.package.state == PackageState::Enabled
    }
}

/// Every declared kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    pub entries: Vec<CatalogEntry>,
}

impl Catalog {
    /// The packages' kinds, then the profile's files by file name.
    pub fn load(packages: &dyn KindPackages, profile_dir: &Path) -> Self {
        let mut entries: Vec<CatalogEntry> = Vec::new();
        for kind in packages.kinds() {
            let entry = package_entry(kind, &entries);
            entries.push(entry);
        }
        for file in kind_files(&paths::kinds_dir(profile_dir)) {
            let entry = load_file(&file, &entries);
            entries.push(entry);
        }
        Self { entries }
    }

    /// The entry with `id`. A package's kind always comes before a profile file that reuses its id.
    pub fn find(&self, id: &str) -> Option<&CatalogEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Every kind as `agent.kinds` lists it, with programs resolved in `env`.
    pub fn views(&self, profile_dir: &Path, env: &SearchEnv) -> Vec<AgentKind> {
        self.views_with(profile_dir, env, crate::probe::PROBE_TIMEOUT, None)
            .0
    }

    /// [`Catalog::views`], with version probes of at most `probe_timeout` and `runner` standing in for the programs
    /// when it is set, and the ids of the kinds whose version probe timed out (decision 0059, amended 2026-11-27).
    pub(crate) fn views_with(
        &self,
        profile_dir: &Path,
        env: &SearchEnv,
        probe_timeout: Duration,
        runner: Option<&CheckRunner>,
    ) -> (Vec<AgentKind>, Vec<String>) {
        let mut timed_out = Vec::new();
        let views = self
            .entries
            .iter()
            .map(|entry| {
                let (kind, probe_timed_out) = view(entry, profile_dir, env, probe_timeout, runner);
                if probe_timed_out {
                    timed_out.push(entry.id.clone());
                }
                kind
            })
            .collect();
        (views, timed_out)
    }
}

/// The owner of a package's kinds: `core` for first-party packages, `ext:<package id>` for the rest.
fn package_owner(package_id: &str) -> String {
    if package_id.starts_with(FIRST_PARTY_PREFIX) {
        OWNER_CORE.to_owned()
    } else {
        format!("ext:{package_id}")
    }
}

fn package_entry(kind: PackageKind, earlier: &[CatalogEntry]) -> CatalogEntry {
    let package = wire::KindPackage {
        state: kind.state,
        id: Some(kind.package_id.clone()),
        version: Some(kind.version.clone()),
    };
    let parsed = kind.decl.and_then(|text| {
        KindDecl::from_json(&text)
            .map_err(|problem| format!("package {}: {problem}", kind.package_id))
    });
    let mut entry = CatalogEntry {
        id: kind.kind_id.clone(),
        owner: package_owner(&kind.package_id),
        description: kind
            .description
            .filter(|text| !text.trim().is_empty())
            .or_else(|| fallback_description(&kind.kind_id).map(str::to_owned)),
        decl: None,
        source: None,
        problems: Vec::new(),
        package,
    };
    match parsed {
        Ok(decl) => {
            entry.problems = decl.problems();
            entry.problems.extend(run_env_problems(&decl));
            if decl.id != kind.kind_id {
                entry.problems.push(format!(
                    "package {} declares kind {:?} as {:?}",
                    kind.package_id, decl.id, kind.kind_id
                ));
            }
            entry.decl = Some(decl);
        }
        Err(problem) => entry.problems.push(problem),
    }
    if let Some(taken) = earlier.iter().find(|other| other.id == entry.id) {
        entry.problems.push(format!(
            "id {:?} is already declared by {}",
            entry.id,
            provider_of(taken)
        ));
    }
    entry
}

/// Who declared an entry, for a problem that names it.
fn provider_of(entry: &CatalogEntry) -> String {
    match &entry.package.id {
        Some(id) => format!("package {id}"),
        None => "another file".to_owned(),
    }
}

/// The `.json` files of the kinds directory, by file name. A missing directory has none.
fn kind_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
                && fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
        })
        .collect();
    files.sort();
    files
}

fn load_file(file: &Path, earlier: &[CatalogEntry]) -> CatalogEntry {
    let stem = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parsed = fs::read_to_string(file)
        .map_err(|error| format!("cannot read the file: {error}"))
        .and_then(|text| KindDecl::from_json(&text));
    let decl = match parsed {
        Ok(decl) => decl,
        Err(problem) => {
            return CatalogEntry {
                id: stem,
                owner: OWNER_USER.to_owned(),
                description: None,
                decl: None,
                source: Some(file.to_path_buf()),
                problems: vec![problem],
                package: user_package(),
            };
        }
    };
    let mut problems = decl.problems();
    problems.extend(run_env_problems(&decl));
    if let Some(taken) = earlier.iter().find(|entry| entry.id == decl.id) {
        problems.push(if taken.owner == OWNER_CORE {
            format!("id {:?} is a built-in kind and cannot be replaced", decl.id)
        } else {
            format!(
                "id {:?} is already declared by {}",
                decl.id,
                provider_of(taken)
            )
        });
    }
    CatalogEntry {
        id: decl.id.clone(),
        owner: OWNER_USER.to_owned(),
        description: fallback_description(&decl.id).map(str::to_owned),
        decl: Some(decl),
        source: Some(file.to_path_buf()),
        problems,
        package: user_package(),
    }
}

/// A profile file has no package: it counts as enabled (decision 0059).
fn user_package() -> wire::KindPackage {
    wire::KindPackage {
        state: PackageState::Enabled,
        id: None,
        version: None,
    }
}

/// A kind as `agent.kinds` lists it, and whether its version probe timed out.
fn view(
    entry: &CatalogEntry,
    profile_dir: &Path,
    env: &SearchEnv,
    probe_timeout: Duration,
    runner: Option<&CheckRunner>,
) -> (AgentKind, bool) {
    // The 0056 home counts only as a plain directory, checked under the homes gate (decision 0056, 0059).
    let imported = {
        let _gate = credentials::lock_homes();
        credentials::usable_home(profile_dir, &entry.id)
            .ok()
            .flatten()
            .is_some()
    };
    let Some(decl) = &entry.decl else {
        let kind = AgentKind {
            id: entry.id.clone(),
            name: entry.id.clone(),
            icon: "bot".to_owned(),
            description: entry.description.clone(),
            owner: entry.owner.clone(),
            installed: false,
            detected: false,
            program_path: None,
            package: entry.package.clone(),
            resumable: false,
            status_mechanism: wire::StatusMechanism::None,
            credentials: KindCredentials {
                supported: false,
                imported,
                sign_in: None,
            },
            problems: entry.problems.clone(),
            permission_modes: Vec::new(),
            default_permission_mode: None,
            chat: None,
            model: None,
            effort: None,
            fast: Some(wire::KindFast {
                supported: false,
                reason: Some("the kind is not valid, so its fast mode is unknown".to_owned()),
            }),
        };
        return (kind, false);
    };
    let program_path = if entry.problems.is_empty() {
        resolve_first(&decl.program, env)
    } else {
        None
    };
    // Probed once per installed program (decision 0101, D10).
    let probed = crate::chat::version::kind_chat_with(
        decl,
        program_path.as_deref(),
        probe_timeout,
        runner,
        false,
    );
    let timed_out = probed.as_ref().is_some_and(|(_, timed_out)| *timed_out);
    let chat = probed.map(|(chat, _)| chat);
    let supported = decl.credentials_supported();
    let kind = AgentKind {
        id: entry.id.clone(),
        name: decl.name.clone(),
        icon: decl.icon.clone(),
        description: entry.description.clone(),
        owner: entry.owner.clone(),
        installed: program_path.is_some(),
        detected: program_path.is_some(),
        program_path: program_path.map(|path| path.display().to_string()),
        package: entry.package.clone(),
        resumable: decl.resumable(),
        status_mechanism: mechanism_of(decl.status.mechanism),
        credentials: KindCredentials {
            supported,
            imported,
            // The declared value, else `accounts` for a kind with credential files (decision 0056, amendment of 2026-12-01).
            sign_in: decl.sign_in.or(supported.then_some(wire::SignIn::Accounts)),
        },
        problems: entry.problems.clone(),
        permission_modes: decl.permission_modes.iter().map(mode_view).collect(),
        default_permission_mode: decl.default_permission_mode.clone(),
        chat,
        model: decl.model.as_ref().map(model_view),
        effort: decl.effort.as_ref().map(effort_view),
        fast: Some(fast_view(decl)),
    };
    (kind, timed_out)
}

/// A declared `fast` as `agent.kinds` lists it (decision 0165): supported, or why the kind takes no fast mode.
fn fast_view(decl: &KindDecl) -> wire::KindFast {
    if decl.fast.is_some() {
        wire::KindFast {
            supported: true,
            reason: None,
        }
    } else {
        wire::KindFast {
            supported: false,
            reason: Some("the kind declares no fast mode".to_owned()),
        }
    }
}

/// A declared `model` as `agent.kinds` lists it: its choices, and never its flag.
fn model_view(model: &ModelDecl) -> wire::KindModel {
    wire::KindModel {
        listing: model.discover.as_ref().map(|discover| {
            if discover.format == ListingFormat::PiTable {
                wire::ModelListing::OnDemand
            } else {
                wire::ModelListing::Background
            }
        }),
        choices: model
            .choices
            .iter()
            .map(|choice| wire::KindModelChoice {
                default_effort: None,
                variants: Vec::new(),
                id: choice.id.clone(),
                label: choice.label.clone(),
                default: choice.default,
                efforts: choice.efforts.clone(),
                fast: choice.fast,
            })
            .collect(),
    }
}

/// A declared `effort` as `agent.kinds` lists it: its levels and default, and never its flag.
fn effort_view(effort: &EffortDecl) -> wire::KindEffort {
    wire::KindEffort {
        levels: effort
            .levels
            .iter()
            .map(|level| wire::KindEffortLevel {
                id: level.id.clone(),
                label: level.label.clone(),
            })
            .collect(),
        default: effort.default.clone(),
    }
}

/// A declared mode as `agent.kinds` lists it: its arguments and switch text stay in the declaration.
fn mode_view(mode: &PermissionModeDecl) -> wire::PermissionMode {
    wire::PermissionMode {
        id: mode.id.clone(),
        label: mode.label.clone(),
        description: mode.description.clone(),
        bypass: mode.bypass,
        live_switch: mode.live_switch.is_some(),
        may_fall_back: mode.may_fall_back,
        icon: mode.icon.clone(),
        // A bypass mode that names no tone still warns (decision 0163).
        tone: match mode.tone.as_deref() {
            Some(crate::kind::MODE_TONE_WARNING) => Some(wire::ModeTone::Warning),
            Some(crate::kind::MODE_TONE_NORMAL) => Some(wire::ModeTone::Normal),
            Some(_) => Some(wire::ModeTone::Unknown),
            None if mode.bypass => Some(wire::ModeTone::Warning),
            None => None,
        },
        selectable: mode.selectable,
    }
}

pub(crate) fn mechanism_of(mechanism: StatusMechanism) -> wire::StatusMechanism {
    match mechanism {
        StatusMechanism::ClaudeSettings => wire::StatusMechanism::ClaudeSettings,
        StatusMechanism::CodexNotify => wire::StatusMechanism::CodexNotify,
        StatusMechanism::EnvCommand => wire::StatusMechanism::EnvCommand,
        StatusMechanism::None => wire::StatusMechanism::None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::kind::{DoneOutcome, EventTarget, PasteMode, PromptMode};

    fn write_kind(profile: &Path, file: &str, text: &str) {
        let dir = paths::kinds_dir(profile);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(file), text).unwrap();
    }

    fn by_id<'a>(catalog: &'a Catalog, id: &str, owner: &str) -> &'a CatalogEntry {
        catalog
            .entries
            .iter()
            .find(|entry| entry.id == id && entry.owner == owner)
            .unwrap_or_else(|| panic!("no {owner} entry {id}"))
    }

    #[test]
    fn every_built_in_parses_without_problems() {
        let kinds = built_ins();
        let ids: Vec<&str> = kinds.iter().map(|kind| kind.id.as_str()).collect();
        assert_eq!(ids, ["claude", "codex", "antigravity", "gentle-shell"]);
        for kind in &kinds {
            assert!(
                kind.problems().is_empty(),
                "{}: {:?}",
                kind.id,
                kind.problems()
            );
        }
    }

    /// A kind's `run_env` may never list a name on the run floor (decision 0191, G-h): a `MASSORCA_` variable, a home, a
    /// credential, or a variable the kind itself names. A plain name is fine, and a kind without the field is valid.
    #[test]
    fn a_kind_cannot_allow_a_run_to_set_a_floor_variable() {
        let profile = tempfile::tempdir().unwrap();
        let kind = |id: &str, run_env: serde_json::Value| {
            json!({
                "id": id,
                "name": id,
                "program": ["fake-agent"],
                "credentials": { "home_env": "FAKE_HOME_DIR", "files": ["token.json"] },
                "run_env": run_env,
            })
            .to_string()
        };
        write_kind(profile.path(), "a.json", &kind("ok", json!(["MY_FLAG"])));
        write_kind(
            profile.path(),
            "b.json",
            &kind("massorca", json!(["MASSORCA_X"])),
        );
        write_kind(profile.path(), "c.json", &kind("home", json!(["HOME"])));
        write_kind(
            profile.path(),
            "d.json",
            &kind("own", json!(["fake_home_dir"])),
        );
        write_kind(
            profile.path(),
            "e.json",
            &kind("bad", json!(["BAD-NAME", "TWICE", "twice"])),
        );
        write_kind(
            profile.path(),
            "f.json",
            &json!({ "id": "absent", "name": "absent", "program": ["fake-agent"] }).to_string(),
        );
        let catalog = Catalog::load(&crate::BuiltInPackages, profile.path());

        assert!(by_id(&catalog, "ok", OWNER_USER).valid().is_some());
        let absent = by_id(&catalog, "absent", OWNER_USER);
        assert!(absent.valid().is_some(), "{:?}", absent.problems);
        assert!(absent.decl.as_ref().unwrap().run_env.is_empty());
        for (id, name) in [
            ("massorca", "MASSORCA_X"),
            ("home", "HOME"),
            ("own", "fake_home_dir"),
            ("bad", "BAD-NAME"),
            ("bad", "twice"),
        ] {
            let entry = by_id(&catalog, id, OWNER_USER);
            assert!(
                entry
                    .problems
                    .iter()
                    .any(|problem| problem.contains("run_env") && problem.contains(name)),
                "{id} {name}: {:?}",
                entry.problems
            );
        }
    }

    #[test]
    fn built_ins_match_decision_0050() {
        let kinds = built_ins();
        let claude = &kinds[0];
        assert_eq!(claude.program, ["claude"]);
        assert_eq!(claude.prompt.paste, PasteMode::Bracketed);
        let session_ref = claude.session_ref.as_ref().unwrap();
        assert_eq!(
            session_ref.assign.as_deref(),
            Some(&["--session-id".to_owned(), "{ref}".to_owned()][..])
        );
        assert_eq!(session_ref.learn.as_deref(), Some("session_id"));
        assert_eq!(
            claude.resume.as_deref(),
            Some(&["--resume".to_owned(), "{ref}".to_owned()][..])
        );
        assert_eq!(claude.status.mechanism, StatusMechanism::ClaudeSettings);
        assert_eq!(claude.status.events["Notification"], EventTarget::Waiting);
        assert_eq!(
            claude.status.events["Stop"],
            EventTarget::Done(DoneOutcome::Success)
        );
        assert_eq!(claude.status.events.len(), 5);
        let credentials = claude.credentials.as_ref().unwrap();
        assert_eq!(credentials.home_env, "CLAUDE_CONFIG_DIR");
        assert_eq!(credentials.files, [".credentials.json", ".claude.json"]);
        assert_eq!(
            credentials.strip_env,
            [
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN"
            ]
        );
        assert!(claude.resumable());
        // The fork forms pv96 builds (decision 0168): the new run gets its own id, learned from its reports.
        assert_eq!(
            claude.fork.as_deref(),
            Some(
                &[
                    "--resume".to_owned(),
                    "{ref}".to_owned(),
                    "--fork-session".to_owned()
                ][..]
            )
        );
        assert!(claude.forkable());

        let codex = &kinds[1];
        assert_eq!(
            codex.resume.as_deref(),
            Some(&["resume".to_owned(), "{ref}".to_owned()][..])
        );
        assert_eq!(
            codex.session_ref.as_ref().unwrap().learn.as_deref(),
            Some("thread-id")
        );
        assert_eq!(
            codex.fork.as_deref(),
            Some(&["fork".to_owned(), "{ref}".to_owned()][..])
        );
        assert!(codex.forkable());
        assert_eq!(codex.status.mechanism, StatusMechanism::CodexNotify);
        assert_eq!(
            codex.status.events["turn-complete"],
            EventTarget::Done(DoneOutcome::Success)
        );
        assert_eq!(codex.credentials.as_ref().unwrap().home_env, "CODEX_HOME");
        assert_eq!(
            codex.credentials.as_ref().unwrap().strip_env,
            ["OPENAI_API_KEY"]
        );
        assert!(codex.resumable());

        let antigravity = &kinds[2];
        assert_eq!(antigravity.program, ["agy"]);
        assert_eq!(antigravity.prompt.mode, PromptMode::Flag);
        assert_eq!(
            antigravity.prompt.flag.as_deref(),
            Some("--prompt-interactive")
        );
        assert_eq!(antigravity.status.mechanism, StatusMechanism::None);
        assert!(antigravity.credentials.is_none());
        // Its ref is learned from the history file its runs write (decision 0054, amended), so it can resume.
        assert!(
            antigravity.resumable(),
            "its ref comes from its history file"
        );
        assert!(
            antigravity
                .session_ref
                .as_ref()
                .is_some_and(|session_ref| session_ref.history.is_some())
        );

        let gentle = &kinds[3];
        assert_eq!(
            (gentle.name.as_str(), gentle.icon.as_str()),
            ("Gentle Shell", "rose")
        );
        assert_eq!(
            gentle.resume.as_deref(),
            Some(&["--".to_owned(), "--session".to_owned(), "{ref}".to_owned()][..])
        );
        assert_eq!(
            gentle.credentials.as_ref().unwrap().home_env,
            "PI_CODING_AGENT_DIR"
        );
        assert!(!gentle.credentials_supported());
        // Its ref is learned from `get_state` in RPC chat mode (`sessionId`), so it can resume.
        assert!(gentle.resumable());
    }

    #[test]
    fn a_profile_without_kind_files_lists_the_built_ins() {
        let profile = tempfile::tempdir().unwrap();
        let catalog = Catalog::load(&BuiltInPackages, profile.path());
        assert_eq!(catalog.entries.len(), 4);
        assert!(
            catalog
                .entries
                .iter()
                .all(|entry| entry.owner == OWNER_CORE)
        );
    }

    #[test]
    fn profile_files_load_with_owner_user_after_the_built_ins() {
        let profile = tempfile::tempdir().unwrap();
        let fake = json!({ "id": "fake", "name": "Fake agent", "program": ["fake-agent"] });
        write_kind(profile.path(), "fake.json", &fake.to_string());
        write_kind(profile.path(), "notes.txt", "ignored");
        let catalog = Catalog::load(&BuiltInPackages, profile.path());
        assert_eq!(catalog.entries.len(), 5);
        let entry = &catalog.entries[4];
        assert_eq!(
            (entry.id.as_str(), entry.owner.as_str()),
            ("fake", OWNER_USER)
        );
        assert!(entry.valid().is_some());
    }

    #[test]
    fn invalid_files_are_listed_with_problems_and_not_valid() {
        let profile = tempfile::tempdir().unwrap();
        write_kind(profile.path(), "broken.json", "{ not json");
        let bad =
            json!({ "id": "bad", "name": "Bad", "program": [], "prompt": { "mode": "flag" } });
        write_kind(profile.path(), "bad.json", &bad.to_string());
        let catalog = Catalog::load(&BuiltInPackages, profile.path());

        let broken = by_id(&catalog, "broken", OWNER_USER);
        assert!(broken.decl.is_none());
        assert_eq!(broken.problems.len(), 1);
        assert!(broken.valid().is_none());

        let bad = by_id(&catalog, "bad", OWNER_USER);
        assert_eq!(bad.problems.len(), 2, "{:?}", bad.problems);
        assert!(bad.valid().is_none());

        let views = catalog.views(profile.path(), &SearchEnv::default());
        let view = views.iter().find(|kind| kind.id == "broken").unwrap();
        assert!(!view.installed);
        assert!(!view.problems.is_empty());
    }

    #[test]
    fn a_file_reusing_a_built_in_id_never_replaces_it() {
        let profile = tempfile::tempdir().unwrap();
        let shadow = json!({ "id": "claude", "name": "Not Claude", "program": ["other"] });
        write_kind(profile.path(), "claude.json", &shadow.to_string());
        let catalog = Catalog::load(&BuiltInPackages, profile.path());
        let found = catalog.find("claude").unwrap();
        assert_eq!(found.owner, OWNER_CORE);
        assert_eq!(found.decl.as_ref().unwrap().name, "Claude");
        let user = by_id(&catalog, "claude", OWNER_USER);
        assert!(
            user.problems
                .iter()
                .any(|problem| problem.contains("built-in"))
        );
        assert!(user.valid().is_none());
    }

    #[test]
    fn a_second_file_with_the_same_id_has_a_problem() {
        let profile = tempfile::tempdir().unwrap();
        let fake = json!({ "id": "fake", "name": "Fake", "program": ["fake-agent"] });
        write_kind(profile.path(), "a.json", &fake.to_string());
        write_kind(profile.path(), "b.json", &fake.to_string());
        let catalog = Catalog::load(&BuiltInPackages, profile.path());
        let fakes: Vec<&CatalogEntry> = catalog.entries.iter().filter(|e| e.id == "fake").collect();
        assert_eq!(fakes.len(), 2);
        assert!(fakes[0].valid().is_some());
        assert!(
            fakes[1]
                .problems
                .iter()
                .any(|problem| problem.contains("already declared"))
        );
    }

    #[test]
    fn views_resolve_programs_and_report_credential_homes() {
        let profile = tempfile::tempdir().unwrap();
        let program = std::env::current_exe().unwrap();
        let fake = json!({
            "id": "fake",
            "name": "Fake",
            "program": [program.to_string_lossy()],
            "credentials": { "home_env": "FAKE_AGENT_HOME", "files": ["token.json"] }
        });
        write_kind(profile.path(), "fake.json", &fake.to_string());
        fs::create_dir_all(paths::home_dir(profile.path(), "fake")).unwrap();
        let views = Catalog::load(&BuiltInPackages, profile.path())
            .views(profile.path(), &SearchEnv::default());
        let view = views.iter().find(|kind| kind.id == "fake").unwrap();
        assert!(view.installed);
        assert!(view.detected, "detected is the same value as installed");
        assert_eq!(view.package.state, wire::PackageState::Enabled);
        assert_eq!(view.package.id, None);
        assert_eq!(
            view.program_path.as_deref(),
            Some(program.to_string_lossy().as_ref())
        );
        assert_eq!(
            view.credentials,
            KindCredentials {
                supported: true,
                imported: true,
                sign_in: Some(wire::SignIn::Accounts),
            }
        );
        let claude = views.iter().find(|kind| kind.id == "claude").unwrap();
        assert!(!claude.installed, "no PATH, so no bare name resolves");
        assert!(!claude.detected);
        assert_eq!(claude.package.state, wire::PackageState::Enabled);
        assert_eq!(
            claude.status_mechanism,
            wire::StatusMechanism::ClaudeSettings
        );
    }

    #[test]
    fn only_claude_declares_a_sign_in_among_the_built_ins() {
        let kinds = built_ins();
        let with_accounts: Vec<&str> = kinds
            .iter()
            .filter(|kind| kind.accounts_supported())
            .map(|kind| kind.id.as_str())
            .collect();
        assert_eq!(with_accounts, ["claude"]);
        let claude = kinds.iter().find(|kind| kind.id == "claude").unwrap();
        let accounts = claude.accounts.as_ref().unwrap();
        assert_eq!(accounts.login, ["auth", "login"]);
        let check = accounts.check.as_ref().unwrap();
        assert_eq!(check.args, ["auth", "status", "--json"]);
        assert_eq!(check.signed_in_exit, 0);
        assert_eq!(check.expired_pattern, None);
        // The identity is the `email` and `orgName` of `auth status --json` (decision 0098), so a second import of the same login
        // updates the account it already is.
        let status = "{
  \"loggedIn\": true,
  \"email\": \"someone@example.test\",
  \"orgName\": null
}";
        let found = crate::account_check::verdict(check, Some(0), status);
        assert_eq!(found.state, wire::AccountState::SignedIn);
        assert_eq!(found.identity.as_deref(), Some("someone@example.test"));
        let without_email = crate::account_check::verdict(check, Some(0), "{\"loggedIn\": true}");
        assert_eq!(without_email.identity, None);
        // One email in two organisations is two logins, so the organisation is part of the identity.
        let with_org = crate::account_check::verdict(
            check,
            Some(0),
            "{\"loggedIn\": true, \"email\": \"someone@example.test\", \"orgName\": \"Acme\"}",
        );
        assert_eq!(
            with_org.identity.as_deref(),
            Some("someone@example.test / Acme")
        );
        let logged_out = crate::account_check::verdict(check, Some(0), "{\"loggedIn\": false}");
        assert_eq!(logged_out.state, wire::AccountState::NeedsSignIn);
        assert_eq!(check.identity_pattern, None);
        assert_eq!(
            accounts.logout,
            Some(vec!["auth".to_owned(), "logout".to_owned()])
        );
    }
    /// One declared mode: `(id, label, args, live switch text, bypass)`.
    type ModeRow<'a> = (&'a str, &'a str, Vec<&'a str>, Option<&'a str>, bool);

    /// Every mode of `kind`, in declared order.
    fn modes_of(kind: &KindDecl) -> Vec<ModeRow<'_>> {
        kind.permission_modes
            .iter()
            .map(|mode| {
                (
                    mode.id.as_str(),
                    mode.label.as_str(),
                    mode.args.iter().map(String::as_str).collect(),
                    mode.live_switch.as_ref().map(|switch| switch.text.as_str()),
                    mode.bypass,
                )
            })
            .collect()
    }

    #[test]
    fn views_say_how_each_kind_signs_in_and_derive_an_undeclared_value() {
        let profile = tempfile::tempdir().unwrap();
        let bare = json!({ "id": "bare", "name": "Bare", "program": ["bare-agent-not-here"] });
        let filed = json!({
            "id": "filed",
            "name": "Filed",
            "program": ["filed-agent-not-here"],
            "credentials": { "home_env": "FILED_AGENT_HOME", "files": ["token.json"] }
        });
        write_kind(profile.path(), "bare.json", &bare.to_string());
        write_kind(profile.path(), "filed.json", &filed.to_string());
        let views = Catalog::load(&BuiltInPackages, profile.path())
            .views(profile.path(), &SearchEnv::default());
        let sign_in = |id: &str| {
            views
                .iter()
                .find(|kind| kind.id == id)
                .unwrap_or_else(|| panic!("{id} is listed"))
                .credentials
                .sign_in
        };
        // No value declared and no credential files: nothing to say.
        assert_eq!(sign_in("bare"), None);
        // No value declared, but credential files: the account flow.
        assert_eq!(sign_in("filed"), Some(wire::SignIn::Accounts));
        // The declared values of the bundled kinds reach the wire.
        assert_eq!(sign_in("claude"), Some(wire::SignIn::Accounts));
        assert_eq!(sign_in("gentle-shell"), Some(wire::SignIn::Own));
        assert_eq!(sign_in("antigravity"), Some(wire::SignIn::Host));
    }

    #[test]
    fn bundled_kinds_declare_how_they_sign_in() {
        use massorca_protocol::methods::agents::SignIn;

        let sign_in = |id: &str| {
            built_ins()
                .into_iter()
                .find(|kind| kind.id == id)
                .unwrap_or_else(|| panic!("{id} is bundled"))
                .sign_in
        };
        assert_eq!(sign_in("claude"), Some(SignIn::Accounts));
        assert_eq!(sign_in("codex"), Some(SignIn::Accounts));
        assert_eq!(sign_in("gentle-shell"), Some(SignIn::Own));
        assert_eq!(sign_in("antigravity"), Some(SignIn::Host));
    }

    #[test]
    fn built_in_permission_modes_match_decision_0083() {
        let kinds = built_ins();
        let claude = &kinds[0];
        // The vendor's own default (decision 0083): `auto` from 2.1.283, `default` before.
        assert_eq!(claude.default_permission_mode.as_deref(), Some("auto"));
        // Manual passes the value its CLI's help lists (decision 0164): `manual` where only that is listed.
        assert_eq!(
            claude
                .permission_mode("default")
                .expect("Manual is declared")
                .launch_values,
            ["default", "manual"]
        );
        assert_eq!(
            modes_of(claude),
            [
                (
                    "auto",
                    "Auto",
                    vec!["--permission-mode", "auto"],
                    None,
                    false
                ),
                (
                    "default",
                    "Manual",
                    vec!["--permission-mode", "{value}"],
                    None,
                    false
                ),
                (
                    "acceptEdits",
                    "Accept edits",
                    vec!["--permission-mode", "acceptEdits"],
                    None,
                    false
                ),
                (
                    "plan",
                    "Plan",
                    vec!["--permission-mode", "plan"],
                    None,
                    false
                ),
                (
                    "bypassPermissions",
                    "Bypass permissions",
                    vec!["--permission-mode", "bypassPermissions"],
                    None,
                    true
                ),
                (
                    "dontAsk",
                    "Don't ask",
                    vec!["--permission-mode", "dontAsk"],
                    None,
                    false
                ),
            ]
        );
        // `dontAsk` stays declared, so a session reporting it shows its name, but it is not offered (decision 0163).
        let offered: Vec<&str> = claude
            .permission_modes
            .iter()
            .filter(|mode| mode.selectable)
            .map(|mode| mode.id.as_str())
            .collect();
        assert_eq!(
            offered,
            [
                "auto",
                "default",
                "acceptEdits",
                "plan",
                "bypassPermissions"
            ]
        );

        let codex = &kinds[1];
        assert_eq!(codex.default_permission_mode.as_deref(), Some("auto"));
        assert_eq!(
            modes_of(codex),
            [
                (
                    "auto",
                    "Auto",
                    vec![
                        "--sandbox",
                        "workspace-write",
                        "--ask-for-approval",
                        "on-request"
                    ],
                    None,
                    false
                ),
                (
                    "read-only",
                    "Safe read-only browsing",
                    vec!["--sandbox", "read-only", "--ask-for-approval", "on-request"],
                    None,
                    false
                ),
                (
                    "read-only-never",
                    "Read-only non-interactive (CI)",
                    vec!["--sandbox", "read-only", "--ask-for-approval", "never"],
                    None,
                    false
                ),
                (
                    "auto-review",
                    "Auto-review mode",
                    vec!["--approve-for-me"],
                    None,
                    false
                ),
                (
                    "full-access",
                    "Dangerous full access",
                    vec!["--dangerously-bypass-approvals-and-sandbox"],
                    None,
                    true
                ),
            ]
        );

        let antigravity = &kinds[2];
        assert_eq!(antigravity.default_permission_mode.as_deref(), Some("auto"));
        assert_eq!(
            modes_of(antigravity),
            [
                ("auto", "auto", vec!["--mode=auto"], None, false),
                (
                    "accept-edits",
                    "accept-edits",
                    vec!["--mode=accept-edits"],
                    None,
                    false
                ),
                ("plan", "plan", vec!["--mode=plan"], None, false),
                (
                    "always-proceed",
                    "always-proceed",
                    vec!["--dangerously-skip-permissions"],
                    None,
                    true
                ),
            ]
        );

        let gentle = &kinds[3];
        assert_eq!(gentle.default_permission_mode.as_deref(), Some("normal"));
        assert_eq!(
            modes_of(gentle),
            [
                (
                    "normal",
                    "Normal",
                    vec![],
                    Some("/gentle:mode normal"),
                    false
                ),
                ("auto", "Auto", vec![], Some("/gentle:mode auto"), false),
                ("yolo", "YOLO", vec![], Some("/gentle:mode yolo"), false),
                (
                    "super-yolo",
                    "Super Yolo",
                    vec![],
                    Some("/gentle:mode super-yolo"),
                    true
                ),
            ]
        );
    }

    #[test]
    fn views_list_the_modes_without_their_arguments() {
        let profile = tempfile::tempdir().unwrap();
        let views = Catalog::load(&BuiltInPackages, profile.path())
            .views(profile.path(), &SearchEnv::default());
        let gentle = views.iter().find(|kind| kind.id == "gentle-shell").unwrap();
        assert_eq!(gentle.default_permission_mode.as_deref(), Some("normal"));
        let super_yolo = gentle
            .permission_modes
            .iter()
            .find(|mode| mode.id == "super-yolo")
            .unwrap();
        assert_eq!(
            super_yolo,
            &wire::PermissionMode {
                id: "super-yolo".to_owned(),
                label: "Super Yolo".to_owned(),
                description: super_yolo.description.clone(),
                bypass: true,
                live_switch: true,
                may_fall_back: false,
                icon: Some("shield-alert".to_owned()),
                tone: Some(wire::ModeTone::Warning),
                selectable: true,
            }
        );
        let claude = views.iter().find(|kind| kind.id == "claude").unwrap();
        assert_eq!(claude.permission_modes.len(), 6);
        assert!(claude.permission_modes.iter().all(|mode| !mode.live_switch));
    }

    #[test]
    fn a_bypass_mode_without_a_tone_is_listed_as_warning() {
        let decl: PermissionModeDecl = serde_json::from_value(serde_json::json!({
            "id": "open", "label": "Open", "args": ["-o"], "bypass": true
        }))
        .unwrap();
        assert_eq!(mode_view(&decl).tone, Some(wire::ModeTone::Warning));
        let plain: PermissionModeDecl =
            serde_json::from_value(serde_json::json!({ "id": "a", "label": "A", "args": ["-a"] }))
                .unwrap();
        assert_eq!(mode_view(&plain).tone, None);
    }

    #[test]
    fn every_built_in_mode_has_a_description_an_icon_and_a_tone() {
        for kind in built_ins() {
            assert!(
                kind.problems().is_empty(),
                "{}: {:?}",
                kind.id,
                kind.problems()
            );
            for mode in &kind.permission_modes {
                let name = format!("{} {}", kind.id, mode.id);
                assert!(
                    mode.description
                        .as_deref()
                        .is_some_and(|text| !text.trim().is_empty()),
                    "{name} has no description"
                );
                assert!(mode.icon.is_some(), "{name} has no icon");
                let tone = mode.tone.as_deref();
                assert!(
                    matches!(tone, Some("normal" | "warning")),
                    "{name}: {tone:?}"
                );
                assert_eq!(
                    mode.bypass,
                    tone == Some("warning"),
                    "{name}: only a bypass mode warns"
                );
            }
        }
        let profile = tempfile::tempdir().unwrap();
        let views = Catalog::load(&BuiltInPackages, profile.path())
            .views(profile.path(), &SearchEnv::default());
        let claude = views.iter().find(|kind| kind.id == "claude").unwrap();
        let bypass = claude
            .permission_modes
            .iter()
            .find(|mode| mode.id == "bypassPermissions")
            .unwrap();
        assert_eq!(bypass.icon.as_deref(), Some("shield-alert"));
        assert_eq!(bypass.tone, Some(wire::ModeTone::Warning));
        assert!(bypass.selectable);
        let dont_ask = claude
            .permission_modes
            .iter()
            .find(|mode| mode.id == "dontAsk")
            .unwrap();
        assert!(!dont_ask.selectable);
    }

    #[test]
    fn only_the_auto_modes_that_the_vendors_say_fall_back_are_marked() {
        let marked: Vec<(String, String)> = built_ins()
            .iter()
            .flat_map(|kind| {
                kind.permission_modes
                    .iter()
                    .filter(|mode| mode.may_fall_back)
                    .map(|mode| (kind.id.clone(), mode.id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            marked,
            [
                ("claude".to_owned(), "auto".to_owned()),
                ("antigravity".to_owned(), "auto".to_owned())
            ]
        );
        let profile = tempfile::tempdir().unwrap();
        let views = Catalog::load(&BuiltInPackages, profile.path())
            .views(profile.path(), &SearchEnv::default());
        let antigravity = views.iter().find(|kind| kind.id == "antigravity").unwrap();
        assert!(
            antigravity.permission_modes[0].may_fall_back,
            "listed on the wire"
        );
    }
}
