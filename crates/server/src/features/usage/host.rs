//! Host-level usage (decision 0158): a kind with no MassOrca account reads its usage on this host, as one row under the
//! reserved account id `host`. A reader is one entry of [`READERS`]: its row is listed when its kind is detected here,
//! and it is read on the refresher's blocking path, then cached, cadenced and backed off like an account's reading.
//!
//! In a build with test hooks no reader searches PATH for its program: [`program_of`] gives it only a program a test
//! registered, and none when no test did.

use std::path::{Path, PathBuf};

use massorca_core_agents::account_credential::Fingerprint;
use massorca_core_agents::antigravity_usage::{self, AgyProgram, UsageOutcome, host_programs};
use massorca_core_agents::resolve::{SearchEnv, VendorSearch, resolve_first};
use massorca_core_agents::usual_key::KeySource;
use massorca_core_agents::vendor_endpoint;
use massorca_core_agents::{Agents, KindDecl, built_ins};
use massorca_core_store::AgentAccountRow;
use massorca_protocol::methods::usage::{HOST_ACCOUNT, UsageSource, UsageState};

use super::recovery::AuthMarks;
use super::{Outcome, Reading, nan_api};

/// The file that records the agy versions which billed a turn for `/usage`, in the host's profile folder.
const ANTIGRAVITY_LATCH: &str = "antigravity-billed.json";

