//! FileIcon: shared file-type glyphs for workspace trees and mention rows (A46 to A48).

use crate::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind};
use crate::theme::TextStyled;
use crate::tokens::{Color, Palette, RADIUS_XS, SIZE_ICON_SM, SIZE_ICON_XS, SPACE_1, TYPE_CAPTION};
use gpui::{AnyElement, IntoElement, ParentElement, Styled, div, px};

/// A typed file's badge: its short label, foreground colour, and optional background fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypedBadge {
    pub label: &'static str,
    pub ink: u32,
    pub fill: Option<u32>,
}

/// The resolved glyph kind for a file path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIconKind {
    Agent(AgentKind),
    Badge(TypedBadge),
    Generic,
}

/// Extracts the terminal filename component across `/` and `\` separators.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

const fn badge(label: &'static str, ink: u32, fill: Option<u32>) -> TypedBadge {
    TypedBadge { label, ink, fill }
}

/// Resolves the agent mark for agent instruction files.
fn agent_kind_for_name(name: &str) -> Option<AgentKind> {
    match name {
        "CLAUDE.md" => Some(AgentKind::Claude),
        "AGENTS.md" => Some(AgentKind::Codex),
        "GEMINI.md" => Some(AgentKind::Gemini),
        _ => None,
    }
}

