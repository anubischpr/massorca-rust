//! Wire types and codecs for the internal `terminal-host/1` IPC protocol (decision 0240).

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use massorca_host_stats::{MemorySample, Metric, ProcessMemory};
use massorca_protocol::ErrorBody;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::attach::AttachMode;
use crate::manager::{
    CreateSpec, ExitReason, ExitRecord, ExitWait, MAX_INPUT_BYTES, ShellChoice, TerminalError,
    TerminalInfo, TerminalInventoryItem, TerminalMembers, TerminalOffsets, TerminalSample,
    TerminalState,
};
use crate::pty::PtySize;
use crate::queries::TerminalTheme;
use crate::readiness::{ReadinessState, ReadySignal, ReadyWait, StartupBarrier, StartupSpec};
use crate::terminal_path::PathSource;

pub const METHOD_CREATE: &str = "create";
pub const METHOD_LIST: &str = "list";
pub const METHOD_INVENTORY: &str = "inventory";
pub const METHOD_SHOW: &str = "show";
pub const METHOD_INPUT: &str = "input";
pub const METHOD_QUERY_REPLY: &str = "query_reply";
pub const METHOD_RESIZE: &str = "resize";
pub const METHOD_KILL: &str = "kill";
pub const METHOD_CLOSE: &str = "close";
pub const METHOD_WAIT_EXIT: &str = "wait_exit";
pub const METHOD_READINESS: &str = "readiness";
pub const METHOD_WAIT_READY: &str = "wait_ready";
pub const METHOD_THEME: &str = "theme";
pub const METHOD_SET_THEME: &str = "set_theme";
pub const METHOD_PIN: &str = "pin";
pub const METHOD_TEXT: &str = "text";
pub const METHOD_LIVE_COUNT: &str = "live_count";
pub const METHOD_MEMORY: &str = "memory";
pub const METHOD_MEMBER_PIDS: &str = "member_pids";
pub const METHOD_STILL_MEMBERS: &str = "still_members";
pub const METHOD_ATTACH: &str = "attach";

#[derive(Clone, Serialize, Deserialize)]
pub struct WireShellChoice {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl fmt::Debug for WireShellChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireShellChoice")
            .field("program", &self.program)
            .field("args_len", &self.args.len())
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WireCreateSpec {
    pub workspace_id: String,
    pub cwd: PathBuf,
    #[serde(default)]
    pub shell: Option<WireShellChoice>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub holds_secrets: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_command: Option<WireStartupSpec>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WireStartupSpec {
    pub data: String,
    #[serde(default)]
    pub barrier: WireStartupBarrier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

impl fmt::Debug for WireStartupSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireStartupSpec")
            .field("data_b64_len", &self.data.len())
            .field("barrier", &self.barrier)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireStartupBarrier {
    #[default]
    Auto,
    WaitForSignal,
    Immediate,
}

impl From<StartupBarrier> for WireStartupBarrier {
    fn from(v: StartupBarrier) -> Self {
        match v {
            StartupBarrier::Auto => Self::Auto,
            StartupBarrier::WaitForSignal => Self::WaitForSignal,
            StartupBarrier::Immediate => Self::Immediate,
        }
    }
}

impl From<WireStartupBarrier> for StartupBarrier {
    fn from(v: WireStartupBarrier) -> Self {
        match v {
            WireStartupBarrier::Auto => Self::Auto,
            WireStartupBarrier::WaitForSignal => Self::WaitForSignal,
            WireStartupBarrier::Immediate => Self::Immediate,
        }
    }
}

impl WireStartupSpec {
    pub fn from_domain(cmd: &StartupSpec) -> Self {
        Self {
            data: encode_bytes(&cmd.bytes),
            barrier: cmd.barrier.into(),
            timeout_ms: cmd
                .timeout
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        }
    }

    pub fn try_into_domain(&self) -> Result<StartupSpec, ErrorBody> {
        Ok(StartupSpec {
            bytes: decode_bytes(&self.data)?,
            barrier: self.barrier.into(),
            timeout: self.timeout_ms.map(Duration::from_millis),
        })
    }
}

impl fmt::Debug for WireCreateSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireCreateSpec")
            .field("workspace_id", &self.workspace_id)
            .field("cwd", &self.cwd)
            .field("shell", &self.shell)
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("title", &self.title)
            .field("request_id", &self.request_id)
            .field("holds_secrets", &self.holds_secrets)
            .field("startup_command", &self.startup_command)
            .finish()
    }
}

impl WireCreateSpec {
    pub fn with_startup(spec: &CreateSpec, startup: Option<&StartupSpec>) -> Self {
        Self {
            workspace_id: spec.workspace_id.clone(),
            cwd: spec.cwd.clone(),
            shell: spec.shell.as_ref().map(|s| WireShellChoice {
                program: s.program.clone(),
                args: s.args.clone(),
            }),
            env: spec
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().to_owned()))
                .collect(),
            cols: spec.size.cols,
            rows: spec.size.rows,
            title: spec.title.clone(),
            request_id: spec.request_id.clone(),
            holds_secrets: spec.holds_secrets,
            startup_command: startup.map(WireStartupSpec::from_domain),
        }
    }
}

