//! The record of agy versions that billed a turn for `/usage`: a JSON file of version labels, written atomically.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde_json::Value;

use crate::chat::version::Version;

/// The key the recorded labels are stored under.
const FIELD: &str = "billed_versions";

/// The versions recorded in the latch at `path`. A missing or unreadable file records none, and only version labels
/// are read.
pub(crate) fn load(path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    value
        .get(FIELD)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|label| is_label(label))
        .map(str::to_owned)
        .collect()
}

/// Records `label` in the latch at `path`, creating the file and its folder when they are missing.
pub(crate) fn record(path: &Path, label: &str) -> io::Result<()> {
    if !is_label(label) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only a version label is recorded",
        ));
    }
    let mut billed = load(path);
    if billed.iter().any(|known| known == label) {
        return Ok(());
    }
    billed.push(label.to_owned());
    let mut object = serde_json::Map::new();
    object.insert(FIELD.to_owned(), Value::from(billed));
    write_atomically(path, &Value::Object(object).to_string())
}

/// Writes `text` to `path` through a temporary file beside it, so a reader never sees a half-written file.
pub(crate) fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the latch path has no file name",
        )
    })?;
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    fs::create_dir_all(folder)?;
    let mut temporary_name = name.to_os_string();
    temporary_name.push(format!(".{}.tmp", std::process::id()));
    let temporary = folder.join(temporary_name);
    let written = write_file(&temporary, text).and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

fn write_file(path: &Path, text: &str) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Whether `label` is a version agy could print: `MAJOR.MINOR.PATCH`, with an optional pre-release tag. The read checks
/// it too, so a version the latch could not store is never read.
pub(crate) fn is_label(label: &str) -> bool {
    let (core, tag) = match label.split_once('-') {
        Some((core, tag)) => (core, Some(tag)),
        None => (label, None),
    };
    Version::parse_exact(core).is_some()
        && tag.is_none_or(|tag| {
            !tag.is_empty()
                && tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    fn latch_in(dir: &TempDir) -> PathBuf {
        dir.path().join("latch").join("billed.json")
    }

    fn write_latch(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("a folder")).expect("create the folder");
        fs::write(path, text).expect("write the latch");
    }

    #[test]
    fn a_missing_latch_records_no_version() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        assert!(load(&latch_in(&dir)).is_empty());
    }

    #[test]
    fn a_corrupt_latch_records_no_version() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = latch_in(&dir);
        write_latch(&path, "{ not json");
        assert!(load(&path).is_empty());
    }

    #[test]
    fn only_version_labels_are_read_from_the_latch() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = latch_in(&dir);
        write_latch(
            &path,
            r#"{"billed_versions":["1.2.11","1.1.11-rc.1",5,"../escape",{"a":1},"1.2.11.9",""]}"#,
        );
        assert_eq!(load(&path), ["1.2.11", "1.1.11-rc.1"]);
    }

    #[test]
    fn a_recorded_version_is_written_as_its_label_and_read_back() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = latch_in(&dir);
        record(&path, "1.2.11").expect("the latch is written");
        assert_eq!(
            fs::read_to_string(&path).expect("the latch exists"),
            r#"{"billed_versions":["1.2.11"]}"#
        );
        assert_eq!(load(&path), ["1.2.11"]);
    }

    #[test]
    fn recording_a_version_again_keeps_one_entry_and_keeps_the_others() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = latch_in(&dir);
        record(&path, "1.2.11").expect("the latch is written");
        record(&path, "1.2.11").expect("the latch is written again");
        record(&path, "1.2.12").expect("a second version is recorded");
        assert_eq!(load(&path), ["1.2.11", "1.2.12"]);
    }

    #[test]
    fn only_a_version_label_is_recorded() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = latch_in(&dir);
        assert!(record(&path, "../../escape").is_err());
        assert!(!path.exists());
    }

    #[test]
    fn the_write_leaves_no_temporary_file_behind() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = latch_in(&dir);
        record(&path, "1.2.11").expect("the latch is written");
        let folder = path.parent().expect("a folder");
        let entries: Vec<OsString> = fs::read_dir(folder)
            .expect("read the folder")
            .map(|entry| entry.expect("a folder entry").file_name())
            .collect();
        assert_eq!(entries, [OsString::from("billed.json")]);
    }
}
