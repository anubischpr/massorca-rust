//! `massorca file ls|cat|search`: a workspace's files, read-only and held inside its root (decisions 0136, 0185). Works
//! with --host.

use clap::{Args, Subcommand};
use massorca_client::Client;
use massorca_protocol::methods::files::{
    FileDiffTabParams, FileDiffTarget, FileEntry, FileKind, FileList, FileListParams,
    FileOpenParams, FileRead, FileReadParams, FileReadRecordedParams, FileSearch, FileSearchParams,
    FileTab, FileTabKind, FileTabsList, FileTabsParams, MAX_RANGE_BYTES, MAX_READ_BYTES,
};

use crate::browser::resolve_workspace_selector;
use crate::connect::connect;
use crate::cwd_path::PathRules;
use crate::error::CliError;
use crate::output::Output;
use crate::target::Target;
use crate::workspace_text;

#[derive(Debug, Subcommand)]
pub enum FileCommand {
    /// Lists a directory of a workspace, sorted by name; `.git` is left out and links are not followed.
    Ls(LsArgs),
    /// Prints a workspace file. A whole file is read up to 4 MiB; `--offset` and `--length` read a range of at
    /// most 256 KiB.
    Cat(CatArgs),
    /// Prints a file an agent wrote in a chat (REM-27): an absolute path the chat's journal records as written by a
    /// file-writing tool. Only that path is read, whole and up to 4 MiB; other paths are refused.
    Recorded(RecordedArgs),
    /// Finds files and folders whose name or path holds QUERY, without case, best first. Skips git directories,
    /// `node_modules`, `target` and other build folders, and never follows links.
    Search(SearchArgs),
    /// Opens a workspace file tab, or previews an HTML file in the browser pane with `--preview`.
    Open(OpenArgs),
    /// Opens a workspace file diff tab, optionally in preview mode with `--preview`.
    Diff(DiffArgs),
    /// Lists open file and diff tabs for a workspace or across workspaces.
    Tabs(TabsArgs),
}

/// The workspace whose files are read.
#[derive(Debug, Clone, Args)]
pub struct WorkspaceFlag {
    /// Workspace id, name or path; a git worktree or a folder workspace.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: String,
}

#[derive(Debug, Args)]
pub struct LsArgs {
    /// The directory, relative to the workspace root; defaults to the root.
    pub path: Option<String>,
    #[command(flatten)]
    pub workspace: WorkspaceFlag,
    /// Most entries listed (default 1000, at most 10000).
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
}

#[derive(Debug, Args)]
pub struct RecordedArgs {
    /// The absolute path, spelled as the chat's journal spells it.
    pub path: String,
    /// The chat session whose journal recorded the write.
    #[arg(long, value_name = "ID")]
    pub chat: String,
}

#[derive(Debug, Args)]
pub struct CatArgs {
    /// The file, relative to the workspace root, with `/` separators.
    pub path: String,
    #[command(flatten)]
    pub workspace: WorkspaceFlag,
    /// Where a range read starts, in bytes.
    #[arg(long, value_name = "N")]
    pub offset: Option<u64>,
    /// Bytes a range read returns, at most 262144.
    #[arg(long, value_name = "N")]
    pub length: Option<u32>,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Text to find in names and workspace-relative paths.
    pub query: String,
    #[command(flatten)]
    pub workspace: WorkspaceFlag,
    /// Most matches returned (default 20, at most 200).
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
}