impl From<&CreateSpec> for WireCreateSpec {
    fn from(spec: &CreateSpec) -> Self {
        Self::with_startup(spec, None)
    }
}

impl From<WireCreateSpec> for CreateSpec {
    fn from(wire: WireCreateSpec) -> Self {
        Self {
            workspace_id: wire.workspace_id,
            cwd: wire.cwd,
            shell: wire.shell.map(|s| ShellChoice {
                program: s.program,
                args: s.args,
            }),
            env: wire
                .env
                .into_iter()
                .map(|(k, v)| (k, crate::EnvValue::new(v)))
                .collect(),
            size: PtySize {
                cols: wire.cols,
                rows: wire.rows,
            },
            title: wire.title,
            request_id: wire.request_id,
            holds_secrets: wire.holds_secrets,
        }
    }
}

macro_rules! wire_enum {
    ($wire:ident <-> $domain:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $wire {
            $($variant,)+
        }
        impl From<$domain> for $wire {
            fn from(v: $domain) -> Self {
                match v { $($domain::$variant => Self::$variant,)+ }
            }
        }
        impl From<$wire> for $domain {
            fn from(v: $wire) -> Self {
                match v { $($wire::$variant => Self::$variant,)+ }
            }
        }
    };
}

wire_enum!(WireTerminalState <-> TerminalState { Live, Unverifiable, Exited });
wire_enum!(WireExitReason <-> ExitReason { Exited, Killed, ServiceStopped });
wire_enum!(WirePathSource <-> PathSource { Registry, Inherited });
wire_enum!(WireTheme <-> TerminalTheme { Dark, Light });
wire_enum!(WireMetric <-> Metric { WorkingSet, Resident });
wire_enum!(WireAttachMode <-> AttachMode { Resume, Snapshot });
wire_enum!(WireReadySignal <-> ReadySignal { PromptMarker, BracketedPaste, MetaMode });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireReadinessState {
    Pending,
    Ready { signal: WireReadySignal },
    TimedOut,
    Unsupported,
    Exited,
}

impl From<ReadinessState> for WireReadinessState {
    fn from(v: ReadinessState) -> Self {
        match v {
            ReadinessState::Pending => Self::Pending,
            ReadinessState::Ready(signal) => Self::Ready {
                signal: signal.into(),
            },
            ReadinessState::TimedOut => Self::TimedOut,
            ReadinessState::Unsupported => Self::Unsupported,
            ReadinessState::Exited => Self::Exited,
        }
    }
}

