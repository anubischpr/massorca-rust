//! The readers against fake vendor logs in temporary folders; no real vendor folder is read.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::HistoryHome;

mod claude;

pub(super) const SESSION: &str = "0195c0de-0000-7000-8000-0000000000a1";
pub(super) const T0: &str = "2026-11-27T10:00:00Z";
pub(super) const T1: &str = "2026-11-27T10:01:00Z";
pub(super) const T2: &str = "2026-11-27T10:02:00Z";

pub(super) fn millis(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

pub(super) fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

pub(super) fn home(kind: &str, label: &str, path: &Path) -> HistoryHome {
    HistoryHome {
        kind: kind.to_owned(),
        label: label.to_owned(),
        path: path.to_path_buf(),
    }
}

pub(super) fn user(at: &str, text: &str, cwd: &str) -> Value {
    json!({ "type": "user", "cwd": cwd, "timestamp": at, "message": { "role": "user", "content": text } })
}

pub(super) fn reply(at: &str, text: &str) -> Value {
    json!({ "type": "assistant", "timestamp": at,
            "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] } })
}