#[derive(Debug, Args)]
pub struct OpenArgs {
    /// The file, relative to the workspace root, with `/` separators.
    pub path: String,
    /// Workspace id, name or path; defaults to the workspace containing the current directory on local runs.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// Open in preview mode (HTML files also open a browser preview tab).
    #[arg(long)]
    pub preview: bool,
    /// Activate and focus the tab in the UI.
    #[arg(long)]
    pub focus: bool,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// The file, relative to the workspace root, with `/` separators.
    pub path: String,
    /// Workspace id, name or path; defaults to the workspace containing the current directory on local runs.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// Show staged index changes against HEAD.
    #[arg(long, conflicts_with_all = ["head", "from"])]
    pub staged: bool,
    /// Show working tree and staged changes combined against HEAD.
    #[arg(long, conflicts_with_all = ["staged", "from"])]
    pub head: bool,
    /// Compare from revision REV (and optionally `--to REV2`).
    #[arg(long, value_name = "REV", conflicts_with_all = ["staged", "head"])]
    pub from: Option<String>,
    /// End revision for `--from REV`.
    #[arg(long, value_name = "REV", requires = "from")]
    pub to: Option<String>,
    /// Open the diff in preview mode.
    #[arg(long)]
    pub preview: bool,
    /// Activate and focus the diff tab in the UI.
    #[arg(long)]
    pub focus: bool,
}

#[derive(Debug, Args)]
pub struct TabsArgs {
    /// Filter to one workspace (id, name or path).
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
}

/// Runs one `file` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: FileCommand,
    output: Output,
) -> Result<(), CliError> {
    let rules = PathRules::for_target(target);
    let client = connect(target, autostart).await?;
    match command {
        FileCommand::Ls(args) => run_ls(&client, rules, args, output).await,
        FileCommand::Cat(args) => run_cat(&client, rules, args, output).await,
        FileCommand::Recorded(args) => run_recorded(&client, args, output).await,
        FileCommand::Search(args) => run_search(&client, rules, args, output).await,
        FileCommand::Open(args) => run_open(&client, rules, args, output).await,
        FileCommand::Diff(args) => run_diff(&client, rules, args, output).await,
        FileCommand::Tabs(args) => run_tabs(&client, rules, args, output).await,
    }
}

async fn run_ls(
    client: &Client,
    rules: PathRules,
    args: LsArgs,
    output: Output,
) -> Result<(), CliError> {
    let list = client
        .file_list(&FileListParams {
            workspace: rules.selector(&args.workspace.workspace)?,
            path: args.path,
            limit: args.limit,
        })
        .await?;
    output.success(&list, &list_lines(&list));
    Ok(())
}

async fn run_cat(
    client: &Client,
    rules: PathRules,
    args: CatArgs,
    output: Output,
) -> Result<(), CliError> {
    let read = client
        .file_read(&FileReadParams {
            workspace: rules.selector(&args.workspace.workspace)?,
            path: args.path,
            offset: args.offset,
            length: args.length,
        })
        .await?;
    output.success(&read, &[cat_text(&read)]);
    Ok(())
}

async fn run_recorded(client: &Client, args: RecordedArgs, output: Output) -> Result<(), CliError> {
    let read = client
        .file_read_recorded(&FileReadRecordedParams {
            session: args.chat,
            path: args.path,
        })
        .await?;
    output.success(&read, &[recorded_text(&read)]);
    Ok(())
}

async fn run_search(
    client: &Client,
    rules: PathRules,
    args: SearchArgs,
    output: Output,
) -> Result<(), CliError> {
    let found = client
        .file_search(&FileSearchParams {
            workspace: rules.selector(&args.workspace.workspace)?,
            query: args.query,
            limit: args.limit,
        })
        .await?;
    output.success(&found, &search_lines(&found));
    Ok(())
}

async fn run_open(
    client: &Client,
    rules: PathRules,
    args: OpenArgs,
    output: Output,
) -> Result<(), CliError> {
    let workspace = resolve_workspace_selector(client, rules, args.workspace.as_deref()).await?;
    let tab = client
        .file_open(&FileOpenParams {
            workspace,
            path: args.path,
            preview: args.preview,
            focus: args.focus,
        })
        .await?;
    output.success(&tab, &file_tab_lines(&tab));
    Ok(())
}

