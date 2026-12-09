//! `massorca-fake-agent`: a stand-in for an agent CLI, for MassOrca's own tests (ADR 0057).
//!
//! It prints `fake-agent: ...` lines, takes prompts from its arguments and then from
//! stdin, and reports its activity through `massorca agent hook` when `MASSORCA_BIN`
//! names that program. It prints whether a credential file exists, never its contents, and whether the
//! variables `FAKE_AGENT_PROBE_ENV` names are set, never their values. It prints the permission mode it was started in
//! (`--mode <id>`) and every live switch it reads (`/mode <id>`, decision 0083), so tests can see which reached it. It
//! can report whether an inherited value reached it, and play a CLI whose saved conversation is gone (decision 0160). It
//! can say whether it got MassOrca's instructions and whether `massorca`'s folder is first on its `PATH` (decision 0161).
//! Started as `chat`, it speaks the tiny structured dialect of core-agents' `TestAdapter` instead (decision 0101).
//! Started with `-p`, it is one of two forms, told apart by its arguments. With `--output-format text` it is the one-shot
//! form that names a chat (decision 0167): it prints one reply, as its `--fake-mode` argument says, and reports its
//! working folder and run identity variables when asked. Otherwise, as the Claude adapter starts a chat run, it plays a
//! hand-written script of stream-json frames ([`claude_stream`]), and `--version` prints a Claude-style version line.
//! Started as `gentle-shell`, it is a stand-in for the Gentle Shell TUI (decision 0083, amended): an update dialog, a delay,
//! the header, a ready rule and the input line, redrawn on each change ([`gentle_shell`]).
//! Started as `app-server`, it is a stand-in for Codex's app-server (decision 0173): it answers the handshake, the thread
//! and the turn requests itself and plays a script of JSON-RPC messages ([`codex_app_server`]).

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value};

/// Every printed line starts with this, so a reader can tell the agent's lines apart.
const PREFIX: &str = "fake-agent: ";
/// The program whose `agent hook` receives the reports. Unset or empty means no reports.
const HOOK_PROGRAM_ENV: &str = "MASSORCA_BIN";
/// The credential home. `<home>/token.json` being a file means credentials were found.
const CREDENTIAL_HOME_ENV: &str = "FAKE_AGENT_HOME";
const CREDENTIAL_FILE: &str = "token.json";
/// Comma-separated variable names whose state (`set`, `empty` or `unset`) is printed at start, never their values.
const PROBE_ENV: &str = "FAKE_AGENT_PROBE_ENV";
/// Names whose values the agent prints. Tests list non-secret variables only.
const SHOW_ENV: &str = "FAKE_AGENT_SHOW_ENV";
/// Comma-separated `NAME=VALUE` pairs: start prints `env NAME foreign` when the variable holds VALUE, else `env NAME own`
/// (decision 0160), so a test can see that an inherited value did not reach the run. Never a value.
const PROBE_FOREIGN_ENV: &str = "FAKE_AGENT_PROBE_FOREIGN";
/// Set to `1`, a run started with `--resume <ID>` prints the vendor's "no conversation" line and exits 1, as a CLI whose
/// saved conversation is gone (decision 0160).
const RESUME_MISSING_ENV: &str = "FAKE_AGENT_RESUME_MISSING";
/// The content of each file that `write:<name>` creates before committing it.
const WRITTEN_CONTENT: &str = "written by fake agent\n";
/// Set to `1`, start prints `path first massorca` when the first `PATH` entry is the folder of `MASSORCA_BIN`, else
/// `path first other` (decision 0161). Never a path.
const PRINT_PATH_ENV: &str = "FAKE_AGENT_PRINT_PATH";
/// What start looks for in `--instructions`: it prints `instructions delegate` when the text names it, else
/// `instructions other`. Never the text.
const DELEGATE_COMMAND: &str = "massorca agent delegate";
/// Set to `1`, `--help` leaves `--instructions` out, as a CLI too old for the instruction channel.
const HELP_WITHOUT_INSTRUCTIONS_ENV: &str = "FAKE_AGENT_HELP_WITHOUT_INSTRUCTIONS";
/// Names a file `--help` appends a line to on each run.
const HELP_MARKER_ENV: &str = "FAKE_AGENT_HELP_MARKER";
/// Comma-separated flags `--help` lists after its usage, as a CLI lists the flags it takes (decision 0167): a test picks the
/// optional arguments of a one-shot run that the listing names.
const HELP_FLAGS_ENV: &str = "FAKE_AGENT_HELP_FLAGS";
/// Comma-separated values `--help` lists as the choices of `--permission-mode`, the way the vendor's help does. Unset, the
/// option is not listed (decision 0164).
const HELP_PERMISSION_CHOICES_ENV: &str = "FAKE_AGENT_HELP_PERMISSION_CHOICES";
/// Set to `1`, `--help` exits 1 and prints nothing, as a CLI whose help cannot be read (decision 0164).
const HELP_FAILS_ENV: &str = "FAKE_AGENT_HELP_FAILS";
/// The exit code of the `crash` command.
const CRASH_EXIT_CODE: u8 = 3;
/// Set to `1`, start prints `home <directory name>` (decision 0059): the account tests use it, other runs print nothing
/// extra.
const PRINT_HOME_ENV: &str = "FAKE_AGENT_PRINT_HOME";
/// Set to `<file>:<key>`, start prints `state <key> present` when `<home>/<file>` is a JSON object with that top-level
/// key, else `state <key> absent` (decision 0099). Never the value.
const PRINT_STATE_ENV: &str = "FAKE_AGENT_PRINT_STATE";
/// Set to `1`, `login` exits 1 without writing the token (decision 0059).
const LOGIN_FAIL_ENV: &str = "FAKE_AGENT_LOGIN_FAIL";
/// Set to `1`, `login` never finishes (decision 0059): the sign-in terminal stays open.
const LOGIN_HANG_ENV: &str = "FAKE_AGENT_LOGIN_HANG";
/// Set to `1`, `login` writes an expired token, so the check that follows reports expired.
const LOGIN_EXPIRED_ENV: &str = "FAKE_AGENT_LOGIN_EXPIRED";
/// Set to `1`, `login` writes its token and then never finishes: a sign-in whose login is done but whose terminal is left open.
const LOGIN_HANG_AFTER_TOKEN_ENV: &str = "FAKE_AGENT_LOGIN_HANG_AFTER_TOKEN";
/// Names a file that `logout` writes outside the home, so a test can see that the sign-out ran.
const LOGOUT_MARKER_ENV: &str = "FAKE_AGENT_LOGOUT_MARKER";
/// Set to `1`, `logout` never finishes once it has written its marker, so a sign-out is still running when a test looks.
const LOGOUT_HANG_ENV: &str = "FAKE_AGENT_LOGOUT_HANG";
/// The token `login` writes when it is told to expire it.
const EXPIRED_LOGIN_TOKEN: &str = r#"{"fake":true,"expired":true}"#;
/// What `login` writes into the token file.
const FAKE_LOGIN_TOKEN: &str = r#"{"fake":true}"#;
/// A token containing this is expired: `whoami` then reports `expired`.
const EXPIRED_MARK: &str = r#""expired":true"#;
/// A token containing this is unreachable: `whoami` exits 2 without the word `expired`, as a check that cannot reach its vendor.
const OFFLINE_MARK: &str = r#""offline":true"#;
/// The identity `whoami` reports for a token that names none.
const DEFAULT_IDENTITY: &str = "fake@example.com";

/// A stdin line starting with this switches the permission mode; the rest of the line is the mode.
const MODE_SWITCH: &str = "/mode ";
/// A stdin line starting with this switches the model; the rest of the line is the model (decision 0171).
const MODEL_SWITCH: &str = "/model ";
/// A stdin line of exactly this text toggles fast mode (decision 0171).
const FAST_TOGGLE: &str = "/fast";
/// Names a file the `chat` mode waits for after the first part of each reply, so a test can subscribe in between.
const CHAT_GO_FILE_ENV: &str = "FAKE_CHAT_GO_FILE";
/// Set to `1`, the `chat` mode never reads its input, as a CLI that is stuck.
const CHAT_DEAF_ENV: &str = "FAKE_CHAT_DEAF";
/// How long the `chat` mode waits for that file before it replies anyway.
const CHAT_GO_WAIT: Duration = Duration::from_secs(60);
/// What `--version` prints; `2.1.330 (Claude Code)` when unset.
const VERSION_ENV: &str = "FAKE_CLAUDE_VERSION";
/// The script of frames the `-p` mode plays: one JSON value per line.
const CLAUDE_SCRIPT_ENV: &str = "FAKE_CLAUDE_SCRIPT";
/// The script a `-p` run started with `--resume` plays instead, when set.
const CLAUDE_RESUME_SCRIPT_ENV: &str = "FAKE_CLAUDE_RESUME_SCRIPT";
/// A file the `-p` mode appends each line of its standard input to, so a test can see what reached the CLI.
const CLAUDE_STDIN_LOG_ENV: &str = "FAKE_CLAUDE_STDIN_LOG";
/// A file the `-p` mode appends its arguments to, as one JSON array per run.
const CLAUDE_ARGS_LOG_ENV: &str = "FAKE_CLAUDE_ARGS_LOG";