/// What a host reader found, before the refresher stores it.
pub(super) enum HostRead {
    /// The reader has no declaration or no program on this host, so nothing is read: the row is kept with no data.
    NotConfigured,
    /// The reader's windows.
    Reading(Reading),
    /// The agent's version cannot report usage: the row waits for an update.
    UpdateRequired,
    /// The read failed, for a reason whose text is fixed.
    Failed(&'static str),
    /// The agent is signed out on this host.
    SignedOut,
    /// The agent's program is no longer a file on this host: its row keeps a backoff until detection drops it.
    Absent,
    /// The vendor refused the key the agent uses on this host (HTTP 401 or 403), or it is the key it already refused,
    /// which is not sent again. The fingerprint says which key, without it.
    Refused(Fingerprint),
}

/// What a reader reads with: the kind's declaration, the program it runs on this host, the host's profile folder,
/// where a reader keeps what it needs between runs, the agent service, which knows the kinds and lends a usual key
/// (decision 0176, amendment for Gentle Shell), where that key is looked for, and a key the vendor already refused.
pub(super) struct Ctx {
    pub(super) decl: KindDecl,
    pub(super) program: Option<PathBuf>,
    pub(super) profile_dir: PathBuf,
    pub(super) agents: Agents,
    pub(super) keys: KeySource,
    pub(super) refused: Option<Fingerprint>,
}

impl Ctx {
    fn new(
        decl: KindDecl,
        search: &SearchEnv,
        profile_dir: &Path,
        agents: &Agents,
        refused: Option<Fingerprint>,
    ) -> Self {
        let program = program_of(&decl, search);
        Self {
            decl,
            program,
            profile_dir: profile_dir.to_path_buf(),
            agents: agents.clone(),
            keys: KeySource::process(),
            refused,
        }
    }
}

/// The program a reader of `decl` runs on this host. In a build with test hooks it is only a program a test registered,
/// so PATH is never searched; any other build resolves the kind's declared program on `search` (decision 0158).
fn program_of(decl: &KindDecl, search: &SearchEnv) -> Option<PathBuf> {
    if host_programs::test_hooks_built() {
        host_programs::registered_program(&decl.id)
    } else {
        resolve_first(&decl.program, search)
    }
}

/// One host-level usage reader: the kind it reads, whether its row exists on this host, and how it reads.
pub(super) struct HostReader {
    pub(super) kind: &'static str,
    pub(super) detect: fn(&Ctx) -> bool,
    pub(super) read: fn(&Ctx) -> HostRead,
}

/// The host readers. Antigravity's row exists when its `agy` is found on this host; Gentle Shell's when its kind is
/// enabled here and the gateway is reachable from this build.
pub(super) const READERS: &[HostReader] = &[ANTIGRAVITY, GENTLE_SHELL];

const ANTIGRAVITY: HostReader = HostReader {
    kind: "antigravity",
    detect: antigravity_detect,
    read: antigravity_read,
};

const GENTLE_SHELL: HostReader = HostReader {
    kind: nan_api::KIND,
    detect: gentle_shell_detect,
    read: nan_api::read,
};

/// Gentle Shell is on this host when its kind is declared, valid and enabled here. Its gateway must also be reachable
/// from this build: always in production, and in a build with test hooks only with a fake origin, so no test lists its
/// row or reaches the real gateway.
fn gentle_shell_detect(ctx: &Ctx) -> bool {
    vendor_endpoint::reachable_origin(nan_api::KIND).is_some()
        && ctx.agents.kind_enabled(nan_api::KIND)
}

/// `agy` is on this host when its program is found here.
fn antigravity_detect(ctx: &Ctx) -> bool {
    ctx.program.is_some()
}

/// Antigravity's own usage command, run with `agy`'s own sign-in: no credential is lent (decision 0158).
fn antigravity_read(ctx: &Ctx) -> HostRead {
    let Some(path) = ctx.program.as_deref() else {
        return HostRead::NotConfigured;
    };
    let Ok(program) = AgyProgram::new(path) else {
        return HostRead::Absent;
    };
    let latch = ctx.profile_dir.join("usage").join(ANTIGRAVITY_LATCH);
    read_outcome(antigravity_usage::read_usage(&program, &latch))
}

/// What `agy`'s read found, as a host reading.
fn read_outcome(outcome: UsageOutcome) -> HostRead {
    match outcome {
        UsageOutcome::Reading {
            windows,
            observed_at_ms,
        } => HostRead::Reading(Reading {
            source: UsageSource::Cli,
            windows,
            observed_at_ms: Some(observed_at_ms),
            ..Reading::default()
        }),
        UsageOutcome::UpdateRequired { .. } | UsageOutcome::Billed { .. } => {
            HostRead::UpdateRequired
        }
        UsageOutcome::SignedOut => HostRead::SignedOut,
        UsageOutcome::NotInstalled => HostRead::Absent,
        UsageOutcome::Failed(reason) => HostRead::Failed(reason.message()),
    }
}

/// The text an absent agent is stored with.
const ABSENT: &str = "the agent is not installed on this host";

/// What a host read is stored as. An absent agent is a failure with its backoff, so a program that is still listed is
/// not started again on every tick (decision 0158).
pub(super) fn outcome(read: HostRead) -> Outcome {
    match read {
        HostRead::NotConfigured => Outcome::Read(None),
        HostRead::Reading(reading) => Outcome::Read(Some(reading)),
        HostRead::UpdateRequired => Outcome::Parked(UsageState::UpdateRequired),
        HostRead::Failed(reason) => Outcome::Failed(reason.to_owned()),
        HostRead::SignedOut => Outcome::Parked(UsageState::SignedOut),
        HostRead::Absent => Outcome::Failed(ABSENT.to_owned()),
        HostRead::Refused(_) => Outcome::KeyRefused,
    }
}

/// The sign-in marks a host read leaves: a refused key's fingerprint, so it is not sent again until it changes;
/// none after a read that worked or found nothing to read; `previous` otherwise.
pub(super) fn marks(read: &HostRead, previous: AuthMarks) -> AuthMarks {
    match read {
        HostRead::Refused(fingerprint) => AuthMarks {
            refused: Some(*fingerprint),
            ..AuthMarks::default()
        },
        HostRead::NotConfigured | HostRead::Reading(_) => AuthMarks::default(),
        _ => previous,
    }
}

/// Whether `row` is a host-level row, which the refresher reads through its reader.
pub(super) fn is_host_row(row: &AgentAccountRow) -> bool {
    row.id == HOST_ACCOUNT
}

/// Whether the cache key `key` is a host-level row's.
pub(super) fn is_host_row_key(key: &(String, String)) -> bool {
    key.1 == HOST_ACCOUNT
}

/// The reader of a host-level row: the one of its kind.
pub(super) fn reader_of(row: &AgentAccountRow) -> Option<&'static HostReader> {
    if !is_host_row(row) {
        return None;
    }
    READERS.iter().find(|reader| reader.kind == row.kind)
}

