//! Reinstalling a host program with its vendor's own commands (decision 0155). Only a program this package installed is
//! reinstalled, and only with the commands the person reviewed. The package, its data and its record stay as they are.

use std::fs;
use std::path::Path;

use massorca_ext_package::manifest::agent::{is_vendor_program, uninstall_refusal};
use serde::Serialize;
use serde_json::json;

use crate::error::Error;
use crate::host::INSTALLER_TIMEOUT;
use crate::install_log_tail::last_log_lines_after;
use crate::lockfile::InstallerRun;
use crate::run_log::{RunAction, log_len};
use crate::service::{Extensions, describe, now_ms};
use crate::source::sha256_hex;

/// What reinstalling one host program runs, and the fingerprint that accepts it. Nothing was changed to build it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProgramReinstallReview {
    pub id: String,
    pub program: String,
    pub binary: String,
    /// The uninstall command; empty when `over_install` is set.
    pub uninstall: Vec<String>,
    pub install: Vec<String>,
    pub verify: Option<Vec<String>>,
    /// The install runs over the existing install, with no uninstall first (decision 0155).
    pub over_install: bool,
    pub consent: String,
}

/// A reinstall that ran its commands and verified the program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProgramReinstalled {
    pub id: String,
    pub program: String,
    pub uninstall: Vec<String>,
    pub install: Vec<String>,
    pub over_install: bool,
    pub exit_code: Option<i32>,
}