/// The script of messages the `app-server` mode plays after a `thread/start`: one JSON value per line.
const CODEX_SCRIPT_ENV: &str = "FAKE_CODEX_SCRIPT";
/// The script the `app-server` mode plays after a `thread/resume` instead.
const CODEX_RESUME_SCRIPT_ENV: &str = "FAKE_CODEX_RESUME_SCRIPT";
/// A file the `app-server` mode appends each line of its standard input to.
const CODEX_STDIN_LOG_ENV: &str = "FAKE_CODEX_STDIN_LOG";
/// A file the `app-server` mode appends its arguments to, as one JSON array per run.
const CODEX_ARGS_LOG_ENV: &str = "FAKE_CODEX_ARGS_LOG";
/// A file holding the `result` the app-server mode answers `model/list` with (decision 0166, amendment); without it the
/// answer lists no models.
const CODEX_MODELS_ENV: &str = "FAKE_CODEX_MODELS";
/// The number of models one `model/list` page holds; without it the whole document is one page (decision 0166, amendment).
const CODEX_PAGE_SIZE_ENV: &str = "FAKE_CODEX_PAGE_SIZE";
/// A line the app-server mode writes to standard error when it starts, the way a log line of the real CLI reads.
const CODEX_STDERR_ENV: &str = "FAKE_CODEX_STDERR";
/// The id of the thread a `thread/start` opens; `thr-fake` when unset.
const CODEX_THREAD_ENV: &str = "FAKE_CODEX_THREAD";

/// The lines of standard input, read as they arrive.
type Input = io::Lines<io::StdinLock<'static>>;

fn main() -> ExitCode {
    // The sign-in and check of an account (decision 0059) are subcommands: `login` and `whoami`, run in the account home.
    match env::args().nth(1).as_deref() {
        Some("login") => return login(),
        Some("whoami") => return whoami(),
        Some("whoami-json") => return whoami_json(),
        Some("logout") => return logout(),
        Some("hang") => return hang(),
        Some("dev-server") => return dev_server(),
        Some("hang-child") => return hang_child(),
        Some("chat") => return chat(),
        Some("gentle-shell") => return gentle_shell(),
        Some("acp") => return antigravity_acp(),
        Some("--") if env::args().skip(2).take(2).eq(["--mode", "rpc"]) => {
            return gentle_shell_rpc();
        }
        Some("app-server") => return codex_app_server(),
        Some("models") => return models(),
        Some("--list-models") => return pi_models(),
        // Print mode is the title one-shot (it asks for text output), a chat run (it asks for partial messages) or the
        // model listing (decision 0166).
        Some("-p") if prints_text() => return oneshot(),
        Some("-p") if env::args().any(|arg| arg == "--include-partial-messages") => {
            return claude_stream();
        }
        Some("-p") => return claude_models(),
        Some("--help") => return help(),
        Some("--version") => return version(),
        _ => {}
    }
    let arguments = Arguments::parse(env::args().skip(1));
    if let Some(id) = &arguments.resume
        && env::var_os(RESUME_MISSING_ENV).is_some_and(|value| value == "1")
    {
        say(&format!("No conversation found with session ID: {id}"));
        return ExitCode::from(1);
    }
    read_keys_as_typed();
    let agent = Agent::new(&arguments);
    let mut fast = arguments.settings.as_deref().is_some_and(fast_mode_on);
    let mut input: Input = io::stdin().lock().lines();
    agent.start(&arguments);
    if let Some(prompt) = &arguments.prompt
        && let Flow::Finish(code) = agent.handle_prompt(prompt, &mut input)
    {
        return code;
    }
    while let Some(line) = next_line(&mut input) {
        match line.as_str() {
            "" => {}
            "exit" => {
                say("bye");
                return ExitCode::SUCCESS;
            }
            "crash" => return ExitCode::from(CRASH_EXIT_CODE),
            text if text.starts_with(MODE_SWITCH) => {
                say(&format!(
                    "mode switched {}",
                    text[MODE_SWITCH.len()..].trim()
                ));
            }
            text if text.starts_with(MODEL_SWITCH) => {
                say(&format!(
                    "model switched {}",
                    text[MODEL_SWITCH.len()..].trim()
                ));
            }
            FAST_TOGGLE => {
                fast = !fast;
                say(&format!("fast toggled {}", if fast { "on" } else { "off" }));
            }
            text => {
                if let Flow::Finish(code) = agent.handle_prompt(text, &mut input) {
                    return code;
                }
            }
        }
    }
    ExitCode::SUCCESS
}

/// The command line: `[--session-id <ID>] [--resume <ID>] [--fork <ID>] [--prompt <TEXT>] [--mode <ID>]
/// [--model <ID>] [--effort <LEVEL>] [--query=<TEXT>] [PROMPT WORDS...]`. The flags
/// count only before the first prompt word; every later word belongs to the prompt. `--query=<TEXT>` is the startup
/// query of a kind with the `startup-query` prompt mode (0054): the agent takes it as its prompt, as if it were typed.
#[derive(Debug, Default)]
struct Arguments {
    session_id: Option<String>,
    resume: Option<String>,
    /// `--fork <ID>`: a copy of conversation `ID` under a new id (decision 0168), which the run's reports carry.
    fork: Option<String>,
    mode: Option<String>,
    /// `--model <ID>` and `--effort <LEVEL>`, the flags a kind declares for a session's model and effort (decision 0094).
    model: Option<String>,
    effort: Option<String>,
    /// `--instructions <TEXT>` or codex's `-c developer_instructions="<TEXT>"`, the channels a test kind declares for
    /// MassOrca's per-launch instructions (decisions 0161, 0192).
    instructions: Option<String>,
    /// `--settings <TEXT>`, the settings object a kind declares for fast mode (decision 0165), read as JSON.
    settings: Option<String>,
    prompt: Option<String>,
}

/// The prefix of the startup query argument.
const QUERY_PREFIX: &str = "--query=";

/// The `-c` setting codex reads the reasoning effort from (decision 0094).
const REASONING_EFFORT_CONFIG: &str = "model_reasoning_effort=";
/// The `-c` setting codex reads MassOrca's instructions from, as a quoted TOML string (decision 0192); read like
/// `--instructions`.
const DEVELOPER_INSTRUCTIONS_CONFIG: &str = "developer_instructions=";

impl Arguments {
    fn parse(mut args: impl Iterator<Item = String>) -> Self {
        let mut parsed = Self::default();
        let mut words = Vec::new();
        let mut query = None;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--session-id" if words.is_empty() => parsed.session_id = args.next(),
                // Antigravity resumes a conversation with `--conversation <ID>` (alias -r), as the vendor CLI spells it.
                "--resume" | "--conversation" if words.is_empty() => parsed.resume = args.next(),
                "--fork" if words.is_empty() => parsed.fork = args.next(),
                // The `flag` prompt mode of a test kind (0054): the next argument is the whole prompt.
                "--prompt" if words.is_empty() => query = args.next(),
                "--mode" | "--permission-mode" if words.is_empty() => parsed.mode = args.next(),
                "--model" if words.is_empty() => parsed.model = args.next(),
                "--effort" if words.is_empty() => parsed.effort = args.next(),
                "--instructions" if words.is_empty() => parsed.instructions = args.next(),
                "--settings" if words.is_empty() => parsed.settings = args.next(),
                // Codex's spellings of the model and the effort (decision 0094); other `-c` settings pass unread.
                "-m" if words.is_empty() => parsed.model = args.next(),
                "-c" if words.is_empty() => {
                    let setting = args.next().unwrap_or_default();
                    if let Some(level) = setting.strip_prefix(REASONING_EFFORT_CONFIG) {
                        parsed.effort = Some(level.to_owned());
                    } else if let Some(text) = setting
                        .strip_prefix(DEVELOPER_INSTRUCTIONS_CONFIG)
                        .and_then(|value| value.strip_prefix('"'))
                        .and_then(|value| value.strip_suffix('"'))
                    {
                        parsed.instructions = Some(text.to_owned());
                    }
                }
                text if words.is_empty() && text.starts_with(QUERY_PREFIX) => {
                    query = Some(text[QUERY_PREFIX.len()..].to_owned());
                }
                _ => words.push(arg),
            }
        }
        parsed.prompt = if words.is_empty() {
            query
        } else {
            Some(words.join(" "))
        };
        parsed
    }
}

/// Whether a `--settings` object turns `fastMode` on (decision 0165).
fn fast_mode_on(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|settings| settings.get("fastMode").and_then(Value::as_bool))
        == Some(true)
}

/// What the agent does after a prompt: keep reading input, or finish with an exit code.
enum Flow {
    Next,
    Finish(ExitCode),
}

struct Agent {
    /// The id hook payloads carry: the resumed one, else the one given at start.
    session: Option<String>,
    /// The program that receives hook reports; `None` when `MASSORCA_BIN` is unset.
    hook_program: Option<OsString>,
    /// The working directory, where `write:<name>` creates and commits files.
    cwd: PathBuf,
}

