//! `massorca agent accounts import-electron`: the Electron app's agent accounts, previewed or imported (decision 0156).
//!
//! Only labels, kinds, subscriptions, file names and reasons are printed, never credential contents.

use massorca_client::Client;
use massorca_protocol::methods::agents::{
    self, ElectronImportParams, ElectronImportPreview, ElectronImportRun, ImportResult,
};

use crate::agent_accounts::{printable, summary_lines};
use crate::error::CliError;
use crate::output::Output;

/// Previews the import of the Electron profile in `from`, or with `apply` runs it.
pub async fn execute(
    client: &Client,
    output: Output,
    from: String,
    profile: Option<String>,
    apply: bool,
) -> Result<(), CliError> {
    let params = ElectronImportParams { from, profile };
    if apply {
        let run: ElectronImportRun = client
            .call(agents::ACCOUNTS_ELECTRON_IMPORT, &params)
            .await?;
        output.success(&run, &run_lines(&run));
    } else {
        let preview: ElectronImportPreview = client
            .call(agents::ACCOUNTS_ELECTRON_PREVIEW, &params)
            .await?;
        let mut lines = preview_lines(&preview);
        lines.push(
            "nothing was imported; run again with --apply to import the accounts marked importable"
                .to_owned(),
        );
        output.success(&preview, &lines);
    }
    Ok(())
}

/// The profile read, then each account: kind, label, subscription, whether it is importable and why not.
pub fn preview_lines(preview: &ElectronImportPreview) -> Vec<String> {
    let mut lines = vec![format!(
        "Electron profile {} (from {})",
        printable(&preview.profile),
        preview.source
    )];
    if preview.accounts.is_empty() {
        lines.push("no agent accounts".to_owned());
    }
    for account in &preview.accounts {
        let subscription = account
            .subscription
            .as_deref()
            .map(|subscription| format!(", {}", printable(subscription)))
            .unwrap_or_default();
        let state = if account.importable {
            format!("importable: {}", account.files.join(", "))
        } else {
            format!(
                "not importable: {}",
                printable(account.reason.as_deref().unwrap_or("unknown reason"))
            )
        };
        lines.push(format!(
            "{} {}{subscription}{}: {state}",
            account.kind,
            printable(&account.label),
            if account.active { ", active" } else { "" }
        ));
    }
    for note in &preview.not_imported {
        lines.push(format!("never imported: {note}"));
    }
    lines
}

fn run_lines(run: &ElectronImportRun) -> Vec<String> {
    let mut lines = preview_lines(&run.preview);
    if run.imported.is_empty() {
        lines.push("no account was imported".to_owned());
    }
    for done in &run.imported {
        match (done.result, &done.account) {
            (ImportResult::Imported, Some(account)) => {
                if let Some(updated) = &done.updated {
                    lines.push(format!(
                        "updated account {updated} with the imported files instead of adding one"
                    ));
                }
                lines.extend(summary_lines(account));
            }
            _ => lines.push(format!(
                "{} {} not imported: {}",
                done.kind,
                printable(&done.label),
                printable(done.reason.as_deref().unwrap_or("the import failed"))
            )),
        }
    }
    if run
        .imported
        .iter()
        .any(|done| done.result == ImportResult::Imported)
    {
        lines.push(
            "the Electron app's files were copied, not moved; sign out there or stop using those logins, since a \
             refresh token works in one place only"
                .to_owned(),
        );
    }
    lines
}
