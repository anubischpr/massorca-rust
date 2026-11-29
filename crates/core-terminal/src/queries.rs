//! The terminal queries a program waits on, found across reads, and the replies the service
//! gives when no emulator is attached (decisions 0034, 0036).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::screen::Screen;

/// The palette the service reports to a program's colour queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalTheme {
    #[default]
    Dark,
    Light,
}

/// Default foreground, background and cursor, as `(red, green, blue)`.
struct DefaultColours {
    foreground: (u8, u8, u8),
    background: (u8, u8, u8),
    cursor: (u8, u8, u8),
}

// Copied from the desktop's terminal tokens (crates/ui/src/tokens/generated.rs, `Palette::{DARK,LIGHT}.terminal`).
const DARK: DefaultColours = DefaultColours {
    foreground: (220, 220, 224),
    background: (16, 16, 18),
    cursor: (232, 232, 236),
};
const LIGHT: DefaultColours = DefaultColours {
    foreground: (31, 31, 38),
    background: (248, 248, 250),
    cursor: (31, 31, 38),
};

/// The theme every terminal of a manager answers with; it may change while they run.
#[derive(Debug, Default)]
pub(crate) struct ThemeCell(AtomicBool);

impl ThemeCell {
    pub(crate) fn get(&self) -> TerminalTheme {
        if self.0.load(Ordering::Relaxed) {
            TerminalTheme::Light
        } else {
            TerminalTheme::Dark
        }
    }

    pub(crate) fn set(&self, theme: TerminalTheme) {
        self.0
            .store(theme == TerminalTheme::Light, Ordering::Relaxed);
    }
}

/// A query found in a program's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Query {
    /// `ESC [ 6 n`: the cursor position.
    Cursor,
    /// `ESC ] 10|11|12 ; ?` ended by BEL or by ST (`ESC \`): foreground, background or cursor colour.
    Colour { slot: u8, st: bool },
    /// `ESC [ c` or `ESC [ 0 c`: primary device attributes.
    PrimaryDa,
    /// `ESC [ > c` or `ESC [ > 0 c`: secondary device attributes.
    SecondaryDa,
    /// `ESC [ > q` or `ESC [ > 0 q`: XTVERSION, the terminal's name and version.
    Xtversion,
    /// `ESC [ 5 n`: device status.
    DeviceStatus,
    /// `ESC [ ? Ps $ p`: whether private mode `Ps` is set (DECRQM).
    Mode(u32),
}

const QUERIES: &[(&[u8], Query)] = &[
    (b"\x1b[6n", Query::Cursor),
    (
        b"\x1b]10;?\x07",
        Query::Colour {
            slot: 10,
            st: false,
        },
    ),
    (
        b"\x1b]11;?\x07",
        Query::Colour {
            slot: 11,
            st: false,
        },
    ),
    (
        b"\x1b]12;?\x07",
        Query::Colour {
            slot: 12,
            st: false,
        },
    ),
    (b"\x1b]10;?\x1b\\", Query::Colour { slot: 10, st: true }),
    (b"\x1b]11;?\x1b\\", Query::Colour { slot: 11, st: true }),
    (b"\x1b]12;?\x1b\\", Query::Colour { slot: 12, st: true }),
    (b"\x1b[c", Query::PrimaryDa),
    (b"\x1b[0c", Query::PrimaryDa),
    (b"\x1b[>c", Query::SecondaryDa),
    (b"\x1b[>0c", Query::SecondaryDa),
    (b"\x1b[>q", Query::Xtversion),
    (b"\x1b[>0q", Query::Xtversion),
    (b"\x1b[5n", Query::DeviceStatus),
];
/// The longest query: a DECRQM with five mode digits, `ESC [ ? 9 9 9 9 9 $ p`.
const LONGEST: usize = 10;
/// The start of a DECRQM query, `ESC [ ?`, and the most digits its mode number may have.
const DECRQM_HEAD: &[u8] = b"\x1b[?";
const MODE_DIGITS: usize = 5;

/// Finds queries byte by byte, so one split across two reads is still found.
#[derive(Debug, Default)]
pub(crate) struct QueryScanner {
    matched: [u8; LONGEST],
    len: usize,
}

impl QueryScanner {
    /// Takes the next output byte; returns the query it completes, if any.
    pub(crate) fn feed(&mut self, byte: u8) -> Option<Query> {
        if self.len == LONGEST {
            self.drop_first();
        }
        self.matched[self.len] = byte;
        self.len += 1;
        loop {
            let matched = &self.matched[..self.len];
            if let Some(query) = exact_query(matched) {
                self.len = 0;
                return Some(query);
            }
            if self.len == 0 || is_query_prefix(matched) {
                return None;
            }
            // Not a prefix of any query: retry from the next byte, which may start one.
            self.drop_first();
        }
    }