impl Agent {
    fn new(arguments: &Arguments) -> Self {
        Self {
            session: arguments
                .resume
                .clone()
                .or_else(|| arguments.fork.as_deref().map(forked_id))
                .or_else(|| arguments.session_id.clone()),
            hook_program: env::var_os(HOOK_PROGRAM_ENV).filter(|program| !program.is_empty()),
            cwd: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    /// Prints the banner and the session lines, then reports the start.
    fn start(&self, arguments: &Arguments) {
        say("ready");
        if let Some(id) = &arguments.session_id {
            say(&format!("session {id}"));
        }
        if let Some(id) = &arguments.resume {
            say(&format!("resumed {id}"));
        }
        if let Some(id) = &arguments.fork {
            say(&format!("forked {id} as {}", forked_id(id)));
        }
        if let Some(mode) = &arguments.mode {
            say(&format!("mode {mode}"));
        }
        if let Some(model) = &arguments.model {
            say(&format!("model {model}"));
        }
        if let Some(effort) = &arguments.effort {
            say(&format!("effort {effort}"));
        }
        if arguments.settings.as_deref().is_some_and(fast_mode_on) {
            say("fast mode on");
        }
        // The launch settings the start passed, as the vendor received them (decision 0211).
        if let Some(text) = &arguments.settings {
            say(&format!("settings {text}"));
        }
        if let Some(text) = &arguments.instructions {
            say(if text.contains(DELEGATE_COMMAND) {
                "instructions delegate"
            } else {
                "instructions other"
            });
        }
        if env::var_os(PRINT_PATH_ENV).is_some_and(|value| value == "1") {
            say(if massorca_first_on_path() {
                "path first massorca"
            } else {
                "path first other"
            });
        }
        say(if credentials_found() {
            "credentials found"
        } else {
            "credentials missing"
        });
        if env::var_os(PRINT_HOME_ENV).is_some_and(|value| value == "1") {
            say(&format!("home {}", home_name()));
        }
        if let Some((file, key)) = env::var(PRINT_STATE_ENV)
            .ok()
            .as_deref()
            .and_then(|value| value.split_once(':'))
        {
            let present = credential_home()
                .and_then(|home| fs::read(home.join(file)).ok())
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|state| state.get(key).is_some());
            say(&format!(
                "state {key} {}",
                if present { "present" } else { "absent" }
            ));
        }
        for name in listed_env(PROBE_ENV) {
            say(&format!("env {name} {}", env_state(&name)));
        }
        for name in listed_env(SHOW_ENV) {
            say(&format!("value {name} {}", env_value(&name)));
        }
        // Whether the first prompt came on the command line, so a test can tell it from one typed after start.
        if arguments.prompt.is_some() {
            say("prompt at launch");
        }
        for (name, foreign) in probed_foreign() {
            let held = env::var_os(&name).is_some_and(|value| value == foreign.as_str());
            say(&format!(
                "env {name} {}",
                if held { "foreign" } else { "own" }
            ));
        }
        self.hook("start", None);
    }

    /// Handles one prompt, reading the further lines it needs from `input`.
    fn handle_prompt(&self, text: &str, input: &mut Input) -> Flow {
        self.hook("prompt", None);
        say(&format!("working on {}", shown(text)));
        if text.contains("hold") {
            say("holding");
            loop {
                match next_line(input) {
                    None => return Flow::Finish(ExitCode::SUCCESS),
                    Some(line) if line == "release" => break,
                    Some(_) => {}
                }
            }
            say("released");
        }
        if text.contains("ask:") {
            self.hook("ask", None);
            say("question: may I continue? (yes/no)");
            let answer = loop {
                match next_line(input) {
                    None => return Flow::Finish(ExitCode::SUCCESS),
                    Some(line) if !line.is_empty() => break line,
                    Some(_) => {}
                }
            };
            if answer != "yes" {
                self.hook("fail", Some("declined".to_owned()));
                say("declined");
                return Flow::Next;
            }
            self.hook("prompt", None);
        }
        for word in text.split_whitespace() {
            if let Some(name) = word
                .strip_prefix("write:")
                .filter(|name| is_file_name(name))
            {
                self.write_and_commit(name);
            }
        }
        if text.contains("fail") {
            self.hook("fail", Some(format!("failed: {text}")));
            say(&format!("failed {text}"));
        } else {
            self.hook("stop", Some(format!("done: {text}")));
            say(&format!("done {text}"));
        }
        Flow::Next
    }

    /// Writes `<cwd>/<name>` and commits that one file. A failure at either step prints `commit failed`.
    fn write_and_commit(&self, name: &str) {
        let written = fs::write(self.cwd.join(name), WRITTEN_CONTENT).is_ok();
        let message = format!("fake agent: {name}");
        let committed = written
            && self.git(&["add", "--", name])
            && self.git(&[
                "-c",
                "user.name=Fake",
                "-c",
                "user.email=fake@example.invalid",
                "commit",
                "-q",
                "-m",
                &message,
            ]);
        if committed {
            say(&format!("committed {name}"));
        } else {
            say(&format!("commit failed {name}"));
        }
    }

    /// Runs git in the working directory and reports whether it succeeded. Its output is discarded.
    fn git(&self, args: &[&str]) -> bool {
        massorca_process::command("git")
            .args(args)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Sends one report to `massorca agent hook <event> <payload>` and waits for it to finish.
    /// Its exit status, its output and a failure to start are all ignored: a status problem never stops the agent.
    fn hook(&self, event: &str, result: Option<String>) {
        let Some(program) = &self.hook_program else {
            return;
        };
        let mut payload = Map::new();
        if let Some(session) = &self.session {
            payload.insert("session_id".to_owned(), Value::String(session.clone()));
        }
        if let Some(result) = result {
            payload.insert("result".to_owned(), Value::String(result));
        }
        let _ = massorca_process::command(program)
            .args(["agent", "hook", event])
            .arg(Value::Object(payload).to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// The id a fork of conversation `source` gets (decision 0168): new, and unique per run.
fn forked_id(source: &str) -> String {
    format!("{source}-fork-{}", std::process::id())
}

/// The longest prompt `working on` prints whole, lines and all, so a multi-line prompt shows its lines on the screen.
const SHOWN_PROMPT_CHARS: usize = 1000;

/// A prompt as `working on` prints it: whole when short, else its first characters and its byte length, so a long
/// prompt keeps the screen readable.
fn shown(text: &str) -> String {
    if text.chars().count() <= SHOWN_PROMPT_CHARS {
        return text.to_owned();
    }
    let start: String = text.chars().take(40).collect();
    format!("{start}... ({} bytes)", text.len())
}

/// Prints one line with the agent prefix and flushes it.
fn say(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{PREFIX}{text}");
    let _ = out.flush();
}

/// Names the file a one-shot run writes its working folder and the presence of each run identity variable to.
const ONESHOT_REPORT_ENV: &str = "FAKE_AGENT_ONESHOT_REPORT";
/// The variables a MassOrca run carries; the one-shot report states whether each is set, never its value.
const RUN_IDENTITY_NAMES: [&str; 3] = [
    "MASSORCA_AGENT_SESSION",
    "MASSORCA_AGENT_TOKEN",
    "MASSORCA_AGENT_KIND",
];

/// Whether the arguments ask for text output (`--output-format text`), as the title one-shot does.
fn prints_text() -> bool {
    env::args()
        .collect::<Vec<String>>()
        .windows(2)
        .any(|pair| pair[0] == "--output-format" && pair[1] == "text")
}

/// The one-shot form of a chat title (decision 0167): `-p <prompt> [--fake-mode <mode>]` prints one reply and exits. The
/// mode says what it prints: `say:<text>` prints `<text>`, `exit:<code>` exits with that code and prints nothing, `empty`
/// prints nothing and exits 0, `hang` never ends, `fail-then-say:<text>` exits 1 on the first run and prints `<text>` on a
/// later one (a run is later when its report already exists). Without a mode it prints `Fake title`. It writes the report first.
fn oneshot() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let mode = args
        .windows(2)
        .find(|pair| pair[0] == "--fake-mode")
        .map_or("say:Fake title", |pair| pair[1].as_str());
    let report = env::var_os(ONESHOT_REPORT_ENV).filter(|path| !path.is_empty());
    let later_run = report
        .as_deref()
        .is_some_and(|path| Path::new(path).exists());
    if let Some(report) = report {
        write_oneshot_report(Path::new(&report), &args);
    }
    if let Some(text) = mode.strip_prefix("fail-then-say:") {
        if !later_run {
            return ExitCode::from(1);
        }
        reply(text);
        return ExitCode::SUCCESS;
    }
    if let Some(text) = mode.strip_prefix("say:") {
        reply(text);
        return ExitCode::SUCCESS;
    }
    if let Some(code) = mode.strip_prefix("exit:") {
        return ExitCode::from(code.parse::<u8>().unwrap_or(1));
    }
    if mode == "empty" {
        return ExitCode::SUCCESS;
    }
    if mode == "hang" {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    ExitCode::from(2)
}

/// Prints the reply of a one-shot run, unprefixed, and flushes it.
fn reply(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

/// Writes the run's working folder, the arguments it was started with and whether each run identity variable is set. Never a
/// value of a run identity variable.
fn write_oneshot_report(path: &Path, args: &[String]) {
    let identity: Map<String, Value> = RUN_IDENTITY_NAMES
        .iter()
        .map(|name| {
            let state = if env::var_os(name).is_some() {
                "set"
            } else {
                "unset"
            };
            ((*name).to_owned(), Value::String(state.to_owned()))
        })
        .collect();
    let cwd = env::current_dir()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    let argv: Vec<Value> = args
        .iter()
        .skip(1)
        .map(|arg| Value::String(arg.clone()))
        .collect();
    let mut report = Map::new();
    report.insert("cwd".to_owned(), Value::String(cwd));
    report.insert("argv".to_owned(), Value::Array(argv));
    report.insert("run_identity".to_owned(), Value::Object(identity));
    let _ = fs::write(path, Value::Object(report).to_string());
}

/// Whether `<CREDENTIAL_HOME_ENV>/token.json` is a file. Only the presence is reported.
fn credentials_found() -> bool {
    env::var_os(CREDENTIAL_HOME_ENV)
        .filter(|home| !home.is_empty())
        .is_some_and(|home| Path::new(&home).join(CREDENTIAL_FILE).is_file())
}

/// The sign-in: writes the fake token into the credential home and exits 0; with `FAKE_AGENT_LOGIN_FAIL=1` it exits 1
/// without writing.
fn login() -> ExitCode {
    if env::var_os(LOGIN_FAIL_ENV).is_some_and(|value| value == "1") {
        say("login failed");
        return ExitCode::from(1);
    }
    if env::var_os(LOGIN_HANG_ENV).is_some_and(|value| value == "1") {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    let Some(home) = credential_home() else {
        say("no credential home");
        return ExitCode::from(1);
    };
    let token = if env::var_os(LOGIN_EXPIRED_ENV).is_some_and(|value| value == "1") {
        EXPIRED_LOGIN_TOKEN
    } else {
        FAKE_LOGIN_TOKEN
    };
    match fs::write(home.join(CREDENTIAL_FILE), token) {
        Ok(()) => {
            say("signed in");
            if env::var_os(LOGIN_HANG_AFTER_TOKEN_ENV).is_some_and(|value| value == "1") {
                loop {
                    thread::sleep(Duration::from_secs(3600));
                }
            }
            ExitCode::SUCCESS
        }
        Err(_) => {
            say("login failed");
            ExitCode::from(1)
        }
    }
}

/// A credential the vendor would read from the environment (an API key or token). When `FAKE_AGENT_AMBIENT_TOKEN` is
/// set and not empty, the check reports signed in whatever the home holds.
const AMBIENT_TOKEN_ENV: &str = "FAKE_AGENT_AMBIENT_TOKEN";
const AMBIENT_IDENTITY: &str = "ambient@example.com";

/// The check: prints `signed in as <identity>` and exits 0 when the token exists and is not expired; otherwise prints
/// `expired` and exits 1. A token's `email` names its identity; the default identity is used otherwise.
/// Set to a file, each listing appends a line to it, so a test can count the vendor calls (decision 0166).
const LISTING_COUNT_ENV: &str = "FAKE_AGENT_MODELS_COUNT";
/// Set to any value, a listing exits 3 without a model: a vendor CLI that fails.
const LISTING_FAIL_ENV: &str = "FAKE_AGENT_MODELS_FAIL";
/// Set to any value, a listing sleeps far past any test's time limit: a vendor CLI that hangs.
const LISTING_HANG_ENV: &str = "FAKE_AGENT_MODELS_HANG";
/// The token's field that names the account's models, as `id:label` strings, or `id:label:resolved` where `resolved` is
/// the model id the vendor says the alias runs now (a Claude listing's `resolvedModel`).
const LISTING_FIELD: &str = "listing";

/// `models`: the account's listing as `id<TAB>label` lines, the shape of `agy models` (decision 0166).
fn models() -> ExitCode {
    count_listing();
    if env::var_os(LISTING_HANG_ENV).is_some() {
        thread::sleep(Duration::from_secs(120));
    }
    if env::var_os(LISTING_FAIL_ENV).is_some() {
        return ExitCode::from(3);
    }
    let mut out = io::stdout().lock();
    match listing_from_home() {
        Some(models) => {
            for (id, label, _) in models {
                let _ = writeln!(out, "{id}\t{label}");
            }
        }
        None => {
            let _ = writeln!(out, "nothing a listing can read");
        }
    }
    ExitCode::SUCCESS
}

/// Set to a file, each `--list-models` run appends a line to it, so a test can count the runs (decision 0166, amendment).
const PI_RUNS_ENV: &str = "FAKE_AGENT_PI_RUNS";
/// Set to a file, `--list-models` prints the file's text: the preamble and the table a Gentle Shell CLI prints.
const PI_OUTPUT_ENV: &str = "FAKE_AGENT_PI_OUTPUT";
/// Set to any value, `--list-models` exits 1 after its output: a setup that failed.
const PI_EXIT_FAIL_ENV: &str = "FAKE_AGENT_PI_EXIT_FAIL";
/// Set to a number of milliseconds, `--list-models` waits that long before it prints, as a run that provisions first does.
const PI_DELAY_ENV: &str = "FAKE_AGENT_PI_DELAY_MS";

/// `--list-models`: prints the output file's text and counts the run (decision 0166, amendment).
fn pi_models() -> ExitCode {
    append_to(PI_RUNS_ENV, "run");
    if let Some(millis) = env::var(PI_DELAY_ENV)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        thread::sleep(Duration::from_millis(millis));
    }
    if let Some(text) = env::var_os(PI_OUTPUT_ENV).and_then(|path| fs::read_to_string(path).ok()) {
        let _ = io::stdout().lock().write_all(text.as_bytes());
    }
    if env::var_os(PI_EXIT_FAIL_ENV).is_some() {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

/// `-p` with stream-json input: the `list_models` control request is answered with the account's listing, the shape the
/// Claude CLI answers with (decision 0166). Any other request prints nothing.
fn claude_models() -> ExitCode {
    count_listing();
    let mut request = String::new();
    let _ = io::stdin().read_to_string(&mut request);
    if !request.contains("list_models") {
        return ExitCode::SUCCESS;
    }
    let response = match listing_from_home() {
        Some(models) => {
            let rows: Vec<Value> = models
                .iter()
                .map(|(id, label, resolved)| {
                    let mut row = serde_json::json!({ "value": id, "displayName": label, "supportsEffort": false });
                    if let Some(resolved) = resolved {
                        row["resolvedModel"] = Value::from(resolved.as_str());
                    }
                    row
                })
                .collect();
            serde_json::json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": "massorca-model-discovery",
                    "response": { "models": rows }
                }
            })
        }
        None => serde_json::json!({
            "type": "control_response",
            "response": { "subtype": "error" }
        }),
    };
    let _ = writeln!(io::stdout().lock(), "{response}");
    ExitCode::SUCCESS
}

/// The listing the account's token names, as `(id, label, resolved)` rows; `None` when there is no home, token or
/// listing.
fn listing_from_home() -> Option<Vec<(String, String, Option<String>)>> {
    let home = PathBuf::from(env::var_os(CREDENTIAL_HOME_ENV)?);
    let token: Value =
        serde_json::from_str(&fs::read_to_string(home.join(CREDENTIAL_FILE)).ok()?).ok()?;
    token[LISTING_FIELD]
        .as_array()?
        .iter()
        .map(|entry| {
            let mut parts = entry.as_str()?.splitn(3, ':');
            let (id, label) = (parts.next()?, parts.next()?);
            Some((
                id.to_owned(),
                label.to_owned(),
                parts.next().map(str::to_owned),
            ))
        })
        .collect()
}

/// Appends a line to the file `LISTING_COUNT_ENV` names, when it is set.
fn count_listing() {
    if let Some(path) = env::var_os(LISTING_COUNT_ENV)
        && let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(file, "listed");
    }
}

fn whoami() -> ExitCode {
    if env::var_os(AMBIENT_TOKEN_ENV).is_some_and(|value| !value.is_empty()) {
        let _ = writeln!(io::stdout().lock(), "signed in as {AMBIENT_IDENTITY}");
        return ExitCode::SUCCESS;
    }
    let token =
        credential_home().and_then(|home| fs::read_to_string(home.join(CREDENTIAL_FILE)).ok());
    match token {
        Some(text) if text.contains(OFFLINE_MARK) => {
            let _ = writeln!(io::stdout().lock(), "unreachable");
            ExitCode::from(2)
        }
        Some(text) if !text.contains(EXPIRED_MARK) => {
            let identity = email_of(&text).unwrap_or_else(|| DEFAULT_IDENTITY.to_owned());
            let _ = writeln!(io::stdout().lock(), "signed in as {identity}");
            ExitCode::SUCCESS
        }
        Some(_) => {
            let _ = writeln!(io::stdout().lock(), "expired");
            ExitCode::from(1)
        }
        // No token at all: a home with nothing in it is not signed in, and is not an expired login.
        None => {
            let _ = writeln!(io::stdout().lock(), "not signed in");
            ExitCode::from(1)
        }
    }
}

/// A JSON check, as `claude auth status --json` prints one (decision 0098): `{"loggedIn", "email", "orgName"}`. The email
/// is the token's (or the default identity), the organisation its `"org"` field (or `null`); a token containing
/// `"loggedOut":true` prints `{"loggedIn": false}` and still exits 0. No token prints `{"loggedIn": false}` and exits 1.
fn whoami_json() -> ExitCode {
    let token =
        credential_home().and_then(|home| fs::read_to_string(home.join(CREDENTIAL_FILE)).ok());
    let (status, code) = match token {
        Some(text) if text.contains(r#""loggedOut":true"#) => {
            (serde_json::json!({ "loggedIn": false }), ExitCode::SUCCESS)
        }
        Some(text) => {
            let email = email_of(&text).unwrap_or_else(|| DEFAULT_IDENTITY.to_owned());
            let org = text
                .split("\"org\":\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .map(str::to_owned);
            (
                serde_json::json!({ "loggedIn": true, "email": email, "orgName": org }),
                ExitCode::SUCCESS,
            )
        }
        None => (serde_json::json!({ "loggedIn": false }), ExitCode::from(1)),
    };
    let _ = writeln!(io::stdout().lock(), "{status:#}");
    code
}

/// The credential home, when the variable names one.
fn credential_home() -> Option<PathBuf> {
    env::var_os(CREDENTIAL_HOME_ENV)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// The directory name of the credential home: an account id, never a path. `none` when there is no home.
fn home_name() -> String {
    credential_home()
        .and_then(|home| {
            home.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "none".to_owned())
}

/// The value of the `email` field of a token, when it has one.
fn email_of(text: &str) -> Option<String> {
    text.split("\"email\":\"")
        .nth(1)?
        .split('"')
        .next()
        .map(str::to_owned)
}

/// `--help`: prints the options, `--instructions` among them unless [`HELP_WITHOUT_INSTRUCTIONS_ENV`] is `1`, and
/// appends a line to the file [`HELP_MARKER_ENV`] names, so a test can count the probes (decision 0161).
fn help() -> ExitCode {
    if let Some(marker) = env::var_os(HELP_MARKER_ENV).filter(|path| !path.is_empty())
        && let Ok(mut file) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(marker)
    {
        let _ = writeln!(file, "help");
    }
    if env::var_os(HELP_FAILS_ENV).is_some_and(|value| value == "1") {
        return ExitCode::from(1);
    }
    let mut text = String::from(
        "Usage: massorca-fake-agent [OPTIONS] [PROMPT]
  --session-id <ID>
  --resume <ID>
  --mode <ID>
  -c, --config <KEY=VALUE>
",
    );
    if env::var_os(HELP_WITHOUT_INSTRUCTIONS_ENV).is_none_or(|value| value != "1") {
        text.push_str(
            "  --instructions <TEXT>
",
        );
    }
    if let Some(flags) = env::var_os(HELP_FLAGS_ENV) {
        for flag in flags
            .to_string_lossy()
            .split(',')
            .filter(|flag| !flag.is_empty())
        {
            text.push_str("  ");
            text.push_str(flag);
            text.push('\n');
        }
    }
    if let Some(choices) = env::var_os(HELP_PERMISSION_CHOICES_ENV) {
        let listed: Vec<String> = choices
            .to_string_lossy()
            .split(',')
            .map(|choice| format!("\"{}\"", choice.trim()))
            .collect();
        text.push_str(&format!(
            "  --permission-mode <MODE>  Permission mode (choices: {})\n",
            listed.join(", ")
        ));
    }
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
    ExitCode::SUCCESS
}

/// Whether the first `PATH` entry is the folder of the program `MASSORCA_BIN` names (decision 0161).
fn massorca_first_on_path() -> bool {
    let Some(folder) = env::var_os(HOOK_PROGRAM_ENV)
        .map(PathBuf::from)
        .and_then(|bin| bin.parent().map(Path::to_path_buf))
    else {
        return false;
    };
    env::var_os("PATH")
        .and_then(|path| env::split_paths(&path).next())
        .is_some_and(|first| first == folder)
}

/// The names listed in the variable `variable`, separated by commas.
fn listed_env(variable: &str) -> Vec<String> {
    env::var(variable)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The `NAME=VALUE` pairs of [`PROBE_FOREIGN_ENV`].
fn probed_foreign() -> Vec<(String, String)> {
    env::var(PROBE_FOREIGN_ENV)
        .unwrap_or_default()
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.trim().to_owned(), value.to_owned()))
        .filter(|(name, _)| !name.is_empty())
        .collect()
}

/// Whether a variable is set, set to the empty string, or not set. Its value is never printed.
fn env_state(name: &str) -> &'static str {
    match env::var_os(name) {
        None => "unset",
        Some(value) if value.is_empty() => "empty",
        Some(_) => "set",
    }
}

/// A variable's value in brackets, so an empty value shows; `unset` when it is not set.
fn env_value(name: &str) -> String {
    match env::var_os(name) {
        None => "unset".to_owned(),
        Some(value) => format!("[{}]", value.to_string_lossy()),
    }
}

/// A name made of letters, digits, `.`, `_` and `-`, as `write:<name>` requires.
fn is_file_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The next input line, cleaned. A bracketed paste over several lines is one input, its lines joined with ` / `, as a
/// TUI composer takes a pasted text. `None` at the end of input, or when a line cannot be read.
fn next_line(input: &mut Input) -> Option<String> {
    let first = input.next()?.ok()?;
    if !first.contains(PASTE_START) || first.contains(PASTE_END) {
        return Some(clean(&first));
    }
    let mut lines = vec![clean(&first)];
    while let Some(Ok(line)) = input.next() {
        let last = line.contains(PASTE_END);
        lines.push(clean(&line));
        if last {
            break;
        }
    }
    Some(lines.join(" / "))
}

/// Reads standard input as a TUI does: each line is handed over as its keys arrive. A Unix terminal in line mode holds a
/// line until its end and drops what a line holds past its limit (4095 bytes on Linux), which cut off the end marker of a
/// long bracketed paste (AG-05). Where standard input is not a terminal, or there is no `stty`, nothing changes.
#[cfg(unix)]
fn read_keys_as_typed() {
    let _ = massorca_process::command("stty")
        .args(["-icanon", "min", "1", "time", "0"])
        .stdin(Stdio::inherit())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The Windows console keeps its line mode, which drops a pasted line feed; AG-05 accepts the lines joined either way.
#[cfg(not(unix))]
fn read_keys_as_typed() {}

/// The markers of a bracketed paste (xterm mode 2004).
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

/// Removes a trailing carriage return, the bracketed-paste markers and surrounding whitespace.
fn clean(line: &str) -> String {
    line.strip_suffix('\r')
        .unwrap_or(line)
        .replace("\x1b[200~", "")
        .replace("\x1b[201~", "")
        .trim()
        .to_owned()
}

/// The sign-out (decision 0059): writes the marker `FAKE_AGENT_LOGOUT_MARKER` names, outside the home, and leaves the
/// token alone. Without a marker it does nothing.
fn logout() -> ExitCode {
    if let Some(marker) = env::var_os(LOGOUT_MARKER_ENV).filter(|path| !path.is_empty())
        && fs::write(&marker, "logged out\n").is_err()
    {
        return ExitCode::from(1);
    }
    if env::var_os(LOGOUT_HANG_ENV).is_some_and(|value| value == "1") {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    ExitCode::SUCCESS
}

/// A dev server for the port tests (decision 0131): it listens on a free loopback port, prints its URL as Vite does, and
/// echoes each connection until the other side ends its data, for five minutes.
fn dev_server() -> ExitCode {
    let Ok(listener) = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)) else {
        return ExitCode::FAILURE;
    };
    let Ok(address) = listener.local_addr() else {
        return ExitCode::FAILURE;
    };
    say(&format!(
        "  Local:   http://localhost:{}/app/",
        address.port()
    ));
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(300));
        std::process::exit(0);
    });
    for connection in listener.incoming().flatten() {
        thread::spawn(move || {
            let mut connection = connection;
            if let Ok(mut reader) = connection.try_clone() {
                let _ = io::copy(&mut reader, &mut connection);
                let _ = connection.shutdown(std::net::Shutdown::Write);
            }
        });
    }
    ExitCode::SUCCESS
}

/// A check that never finishes: it starts a child that inherits the same output pipes, and both sleep. A stopped check
/// must take its child with it, or the pipes stay open and its output is never read to the end.
fn hang() -> ExitCode {
    spawn_hang_child();
    hang_child()
}

/// Starts [`hang_child`] with this program's output, and leaves it running.
fn spawn_hang_child() {
    if let Ok(me) = env::current_exe() {
        let _ = massorca_process::command(me)
            .arg("hang-child")
            .stdin(Stdio::null())
            .spawn();
    }
}

/// The structured mode (decision 0101): one JSON object per line on both streams, the dialect core-agents'
/// `TestAdapter` reads. For each `{"type":"user","text":T}` it writes `{"type":"text","id":"a<turn>","text":"echo: "}`,
/// waits for [`CHAT_GO_FILE_ENV`]'s file when it is set, then writes the same id with `T` (an append) and
/// `{"type":"done","outcome":"success"}`. The message `crash` exits with [`CRASH_EXIT_CODE`]; the message `hang` starts a
/// child that keeps the output open and stops reading, so only a kill of the whole tree ends the run; `leave` starts such
/// a child, ends the turn and exits 0, leaving the child behind. An interrupt is noted. Standard error gets one line at
/// start. It exits when its input ends; with [`CHAT_DEAF_ENV`] it never reads it.
fn chat() -> ExitCode {
    let _ = writeln!(io::stderr(), "fake-chat: started");
    if env::var_os(CHAT_DEAF_ENV).is_some_and(|value| value == "1") {
        return hang_child();
    }
    let go_file = env::var_os(CHAT_GO_FILE_ENV).map(PathBuf::from);
    let mut turn = 0_u32;
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let frame: Value = match serde_json::from_str(&line) {
            Ok(frame) => frame,
            Err(_) => {
                emit(&serde_json::json!({ "type": "notice", "text": "unreadable input" }));
                continue;
            }
        };
        match frame["type"].as_str() {
            Some("user") => {
                let text = frame["text"].as_str().unwrap_or_default();
                match text {
                    "crash" => return ExitCode::from(CRASH_EXIT_CODE),
                    "hang" => return hang(),
                    "leave" => {
                        spawn_hang_child();
                        emit(&serde_json::json!({ "type": "done", "outcome": "success" }));
                        return ExitCode::SUCCESS;
                    }
                    _ => {}
                }
                turn += 1;
                let id = format!("a{turn}");
                emit(&serde_json::json!({ "type": "text", "id": id, "text": "echo: " }));
                if let Some(go) = &go_file {
                    wait_for_file(go);
                }
                emit(&serde_json::json!({ "type": "text", "id": id, "text": text }));
                emit(&serde_json::json!({ "type": "done", "outcome": "success" }));
            }
            Some("interrupt") => {
                emit(&serde_json::json!({ "type": "notice", "text": "interrupted" }));
            }
            _ => emit(&serde_json::json!({ "type": "notice", "text": "unknown input" })),
        }
    }
    ExitCode::SUCCESS
}

/// `--version`: a version line as Claude Code prints one.
fn version() -> ExitCode {
    let text = env::var(VERSION_ENV).unwrap_or_else(|_| "2.1.330 (Claude Code)".to_owned());
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{text}");
    let _ = stdout.flush();
    ExitCode::SUCCESS
}

/// Appends `line` to the file `env_name` names, when it is set.
fn append_to(env_name: &str, line: &str) {
    if let Some(path) = env::var_os(env_name).filter(|path| !path.is_empty())
        && let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Whether a line of standard input is what a script's `await` waits for: `user` (a user message), `control_response`
/// (an answer to a permission request) or `interrupt` (an interrupt control request).
fn awaited(wanted: &str, line: &str) -> bool {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return false;
    };
    match wanted {
        "interrupt" => {
            message["type"] == "control_request" && message["request"]["subtype"] == "interrupt"
        }
        other => message["type"] == other,
    }
}

/// The stream-json mode (decision 0101): a stand-in for `claude -p --input-format stream-json --output-format
/// stream-json ...`. It plays [`CLAUDE_SCRIPT_ENV`]'s script (or [`CLAUDE_RESUME_SCRIPT_ENV`]'s when started with
/// `--resume`), one JSON value per line: `{"await":"user"|"control_response"|"interrupt"}` waits for such a line on
/// standard input (an interrupt is answered with a success control response), `{"sleep_ms":N}` waits, and any other
/// line is written to standard output as it is. Every input line is appended to [`CLAUDE_STDIN_LOG_ENV`]'s file and the
/// arguments to [`CLAUDE_ARGS_LOG_ENV`]'s. After the script it reads until its input ends, then exits 0.
fn claude_stream() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    append_to(
        CLAUDE_ARGS_LOG_ENV,
        &Value::from(
            args.iter()
                .map(|arg| Value::from(arg.as_str()))
                .collect::<Vec<_>>(),
        )
        .to_string(),
    );
    let resumed = args.iter().any(|arg| arg == "--resume");
    let script = (resumed)
        .then(|| env::var_os(CLAUDE_RESUME_SCRIPT_ENV))
        .flatten()
        .or_else(|| env::var_os(CLAUDE_SCRIPT_ENV));
    let Some(script) = script.and_then(|path| fs::read_to_string(path).ok()) else {
        let _ = writeln!(io::stderr(), "fake-claude: no script");
        return ExitCode::from(2);
    };
    let (lines, input) = std::sync::mpsc::channel::<String>();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            append_to(CLAUDE_STDIN_LOG_ENV, &line);
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    for step in script.lines().filter(|line| !line.trim().is_empty()) {
        let parsed: Value = serde_json::from_str(step).unwrap_or(Value::Null);
        if let Some(wanted) = parsed["await"].as_str() {
            loop {
                let Ok(line) = input.recv() else {
                    return ExitCode::SUCCESS;
                };
                if awaited(wanted, &line) {
                    if wanted == "interrupt" {
                        let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                        emit(&serde_json::json!({
                            "type": "control_response",
                            "response": { "subtype": "success", "request_id": request["request_id"] }
                        }));
                    }
                    break;
                }
            }
        } else if let Some(wait) = parsed["sleep_ms"].as_u64() {
            thread::sleep(Duration::from_millis(wait));
        } else if let Some(args) = parsed["run_massorca"].as_array() {
            let bin = env::var_os("MASSORCA_BIN").unwrap_or_else(|| OsString::from("massorca"));
            let session_env = env::var("MASSORCA_AGENT_SESSION").unwrap_or_default();
            let cmd_args: Vec<String> = args
                .iter()
                .filter_map(|arg| arg.as_str())
                .map(|arg| {
                    if arg == "$MASSORCA_AGENT_SESSION" {
                        session_env.clone()
                    } else {
                        arg.to_owned()
                    }
                })
                .collect();
            let output = massorca_process::command(&bin)
                .args(&cmd_args)
                .output()
                .expect("run massorca from fake claude");
            let stdout_text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let stderr_text = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let msg_id = parsed["id"].as_str().unwrap_or("exec");
            let text = format!(
                "exec:{}:{}:{}",
                output.status.code().unwrap_or(-1),
                stdout_text,
                stderr_text
            );
            emit(&serde_json::json!({
                "type": "assistant",
                "parent_tool_use_id": null,
                "message": {
                    "id": msg_id,
                    "role": "assistant",
                    "content": [{ "type": "text", "text": text }]
                }
            }));
        } else {
            let mut stdout = io::stdout().lock();
            let _ = writeln!(stdout, "{step}");
            let _ = stdout.flush();
        }
    }
    while input.recv().is_ok() {}
    ExitCode::SUCCESS
}