async fn run_diff(
    client: &Client,
    rules: PathRules,
    args: DiffArgs,
    output: Output,
) -> Result<(), CliError> {
    let workspace = resolve_workspace_selector(client, rules, args.workspace.as_deref()).await?;
    let tab = client
        .file_diff(&FileDiffTabParams {
            workspace,
            path: args.path,
            staged: args.staged,
            head: args.head,
            from: args.from,
            to: args.to,
            preview: args.preview,
            focus: args.focus,
        })
        .await?;
    output.success(&tab, &file_tab_lines(&tab));
    Ok(())
}

async fn run_tabs(
    client: &Client,
    rules: PathRules,
    args: TabsArgs,
    output: Output,
) -> Result<(), CliError> {
    let workspace = args
        .workspace
        .as_deref()
        .map(|ws| rules.selector(ws))
        .transpose()?;
    let list = client.file_tabs(&FileTabsParams { workspace }).await?;
    output.success(&list, &file_tabs_lines(&list));
    Ok(())
}

fn file_tab_lines(tab: &FileTab) -> Vec<String> {
    let kind = match tab.kind {
        FileTabKind::File => "file",
        FileTabKind::Diff => "diff",
        FileTabKind::Unknown => "unknown",
    };
    let mut lines = vec![format!("opened {kind} tab {}: {}", tab.id, tab.path)];
    lines.push(format!("workspace: {}", tab.workspace_id));
    if let Some(target) = &tab.diff_target {
        lines.push(format!("diff mode: {}", diff_target_label(target)));
    }
    if tab.preview {
        lines.push("preview: yes".to_owned());
    }
    if tab.focus {
        lines.push("focus: yes".to_owned());
    }
    if let Some(btab_id) = &tab.browser_tab_id {
        lines.push(format!("browser tab: {btab_id}"));
    }
    if let Some(url) = &tab.preview_url {
        lines.push(format!("preview url: {url}"));
    }
    lines
}

fn file_tabs_lines(list: &FileTabsList) -> Vec<String> {
    if list.tabs.is_empty() {
        return vec!["(no file tabs)".to_owned()];
    }
    let rows = list
        .tabs
        .iter()
        .map(|tab| {
            let kind = match tab.kind {
                FileTabKind::File => "file",
                FileTabKind::Diff => "diff",
                FileTabKind::Unknown => "unknown",
            };
            let mode = tab
                .diff_target
                .as_ref()
                .map(diff_target_label)
                .unwrap_or_else(|| "-".to_owned());
            vec![
                tab.id.clone(),
                kind.to_owned(),
                tab.workspace_id.clone(),
                if tab.active { "yes" } else { "-" }.to_owned(),
                if tab.preview { "yes" } else { "-" }.to_owned(),
                tab.path.clone(),
                mode,
            ]
        })
        .collect();
    workspace_text::table(
        &[
            "ID",
            "KIND",
            "WORKSPACE",
            "ACTIVE",
            "PREVIEW",
            "PATH",
            "MODE",
        ],
        rows,
    )
}

fn diff_target_label(target: &FileDiffTarget) -> String {
    match target {
        FileDiffTarget::Unstaged => "unstaged".to_owned(),
        FileDiffTarget::Staged => "staged".to_owned(),
        FileDiffTarget::Head => "head".to_owned(),
        FileDiffTarget::Range { from, to: Some(to) } => format!("{from}..{to}"),
        FileDiffTarget::Range { from, to: None } => from.clone(),
        FileDiffTarget::Unknown => "unknown".to_owned(),
    }
}

/// One path per match, a folder's with a trailing `/`, and a note when the answer was cut.
pub fn search_lines(found: &FileSearch) -> Vec<String> {
    let mut lines: Vec<String> = found
        .matches
        .iter()
        .map(|found| match found.kind {
            FileKind::Dir => format!("{}/", found.path),
            _ => found.path.clone(),
        })
        .collect();
    if lines.is_empty() {
        lines.push("(no matches)".to_owned());
    }
    if found.truncated {
        lines.push(format!(
            "(showing the best {}; more may match, refine the query or raise --limit)",
            found.matches.len()
        ));
    }
    lines
}