/// The host rows on this host, one per reader whose kind is detected here.
pub(super) fn rows(agents: &Agents, profile_dir: &Path) -> Vec<AgentAccountRow> {
    rows_with(agents, &VendorSearch::host().env(), profile_dir)
}

/// [`rows`] with the search path given.
fn rows_with(agents: &Agents, search: &SearchEnv, profile_dir: &Path) -> Vec<AgentAccountRow> {
    rows_of(READERS, &built_ins(), search, profile_dir, agents)
}

/// [`rows`] over `readers`, with the declarations and the search path given.
fn rows_of(
    readers: &[HostReader],
    decls: &[KindDecl],
    search: &SearchEnv,
    profile_dir: &Path,
    agents: &Agents,
) -> Vec<AgentAccountRow> {
    readers
        .iter()
        .filter_map(|reader| {
            let decl = decls.iter().find(|decl| decl.id == reader.kind)?;
            let ctx = Ctx::new(decl.clone(), search, profile_dir, agents, None);
            (reader.detect)(&ctx).then(|| row(&ctx))
        })
        .collect()
}

/// The row a reader lists as: the reserved id, the kind's name and a signed-in state. No account state reads it as
/// signed out, so it is never skipped for one.
fn row(ctx: &Ctx) -> AgentAccountRow {
    AgentAccountRow {
        id: HOST_ACCOUNT.to_owned(),
        kind: ctx.decl.id.clone(),
        label: ctx.decl.name.clone(),
        created_at: 0,
        identity: None,
        state: "signed_in".to_owned(),
        origin: "host".to_owned(),
    }
}

/// Reads `reader` on this host with its kind's declaration, resolved here; `refused` is a key the vendor already
/// refused, which is not sent again.
pub(super) fn read(
    reader: &HostReader,
    agents: &Agents,
    profile_dir: &Path,
    refused: Option<Fingerprint>,
) -> HostRead {
    read_with(
        reader,
        agents,
        &VendorSearch::host().env(),
        profile_dir,
        refused,
    )
}

/// [`read`] with the search path given.
fn read_with(
    reader: &HostReader,
    agents: &Agents,
    search: &SearchEnv,
    profile_dir: &Path,
    refused: Option<Fingerprint>,
) -> HostRead {
    match built_ins().into_iter().find(|decl| decl.id == reader.kind) {
        Some(decl) => (reader.read)(&Ctx::new(decl, search, profile_dir, agents, refused)),
        None => HostRead::NotConfigured,
    }
}

/// An agent service over an in-memory store and `profile`, that starts nothing, for the readers' tests.
#[cfg(test)]
pub(super) fn test_agents(profile: &Path) -> Agents {
    test_agents_with_store(
        profile,
        massorca_core_store::Store::open_in_memory().expect("an in-memory store"),
    )
}

/// The same agent service over `store`, so a test can register accounts in it.
#[cfg(test)]
pub(super) fn test_agents_with_store(profile: &Path, store: massorca_core_store::Store) -> Agents {
    use std::sync::Arc;

    use massorca_core_agents::{AgentsConfig, BuiltInPackages};
    use massorca_core_git::Git;
    use massorca_core_terminal::shell::EnvSnapshot;
    use massorca_core_terminal::{ManagerConfig, TerminalBackend, TerminalManager};
    use massorca_core_workspace::Workspaces;

    Agents::new(AgentsConfig {
        store: store.clone(),
        terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
            EnvSnapshot::current(),
            "test",
        ))),
        workspaces: Arc::new(Workspaces::new(
            store,
            Git::with_binary("git"),
            profile.join("workspaces"),
        )),
        profile_dir: profile.to_path_buf(),
        massorca_bin: PathBuf::from("massorca"),
        conversations_default: profile.join("Conversations"),
        env_provider: None,
        kind_packages: Arc::new(BuiltInPackages),
        vendor_env: None,
        vendor_search: VendorSearch::fixed(SearchEnv::default()),
        kind_settings: None,
    })
}