/// Writes one JSON line to standard output at once.
fn emit(frame: &Value) {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{frame}");
    let _ = stdout.flush();
}

/// Waits until `path` exists, at most [`CHAT_GO_WAIT`].
fn wait_for_file(path: &Path) {
    let deadline = std::time::Instant::now() + CHAT_GO_WAIT;
    while !path.exists() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
}

/// The sleeping half of [`hang`].
fn hang_child() -> ExitCode {
    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}

/// The state of the `app-server` mode: the open thread and the last turn it started.
#[derive(Default)]
struct FakeCodex {
    thread: String,
    turns: u64,
    /// `thread/resume` opened the thread.
    resumed: bool,
}

impl FakeCodex {
    /// Answers a request the mode serves itself: the handshake, the thread, a turn and an interrupt.
    fn serve(&mut self, message: &Value) {
        let id = &message["id"];
        let result = match message["method"].as_str() {
            Some("initialize") => serde_json::json!({ "userAgent": "fake-codex" }),
            Some("thread/start") => {
                self.thread = env::var(CODEX_THREAD_ENV).unwrap_or_else(|_| "thr-fake".to_owned());
                serde_json::json!({ "thread": { "id": self.thread } })
            }
            Some("thread/resume") => {
                self.resumed = true;
                self.thread = message["params"]["threadId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                serde_json::json!({ "thread": { "id": self.thread } })
            }
            Some("turn/start") => {
                self.turns += 1;
                serde_json::json!({ "turn": { "id": format!("turn-{}", self.turns), "status": "inProgress" } })
            }
            Some("turn/interrupt") => serde_json::json!({}),
            Some("model/list") => codex_model_list(message),
            _ => return,
        };
        if !id.is_null() {
            emit(&serde_json::json!({ "id": id, "result": result }));
        }
    }

    /// A script step with `$THREAD` and `$TURN` replaced by the open thread and the last turn.
    fn fill(&self, step: &str) -> String {
        step.replace("$THREAD", &self.thread)
            .replace("$TURN", &format!("turn-{}", self.turns))
    }
}

/// The `result` of `model/list` for the request `message`: the document in the file [`CODEX_MODELS_ENV`] names, or an empty
/// list when it names none or the file cannot be read. With [`CODEX_PAGE_SIZE_ENV`] set, the document's models are served
/// that many at a time, the cursor of a page being the offset of the next one.
fn codex_model_list(message: &Value) -> Value {
    let Some(document) = env::var_os(CODEX_MODELS_ENV)
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return serde_json::json!({ "data": [], "nextCursor": null });
    };
    let Some(size) = env::var(CODEX_PAGE_SIZE_ENV)
        .ok()
        .and_then(|text| text.parse::<usize>().ok())
    else {
        return document;
    };
    let models = document["data"].as_array().cloned().unwrap_or_default();
    let offset = message["params"]["cursor"]
        .as_str()
        .and_then(|cursor| cursor.parse::<usize>().ok())
        .unwrap_or(0);
    let page: Vec<Value> = models.iter().skip(offset).take(size).cloned().collect();
    let next = offset + size;
    let cursor = if next < models.len() {
        Value::from(next.to_string())
    } else {
        Value::Null
    };
    serde_json::json!({ "data": page, "nextCursor": cursor })
}