/// One line per entry: its kind, a file's size, and its name, a directory's with a trailing `/`.
pub fn list_lines(list: &FileList) -> Vec<String> {
    let mut lines: Vec<String> = list.entries.iter().map(entry_line).collect();
    if lines.is_empty() {
        lines.push("(empty)".to_owned());
    }
    if list.truncated {
        lines.push(format!(
            "(more entries past the first {}; raise --limit)",
            list.entries.len()
        ));
    }
    lines
}

fn entry_line(entry: &FileEntry) -> String {
    let (kind, suffix) = match entry.kind {
        FileKind::File => ("file", ""),
        FileKind::Dir => ("dir", "/"),
        FileKind::Symlink => ("link", ""),
        FileKind::Other | FileKind::Unknown => ("other", ""),
    };
    let size = entry.size.map(|size| size.to_string()).unwrap_or_default();
    format!("{kind:<5} {size:>10}  {}{suffix}", entry.name)
}

/// A recorded file's text. A binary file cannot be previewed and a file over the whole-read limit is refused, so each
/// is said rather than printed.
pub fn recorded_text(read: &FileRead) -> String {
    if read.too_large {
        return format!(
            "{}: {} bytes, over the {} MiB limit of a whole read; it is refused",
            read.path,
            read.size,
            MAX_READ_BYTES >> 20
        );
    }
    let bytes = read.decoded().unwrap_or_default();
    if read.binary {
        return format!(
            "{}: {} bytes of binary data; it cannot be previewed; use --json for the bytes",
            read.path,
            bytes.len()
        );
    }
    let text = String::from_utf8_lossy(&bytes);
    text.strip_suffix('\n').unwrap_or(&text).to_owned()
}

/// The file's text, or a summary when it is binary or too large to read whole.
pub fn cat_text(read: &FileRead) -> String {
    if read.too_large {
        return format!(
            "{}: {} bytes, over the {} MiB limit of a whole read; use --offset and --length to read up to {} KiB at a time",
            read.path,
            read.size,
            MAX_READ_BYTES >> 20,
            MAX_RANGE_BYTES >> 10
        );
    }
    let bytes = read.decoded().unwrap_or_default();
    if read.binary {
        return format!(
            "{}: {} bytes of binary data at offset {}; use --json for the bytes",
            read.path,
            bytes.len(),
            read.offset
        );
    }
    let text = String::from_utf8_lossy(&bytes);
    text.strip_suffix('\n').unwrap_or(&text).to_owned()
}

#[cfg(test)]
mod recorded_tests {
    use massorca_client::ClientError;
    use massorca_protocol::methods::files::FileRead;

    use super::recorded_text;
    use crate::error::CliError;

    fn read(size: u64, base64: Option<&str>, binary: bool, too_large: bool) -> FileRead {
        FileRead {
            path: "/work/out/report.html".to_owned(),
            size,
            offset: 0,
            content_base64: base64.map(str::to_owned),
            binary,
            too_large,
        }
    }

    #[test]
    fn a_recorded_text_file_prints_its_text_without_the_final_line_break() {
        let text = recorded_text(&read(12, Some("PGgxPmhpPC9oMT4K"), false, false));
        assert_eq!(text, "<h1>hi</h1>");
    }

    #[test]
    fn a_binary_recorded_file_is_said_not_to_be_previewable() {
        let text = recorded_text(&read(3, Some("AAEC"), true, false));
        assert!(text.contains("cannot be previewed"), "{text}");
        assert!(!text.contains('\u{0}'));
    }

    #[test]
    fn an_oversize_recorded_file_is_said_to_be_refused() {
        let text = recorded_text(&read(5 << 20, None, false, true));
        assert!(text.contains("is refused"), "{text}");
    }

    #[test]
    fn an_older_host_is_reported_with_the_update_the_host_message() {
        let error = CliError::from(ClientError::HostTooOld {
            what: "file.read_recorded".to_owned(),
        });
        assert_eq!(error.code, "host.too_old");
        assert_eq!(error.exit_code, 1);
        assert!(
            error.message.contains("update the host"),
            "{}",
            error.message
        );
    }
}