    fn drop_first(&mut self) {
        self.matched.copy_within(1..self.len, 0);
        self.len -= 1;
    }
}

/// The query `bytes` is in full, if it is one.
fn exact_query(bytes: &[u8]) -> Option<Query> {
    QUERIES
        .iter()
        .find(|(pattern, _)| *pattern == bytes)
        .map(|(_, query)| *query)
        .or_else(|| decrqm_mode(bytes).map(Query::Mode))
}

/// Whether `bytes` could still grow into a query.
fn is_query_prefix(bytes: &[u8]) -> bool {
    QUERIES
        .iter()
        .any(|(pattern, _)| pattern.starts_with(bytes))
        || is_decrqm_prefix(bytes)
}

/// The mode of a whole DECRQM query, `ESC [ ? Ps $ p`.
fn decrqm_mode(bytes: &[u8]) -> Option<u32> {
    let digits = bytes.strip_prefix(DECRQM_HEAD)?.strip_suffix(b"$p")?;
    if digits.is_empty() || digits.len() > MODE_DIGITS || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// Whether `bytes` starts a DECRQM query: `ESC [ ?`, up to five digits, then `$p`.
fn is_decrqm_prefix(bytes: &[u8]) -> bool {
    let Some(rest) = bytes.strip_prefix(DECRQM_HEAD) else {
        return DECRQM_HEAD.starts_with(bytes);
    };
    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    digits <= MODE_DIGITS && b"$p".starts_with(&rest[digits..])
}

/// The xterm reply to a colour query: `ESC ] slot ; rgb:RRRR/GGGG/BBBB`, ended as the query was.
pub(crate) fn colour_reply(slot: u8, st: bool, theme: TerminalTheme) -> Vec<u8> {
    let colours = match theme {
        TerminalTheme::Dark => &DARK,
        TerminalTheme::Light => &LIGHT,
    };
    let (red, green, blue) = match slot {
        10 => colours.foreground,
        11 => colours.background,
        _ => colours.cursor,
    };
    let wide = |channel: u8| u16::from(channel) * 257;
    let end = if st { "\x1b\\" } else { "\x07" };
    format!(
        "\x1b]{slot};rgb:{:04x}/{:04x}/{:04x}{end}",
        wide(red),
        wide(green),
        wide(blue)
    )
    .into_bytes()
}

/// The service's reply to a capability query, or None for a query another part answers.
pub(crate) fn capability_reply(query: Query, screen: &Screen) -> Option<Vec<u8>> {
    let reply = match query {
        // A VT220 (class 62) with ANSI colour (22); the value is recorded in decision 0036.
        Query::PrimaryDa => "\x1b[?62;22c".to_owned(),
        Query::SecondaryDa => format!("\x1b[>0;{};0c", version_number(env!("CARGO_PKG_VERSION"))),
        Query::Xtversion => format!("\x1bP>|MassOrca {}\x1b\\", env!("CARGO_PKG_VERSION")),
        Query::DeviceStatus => "\x1b[0n".to_owned(),
        Query::Mode(mode) => {
            // Pm: 1 when set, 2 when reset, 0 when the mode is not one the screen follows.
            let pm = match screen.mode_is_set(mode) {
                Some(true) => 1,
                Some(false) => 2,
                None => 0,
            };
            format!("\x1b[?{mode};{pm}$y")
        }
        Query::Cursor | Query::Colour { .. } => return None,
    };
    Some(reply.into_bytes())
}

/// `major * 10000 + minor * 100 + patch`, the version as the secondary attributes report it.
fn version_number(version: &str) -> u32 {
    let mut parts = version.split('.').map(leading_number);
    let mut next = || parts.next().unwrap_or(0);
    let (major, minor, patch) = (next(), next(), next());
    major.saturating_mul(10_000) + minor.saturating_mul(100) + patch
}

/// The number at the start of `part`, so `3-rc` reads as 3.
fn leading_number(part: &str) -> u32 {
    part.bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0, |number, digit| {
            number
                .saturating_mul(10)
                .saturating_add(u32::from(digit - b'0'))
        })
}

#[cfg(test)]
mod tests {
    use super::{
        DECRQM_HEAD, LONGEST, MODE_DIGITS, QUERIES, Query, QueryScanner, TerminalTheme,
        capability_reply, colour_reply, version_number,
    };
    use crate::screen::Screen;

    fn scan(scanner: &mut QueryScanner, bytes: &[u8]) -> Vec<Query> {
        bytes
            .iter()
            .filter_map(|byte| scanner.feed(*byte))
            .collect()
    }