/// The host row of `kind`, for the readers' tests.
#[cfg(test)]
pub(super) fn test_row(kind: &str) -> AgentAccountRow {
    AgentAccountRow {
        id: HOST_ACCOUNT.to_owned(),
        kind: kind.to_owned(),
        label: kind.to_owned(),
        created_at: 0,
        identity: None,
        state: "signed_in".to_owned(),
        origin: "host".to_owned(),
    }
}

/// The tests that point `gentle-shell` at a fake gateway, or list the host rows, take this lock: the fake origin is one
/// global, and it makes Gentle Shell's row appear.
#[cfg(test)]
pub(super) fn gateway_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use massorca_core_agents::antigravity_usage::FailureReason;
    use massorca_protocol::methods::usage::{UsageWindow, WindowKind};

    use super::*;

    /// The usage reply of agy 1.2.11 for one weekly pool at 60% used.
    const FAKE_USAGE: &str = r#"{"conversation_id":"","status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.4,"reset_time":"2026-10-07T08:08:35Z"}]}]}}}"#;

    fn detected(_ctx: &Ctx) -> bool {
        true
    }

    fn undetected(_ctx: &Ctx) -> bool {
        false
    }

    fn not_read(_ctx: &Ctx) -> HostRead {
        HostRead::NotConfigured
    }

    fn reader(detect: fn(&Ctx) -> bool) -> HostReader {
        HostReader {
            kind: "antigravity",
            detect,
            read: not_read,
        }
    }

    /// The registry is process-wide, so the tests that register a program take this lock.
    fn registry_lock() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes an `agy` program into `folder`: it writes `marker` when it runs, then answers `--version` and `/usage` as
    /// agy 1.2.11 does. A `.cmd` script on Windows, an executable shell script elsewhere.
    fn write_agy(folder: &Path, marker: &Path) -> PathBuf {
        let marker = marker.display().to_string();
        if cfg!(windows) {
            let path = folder.join("agy.cmd");
            let body = format!(
                "@echo off\r\ntype nul > \"{marker}\"\r\nif \"%~1\"==\"--version\" (\r\necho agy version 1.2.11\r\n) else (\r\necho {usage}\r\n)\r\n",
                usage = FAKE_USAGE
            );
            fs::write(&path, body).expect("the fake agy");
            path
        } else {
            let path = folder.join("agy");
            let body = format!(
                "#!/bin/sh\ntouch '{marker}'\ncase \"$1\" in\n--version) echo 'agy version 1.2.11' ;;\n*) echo '{usage}' ;;\nesac\n",
                usage = FAKE_USAGE
            );
            massorca_process::test_executable::write_executable(&path, &body);
            path
        }
    }

    /// A folder holding a decoy `agy` that no test build may run, and the search path that puts it first. The decoy must
    /// be findable, or the test proves nothing. The service cannot put a decoy on its own PATH without `unsafe`, which this
    /// workspace denies, so the decoy is checked here, at the host layer.
    fn decoy_on_path(root: &Path) -> (SearchEnv, PathBuf) {
        let folder = root.join("decoy");
        fs::create_dir_all(&folder).expect("the decoy folder");
        let marker = root.join("decoy-ran");
        write_agy(&folder, &marker);
        let search = SearchEnv {
            path: Some(folder.as_os_str().to_owned()),
            pathext: Some(".COM;.EXE;.BAT;.CMD".to_owned()),
        };
        let decl = built_ins()
            .into_iter()
            .find(|decl| decl.id == "antigravity")
            .expect("the antigravity declaration");
        assert!(
            resolve_first(&decl.program, &search).is_some(),
            "the decoy agy is findable on the search path"
        );
        (search, marker)
    }

    #[test]
    fn a_reader_is_listed_under_the_reserved_id_only_when_its_kind_is_detected() {
        let decls = built_ins();
        let search = SearchEnv::default();
        let dir = tempfile::tempdir().expect("a temporary folder");
        let agents = test_agents(dir.path());
        let profile = Path::new("profile");
        let listed = rows_of(&[reader(detected)], &decls, &search, profile, &agents);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, HOST_ACCOUNT);
        assert_eq!(listed[0].kind, "antigravity");
        assert_eq!(listed[0].label, "Antigravity");
        assert!(rows_of(&[reader(undetected)], &decls, &search, profile, &agents).is_empty());
    }

    #[test]
    fn a_reader_whose_kind_has_no_declaration_lists_no_row() {
        let search = SearchEnv::default();
        let dir = tempfile::tempdir().expect("a temporary folder");
        let agents = test_agents(dir.path());
        let listed = rows_of(
            &[reader(detected)],
            &[],
            &search,
            Path::new("profile"),
            &agents,
        );
        assert!(listed.is_empty());
    }

    #[test]
    fn with_nothing_registered_a_test_build_never_searches_the_path() {
        let _lock = registry_lock();
        let _gateway = gateway_lock();
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (search, decoy_marker) = decoy_on_path(dir.path());
        let profile = dir.path().join("profile");
        let agents = test_agents(&profile);
        assert!(rows_with(&agents, &search, &profile).is_empty());
        for reader in READERS {
            assert!(
                matches!(
                    read_with(reader, &agents, &search, &profile, None),
                    HostRead::NotConfigured
                ),
                "{}",
                reader.kind
            );
        }
        assert!(!decoy_marker.exists(), "the decoy agy on PATH never ran");
    }

    #[test]
    fn a_registered_program_is_the_one_a_test_build_lists_and_reads() {
        let _lock = registry_lock();
        let _gateway = gateway_lock();
        let dir = tempfile::tempdir().expect("a temporary folder");
        let (search, decoy_marker) = decoy_on_path(dir.path());
        let fake_folder = dir.path().join("fake");
        fs::create_dir_all(&fake_folder).expect("the fake folder");
        let fake_marker = dir.path().join("fake-ran");
        let fake = write_agy(&fake_folder, &fake_marker);
        let profile = dir.path().join("profile");
        let agents = test_agents(&profile);
        let _registration = host_programs::register_program("antigravity", &fake);
        assert_eq!(rows_with(&agents, &search, &profile).len(), 1);
        assert!(matches!(
            read_with(&READERS[0], &agents, &search, &profile, None),
            HostRead::Reading(_)
        ));
        assert!(fake_marker.exists(), "the registered program ran");
        assert!(!decoy_marker.exists(), "the decoy agy on PATH never ran");
    }

    #[test]
    fn a_host_row_is_read_by_the_reader_of_its_kind_and_no_other_row_is() {
        let host_row = AgentAccountRow {
            id: HOST_ACCOUNT.to_owned(),
            kind: "antigravity".to_owned(),
            label: "Antigravity".to_owned(),
            created_at: 0,
            identity: None,
            state: "signed_in".to_owned(),
            origin: "host".to_owned(),
        };
        let account_row = AgentAccountRow {
            id: "0195c0de-0000-7000-8000-0000000000e1".to_owned(),
            ..host_row.clone()
        };
        assert_eq!(
            reader_of(&host_row).map(|reader| reader.kind),
            Some("antigravity")
        );
        assert!(reader_of(&account_row).is_none());
    }

    #[test]
    fn agy_outcomes_map_to_host_reads() {
        let too_old = UsageOutcome::UpdateRequired {
            version: Some("1.1.10".to_owned()),
        };
        assert!(matches!(read_outcome(too_old), HostRead::UpdateRequired));
        let billed = UsageOutcome::Billed {
            version: "1.2.11".to_owned(),
        };
        assert!(matches!(read_outcome(billed), HostRead::UpdateRequired));
        assert!(matches!(
            read_outcome(UsageOutcome::SignedOut),
            HostRead::SignedOut
        ));
        assert!(matches!(
            read_outcome(UsageOutcome::NotInstalled),
            HostRead::Absent
        ));
        let limited = FailureReason::RateLimited;
        assert!(matches!(
            read_outcome(UsageOutcome::Failed(limited)),
            HostRead::Failed(text) if text == limited.message()
        ));
    }

    #[test]
    fn a_reading_is_stored_with_the_cli_as_its_source() {
        let windows = vec![UsageWindow {
            used_percent: Some(40.0),
            ..UsageWindow::new(WindowKind::Weekly)
        }];
        let read = read_outcome(UsageOutcome::Reading {
            windows: windows.clone(),
            observed_at_ms: 7,
        });
        match read {
            HostRead::Reading(reading) => {
                assert_eq!(reading.source, UsageSource::Cli);
                assert_eq!(reading.windows, windows);
                assert_eq!(reading.observed_at_ms, Some(7));
            }
            _ => panic!("a reading"),
        }
    }

    #[test]
    fn each_host_read_is_stored_in_the_state_it_names() {
        assert!(matches!(
            outcome(HostRead::NotConfigured),
            Outcome::Read(None)
        ));
        assert!(matches!(
            outcome(HostRead::UpdateRequired),
            Outcome::Parked(UsageState::UpdateRequired)
        ));
        assert!(matches!(
            outcome(HostRead::SignedOut),
            Outcome::Parked(UsageState::SignedOut)
        ));
        assert!(matches!(
            outcome(HostRead::Failed("the read failed")),
            Outcome::Failed(text) if text == "the read failed"
        ));
        // An absent agent keeps a backoff as a failure, never a forgotten row (decision 0158).
        assert!(matches!(
            outcome(HostRead::Absent),
            Outcome::Failed(text) if text == ABSENT
        ));
        let refused = Fingerprint::of(b"fake-refused-key");
        assert!(matches!(
            outcome(HostRead::Refused(refused)),
            Outcome::KeyRefused
        ));
    }

    #[test]
    fn a_refused_key_is_remembered_until_a_read_works_or_finds_no_key() {
        let refused = Fingerprint::of(b"fake-refused-key");
        let kept = AuthMarks {
            refused: Some(refused),
            ..AuthMarks::default()
        };
        assert_eq!(
            marks(&HostRead::Refused(refused), AuthMarks::default()),
            kept
        );
        assert_eq!(marks(&HostRead::Failed("the read failed"), kept), kept);
        assert_eq!(marks(&HostRead::NotConfigured, kept), AuthMarks::default());
        let reading = HostRead::Reading(Reading::default());
        assert_eq!(marks(&reading, kept), AuthMarks::default());
    }

    #[test]
    fn gentle_shell_is_listed_only_with_a_fake_gateway_in_a_test_build() {
        use massorca_core_agents::vendor_endpoint::test_hooks;
        let _gateway = gateway_lock();
        let dir = tempfile::tempdir().expect("a temporary folder");
        let agents = test_agents(dir.path());
        let search = SearchEnv::default();
        assert!(rows_with(&agents, &search, dir.path()).is_empty());
        let _origin_lock = crate::features::usage::fake_endpoint::origin_lock();
        let _fake = test_hooks::override_origin("gentle-shell", "http://127.0.0.1:9");
        let listed = rows_with(&agents, &search, dir.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, "gentle-shell");
        assert_eq!(listed[0].id, HOST_ACCOUNT);
        assert_eq!(listed[0].label, "Gentle Shell");
    }
}