/// Resolves a typed badge for `name`, handling special filenames, dotfiles, and extensions.
fn typed_badge_for_name(name: &str) -> Option<TypedBadge> {
    if name.is_empty() {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if lower == ".env" || lower.starts_with(".env.") {
        return Some(badge("ENV", 0xecd53f, None));
    }
    if lower == "dockerfile" {
        return Some(badge("DKR", 0x2496ed, None));
    }
    if lower == "makefile" {
        return Some(badge("MK", 0x5ea228, None));
    }
    // Reject dotfiles without a stem (e.g. `.atl`) and trailing dots (e.g. `foo.`).
    let (stem, extension) = lower.rsplit_once('.')?;
    if stem.is_empty() || extension.is_empty() {
        return None;
    }
    typed_badge_for_extension(extension)
}

/// Representative colours of the file types (A47). Literal RGB values are used until design
/// tokens cover file badges (decision 0027).
fn typed_badge_for_extension(extension: &str) -> Option<TypedBadge> {
    let spec = match extension {
        // Core design-system A47 specs
        "ts" | "mts" | "cts" => ("TS", 0x3178c6, None),
        "tsx" => ("TSX", 0x61dafb, None),
        "js" | "mjs" | "cjs" => ("JS", 0xf7df1e, None),
        "jsx" => ("JSX", 0x61dafb, None),
        "rs" => ("RS", 0xdea584, None),
        "py" | "pyi" => ("PY", 0xffd43b, Some(0x3776ab)),
        "css" | "scss" | "sass" | "less" => ("CSS", 0x663399, None),
        "json" | "jsonc" | "jsonl" => ("{}", 0xcbcb41, None),
        // Markup, documents, config, data
        "html" | "htm" => ("HTML", 0xe34f26, None),
        "pdf" => ("PDF", 0xe53935, None),
        "md" | "mdx" | "markdown" => ("MD", 0x519aba, None),
        "toml" => ("TOML", 0x9c4221, None),
        "yaml" | "yml" => ("YML", 0xcb171e, None),
        "xml" | "plist" => ("XML", 0xf26b3a, None),
        "svg" => ("SVG", 0xffb13b, None),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "bmp" => ("IMG", 0xa074c4, None),
        "csv" | "tsv" => ("CSV", 0x21a366, None),
        "txt" | "log" => ("TXT", 0x8e9297, None),
        "zip" | "tar" | "gz" | "7z" | "rar" => ("ZIP", 0xafb42b, None),
        "lock" => ("LOCK", 0x8e8e93, None),
        // Shell and scripting
        "sh" | "bash" | "zsh" => ("SH", 0x4eaa25, None),
        "ps1" | "psm1" | "psd1" => ("PS", 0x5391fe, None),
        "bat" | "cmd" => ("CMD", 0x89e051, None),
        "sql" => ("SQL", 0xe38c00, None),
        // Languages and frameworks
        "go" => ("GO", 0x00add8, None),
        "java" => ("JAVA", 0xe76f00, None),
        "kt" | "kts" => ("KT", 0x7f52ff, None),
        "swift" => ("SW", 0xf05138, None),
        "c" | "h" => ("C", 0x5c6bc0, None),
        "cpp" | "cc" | "cxx" | "hpp" => ("C++", 0x659ad2, None),
        "cs" => ("C#", 0x9b4f96, None),
        "rb" => ("RB", 0xcc342d, None),
        "php" => ("PHP", 0x777bb4, None),
        "lua" => ("LUA", 0x5b6ee1, None),
        "dart" => ("DART", 0x0175c2, None),
        "vue" => ("VUE", 0x41b883, None),
        "svelte" => ("SV", 0xff3e00, None),
        _ => return None,
    };
    Some(badge(spec.0, spec.1, spec.2))
}

/// Returns the typed badge metadata for `path`, if it maps to a file-type badge.
pub fn typed_badge_for_path(path: &str) -> Option<TypedBadge> {
    let name = file_name(path);
    if agent_kind_for_name(name).is_some() {
        return None;
    }
    typed_badge_for_name(name)
}

/// Resolves the icon kind for `path` (agent mark, typed badge, or generic document glyph).
pub fn file_icon_kind(path: &str) -> FileIconKind {
    let name = file_name(path);
    if let Some(agent) = agent_kind_for_name(name) {
        return FileIconKind::Agent(agent);
    }
    match typed_badge_for_name(name) {
        Some(badge) => FileIconKind::Badge(badge),
        None => FileIconKind::Generic,
    }
}

/// The icon before a file name: the agent mark for `CLAUDE.md`, `AGENTS.md`, and `GEMINI.md`,
/// a typed badge for known file types, and a grey document for every other file (A46 to A48).
pub fn file_glyph(path: &str, p: &Palette) -> AnyElement {
    match file_icon_kind(path) {
        FileIconKind::Agent(kind) => AgentIcon::new(kind)
            .size(AgentIconSize::Small)
            .into_any_element(),
        FileIconKind::Badge(badge) => {
            let ink = colour(badge.ink);
            let tile = div()
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .min_w(px(SIZE_ICON_SM))
                .h(px(SIZE_ICON_SM))
                .px(px(SPACE_1))
                .rounded(px(RADIUS_XS))
                .text_style(TYPE_CAPTION)
                .text_color(ink)
                .child(badge.label);
            match badge.fill {
                Some(fill) => tile.bg(colour(fill)),
                None => tile.border_1().border_color(ink),
            }
            .into_any_element()
        }
        FileIconKind::Generic => div()
            .flex_none()
            .w(px(SIZE_ICON_XS))
            .h(px(SIZE_ICON_SM))
            .rounded(px(RADIUS_XS))
            .bg(p.text.tertiary)
            .into_any_element(),
    }
}

fn colour(rgb: u32) -> Color {
    Color::rgba8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_exact_design_system_spec_colors() {
        for path in ["a.ts", "a.mts", "a.cts"] {
            assert_eq!(
                typed_badge_for_path(path),
                Some(badge("TS", 0x3178c6, None)),
                "{path}"
            );
        }
        assert_eq!(
            typed_badge_for_path("App.tsx"),
            Some(badge("TSX", 0x61dafb, None))
        );
        for path in ["a.js", "a.mjs", "a.cjs"] {
            assert_eq!(
                typed_badge_for_path(path),
                Some(badge("JS", 0xf7df1e, None)),
                "{path}"
            );
        }
        assert_eq!(
            typed_badge_for_path("App.jsx"),
            Some(badge("JSX", 0x61dafb, None))
        );
        assert_eq!(
            typed_badge_for_path("main.rs"),
            Some(badge("RS", 0xdea584, None))
        );
        for path in ["app.py", "stubs.pyi"] {
            assert_eq!(
                typed_badge_for_path(path),
                Some(badge("PY", 0xffd43b, Some(0x3776ab))),
                "{path}"
            );
        }
        for path in ["a.css", "a.scss", "a.sass", "a.less"] {
            assert_eq!(
                typed_badge_for_path(path),
                Some(badge("CSS", 0x663399, None)),
                "{path}"
            );
        }
        for path in ["a.json", "tsconfig.jsonc", "events.jsonl"] {
            assert_eq!(
                typed_badge_for_path(path),
                Some(badge("{}", 0xcbcb41, None)),
                "{path}"
            );
        }
    }

    #[test]
    fn resolves_agent_instruction_files_even_when_nested() {
        assert_eq!(
            file_icon_kind("CLAUDE.md"),
            FileIconKind::Agent(AgentKind::Claude)
        );
        assert_eq!(
            file_icon_kind("docs/CLAUDE.md"),
            FileIconKind::Agent(AgentKind::Claude)
        );
        assert_eq!(
            file_icon_kind("AGENTS.md"),
            FileIconKind::Agent(AgentKind::Codex)
        );
        assert_eq!(
            file_icon_kind("sub\\AGENTS.md"),
            FileIconKind::Agent(AgentKind::Codex)
        );
        assert_eq!(
            file_icon_kind("GEMINI.md"),
            FileIconKind::Agent(AgentKind::Gemini)
        );
        assert_eq!(typed_badge_for_path("CLAUDE.md"), None);
    }

    #[test]
    fn resolves_expanded_extensions_and_special_filenames() {
        let cases = [
            ("index.html", "HTML"),
            ("page.htm", "HTML"),
            ("manual.pdf", "PDF"),
            ("README.md", "MD"),
            ("post.mdx", "MD"),
            ("guide.markdown", "MD"),
            ("Cargo.toml", "TOML"),
            ("config.yaml", "YML"),
            ("ci.yml", "YML"),
            ("pom.xml", "XML"),
            ("Info.plist", "XML"),
            ("logo.svg", "SVG"),
            ("hero.png", "IMG"),
            ("photo.jpg", "IMG"),
            ("photo.jpeg", "IMG"),
            ("anim.gif", "IMG"),
            ("pic.webp", "IMG"),
            ("app.ico", "IMG"),
            ("bitmap.bmp", "IMG"),
            ("run.sh", "SH"),
            ("init.bash", "SH"),
            ("env.zsh", "SH"),
            ("deploy.ps1", "PS"),
            ("mod.psm1", "PS"),
            ("mod.psd1", "PS"),
            ("build.bat", "CMD"),
            ("start.cmd", "CMD"),
            ("schema.sql", "SQL"),
            ("main.go", "GO"),
            ("App.java", "JAVA"),
            ("Main.kt", "KT"),
            ("build.gradle.kts", "KT"),
            ("View.swift", "SW"),
            ("main.c", "C"),
            ("header.h", "C"),
            ("engine.cpp", "C++"),
            ("engine.cc", "C++"),
            ("engine.cxx", "C++"),
            ("engine.hpp", "C++"),
            ("Program.cs", "C#"),
            ("Rakefile.rb", "RB"),
            ("index.php", "PHP"),
            ("init.lua", "LUA"),
            ("main.dart", "DART"),
            ("App.vue", "VUE"),
            ("App.svelte", "SV"),
            ("data.csv", "CSV"),
            ("data.tsv", "CSV"),
            ("notes.txt", "TXT"),
            ("output.log", "TXT"),
            ("archive.zip", "ZIP"),
            ("archive.tar", "ZIP"),
            ("archive.gz", "ZIP"),
            ("archive.7z", "ZIP"),
            ("archive.rar", "ZIP"),
            ("Cargo.lock", "LOCK"),
            (".env", "ENV"),
            (".env.local", "ENV"),
            (".env.production", "ENV"),
            ("Dockerfile", "DKR"),
            ("Makefile", "MK"),
        ];
        for (path, expected_label) in cases {
            let actual = typed_badge_for_path(path).map(|b| b.label);
            assert_eq!(actual, Some(expected_label), "{path}");
        }
    }

    #[test]
    fn handles_nested_forward_and_backslash_paths_and_case_insensitivity() {
        assert_eq!(
            typed_badge_for_path("docs/reports/annual.PDF").map(|b| b.label),
            Some("PDF")
        );
        assert_eq!(
            typed_badge_for_path("C:\\repo\\web\\INDEX.HTML").map(|b| b.label),
            Some("HTML")
        );
        assert_eq!(
            typed_badge_for_path("crates\\ui\\src\\lib.RS").map(|b| b.label),
            Some("RS")
        );
        assert_eq!(
            typed_badge_for_path("deploy/.ENV.Production").map(|b| b.label),
            Some("ENV")
        );
        assert_eq!(
            typed_badge_for_path("docker\\dockerfile").map(|b| b.label),
            Some("DKR")
        );
        assert_eq!(
            typed_badge_for_path("build/makefile").map(|b| b.label),
            Some("MK")
        );
    }

    #[test]
    fn unknown_extensions_and_unknown_dotfiles_stay_generic() {
        for path in [
            ".atl",
            "dir/.atl",
            "dir\\.atl",
            "v1.0.rs/.atl",
            ".gitignore",
            "README",
            "file.",
            "archive.unknown",
            "dir.rs/README",
            "",
        ] {
            assert_eq!(file_icon_kind(path), FileIconKind::Generic, "{path}");
            assert_eq!(typed_badge_for_path(path), None, "{path}");
        }
        // Dotfiles with a non-empty stem and known extension still resolve normally.
        assert_eq!(
            typed_badge_for_path(".eslintrc.json").map(|b| b.label),
            Some("{}")
        );
    }
}
