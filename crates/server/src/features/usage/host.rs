//! Host-level usage (decision 0158): a kind with no MassOrca account reads its usage on this host, as one row under the
//! reserved account id `host`. A reader is one entry of [`READERS`]: its row is listed when its kind is detected here,
//! and it is read on the refresher's blocking path, then cached, cadenced and backed off like an account's reading.

use std::path::{Path, PathBuf};

use massorca_core_agents::antigravity_usage::{self, AgyProgram, UsageOutcome};
use massorca_core_agents::resolve::{SearchEnv, VendorSearch, resolve_first};
use massorca_core_agents::{KindDecl, built_ins};
use massorca_core_store::AgentAccountRow;
use massorca_protocol::methods::usage::{HOST_ACCOUNT, UsageSource, UsageState};

use super::{Outcome, Reading};

/// The file that records the agy versions which billed a turn for `/usage`, in the host's profile folder.
const ANTIGRAVITY_LATCH: &str = "antigravity-billed.json";

/// What a host reader found, before the refresher stores it.
pub(super) enum HostRead {
    /// The reader has no declaration on this host, so nothing is read: the row is kept with no data.
    NotConfigured,
    /// The reader's windows.
    Reading(Reading),
    /// The agent's version cannot report usage: the row waits for an update.
    UpdateRequired,
    /// The read failed, for a reason whose text is fixed.
    Failed(&'static str),
    /// The agent is signed out on this host.
    SignedOut,
    /// The agent is not on this host any more: its row is dropped.
    Absent,
}

/// What a reader reads with: the kind's declaration, the program it resolves to on this host, and the host's profile
/// folder, where a reader keeps what it needs between runs.
pub(super) struct Ctx {
    pub(super) decl: KindDecl,
    pub(super) program: Option<PathBuf>,
    pub(super) profile_dir: PathBuf,
}

impl Ctx {
    fn new(decl: KindDecl, search: &SearchEnv, profile_dir: &Path) -> Self {
        let program = resolve_first(&decl.program, search);
        Self {
            decl,
            program,
            profile_dir: profile_dir.to_path_buf(),
        }
    }
}

/// One host-level usage reader: the kind it reads, whether its row exists on this host, and how it reads.
pub(super) struct HostReader {
    pub(super) kind: &'static str,
    pub(super) detect: fn(&Ctx) -> bool,
    pub(super) read: fn(&Ctx) -> HostRead,
}

/// The host readers. Antigravity's row exists when its `agy` resolves on this host.
pub(super) const READERS: &[HostReader] = &[ANTIGRAVITY];

const ANTIGRAVITY: HostReader = HostReader {
    kind: "antigravity",
    detect: antigravity_detect,
    read: antigravity_read,
};

/// `agy` is on this host when it resolves on the host's search path.
fn antigravity_detect(ctx: &Ctx) -> bool {
    ctx.program.is_some()
}

/// Antigravity's own usage command, run with `agy`'s own sign-in: no credential is lent (decision 0158).
fn antigravity_read(ctx: &Ctx) -> HostRead {
    let Some(program) = ctx
        .program
        .as_deref()
        .and_then(|path| AgyProgram::new(path).ok())
    else {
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

/// What a host read is stored as; `None` when the read says the row is gone.
pub(super) fn outcome(read: HostRead) -> Option<Outcome> {
    Some(match read {
        HostRead::NotConfigured => Outcome::Read(None),
        HostRead::Reading(reading) => Outcome::Read(Some(reading)),
        HostRead::UpdateRequired => Outcome::Parked(UsageState::UpdateRequired),
        HostRead::Failed(reason) => Outcome::Failed(reason.to_owned()),
        HostRead::SignedOut => Outcome::Parked(UsageState::SignedOut),
        HostRead::Absent => return None,
    })
}

/// Reads `reader` on this host with its kind's declaration, resolved here.
pub(super) fn read(reader: &HostReader, profile_dir: &Path) -> HostRead {
    match built_ins().into_iter().find(|decl| decl.id == reader.kind) {
        Some(decl) => (reader.read)(&Ctx::new(decl, &VendorSearch::host().env(), profile_dir)),
        None => HostRead::NotConfigured,
    }
}

/// Whether `row` is a host-level row, which the refresher reads through its reader.
pub(super) fn is_host_row(row: &AgentAccountRow) -> bool {
    row.id == HOST_ACCOUNT
}

/// The reader of a host-level row: the one of its kind.
pub(super) fn reader_of(row: &AgentAccountRow) -> Option<&'static HostReader> {
    if !is_host_row(row) {
        return None;
    }
    READERS.iter().find(|reader| reader.kind == row.kind)
}

/// The host rows on this host: one per reader whose kind is detected here.
pub(super) fn rows(profile_dir: &Path) -> Vec<AgentAccountRow> {
    rows_of(
        READERS,
        &built_ins(),
        &VendorSearch::host().env(),
        profile_dir,
    )
}

/// [`rows`] over `readers`, with the declarations and the search path given.
fn rows_of(
    readers: &[HostReader],
    decls: &[KindDecl],
    search: &SearchEnv,
    profile_dir: &Path,
) -> Vec<AgentAccountRow> {
    readers
        .iter()
        .filter_map(|reader| {
            let decl = decls.iter().find(|decl| decl.id == reader.kind)?;
            let ctx = Ctx::new(decl.clone(), search, profile_dir);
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

#[cfg(test)]
mod tests {
    use massorca_core_agents::antigravity_usage::FailureReason;
    use massorca_protocol::methods::usage::{UsageWindow, WindowKind};

    use super::*;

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

    #[test]
    fn a_reader_is_listed_under_the_reserved_id_only_when_its_kind_is_detected() {
        let decls = built_ins();
        let search = SearchEnv::default();
        let profile = Path::new("profile");
        let listed = rows_of(&[reader(detected)], &decls, &search, profile);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, HOST_ACCOUNT);
        assert_eq!(listed[0].kind, "antigravity");
        assert_eq!(listed[0].label, "Antigravity");
        assert!(rows_of(&[reader(undetected)], &decls, &search, profile).is_empty());
    }

    #[test]
    fn a_reader_whose_kind_has_no_declaration_lists_no_row() {
        let search = SearchEnv::default();
        let listed = rows_of(&[reader(detected)], &[], &search, Path::new("profile"));
        assert!(listed.is_empty());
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
            Some(Outcome::Read(None))
        ));
        assert!(matches!(
            outcome(HostRead::UpdateRequired),
            Some(Outcome::Parked(UsageState::UpdateRequired))
        ));
        assert!(matches!(
            outcome(HostRead::SignedOut),
            Some(Outcome::Parked(UsageState::SignedOut))
        ));
        assert!(matches!(
            outcome(HostRead::Failed("the read failed")),
            Some(Outcome::Failed(text)) if text == "the read failed"
        ));
        assert!(outcome(HostRead::Absent).is_none());
    }
}
