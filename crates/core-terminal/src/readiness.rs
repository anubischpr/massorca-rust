//! Shell startup readiness detection and startup-command barrier types (TERM-11, decision 0032 amended).

use std::fmt;
use std::time::Duration;

/// Default maximum wait for a shell readiness signal before flushing held startup input (TERM-11).
pub const DEFAULT_READINESS_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum CSI or OSC parameter bytes tracked per sequence in [`ReadinessScanner`].
const MAX_PARAM_BYTES: usize = 256;

/// Signal in PTY output proving the interactive shell's line editor or prompt is ready for input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadySignal {
    /// FinalTerm / VS Code shell integration prompt marker (`OSC 133;A` or `OSC 133;B`).
    PromptMarker,
    /// Line editor enabled bracketed paste (`CSI ? 2004 h`).
    BracketedPaste,
    /// Line editor enabled 8-bit meta mode (`CSI ? 1034 h`).
    MetaMode,
}

/// Current startup readiness state of a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadinessState {
    /// Waiting for a readiness signal before delivering queued startup input.
    Pending,
    /// A readiness signal arrived in PTY output.
    Ready(ReadySignal),
    /// The readiness deadline passed and held startup input was flushed.
    TimedOut,
    /// This shell or invocation does not use a readiness barrier; input flows immediately.
    Unsupported,
    /// The terminal exited before becoming ready.
    Exited,
}

/// Result of [`crate::TerminalManager::wait_for_ready`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadyWait {
    Ready(ReadySignal),
    Unsupported,
    TimedOut,
    Exited,
    Gone,
    TooManyWaits,
}

/// Policy for when a terminal's startup command is written to the PTY.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartupBarrier {
    /// Wait for a readiness signal on interactive shells that support one (`zsh`, `bash`, `fish`,
    /// `pwsh`, `powershell`), and deliver immediately on `cmd`, `sh`, or non-interactive runs.
    #[default]
    Auto,
    /// Always wait for a readiness signal (`OSC 133;A/B`, `CSI ?2004h`, or `CSI ?1034h`) up to `timeout`
    /// before flushing the startup command.
    WaitForSignal,
    /// Write the startup command immediately without waiting for a readiness signal.
    Immediate,
}

/// A startup command queued for delivery once the terminal's shell is ready.
#[derive(Clone, PartialEq, Eq)]
pub struct StartupSpec {
    pub bytes: Vec<u8>,
    pub barrier: StartupBarrier,
    /// Maximum wait before flushing anyway; `None` uses [`DEFAULT_READINESS_TIMEOUT`].
    pub timeout: Option<Duration>,
}

