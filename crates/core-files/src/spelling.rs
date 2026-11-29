//! A request's path spelled once: relative, with `/` separators and no `.` or empty part (decisions 0103, 0136).

use std::path::{Component, Path};

/// How strictly a path is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spelling {
    /// As this host spells paths (decision 0103): a backslash separates parts on Windows only.
    Host,
    /// The same spelling on every host (decision 0136): a backslash always separates parts, and a drive (`C:x`), UNC
    /// (`\\server\share`), verbatim (`\\?\`) or `~` spelling is refused even where it would be an ordinary name.
    Portable,
}

/// Why a path was refused before the disk was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathRefusal {
    Nul,
    /// Rooted, a drive, a `..` part, or another spelling that can leave the root.
    Outside,
    /// A part is named `.git` in any case.
    GitPart,
}

/// The path spelled once, or why it is refused. A rooted path, a `..` part, or a `.git` part in any case is refused.
/// An empty result names the root itself.
pub fn spell(path: &str, spelling: Spelling) -> Result<String, PathRefusal> {
    if path.contains('\0') {
        return Err(PathRefusal::Nul);
    }
    if is_rooted(path) || (spelling == Spelling::Portable && is_foreign_root(path)) {
        return Err(PathRefusal::Outside);
    }
    let spelled = if cfg!(windows) || spelling == Spelling::Portable {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    let mut parts = Vec::new();
    for part in spelled.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(PathRefusal::Outside),
            name if name.eq_ignore_ascii_case(".git") => return Err(PathRefusal::GitPart),
            name if spelling == Spelling::Portable && cfg!(windows) => {
                windows_part(name)?;
                parts.push(name);
            }
            name => parts.push(name),
        }
    }
    Ok(parts.join("/"))
}

/// Whether the path starts at a root or a drive, which a workspace-relative path never does.
fn is_rooted(path: &str) -> bool {
    Path::new(path)
        .components()
        .next()
        .is_some_and(|part| matches!(part, Component::RootDir | Component::Prefix(_)))
}

/// A root spelled for another host: a leading separator (`/`, `\`, UNC, verbatim), a drive (`C:` with or without a
/// separator), or `~`, which a shell would expand to a home folder.
fn is_foreign_root(path: &str) -> bool {
    path.starts_with(['/', '\\', '~']) || path.as_bytes().get(1) == Some(&b':')
}

/// Windows drops trailing dots and spaces from a name, so `.git.` opens `.git` and `.. ` climbs; a colon names a drive
/// or an alternate data stream; a reserved name such as `NUL` or `COM1.txt` opens a device.
fn windows_part(name: &str) -> Result<(), PathRefusal> {
    let trimmed = name.trim_end_matches(['.', ' ']);
    if trimmed.eq_ignore_ascii_case(".git") {
        return Err(PathRefusal::GitPart);
    }
    if trimmed.is_empty() || trimmed == ".." || name.contains(':') || is_device_name(name) {
        return Err(PathRefusal::Outside);
    }
    Ok(())
}

/// Whether the part before the first dot, trailing spaces dropped, is one of the names Windows reserves for devices.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    let numbered = |prefix: &str| {
        upper
            .strip_prefix(prefix)
            .is_some_and(|rest| matches!(rest, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
    };
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || numbered("COM")
        || numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::{PathRefusal, Spelling, spell};

    #[test]
    fn spellings_of_one_path_normalize_to_the_same_relative_path() {
        for spelling in [Spelling::Host, Spelling::Portable] {
            assert_eq!(spell("./README.md", spelling), Ok("README.md".to_owned()));
            assert_eq!(spell("a//b/./c/", spelling), Ok("a/b/c".to_owned()));
            assert_eq!(spell(".", spelling), Ok(String::new()));
            assert_eq!(spell("", spelling), Ok(String::new()));
        }
    }

    #[test]
    fn a_climbing_rooted_or_nul_path_is_refused_in_both_spellings() {
        for spelling in [Spelling::Host, Spelling::Portable] {
            for path in ["../x", "a/../../x", "/etc/passwd", "a/..", ".."] {
                assert_eq!(spell(path, spelling), Err(PathRefusal::Outside), "{path}");
            }
            assert_eq!(spell("a\0b", spelling), Err(PathRefusal::Nul));
            for path in [".git", ".GIT/config", "x/.Git/HEAD", "./.git/config"] {
                assert_eq!(spell(path, spelling), Err(PathRefusal::GitPart), "{path}");
            }
        }
    }

    #[test]
    fn the_portable_spelling_refuses_windows_and_home_roots_on_every_host() {
        for path in [
            r"..\x",
            r"a\..\..\x",
            r"\\?\C:\x",
            r"\\server\share\x",
            r"\\.\pipe\x",
            r"\x",
            "C:x",
            "C:/x",
            r"c:\x",
            "~",
            "~/notes",
            "~user/notes",
        ] {
            assert_eq!(
                spell(path, Spelling::Portable),
                Err(PathRefusal::Outside),
                "{path}"
            );
        }
        assert_eq!(
            spell(r"x\.git\config", Spelling::Portable),
            Err(PathRefusal::GitPart)
        );
        assert_eq!(
            spell(r"docs\sub/guide.md", Spelling::Portable),
            Ok("docs/sub/guide.md".to_owned())
        );
        // A `~` past the first part is an ordinary name, as is a colon off Windows.
        assert_eq!(spell("a/~b", Spelling::Portable), Ok("a/~b".to_owned()));
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_trailing_dots_and_spaces_and_streams_are_refused() {
        for path in [".git./config", ".git /config", "a/.GIT. ."] {
            assert_eq!(
                spell(path, Spelling::Portable),
                Err(PathRefusal::GitPart),
                "{path}"
            );
        }
        for path in [
            ".. /x",
            "a/.../b",
            "a/file.txt::$DATA",
            "a/b:stream",
            "NUL",
            "a/con.txt",
            "COM1",
            "lpt9.log",
            "CONIN$",
        ] {
            assert_eq!(
                spell(path, Spelling::Portable),
                Err(PathRefusal::Outside),
                "{path}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_names_that_only_start_like_a_device_are_ordinary() {
        for path in ["console.txt", "a/COM10", "nullable.rs", "auxiliary/x"] {
            assert_eq!(
                spell(path, Spelling::Portable),
                Ok(path.to_owned()),
                "{path}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn off_windows_the_host_spelling_keeps_a_backslash_and_colons_are_names() {
        assert_eq!(
            spell(r"docs\guide.md", Spelling::Host),
            Ok(r"docs\guide.md".to_owned())
        );
        assert_eq!(
            spell("logs/10:00.log", Spelling::Portable),
            Ok("logs/10:00.log".to_owned())
        );
        assert_eq!(
            spell("a/.../b", Spelling::Portable),
            Ok("a/.../b".to_owned())
        );
    }
}
