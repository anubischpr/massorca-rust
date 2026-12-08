//! Incremental OSC 7 (`ESC ] 7 ; file://...`) working-directory parser (TERM-11).

/// Maximum payload bytes buffered for one OSC 7 URI (accommodates Linux paths beyond `PATH_MAX`).
const MAX_OSC7_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum CollectState {
    #[default]
    Idle,
    /// Saw `ESC ]`; waiting for `'7'`.
    ExpectCode,
    /// Saw `ESC ] 7`; waiting for `';'`.
    ExpectSep,
    /// Collecting URI bytes after `ESC ] 7 ;`.
    Collecting,
    /// Not an OSC 7 sequence or exceeded [`MAX_OSC7_BYTES`]; ignore until terminator.
    Ignored,
}

/// Collects an OSC 7 payload across `ESC ] ... BEL/ST` boundaries without buffering other OSCs.
#[derive(Debug, Default, Clone)]
pub(crate) struct Osc7Collector {
    state: CollectState,
    buf: Vec<u8>,
}

impl Osc7Collector {
    /// Starts tracking a new OSC sequence right after `ESC ]`.
    pub(crate) fn begin(&mut self) {
        self.state = CollectState::ExpectCode;
        self.buf.clear();
    }

    /// Aborts any in-progress OSC 7 sequence without producing a path.
    pub(crate) fn abort(&mut self) {
        self.state = CollectState::Idle;
        self.buf.clear();
    }

    /// Feeds one body byte inside an OSC sequence (not including terminators).
    pub(crate) fn push(&mut self, byte: u8) {
        match self.state {
            CollectState::Idle | CollectState::Ignored => {}
            CollectState::ExpectCode => {
                self.state = if byte == b'7' {
                    CollectState::ExpectSep
                } else {
                    CollectState::Ignored
                };
            }
            CollectState::ExpectSep => {
                self.state = if byte == b';' {
                    CollectState::Collecting
                } else {
                    CollectState::Ignored
                };
            }
            CollectState::Collecting => {
                if self.buf.len() < MAX_OSC7_BYTES {
                    self.buf.push(byte);
                } else {
                    self.state = CollectState::Ignored;
                    self.buf.clear();
                }
            }
        }
    }

    /// Finishes the OSC sequence on BEL or ST and parses the URI if this was a valid OSC 7.
    pub(crate) fn finish(&mut self) -> Option<String> {
        let was_collecting = self.state == CollectState::Collecting;
        self.state = CollectState::Idle;
        if !was_collecting {
            self.buf.clear();
            return None;
        }
        let parsed = parse_osc7_uri(&self.buf);
        self.buf.clear();
        parsed
    }
}

/// Parses the payload after `ESC ] 7 ;` into an absolute directory path.
pub(crate) fn parse_osc7_uri(payload: &[u8]) -> Option<String> {
    parse_osc7_uri_for_platform(payload, cfg!(windows))
}

fn parse_osc7_uri_for_platform(payload: &[u8], windows: bool) -> Option<String> {
    if payload.is_empty() {
        return None;
    }
    let text = std::str::from_utf8(payload).ok()?;
    let scheme = text.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let after_scheme = &text[7..];
    let slash = after_scheme.find('/')?;
    let host = &after_scheme[..slash];
    if host
        .chars()
        .any(|c| c.is_control() || c.is_ascii_whitespace() || matches!(c, '?' | '#'))
    {
        return None;
    }
    let raw_path = &after_scheme[slash..];
    let decoded_bytes = percent_decode(raw_path.as_bytes())?;
    let decoded = String::from_utf8(decoded_bytes).ok()?;
    if decoded.chars().any(|c| c == '\0' || c.is_control()) {
        return None;
    }
    normalize_osc7_path(&decoded, windows)
}

