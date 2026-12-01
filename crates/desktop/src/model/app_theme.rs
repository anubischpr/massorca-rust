//! The app theme that `appearance.theme` asks for: its choices, their words and labels, what
//! "system" shows, and the terminal colours `terminal.theme` gives it. Free of GPUI, so the rules
//! test without a window.

use massorca_protocol::methods::config::ConfigValue;
use massorca_ui::{Appearance, Theme};

/// The service setting the rail toggle and the Settings theme row write.
pub const APPEARANCE_THEME_KEY: &str = "appearance.theme";

/// The service setting that picks the terminal colours; `system` follows the app's appearance.
pub const TERMINAL_THEME_KEY: &str = "terminal.theme";

/// The choices of `appearance.theme`, in the order the Settings row shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    /// Follows the operating system's appearance.
    System,
    Dark,
    Light,
}

impl ThemeChoice {
    pub const ALL: [Self; 3] = [Self::System, Self::Dark, Self::Light];

    /// The choice a stored word names; a word the service does not declare names none.
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.word() == word)
    }

    /// The choice the service stores, or `None` while it is not known.
    pub fn from_setting(setting: Option<&ConfigValue>) -> Option<Self> {
        setting?.value.as_str().and_then(Self::from_word)
    }

    /// The word the service stores for this choice.
    pub fn word(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// The label the Settings row shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    /// The segment this choice is, in `ALL`.
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|choice| *choice == self)
            .unwrap_or(0)
    }

    /// The appearance this choice shows, given the operating system's appearance.
    pub fn resolve(self, system: Appearance) -> Appearance {
        match self {
            Self::System => system,
            Self::Dark => Appearance::Dark,
            Self::Light => Appearance::Light,
        }
    }

    /// The fixed choice for the other appearance, which the rail toggle writes.
    pub fn other_than(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Dark => Self::Light,
            Appearance::Light => Self::Dark,
        }
    }
}

/// The app theme `appearance` shows with the terminal colours `terminal` names. Only `palette.terminal`
/// differs from the appearance's own theme; `system` names that appearance's terminal colours.
pub fn theme_with_terminal(appearance: Appearance, terminal: ThemeChoice) -> Theme {
    let mut theme = Theme::new(appearance);
    theme.palette.terminal = Theme::new(terminal.resolve(appearance)).palette.terminal;
    theme
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_ui::tokens::Palette;

    fn stored(word: &str) -> ConfigValue {
        ConfigValue {
            value: word.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_three_words_the_service_declares_are_the_only_choices() {
        let words: Vec<&str> = ThemeChoice::ALL
            .iter()
            .map(|choice| choice.word())
            .collect();
        assert_eq!(words, ["system", "dark", "light"]);
        for choice in ThemeChoice::ALL {
            assert_eq!(ThemeChoice::from_word(choice.word()), Some(choice));
        }
        assert_eq!(ThemeChoice::from_word("Dark"), None);
        assert_eq!(ThemeChoice::from_word("auto"), None);
    }

    #[test]
    fn the_stored_setting_names_a_choice_only_when_it_is_known() {
        assert_eq!(ThemeChoice::from_setting(None), None);
        assert_eq!(
            ThemeChoice::from_setting(Some(&stored("light"))),
            Some(ThemeChoice::Light)
        );
        assert_eq!(ThemeChoice::from_setting(Some(&stored("sepia"))), None);
    }

    #[test]
    fn the_segments_follow_the_order_of_all() {
        let labels: Vec<&str> = ThemeChoice::ALL
            .iter()
            .map(|choice| choice.label())
            .collect();
        assert_eq!(labels, ["System", "Dark", "Light"]);
        assert_eq!(ThemeChoice::System.index(), 0);
        assert_eq!(ThemeChoice::Light.index(), 2);
    }

    #[test]
    fn system_follows_the_operating_system_and_the_others_do_not() {
        assert_eq!(
            ThemeChoice::System.resolve(Appearance::Light),
            Appearance::Light
        );
        assert_eq!(
            ThemeChoice::System.resolve(Appearance::Dark),
            Appearance::Dark
        );
        assert_eq!(
            ThemeChoice::Dark.resolve(Appearance::Light),
            Appearance::Dark
        );
        assert_eq!(
            ThemeChoice::Light.resolve(Appearance::Dark),
            Appearance::Light
        );
    }

    #[test]
    fn the_rail_toggle_asks_for_the_other_appearance() {
        assert_eq!(
            ThemeChoice::other_than(Appearance::Dark),
            ThemeChoice::Light
        );
        assert_eq!(
            ThemeChoice::other_than(Appearance::Light),
            ThemeChoice::Dark
        );
    }

    #[test]
    fn a_terminal_choice_paints_its_own_colours_in_either_appearance() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let dark = theme_with_terminal(appearance, ThemeChoice::Dark);
            assert_eq!(
                dark.palette.terminal,
                Palette::DARK.terminal,
                "dark in {appearance:?}"
            );
            let light = theme_with_terminal(appearance, ThemeChoice::Light);
            assert_eq!(
                light.palette.terminal,
                Palette::LIGHT.terminal,
                "light in {appearance:?}"
            );
        }
    }

    #[test]
    fn system_keeps_the_appearances_own_terminal_colours() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let themed = theme_with_terminal(appearance, ThemeChoice::System);
            assert_eq!(themed, Theme::new(appearance), "{appearance:?}");
        }
    }

    #[test]
    fn only_the_terminal_colours_differ_from_the_appearance_theme() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let base = Theme::new(appearance);
            for choice in ThemeChoice::ALL {
                let themed = theme_with_terminal(appearance, choice);
                let mut rest = themed.palette;
                rest.terminal = base.palette.terminal;
                assert_eq!(rest, base.palette, "{choice:?} in {appearance:?}");
                assert_eq!(themed.appearance, appearance);
                assert_eq!(themed.shadows, base.shadows);
            }
        }
    }
}