/// Whether a line of standard input is what an `app-server` script's `await` waits for: a message with that method, or
/// `response` (an answer to a request the script sent).
fn codex_awaited(wanted: &str, message: &Value) -> bool {
    match wanted {
        "response" => message.get("method").is_none() && !message["id"].is_null(),
        method => message["method"] == method,
    }
}

/// The file a script's `{"hold_open":"<name>"}` step names, in the script's folder: the thread's answer waits for it.
fn held_open_gate(script: &str, folder: &Path) -> Option<PathBuf> {
    script.lines().find_map(|line| {
        let step: Value = serde_json::from_str(line).ok()?;
        Some(folder.join(step["hold_open"].as_str()?))
    })
}

/// The app-server mode (decision 0173): a stand-in for `codex app-server`. It answers `initialize`, `thread/start` (with
/// [`CODEX_THREAD_ENV`]'s thread), `thread/resume`, `turn/start` (turns `turn-1`, `turn-2`, ...) and `turn/interrupt`
/// itself as they arrive. Once a thread is open it plays [`CODEX_SCRIPT_ENV`]'s script, or
/// [`CODEX_RESUME_SCRIPT_ENV`]'s after a resume: `{"await":"<method>"|"response"}` waits for such a line,
/// `{"sleep_ms":N}` waits, and any other line is written as it is, with `$THREAD` and `$TURN` filled in. Every input line
/// is appended to [`CODEX_STDIN_LOG_ENV`]'s file and the arguments to [`CODEX_ARGS_LOG_ENV`]'s. After the script it
/// serves requests until its input ends, then exits 0. A `{"hold_open":"<name>"}` step keeps the `thread/start` answer
/// back until the file `<name>` in the script's folder exists, so a test can act while the thread still opens.
fn codex_app_server() -> ExitCode {
    if let Some(line) = env::var_os(CODEX_STDERR_ENV) {
        let _ = writeln!(io::stderr(), "{}", line.to_string_lossy());
    }
    let args: Vec<Value> = env::args().skip(1).map(Value::from).collect();
    append_to(CODEX_ARGS_LOG_ENV, &Value::from(args).to_string());
    let (lines, input) = std::sync::mpsc::channel::<Value>();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            append_to(CODEX_STDIN_LOG_ENV, &line);
            let message = serde_json::from_str(&line).unwrap_or(Value::Null);
            if lines.send(message).is_err() {
                break;
            }
        }
    });
    let mut codex = FakeCodex::default();
    let next = || input.recv().ok();
    // A script's `hold_open` step keeps the thread's answer back until its file exists, so a test can act while it opens.
    let gate = env::var_os(CODEX_SCRIPT_ENV).and_then(|path| {
        let path = PathBuf::from(path);
        let text = fs::read_to_string(&path).ok()?;
        held_open_gate(&text, path.parent()?)
    });
    // The script starts once a thread is open.
    while codex.thread.is_empty() {
        let Some(message) = next() else {
            return ExitCode::SUCCESS;
        };
        if let Some(gate) = gate
            .as_deref()
            .filter(|_| message["method"] == "thread/start")
        {
            wait_for_file(gate);
        }
        codex.serve(&message);
    }
    let script = (codex.resumed)
        .then(|| env::var_os(CODEX_RESUME_SCRIPT_ENV))
        .flatten()
        .or_else(|| env::var_os(CODEX_SCRIPT_ENV));
    let Some(script) = script.and_then(|path| fs::read_to_string(path).ok()) else {
        let _ = writeln!(io::stderr(), "fake-codex: no script");
        return ExitCode::from(2);
    };
    for step in script.lines().filter(|line| !line.trim().is_empty()) {
        let parsed: Value = serde_json::from_str(step).unwrap_or(Value::Null);
        if let Some(wanted) = parsed["await"].as_str() {
            loop {
                let Some(message) = next() else {
                    return ExitCode::SUCCESS;
                };
                codex.serve(&message);
                if codex_awaited(wanted, &message) {
                    break;
                }
            }
        } else if let Some(wait) = parsed["sleep_ms"].as_u64() {
            thread::sleep(Duration::from_millis(wait));
        } else if parsed["hold_open"].is_string() {
            // Read before the thread opened, above: nothing to play here.
        } else {
            let mut stdout = io::stdout().lock();
            let _ = writeln!(stdout, "{}", codex.fill(step));
            let _ = stdout.flush();
        }
    }
    while let Some(message) = next() {
        codex.serve(&message);
    }
    ExitCode::SUCCESS
}

