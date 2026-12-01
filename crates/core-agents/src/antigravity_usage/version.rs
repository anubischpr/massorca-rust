//! The version agy prints for its `--version` probe, and the floor below which `/usage` is a billed model turn.

use crate::chat::version::Version;

/// The first agy release that answers `/usage` as a command; older ones send it to the model as a prompt.
pub const MIN_VERSION: Version = Version {
    major: 1,
    minor: 1,
    patch: 11,
};

/// A version agy printed: its core, and the text it was printed as (a pre-release keeps its tag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyVersion {
    version: Version,
    label: String,
}

impl AgyVersion {
    /// The first version in `stdout`, else the first in `stderr`.
    pub fn read(stdout: &str, stderr: &str) -> Option<Self> {
        Self::first_in(stdout).or_else(|| Self::first_in(stderr))
    }

    /// The first word of `text` that starts with a version, kept as printed: a `v` prefix and build metadata are not.
    fn first_in(text: &str) -> Option<Self> {
        text.split_whitespace().find_map(|word| {
            let word = word.strip_prefix('v').unwrap_or(word);
            let end = word
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
                .unwrap_or(word.len());
            let label = word[..end].trim_end_matches('.');
            let version = Version::find_in(label)?;
            Some(Self {
                version,
                label: label.to_owned(),
            })
        })
    }

    /// The version as agy printed it, such as `1.2.11` or `1.1.11-rc.1`; the latch records it so.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Whether the version is at or above [`MIN_VERSION`]. A pre-release of the floor is below it.
    pub fn reaches_floor(&self) -> bool {
        self.version > MIN_VERSION || (self.version == MIN_VERSION && !self.label.contains('-'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(stdout: &str) -> AgyVersion {
        AgyVersion::read(stdout, "").expect("a version")
    }

    #[test]
    fn the_first_version_on_stdout_is_the_probe_answer() {
        let probed = read("agy version 1.2.11\n");
        assert_eq!(probed.label(), "1.2.11");
        assert!(probed.reaches_floor());
    }

    #[test]
    fn stderr_answers_when_stdout_names_no_version() {
        let probed = AgyVersion::read("", "agy version 1.1.11\n").expect("a version");
        assert_eq!(probed.label(), "1.1.11");
        assert!(probed.reaches_floor());
    }

    #[test]
    fn a_v_prefix_and_build_metadata_are_not_part_of_the_label() {
        assert_eq!(read("v1.2.14").label(), "1.2.14");
        assert_eq!(read("1.2.11+build.7").label(), "1.2.11");
    }

    #[test]
    fn a_prerelease_keeps_its_tag_and_holds_below_its_floor() {
        let probed = read("agy version 1.1.11-rc.1");
        assert_eq!(probed.label(), "1.1.11-rc.1");
        assert!(!probed.reaches_floor());
    }

    #[test]
    fn a_prerelease_of_a_later_version_clears_the_floor() {
        assert!(read("1.2.0-rc.1").reaches_floor());
    }

    #[test]
    fn the_floor_is_reached_and_the_version_below_it_is_not() {
        assert!(read("1.1.11").reaches_floor());
        assert!(!read("agy version 1.1.10").reaches_floor());
    }

    #[test]
    fn output_with_no_version_has_none() {
        assert_eq!(AgyVersion::read("agy version unknown\n", ""), None);
        assert_eq!(AgyVersion::read("", ""), None);
    }
}