// Startup commands may carry secrets or prompt text, so `Debug` prints only the byte length.
impl fmt::Debug for StartupSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartupSpec")
            .field("bytes_len", &self.bytes.len())
            .field("barrier", &self.barrier)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl StartupSpec {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            barrier: StartupBarrier::Auto,
            timeout: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ScanState {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    StringEscape,
    Ignored,
}

/// Byte-by-byte scanner for shell readiness markers across arbitrary PTY read chunks.
#[derive(Debug, Default)]
pub(crate) struct ReadinessScanner {
    state: ScanState,
    buf: Vec<u8>,
}

impl ReadinessScanner {
    /// Feeds one output byte and returns any readiness signal completed by that byte.
    pub(crate) fn feed(&mut self, byte: u8) -> Option<ReadySignal> {
        match self.state {
            ScanState::Ground => {
                if byte == 0x1b {
                    self.state = ScanState::Escape;
                    self.buf.clear();
                }
                None
            }
            ScanState::Escape => {
                match byte {
                    0x1b => {
                        self.buf.clear();
                    }
                    b'[' => {
                        self.state = ScanState::Csi;
                        self.buf.clear();
                    }
                    b']' => {
                        self.state = ScanState::Osc;
                        self.buf.clear();
                    }
                    0x20..=0x2f => {
                        // Intermediate byte of another escape sequence; stay in Escape? No, consume until final.
                        self.state = ScanState::Ignored;
                        self.buf.clear();
                    }
                    _ => {
                        self.state = ScanState::Ground;
                        self.buf.clear();
                    }
                }
                None
            }
            ScanState::Csi => match byte {
                0x1b => {
                    self.state = ScanState::Escape;
                    self.buf.clear();
                    None
                }
                0x18 | 0x1a => {
                    self.state = ScanState::Ground;
                    self.buf.clear();
                    None
                }
                0x20..=0x3f => {
                    if self.buf.len() < MAX_PARAM_BYTES {
                        self.buf.push(byte);
                    } else {
                        self.state = ScanState::Ignored;
                        self.buf.clear();
                    }
                    None
                }
                0x40..=0x7e => {
                    self.state = ScanState::Ground;
                    let signal = parse_csi_ready(&self.buf, byte);
                    self.buf.clear();
                    signal
                }
                _ => None,
            },
            ScanState::Osc => match byte {
                0x07 => {
                    self.state = ScanState::Ground;
                    let signal = parse_osc_ready(&self.buf);
                    self.buf.clear();
                    signal
                }
                0x1b => {
                    self.state = ScanState::StringEscape;
                    None
                }
                0x18 | 0x1a => {
                    self.state = ScanState::Ground;
                    self.buf.clear();
                    None
                }
                _ => {
                    if self.buf.len() < MAX_PARAM_BYTES {
                        self.buf.push(byte);
                    }
                    None
                }
            },
            ScanState::StringEscape => {
                if byte == b'\\' {
                    self.state = ScanState::Ground;
                    let signal = parse_osc_ready(&self.buf);
                    self.buf.clear();
                    signal
                } else {
                    self.buf.clear();
                    self.state = ScanState::Escape;
                    self.feed(byte)
                }
            }
            ScanState::Ignored => {
                if byte == 0x1b {
                    self.state = ScanState::Escape;
                    self.buf.clear();
                } else if (0x40..=0x7e).contains(&byte) || matches!(byte, 0x18 | 0x1a) {
                    self.state = ScanState::Ground;
                }
                None
            }
        }
    }
}

fn parse_csi_ready(params: &[u8], final_byte: u8) -> Option<ReadySignal> {
    if final_byte != b'h' {
        return None;
    }
    let private = params.strip_prefix(b"?")?;
    for part in private.split(|&b| b == b';') {
        match part {
            b"2004" => return Some(ReadySignal::BracketedPaste),
            b"1034" => return Some(ReadySignal::MetaMode),
            _ => {}
        }
    }
    None
}

fn parse_osc_ready(body: &[u8]) -> Option<ReadySignal> {
    let rest = body.strip_prefix(b"133;")?;
    let kind = rest.split(|&b| b == b';').next()?;
    if matches!(kind, b"A" | b"B") {
        Some(ReadySignal::PromptMarker)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{ReadinessScanner, ReadySignal};

    fn scan(scanner: &mut ReadinessScanner, bytes: &[u8]) -> Vec<ReadySignal> {
        bytes.iter().filter_map(|&b| scanner.feed(b)).collect()
    }

    #[test]
    fn detects_osc133_prompt_markers_with_bel_st_and_params() {
        let mut scanner = ReadinessScanner::default();
        assert_eq!(
            scan(&mut scanner, b"boot\x1b]133;A\x07"),
            [ReadySignal::PromptMarker]
        );
        assert_eq!(
            scan(&mut scanner, b"\x1b]133;B;k=i\x1b\\"),
            [ReadySignal::PromptMarker]
        );
        // C (command executed) and D (command finished) are not readiness signals.
        assert!(scan(&mut scanner, b"\x1b]133;C\x07\x1b]133;D;0\x1b\\").is_empty());
    }

    #[test]
    fn detects_bracketed_paste_and_meta_mode_including_combined_params() {
        let mut scanner = ReadinessScanner::default();
        assert_eq!(
            scan(&mut scanner, b"\x1b[?2004h"),
            [ReadySignal::BracketedPaste]
        );
        assert_eq!(
            scan(&mut scanner, b"\x1b[?1;1034h"),
            [ReadySignal::MetaMode]
        );
        // Disabling bracketed paste or setting unrelated modes is not readiness.
        assert!(scan(&mut scanner, b"\x1b[?2004l\x1b[?25h").is_empty());
    }

    #[test]
    fn finds_signals_split_across_reads_and_after_broken_sequences() {
        let mut scanner = ReadinessScanner::default();
        assert!(scan(&mut scanner, b"\x1b]133;A\x1b[?20").is_empty());
        assert_eq!(scan(&mut scanner, b"04h"), [ReadySignal::BracketedPaste]);
        assert!(scan(&mut scanner, b"\x1b]133;").is_empty());
        assert!(scan(&mut scanner, b"A\x1b").is_empty());
        assert_eq!(scan(&mut scanner, b"\\"), [ReadySignal::PromptMarker]);
    }
}
