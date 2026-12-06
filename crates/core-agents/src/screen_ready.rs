//! What a run's terminal screen shows, as far as a kind's readiness marker and a mode's confirm line go (decision 0083,
//! amended). A terminal may draw a space as a cursor move, so both sides of a match lose their whitespace, control
//! characters and escape sequences first: a marker matches however its text was laid out.

/// `screen` without its escape sequences, control characters and whitespace.
pub(crate) fn compact(screen: &str) -> String {
    let mut kept = String::with_capacity(screen.len());
    let mut chars = screen.chars();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' {
            // A CSI sequence (`ESC [`) ends at its final byte, 0x40 to 0x7e; any other escape is one character long.
            if let Some('[') = chars.clone().next() {
                chars.next();
                for final_byte in chars.by_ref() {
                    if ('@'..='~').contains(&final_byte) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else if !character.is_whitespace() && !character.is_control() {
            kept.push(character);
        }
    }
    kept
}

/// Whether `screen` shows `marker`, both compacted. A marker that compacts to nothing shows nowhere.
pub(crate) fn shows(screen: &str, marker: &str) -> bool {
    let marker = compact(marker);
    !marker.is_empty() && compact(screen).contains(&marker)
}

/// The text Gentle Shell shows on an empty input line, after its prompt glyph.
const INPUT_PLACEHOLDER: &str = "type, or / for commands";

/// Whether the input line of `screen` holds nothing a typed command would join: its text after the prompt glyph is empty,
/// or only the placeholder. The last such line decides; a screen without one is not empty, so nothing is typed into it.
pub(crate) fn input_is_empty(screen: &str) -> bool {
    screen
        .lines()
        .rev()
        .find_map(|line| line.trim_start().strip_prefix('›'))
        .is_some_and(|text| {
            let text = text.trim();
            text.is_empty() || text == INPUT_PLACEHOLDER
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_matches_across_spaces_and_escape_sequences() {
        let screen = "  \u{1b}[1m✿\u{1b}[0m waiting   for input\r\n›  type";
        assert!(shows(screen, "✿ waiting for input"));
        assert!(shows(screen, "waiting\tfor\u{7}input"));
        assert_eq!(compact("a\u{1b}[31mb\u{1b}[0m"), "ab");
    }

    #[test]
    fn a_screen_without_the_marker_does_not_show_it() {
        assert!(!shows("✾ working…", "✿ waiting for input"));
        assert!(!shows("✿ waiting", "✿ waiting for input"));
        assert!(!shows("anything", "   "), "a blank marker shows nowhere");
    }

    #[test]
    fn an_input_line_holding_only_the_placeholder_or_nothing_is_empty() {
        assert!(input_is_empty(
            "✿ waiting for input\n›   type, or / for commands"
        ));
        assert!(input_is_empty("✿ waiting for input\n›"));
        assert!(!input_is_empty("✿ waiting for input\n›   hello"));
        assert!(
            !input_is_empty("✿ waiting for input"),
            "no input line: not empty"
        );
        assert!(
            input_is_empty("› old draft\n✿ waiting for input\n›   type, or / for commands"),
            "the last input line decides"
        );
    }

    #[test]
    fn the_confirm_line_is_found_whatever_its_spacing() {
        let screen = "›  /gentle:mode yolo\n Permissions:  YOLO\n✿ waiting for input";
        assert!(shows(screen, "Permissions: YOLO"));
        assert!(!shows(screen, "Permissions: NORMAL"));
    }
}