fn percent_decode(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_digit(*bytes.get(i + 1)?)?;
            let lo = hex_digit(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn normalize_osc7_path(decoded: &str, windows: bool) -> Option<String> {
    let bytes = decoded.as_bytes();
    // Windows drive URI form: `/C:/...` or `/C:` (after percent-decoding `%3A`).
    let is_windows_drive = bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes.len() == 3 || bytes[3] == b'/');
    if is_windows_drive {
        let mut drive_path = decoded[1..].to_owned();
        if windows {
            drive_path = drive_path.replace('/', "\\");
            if drive_path.len() == 2 {
                drive_path.push('\\');
            } else {
                while drive_path.len() > 3 && drive_path.ends_with('\\') {
                    drive_path.pop();
                }
            }
        } else if drive_path.len() == 2 {
            drive_path.push('/');
        } else {
            while drive_path.len() > 3 && drive_path.ends_with('/') {
                drive_path.pop();
            }
        }
        return Some(drive_path);
    }

    if !decoded.starts_with('/') {
        return None;
    }
    let mut posix = decoded.to_owned();
    while posix.len() > 1 && posix.ends_with('/') {
        posix.pop();
    }
    Some(posix)
}

#[cfg(test)]
mod tests {
    use super::{Osc7Collector, parse_osc7_uri_for_platform};

    #[test]
    fn parses_posix_file_uris_with_percent_encoding_and_trailing_slashes() {
        assert_eq!(
            parse_osc7_uri_for_platform(b"file://localhost/home/user/proj", false).as_deref(),
            Some("/home/user/proj")
        );
        assert_eq!(
            parse_osc7_uri_for_platform(b"file:///tmp/my%20workspace/dir/", false).as_deref(),
            Some("/tmp/my workspace/dir")
        );
        assert_eq!(
            parse_osc7_uri_for_platform(b"file://devbox/", false).as_deref(),
            Some("/")
        );
        assert_eq!(
            parse_osc7_uri_for_platform(b"FILE://host/tmp/caf%C3%A9", false).as_deref(),
            Some("/tmp/caf\u{e9}")
        );
        // Literal '+' stays '+' in file:// URIs.
        assert_eq!(
            parse_osc7_uri_for_platform(b"file:///tmp/c++/src", false).as_deref(),
            Some("/tmp/c++/src")
        );
    }

    #[test]
    fn parses_windows_drive_file_uris() {
        assert_eq!(
            parse_osc7_uri_for_platform(b"file:///C:/Users/dev/project/", true).as_deref(),
            Some(r"C:\Users\dev\project")
        );
        assert_eq!(
            parse_osc7_uri_for_platform(b"file://localhost/D%3A/work/", true).as_deref(),
            Some(r"D:\work")
        );
        assert_eq!(
            parse_osc7_uri_for_platform(b"file:///C:/", true).as_deref(),
            Some(r"C:\")
        );
        assert_eq!(
            parse_osc7_uri_for_platform(b"file:///C:", true).as_deref(),
            Some(r"C:\")
        );
    }

    #[test]
    fn rejects_invalid_or_unsafe_osc7_uris() {
        for bad in [
            b"".as_slice(),
            b"https://example.com/foo",
            b"file://localhost",
            b"file://bad host/tmp",
            b"file:///tmp/bad%ZZ",
            b"file:///tmp/bad%2",
            b"file:///tmp/nul%00dir",
            b"file:///tmp/ctrl%07dir",
            b"file:///tmp/\xff\xfe",
        ] {
            assert_eq!(parse_osc7_uri_for_platform(bad, false), None, "{bad:?}");
        }
    }

    #[test]
    fn handles_linux_long_paths_without_truncation() {
        let deep = "/a".repeat(2500);
        let uri = format!("file://localhost{deep}");
        assert!(deep.len() > 4096);
        assert_eq!(
            parse_osc7_uri_for_platform(uri.as_bytes(), false).as_deref(),
            Some(deep.as_str())
        );
    }

    #[test]
    fn collector_ignores_other_osc_and_aborted_sequences() {
        let mut c = Osc7Collector::default();
        // OSC 0 title is ignored without buffering.
        c.begin();
        for &b in b"0;window title" {
            c.push(b);
        }
        assert_eq!(c.finish(), None);

        // Aborted OSC 7 returns nothing, and does not corrupt the next valid OSC 7.
        c.begin();
        for &b in b"7;file:///partial" {
            c.push(b);
        }
        c.abort();
        c.begin();
        for &b in b"7;file:///next/dir" {
            c.push(b);
        }
        assert_eq!(c.finish().as_deref(), Some("/next/dir"));
    }
}
