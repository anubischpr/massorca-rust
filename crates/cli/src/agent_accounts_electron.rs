//! `massorca agent accounts import-electron`: the Electron app's agent accounts, previewed or imported (decision 0156).
//!
//! Only labels, kinds, subscriptions, file names and reasons are printed, never credential contents.

use massorca_client::Client;
use massorca_protocol::methods::agents::{
    self, ApiKeyImportResult, ElectronImportParams, ElectronImportPreview, ElectronImportRun,
    ImportResult,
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
            "nothing was imported; run again with --apply to import the items marked importable"
                .to_owned(),
        );
        output.success(&preview, &lines);
    }
    Ok(())
}

/// The profile read, then each account and saved API key: whether it is importable and why not.
pub fn preview_lines(preview: &ElectronImportPreview) -> Vec<String> {
    let mut lines = vec![format!(
        "Electron profile {} (from {})",
        printable(&preview.profile),
        preview.source
    )];
    if preview.accounts.is_empty() && preview.api_keys.is_empty() {
        lines.push("no agent accounts or API keys".to_owned());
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
    for key in &preview.api_keys {
        let state = if key.importable {
            format!("importable into {} vault", printable(&key.scope))
        } else {
            format!(
                "not importable: {}",
                printable(key.reason.as_deref().unwrap_or("unknown reason"))
            )
        };
        lines.push(format!(
            "api key {} (from {}): {state}",
            printable(&key.name),
            printable(&key.source)
        ));
    }
    for note in &preview.not_imported {
        lines.push(format!("never imported: {note}"));
    }
    lines
}

fn run_lines(run: &ElectronImportRun) -> Vec<String> {
    let mut lines = preview_lines(&run.preview);
    if run.imported.is_empty() && run.api_keys.is_empty() {
        lines.push("nothing was imported".to_owned());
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
    for key in &run.api_keys {
        match key.result {
            ApiKeyImportResult::Imported => lines.push(format!(
                "api key {} sealed into {} vault (from {})",
                printable(&key.name),
                printable(&key.scope),
                printable(&key.source)
            )),
            ApiKeyImportResult::Skipped => lines.push(format!(
                "api key {} skipped: {}",
                printable(&key.name),
                printable(key.reason.as_deref().unwrap_or("skipped"))
            )),
            ApiKeyImportResult::Failed | ApiKeyImportResult::Unknown => lines.push(format!(
                "api key {} not imported: {}",
                printable(&key.name),
                printable(key.reason.as_deref().unwrap_or("the import failed"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::agents::{ElectronApiKey, ElectronApiKeyImported};

    #[test]
    fn preview_and_run_lines_report_api_keys_without_values() {
        let preview = ElectronImportPreview {
            profile: "local-default".to_owned(),
            source: "orca-data.json".to_owned(),
            accounts: Vec::new(),
            api_keys: vec![
                ElectronApiKey {
                    name: "OPENAI_API_KEY".to_owned(),
                    scope: "global".to_owned(),
                    source: "settings:openaiApiKey".to_owned(),
                    importable: true,
                    reason: None,
                },
                ElectronApiKey {
                    name: "MINIMAX_API_KEY".to_owned(),
                    scope: "global".to_owned(),
                    source: "file:minimax-api-key.enc".to_owned(),
                    importable: false,
                    reason: Some("encrypted with Electron safeStorage".to_owned()),
                },
            ],
            not_imported: Vec::new(),
        };
        let preview_out = preview_lines(&preview).join("\n");
        assert!(preview_out.contains("OPENAI_API_KEY"));
        assert!(preview_out.contains("importable into global vault"));
        assert!(preview_out.contains("MINIMAX_API_KEY"));
        assert!(preview_out.contains("encrypted with Electron safeStorage"));

        let run = ElectronImportRun {
            preview,
            imported: Vec::new(),
            api_keys: vec![
                ElectronApiKeyImported {
                    name: "OPENAI_API_KEY".to_owned(),
                    scope: "global".to_owned(),
                    source: "settings:openaiApiKey".to_owned(),
                    result: ApiKeyImportResult::Imported,
                    reason: None,
                },
                ElectronApiKeyImported {
                    name: "MINIMAX_API_KEY".to_owned(),
                    scope: "global".to_owned(),
                    source: "file:minimax-api-key.enc".to_owned(),
                    result: ApiKeyImportResult::Skipped,
                    reason: Some("encrypted with Electron safeStorage".to_owned()),
                },
            ],
        };
        let run_out = run_lines(&run).join("\n");
        assert!(run_out.contains("api key OPENAI_API_KEY sealed into global vault"));
        assert!(
            run_out
                .contains("api key MINIMAX_API_KEY skipped: encrypted with Electron safeStorage")
        );
    }
}