impl From<WireReadinessState> for ReadinessState {
    fn from(v: WireReadinessState) -> Self {
        match v {
            WireReadinessState::Pending => Self::Pending,
            WireReadinessState::Ready { signal } => Self::Ready(signal.into()),
            WireReadinessState::TimedOut => Self::TimedOut,
            WireReadinessState::Unsupported => Self::Unsupported,
            WireReadinessState::Exited => Self::Exited,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireReadyWait {
    Ready { signal: WireReadySignal },
    Unsupported,
    TimedOut,
    Exited,
    Gone,
    TooManyWaits,
}

impl From<ReadyWait> for WireReadyWait {
    fn from(v: ReadyWait) -> Self {
        match v {
            ReadyWait::Ready(signal) => Self::Ready {
                signal: signal.into(),
            },
            ReadyWait::Unsupported => Self::Unsupported,
            ReadyWait::TimedOut => Self::TimedOut,
            ReadyWait::Exited => Self::Exited,
            ReadyWait::Gone => Self::Gone,
            ReadyWait::TooManyWaits => Self::TooManyWaits,
        }
    }
}

impl From<WireReadyWait> for ReadyWait {
    fn from(v: WireReadyWait) -> Self {
        match v {
            WireReadyWait::Ready { signal } => Self::Ready(signal.into()),
            WireReadyWait::Unsupported => Self::Unsupported,
            WireReadyWait::TimedOut => Self::TimedOut,
            WireReadyWait::Exited => Self::Exited,
            WireReadyWait::Gone => Self::Gone,
            WireReadyWait::TooManyWaits => Self::TooManyWaits,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireExitRecord {
    #[serde(default)]
    pub code: Option<i64>,
    #[serde(default)]
    pub signal: Option<String>,
    pub reason: WireExitReason,
    pub at_ms: i64,
}

impl From<ExitRecord> for WireExitRecord {
    fn from(v: ExitRecord) -> Self {
        Self {
            code: v.code,
            signal: v.signal,
            reason: v.reason.into(),
            at_ms: v.at_ms,
        }
    }
}

impl From<WireExitRecord> for ExitRecord {
    fn from(v: WireExitRecord) -> Self {
        Self {
            code: v.code,
            signal: v.signal,
            reason: v.reason.into(),
            at_ms: v.at_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTerminalInfo {
    pub id: String,
    pub workspace_id: String,
    pub state: WireTerminalState,
    #[serde(default)]
    pub title: Option<String>,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub pid: Option<u32>,
    pub shell: String,
    pub cwd: String,
    pub created_at_ms: i64,
    #[serde(default)]
    pub exit: Option<WireExitRecord>,
    #[serde(default)]
    pub holds_secrets: bool,
    #[serde(default)]
    pub git_credential_guard: bool,
    pub path_source: WirePathSource,
}

impl From<TerminalInfo> for WireTerminalInfo {
    fn from(v: TerminalInfo) -> Self {
        Self {
            id: v.id,
            workspace_id: v.workspace_id,
            state: v.state.into(),
            title: v.title,
            cols: v.cols,
            rows: v.rows,
            pid: v.pid,
            shell: v.shell,
            cwd: v.cwd,
            created_at_ms: v.created_at_ms,
            exit: v.exit.map(Into::into),
            holds_secrets: v.holds_secrets,
            git_credential_guard: v.git_credential_guard,
            path_source: v.path_source.into(),
        }
    }
}

impl From<WireTerminalInfo> for TerminalInfo {
    fn from(v: WireTerminalInfo) -> Self {
        Self {
            id: v.id,
            workspace_id: v.workspace_id,
            state: v.state.into(),
            title: v.title,
            cols: v.cols,
            rows: v.rows,
            pid: v.pid,
            shell: v.shell,
            cwd: v.cwd,
            created_at_ms: v.created_at_ms,
            exit: v.exit.map(Into::into),
            holds_secrets: v.holds_secrets,
            git_credential_guard: v.git_credential_guard,
            path_source: v.path_source.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireOffsets {
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireInventoryItem {
    pub info: WireTerminalInfo,
    #[serde(default)]
    pub request_id: Option<String>,
    pub offsets: WireOffsets,
}

impl From<TerminalInventoryItem> for WireInventoryItem {
    fn from(v: TerminalInventoryItem) -> Self {
        Self {
            info: v.info.into(),
            request_id: v.request_id,
            offsets: WireOffsets {
                start: v.offsets.start,
                end: v.offsets.end,
            },
        }
    }
}

impl From<WireInventoryItem> for TerminalInventoryItem {
    fn from(v: WireInventoryItem) -> Self {
        Self {
            info: v.info.into(),
            request_id: v.request_id,
            offsets: TerminalOffsets {
                start: v.offsets.start,
                end: v.offsets.end,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireExitWait {
    Exited { info: WireTerminalInfo },
    TimedOut { info: WireTerminalInfo },
    Gone,
    TooManyWaits,
}

impl From<ExitWait> for WireExitWait {
    fn from(v: ExitWait) -> Self {
        match v {
            ExitWait::Exited(info) => Self::Exited { info: info.into() },
            ExitWait::TimedOut(info) => Self::TimedOut { info: info.into() },
            ExitWait::Gone => Self::Gone,
            ExitWait::TooManyWaits => Self::TooManyWaits,
        }
    }
}

impl From<WireExitWait> for ExitWait {
    fn from(v: WireExitWait) -> Self {
        match v {
            WireExitWait::Exited { info } => Self::Exited(info.into()),
            WireExitWait::TimedOut { info } => Self::TimedOut(info.into()),
            WireExitWait::Gone => Self::Gone,
            WireExitWait::TooManyWaits => Self::TooManyWaits,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireProcessMemory {
    pub pid: u32,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMemorySample {
    pub metric: WireMetric,
    pub processes: Vec<WireProcessMemory>,
    pub unreadable: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTerminalSample {
    pub terminal_id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub sample: Option<WireMemorySample>,
}

impl From<TerminalSample> for WireTerminalSample {
    fn from(v: TerminalSample) -> Self {
        Self {
            terminal_id: v.terminal_id,
            workspace_id: v.workspace_id,
            sample: v.sample.map(|s| WireMemorySample {
                metric: match s.metric {
                    Metric::WorkingSet => WireMetric::WorkingSet,
                    Metric::Resident => WireMetric::Resident,
                },
                processes: s
                    .processes
                    .into_iter()
                    .map(|p| WireProcessMemory {
                        pid: p.pid,
                        bytes: p.bytes,
                    })
                    .collect(),
                unreadable: s.unreadable,
            }),
        }
    }
}

impl From<WireTerminalSample> for TerminalSample {
    fn from(v: WireTerminalSample) -> Self {
        Self {
            terminal_id: v.terminal_id,
            workspace_id: v.workspace_id,
            sample: v.sample.map(|s| MemorySample {
                metric: match s.metric {
                    WireMetric::WorkingSet => Metric::WorkingSet,
                    WireMetric::Resident => Metric::Resident,
                },
                processes: s
                    .processes
                    .into_iter()
                    .map(|p| ProcessMemory {
                        pid: p.pid,
                        bytes: p.bytes,
                    })
                    .collect(),
                unreadable: s.unreadable,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTerminalMembers {
    pub terminal_id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub pids: Option<Vec<u32>>,
}

impl From<TerminalMembers> for WireTerminalMembers {
    fn from(v: TerminalMembers) -> Self {
        Self {
            terminal_id: v.terminal_id,
            workspace_id: v.workspace_id,
            pids: v.pids,
        }
    }
}

impl From<WireTerminalMembers> for TerminalMembers {
    fn from(v: WireTerminalMembers) -> Self {
        Self {
            terminal_id: v.terminal_id,
            workspace_id: v.workspace_id,
            pids: v.pids,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WireInputParams {
    pub id: String,
    pub data: String,
}

impl fmt::Debug for WireInputParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireInputParams")
            .field("id", &self.id)
            .field("data_b64_len", &self.data.len())
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireResizeParams {
    pub id: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireKillParams {
    pub id: String,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireWaitExitParams {
    pub id: String,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WirePinParams {
    pub id: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireTextParams {
    pub id: String,
    #[serde(default)]
    pub visible_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireStillMembersParams {
    pub id: String,
    pub pids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireAttachParams {
    pub id: String,
    #[serde(default)]
    pub since: Option<u64>,
    #[serde(default)]
    pub answers_queries: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAttachEvent {
    Attached {
        info: WireTerminalInfo,
        mode: WireAttachMode,
        offset: u64,
    },
    Snapshot {
        offset: u64,
        cols: u16,
        rows: u16,
        len: u64,
    },
    Resized {
        cols: u16,
        rows: u16,
    },
    Exited {
        info: WireTerminalInfo,
    },
}

pub fn encode_bytes(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn decode_bytes(data: &str) -> Result<Vec<u8>, ErrorBody> {
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| ErrorBody::new("request.invalid_params", "invalid base64"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(error_to_body(&TerminalError::InputTooLarge));
    }
    Ok(bytes)
}

pub fn error_to_body(err: &TerminalError) -> ErrorBody {
    let (code, data) = match err {
        TerminalError::NotFound => ("terminal.not_found", None),
        TerminalError::Exited => ("terminal.exited", None),
        TerminalError::InvalidSize => ("terminal.invalid_size", None),
        TerminalError::CwdNotFound(path) => (
            "terminal.cwd_not_found",
            Some(json!({ "path": path.to_string_lossy() })),
        ),
        TerminalError::CwdNotDirectory(path) => (
            "terminal.cwd_not_directory",
            Some(json!({ "path": path.to_string_lossy() })),
        ),
        TerminalError::ShellNotFound(shell) => {
            ("terminal.shell_not_found", Some(json!({ "shell": shell })))
        }
        TerminalError::LimitReached => ("terminal.limit_reached", None),
        TerminalError::TooManyAttachments => ("terminal.too_many_attachments", None),
        TerminalError::InputTooLarge => ("terminal.input_too_large", None),
        TerminalError::Spawn(detail) => {
            ("terminal.spawn_failed", Some(json!({ "detail": detail })))
        }
        TerminalError::Io(_) => ("terminal.io", None),
    };
    ErrorBody {
        code: code.to_owned(),
        message: err.to_string(),
        data,
    }
}

pub fn body_to_error(body: ErrorBody) -> TerminalError {
    let str_field = |key: &str| {
        body.data
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    };
    match body.code.as_str() {
        "terminal.not_found" => TerminalError::NotFound,
        "terminal.exited" => TerminalError::Exited,
        "terminal.invalid_size" => TerminalError::InvalidSize,
        "terminal.cwd_not_found" => {
            TerminalError::CwdNotFound(PathBuf::from(str_field("path").unwrap_or_default()))
        }
        "terminal.cwd_not_directory" => {
            TerminalError::CwdNotDirectory(PathBuf::from(str_field("path").unwrap_or_default()))
        }
        "terminal.shell_not_found" => {
            TerminalError::ShellNotFound(str_field("shell").unwrap_or(body.message))
        }
        "terminal.limit_reached" => TerminalError::LimitReached,
        "terminal.too_many_attachments" => TerminalError::TooManyAttachments,
        "terminal.input_too_large" => TerminalError::InputTooLarge,
        "terminal.spawn_failed" => {
            TerminalError::Spawn(str_field("detail").unwrap_or(body.message))
        }
        _ => TerminalError::Io(io::Error::other(body.message)),
    }
}