const ACP_SCRIPT_ENV: &str = "FAKE_ACP_SCRIPT";
const ACP_RESUME_SCRIPT_ENV: &str = "FAKE_ACP_RESUME_SCRIPT";
const ACP_STDIN_LOG_ENV: &str = "FAKE_ACP_STDIN_LOG";
const ACP_ARGS_LOG_ENV: &str = "FAKE_ACP_ARGS_LOG";
const ACP_SESSION_ENV: &str = "FAKE_ACP_SESSION";

const GS_SCRIPT_ENV: &str = "FAKE_GS_SCRIPT";
const GS_RESUME_SCRIPT_ENV: &str = "FAKE_GS_RESUME_SCRIPT";
const GS_STDIN_LOG_ENV: &str = "FAKE_GS_STDIN_LOG";
const GS_ARGS_LOG_ENV: &str = "FAKE_GS_ARGS_LOG";
const GS_ENV_LOG_ENV: &str = "FAKE_GS_ENV_LOG";
const GS_SESSION_ENV: &str = "FAKE_GS_SESSION";

trait JsonScriptHost {
    fn serve(&mut self, message: &Value);
    fn awaited(&self, wanted: &str, message: &Value) -> bool;
    fn fill(&self, step: &str) -> String;
}

fn spawn_json_reader(stdin_log_env: &'static str) -> std::sync::mpsc::Receiver<Value> {
    let (lines, input) = std::sync::mpsc::channel::<Value>();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            append_to(stdin_log_env, &line);
            let message = serde_json::from_str(&line).unwrap_or(Value::Null);
            if lines.send(message).is_err() {
                break;
            }
        }
    });
    input
}

