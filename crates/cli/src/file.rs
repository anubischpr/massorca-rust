//! `massorca file ls|cat|search`: a workspace's files, read-only and held inside its root (decisions 0136, 0185). Works
//! with --host.

use clap::{Args, Subcommand};
use massorca_client::Client;
use massorca_protocol::methods::files::{
    FileEntry, FileKind, FileList, FileListParams, FileRead, FileReadParams,
    FileReadRecordedParams, FileSearch, FileSearchParams, MAX_RANGE_BYTES, MAX_READ_BYTES,
};

use crate::connect::connect;
use crate::cwd_path::PathRules;
use crate::error::CliError;
use crate::output::Output;
use crate::target::Target;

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
            project: None,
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
            project: None,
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
            project: None,
            query: args.query,
            limit: args.limit,
        })
        .await?;
    output.success(&found, &search_lines(&found));
    Ok(())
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