    #[test]
    fn finds_each_query_form() {
        let mut scanner = QueryScanner::default();
        assert_eq!(scan(&mut scanner, b"a\x1b[6nb"), [Query::Cursor]);
        assert_eq!(
            scan(&mut scanner, b"\x1b]11;?\x07\x1b]10;?\x1b\\x\x1b]12;?\x07"),
            [
                Query::Colour {
                    slot: 11,
                    st: false
                },
                Query::Colour { slot: 10, st: true },
                Query::Colour {
                    slot: 12,
                    st: false
                },
            ]
        );
    }

    #[test]
    fn finds_a_query_split_across_reads() {
        let mut scanner = QueryScanner::default();
        assert!(scan(&mut scanner, b"out\x1b]11").is_empty());
        assert!(scan(&mut scanner, b";?\x1b").is_empty());
        assert_eq!(
            scan(&mut scanner, b"\\more"),
            [Query::Colour { slot: 11, st: true }]
        );
    }

    #[test]
    fn a_broken_query_does_not_hide_the_next_one() {
        let mut scanner = QueryScanner::default();
        // An unfinished colour query whose terminator turns out to start a cursor query.
        assert_eq!(scan(&mut scanner, b"\x1b]11;?\x1b[6n"), [Query::Cursor]);
        // A colour that is set, not asked, and an OSC slot nobody answers.
        assert!(scan(&mut scanner, b"\x1b]11;#000000\x07\x1b]13;?\x07").is_empty());
    }

    #[test]
    fn replies_in_the_xterm_form_with_the_query_terminator() {
        assert_eq!(
            colour_reply(11, false, TerminalTheme::Dark),
            b"\x1b]11;rgb:1010/1010/1212\x07"
        );
        assert_eq!(
            colour_reply(10, true, TerminalTheme::Light),
            b"\x1b]10;rgb:1f1f/1f1f/2626\x1b\\"
        );
        assert_eq!(
            colour_reply(12, false, TerminalTheme::Dark),
            b"\x1b]12;rgb:e8e8/e8e8/ecec\x07"
        );
    }

    #[test]
    fn finds_each_capability_query_form() {
        let mut scanner = QueryScanner::default();
        assert_eq!(
            scan(
                &mut scanner,
                b"\x1b[c\x1b[0c\x1b[>c\x1b[>0c\x1b[>q\x1b[>0q\x1b[5n"
            ),
            [
                Query::PrimaryDa,
                Query::PrimaryDa,
                Query::SecondaryDa,
                Query::SecondaryDa,
                Query::Xtversion,
                Query::Xtversion,
                Query::DeviceStatus,
            ]
        );
        // Other CSI finals are not queries: a colour setting and a cursor movement.
        assert!(scan(&mut scanner, b"\x1b[38;5;1m\x1b[2A\x1b[>1c").is_empty());
    }

    #[test]
    fn a_capability_query_split_across_reads_is_found() {
        let mut scanner = QueryScanner::default();
        assert!(scan(&mut scanner, b"out\x1b[>").is_empty());
        assert_eq!(scan(&mut scanner, b"0q"), [Query::Xtversion]);
    }

    #[test]
    fn the_version_number_packs_major_minor_and_patch() {
        assert_eq!(version_number("0.1.0"), 100);
        assert_eq!(version_number("1.2.3-rc.1"), 10_203);
    }

    #[test]
    fn capability_replies_are_only_for_capability_queries() {
        let screen = Screen::new(80, 24);
        assert_eq!(
            capability_reply(Query::PrimaryDa, &screen).as_deref(),
            Some(b"\x1b[?62;22c".as_slice())
        );
        assert!(capability_reply(Query::Cursor, &screen).is_none());
        assert!(
            capability_reply(
                Query::Colour {
                    slot: 11,
                    st: false
                },
                &screen
            )
            .is_none()
        );
    }

    #[test]
    fn finds_decrqm_queries_of_any_mode() {
        let mut scanner = QueryScanner::default();
        assert_eq!(
            scan(&mut scanner, b"\x1b[?1$p\x1b[?2004$p"),
            [Query::Mode(1), Query::Mode(2004)]
        );
        assert_eq!(scan(&mut scanner, b"\x1b[?12345$p"), [Query::Mode(12345)]);
        // Six digits, a missing `p`, and a private sequence that is not a DECRQM are not queries.
        assert!(scan(&mut scanner, b"\x1b[?123456$p\x1b[?1$x\x1b[?25h").is_empty());
    }

    #[test]
    fn a_decrqm_query_split_across_reads_is_found() {
        let mut scanner = QueryScanner::default();
        assert!(scan(&mut scanner, b"out\x1b[?20").is_empty());
        assert_eq!(scan(&mut scanner, b"04$p"), [Query::Mode(2004)]);
    }

    #[test]
    fn every_query_fits_the_scanner_window() {
        assert!(QUERIES.iter().all(|(pattern, _)| pattern.len() <= LONGEST));
        assert!(DECRQM_HEAD.len() + MODE_DIGITS + b"$p".len() <= LONGEST);
    }
}