fn log_launch_args(args_log_env: &'static str) {
    let args: Vec<Value> = env::args().skip(1).map(Value::from).collect();
    append_to(args_log_env, &Value::from(args).to_string());
}

fn run_json_script(
    script: &str,
    host: &mut dyn JsonScriptHost,
    input: &std::sync::mpsc::Receiver<Value>,
) {
    for step in script.lines().filter(|line| !line.trim().is_empty()) {
        let parsed: Value = serde_json::from_str(step).unwrap_or(Value::Null);
        if let Some(wanted) = parsed["await"].as_str() {
            loop {
                let Ok(message) = input.recv() else { return };
                host.serve(&message);
                if host.awaited(wanted, &message) {
                    break;
                }
            }
        } else if let Some(wait) = parsed["sleep_ms"].as_u64() {
            thread::sleep(Duration::from_millis(wait));
        } else {
            let mut stdout = io::stdout().lock();
            let _ = writeln!(stdout, "{}", host.fill(step));
            let _ = stdout.flush();
        }
    }
    while let Ok(message) = input.recv() {
        host.serve(&message);
    }
}

#[derive(Default)]
struct FakeAcp {
    session: String,
    resumed: bool,
    prompt_id: Option<Value>,
}

impl JsonScriptHost for FakeAcp {
    fn serve(&mut self, message: &Value) {
        let id = &message["id"];
        let result = match message["method"].as_str() {
            Some("initialize") => serde_json::json!({
                "protocolVersion": 1,
                "agentCapabilities": { "loadSession": true, "promptCapabilities": { "image": true } },
                "agentInfo": { "name": "agy", "version": "1.5.25" }
            }),
            Some("session/new") => {
                self.session =
                    env::var(ACP_SESSION_ENV).unwrap_or_else(|_| "agy-fake-1".to_owned());
                self.resumed = false;
                acp_session_result(&self.session)
            }
            Some("session/resume") => {
                self.resumed = true;
                self.session = message["params"]["sessionId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                acp_session_result(&self.session)
            }
            Some("session/prompt") => {
                self.prompt_id = Some(id.clone());
                return;
            }
            Some("session/set_mode" | "session/set_model" | "session/set_config_option") => {
                serde_json::json!({})
            }
            _ => return,
        };
        if !id.is_null() {
            emit(&serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        }
    }

    fn awaited(&self, wanted: &str, message: &Value) -> bool {
        codex_awaited(wanted, message)
    }

    fn fill(&self, step: &str) -> String {
        let prompt_id = self
            .prompt_id
            .as_ref()
            .map_or_else(|| "null".to_owned(), ToString::to_string);
        step.replace("$SESSION", &self.session)
            .replace("\"$PROMPT_ID\"", &prompt_id)
    }
}

fn acp_session_result(session_id: &str) -> Value {
    serde_json::json!({
        "sessionId": session_id,
        "modes": {
            "availableModes": [
                { "id": "auto", "name": "auto" },
                { "id": "accept-edits", "name": "accept-edits" },
                { "id": "plan", "name": "plan" },
                { "id": "default", "name": "default" }
            ]
        }
    })
}

/// Stand-in for `agy acp` (ACP JSON-RPC 2.0 stdio server).
fn antigravity_acp() -> ExitCode {
    log_launch_args(ACP_ARGS_LOG_ENV);
    let input = spawn_json_reader(ACP_STDIN_LOG_ENV);
    let mut host = FakeAcp::default();
    while host.session.is_empty() {
        let Ok(message) = input.recv() else {
            return ExitCode::SUCCESS;
        };
        host.serve(&message);
    }
    let script = host
        .resumed
        .then(|| env::var_os(ACP_RESUME_SCRIPT_ENV))
        .flatten()
        .or_else(|| env::var_os(ACP_SCRIPT_ENV));
    let Some(script) = script.and_then(|path| fs::read_to_string(path).ok()) else {
        let _ = writeln!(io::stderr(), "fake-antigravity: no script");
        return ExitCode::from(2);
    };
    run_json_script(&script, &mut host, &input);
    ExitCode::SUCCESS
}

struct FakeGentleShell {
    session_id: String,
    session_file: String,
}

impl JsonScriptHost for FakeGentleShell {
    fn serve(&mut self, message: &Value) {
        let id = message["id"].as_str().unwrap_or_default();
        let response = match message["type"].as_str() {
            Some("get_state") => serde_json::json!({
                "id": id,
                "type": "response",
                "command": "get_state",
                "success": true,
                "data": {
                    "sessionId": self.session_id,
                    "sessionFile": self.session_file
                }
            }),
            Some("prompt") => {
                let is_mode = message["message"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("/gentle:mode "));
                if is_mode {
                    serde_json::json!({
                        "id": id,
                        "type": "response",
                        "command": "prompt",
                        "success": true,
                        "data": { "disposition": "handled" }
                    })
                } else {
                    serde_json::json!({
                        "id": id,
                        "type": "response",
                        "command": "prompt",
                        "success": true
                    })
                }
            }
            Some("abort") => serde_json::json!({
                "id": id,
                "type": "response",
                "command": "abort",
                "success": true
            }),
            _ => return,
        };
        emit(&response);
    }

    fn awaited(&self, wanted: &str, message: &Value) -> bool {
        let msg_type = message["type"].as_str();
        match wanted {
            "mode" => {
                msg_type == Some("prompt")
                    && message["message"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("/gentle:mode "))
            }
            "prompt" => {
                msg_type == Some("prompt")
                    && !message["message"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("/gentle:mode "))
            }
            other => msg_type == Some(other),
        }
    }

    fn fill(&self, step: &str) -> String {
        step.replace("$SESSION", &self.session_id)
    }
}

/// Stand-in for `gentle-shell -- --mode rpc` (Pi RPC stdio server).
fn gentle_shell_rpc() -> ExitCode {
    log_launch_args(GS_ARGS_LOG_ENV);
    let interactive = env::var("GENTLE_SHELL_INTERACTIVE_HOST").unwrap_or_default();
    append_to(
        GS_ENV_LOG_ENV,
        &format!("GENTLE_SHELL_INTERACTIVE_HOST={interactive}"),
    );
    let input = spawn_json_reader(GS_STDIN_LOG_ENV);
    let resumed_ref = env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .windows(2)
        .find_map(|pair| (pair[0] == "--session").then(|| pair[1].clone()));
    let session_id = resumed_ref
        .clone()
        .or_else(|| env::var(GS_SESSION_ENV).ok())
        .unwrap_or_else(|| "gs-fake-1".to_owned());
    let mut host = FakeGentleShell {
        session_file: format!("{session_id}.jsonl"),
        session_id,
    };
    let script = resumed_ref
        .is_some()
        .then(|| env::var_os(GS_RESUME_SCRIPT_ENV))
        .flatten()
        .or_else(|| env::var_os(GS_SCRIPT_ENV));
    let Some(script) = script.and_then(|path| fs::read_to_string(path).ok()) else {
        let _ = writeln!(io::stderr(), "fake-gentle-shell: no script");
        return ExitCode::from(2);
    };
    run_json_script(&script, &mut host, &input);
    ExitCode::SUCCESS
}

/// The ready rule of the Gentle Shell stand-in: it shows when the TUI waits for input.
const GS_READY_RULE: &str = "--------------- ✿ waiting for input ---------------";
/// The rule of the stand-in while the model works.
const GS_WORKING_RULE: &str = "--------------- ✾ working… ---------------";
/// The input line under the rule.
const GS_INPUT_LINE: &str = "›   type, or / for commands";
/// The modes the stand-in answers, with the label each prints.
const GS_MODES: &[(&str, &str)] = &[
    ("normal", "NORMAL"),
    ("auto", "AUTO"),
    ("yolo", "YOLO"),
    ("super-yolo", "SUPER-YOLO"),
];
/// How long the update dialog stays before the stand-in dismisses it itself.
const GS_DIALOG_MS: u64 = 1500;

/// Gentle Shell's TUI, as the readiness tests need it (decision 0083, amended). Flags after `gentle-shell`: `--log <path>`
/// appends each line it reads as `early <line>` (read before the ready rule showed) or `typed <line>`; `--dialog` shows an
/// update dialog first; `--provision-ms <N>` waits before the TUI draws; `--no-confirm` leaves out the status line a mode
/// command prints. A line `/gentle:mode <id>` for a known mode prints `Permissions: <LABEL>` above the rule. Any other
/// line goes to the model: the rule shows it works, and nothing more is answered.
fn gentle_shell() -> ExitCode {
    let args: Vec<String> = env::args().skip(2).collect();
    let value = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|index| args.get(index + 1))
            .cloned()
    };
    let log = value("--log").map(PathBuf::from);
    let provision = value("--provision-ms")
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(0);
    let confirm = !args.iter().any(|arg| arg == "--no-confirm");
    let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (sender, lines) = std::sync::mpsc::channel::<String>();
    let reader_ready = std::sync::Arc::clone(&ready);
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let line = clean(&line);
            if let Some(path) = &log {
                let early = !reader_ready.load(std::sync::atomic::Ordering::SeqCst);
                let kind = if early { "early" } else { "typed" };
                append_to_file(path, &format!("{kind} {line}"));
            }
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    if args.iter().any(|arg| arg == "--dialog") {
        paint(&[
            "Gentle Shell update available",
            "1. Update now",
            "> 2. Not now",
            "3. Skip this version",
        ]);
        thread::sleep(Duration::from_millis(GS_DIALOG_MS));
    }
    thread::sleep(Duration::from_millis(provision));
    paint_ui(None, GS_READY_RULE);
    ready.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut working = false;
    while let Ok(line) = lines.recv() {
        if working || line.is_empty() {
            continue;
        }
        if line == "exit" {
            return ExitCode::SUCCESS;
        }
        if let Some(id) = line.strip_prefix("/gentle:mode ")
            && let Some((_, label)) = GS_MODES.iter().find(|(mode, _)| *mode == id)
        {
            let status = confirm.then(|| format!("Permissions: {label}"));
            paint_ui(status.as_deref(), GS_READY_RULE);
            continue;
        }
        working = true;
        paint_ui(None, GS_WORKING_RULE);
    }
    ExitCode::SUCCESS
}

/// Clears the screen and draws `lines` on it.
fn paint(lines: &[&str]) {
    let mut out = String::from("[2J[H");
    for line in lines {
        out.push_str(line);
        out.push_str("\r\n");
    }
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(out.as_bytes());
    let _ = stdout.flush();
}

/// Draws the TUI: its header, the status line when there is one, the rule and the input line.
fn paint_ui(status: Option<&str>, rule: &str) {
    let mut lines = vec!["glm5.3 · medium", ""];
    lines.extend(status);
    lines.extend([rule, GS_INPUT_LINE]);
    paint(&lines);
}

/// Appends `text` and a line feed to the file at `path`; a failure is ignored, as a test log's is.
fn append_to_file(path: &Path, text: &str) {
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{text}");
    }
}