impl Extensions {
    /// The reinstall of `program` in package `id` for this OS. Refused when this package did not install the program,
    /// when this OS has neither an uninstall command nor an update that is the install command, or when its install step
    /// is one the person runs (manual, decision 0151).
    pub fn review_program_reinstall(
        &self,
        id: &str,
        program: &str,
    ) -> Result<ProgramReinstallReview, Error> {
        let entry = self
            .read_lockfile()?
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotInstalled(id.to_owned()))?;
        let refused = |reason: &str| Error::ProgramReinstallRefused {
            id: id.to_owned(),
            program: program.to_owned(),
            reason: reason.to_owned(),
        };
        if crate::catalogue::is_outdated_builtin_install(&entry) {
            return Err(refused(
                "the built-in package is older than this build; refresh the built-ins first",
            ));
        }
        let record = entry
            .cli
            .iter()
            .find(|cli| cli.agent == program)
            .ok_or_else(|| refused("the package names no such program"))?;
        if !record.installed_by_package {
            return Err(refused(
                "MassOrca did not install it; reinstall it with the tool that installed it",
            ));
        }
        let manifest = self.installed_manifest(&entry)?;
        let cli = manifest
            .cli_of(program)
            .ok_or_else(|| refused("the package names no such program"))?;
        let step = cli
            .install
            .iter()
            .find(|step| Some(step.os) == self.os)
            .ok_or_else(|| refused("the package has no install command for this system"))?;
        let install = step.command.clone();
        // A vendor update that is the install command re-runs the installer over the existing install, which keeps the data
        // of a program whose uninstall would lose it (decision 0155). Such a program is reinstalled without uninstalling.
        let over_install = cli
            .update
            .iter()
            .find(|step| Some(step.os) == self.os)
            .is_some_and(|step| step.command == install);
        let uninstall = if over_install {
            Vec::new()
        } else {
            cli.uninstall
                .iter()
                .find(|step| Some(step.os) == self.os)
                .map(|step| step.command.clone())
                .ok_or_else(|| refused("the package has no uninstall command for this system"))?
        };
        if !over_install && let Some(reason) = uninstall_refusal(&uninstall) {
            return Err(refused(&format!("its uninstall is refused: {reason}")));
        }
        if step.manual {
            return Err(refused(
                "its install step needs administrator rights, so you run it yourself",
            ));
        }
        let consent = sha256_hex(
            json!([
                "massorca.program-reinstall/1",
                id,
                entry.version,
                entry.sha256,
                program,
                uninstall,
                install,
                cli.verify,
                over_install
            ])
            .to_string()
            .as_bytes(),
        );
        Ok(ProgramReinstallReview {
            id: id.to_owned(),
            program: program.to_owned(),
            binary: cli.binary.clone(),
            uninstall,
            install,
            verify: cli.verify.clone(),
            over_install,
            consent,
        })
    }

    /// Runs the reviewed commands: the uninstall unless the install runs over the existing install, then the install, then
    /// the verify command. Nothing runs unless the consent is the review's fingerprint, and a failed step stops the rest.
    pub fn reinstall_program(
        &self,
        id: &str,
        program: &str,
        consent: Option<&str>,
    ) -> Result<ProgramReinstalled, Error> {
        let review = self.review_program_reinstall(id, program)?;
        match consent {
            None => return Err(Error::ConsentRequired),
            Some(given) if given != review.consent => return Err(Error::ConsentMismatch),
            Some(_) => {}
        }
        let _busy = {
            let _changes = self.lock_changes();
            self.run_guards(id)?;
            self.mark_busy(id, Vec::new())?
        };
        let uninstall_log = self.layout.uninstall_log(id);
        let install_log = self.layout.install_log(id);
        let uninstall_offset = log_len(&uninstall_log);
        let install_offset = log_len(&install_log);
        let ran = self.run_reinstall(&review, &uninstall_log, &install_log);
        let mut output = last_log_lines_after(&uninstall_log, uninstall_offset);
        output.extend(last_log_lines_after(&install_log, install_offset));
        let version = self
            .read_lockfile()
            .ok()
            .and_then(|lockfile| lockfile.get(id).map(|entry| entry.version.clone()));
        self.log_run(
            id,
            RunAction::Reinstall,
            version.clone(),
            version,
            ran.is_ok(),
            output,
        );
        let reinstalled = ran?;
        self.record_installer(id, program, &review.install, reinstalled.exit_code)?;
        Ok(reinstalled)
    }

    /// Runs the commands in order. Every allowlist is checked before the first command runs, so a refused command never
    /// leaves the program uninstalled.
    fn run_reinstall(
        &self,
        review: &ProgramReinstallReview,
        uninstall_log: &Path,
        install_log: &Path,
    ) -> Result<ProgramReinstalled, Error> {
        let failed = |step: &str, message: String| Error::ProgramReinstallFailed {
            id: review.id.clone(),
            program: review.program.clone(),
            step: step.to_owned(),
            message,
        };
        if !review.over_install
            && let Some(reason) = uninstall_refusal(&review.uninstall)
        {
            return Err(failed("uninstall", reason.to_owned()));
        }
        if !is_vendor_program(&review.install) {
            return Err(failed(
                "install",
                "its program is not on the vendor allowlist".to_owned(),
            ));
        }
        let data = self.layout.data_dir(&review.id);
        fs::create_dir_all(&data).map_err(Error::io("cannot create", &data))?;
        if !review.over_install {
            if let Some(parent) = uninstall_log.parent() {
                fs::create_dir_all(parent).map_err(Error::io("cannot create", parent))?;
            }
            let removed = self
                .runner
                .run(&review.uninstall, uninstall_log, INSTALLER_TIMEOUT)
                .map_err(|error| failed("uninstall", error.to_string()))?;
            if !removed.success() {
                return Err(failed("uninstall", describe(removed)));
            }
        }
        let install_failed = |message: String| {
            let state = if review.over_install {
                format!("the existing install of {} is unchanged", review.program)
            } else {
                format!("the uninstall ran, so {} may be missing", review.program)
            };
            failed("install", format!("{message}; {state}"))
        };
        let installed = self
            .runner
            .run(&review.install, install_log, INSTALLER_TIMEOUT)
            .map_err(|error| install_failed(error.to_string()))?;
        let exit_code = installed.code;
        if !installed.success() {
            return Err(install_failed(describe(installed)));
        }
        if let Some(verify) = &review.verify {
            let verified = self
                .runner
                .run(verify, install_log, INSTALLER_TIMEOUT)
                .map_err(|error| failed("verify", error.to_string()))?;
            if !verified.success() {
                return Err(failed("verify", describe(verified)));
            }
        }
        if self.resolver.resolve(&review.binary).is_none() {
            return Err(failed(
                "verify",
                format!("`{}` does not resolve", review.binary),
            ));
        }
        Ok(ProgramReinstalled {
            id: review.id.clone(),
            program: review.program.clone(),
            uninstall: review.uninstall.clone(),
            install: review.install.clone(),
            over_install: review.over_install,
            exit_code,
        })
    }

    /// Records the install command that ran for `program`, under the change lock.
    fn record_installer(
        &self,
        id: &str,
        program: &str,
        install: &[String],
        exit_code: Option<i32>,
    ) -> Result<(), Error> {
        let _changes = self.lock_changes();
        let mut lockfile = self.read_lockfile()?;
        if let Some(cli) = lockfile
            .get_mut(id)
            .and_then(|entry| entry.cli.iter_mut().find(|cli| cli.agent == program))
        {
            cli.installer = Some(InstallerRun {
                command: install.to_vec(),
                ran_at_ms: now_ms(),
                exit_code,
                extra: Default::default(),
            });
        }
        lockfile.write(&self.layout.lock_path())
    }
}
