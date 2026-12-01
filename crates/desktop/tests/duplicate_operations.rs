//! The ratchet on hand-built duplicates of shared desktop components.
//!
//! Each pattern counts, per file under `crates/desktop/src`, the lines that build a surface a
//! shared component already provides. The counts are checked in as
//! `duplicate_operations.baseline`. A count may only go down: a higher count fails and names the
//! component to use, and a lower count fails until the baseline is lowered in the same commit.
//!
//! A select counts only when its label, on its call or within the four lines after it, names an
//! agent, model, effort or host. Hosts and bots picked from unlabelled offers are not counted yet.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The checked-in baseline: one `pattern path count` per line; `#` starts a comment.
const BASELINE: &str = include_str!("duplicate_operations.baseline");

/// The count of one pattern in one file, keyed by `(pattern id, path under src)`.
type Counts = BTreeMap<(String, String), usize>;

/// A counted pattern: its id, the shared component that replaces it, and whether a line counts.
struct Pattern {
    id: &'static str,
    component: &'static str,
    counts_line: fn(&[&str], usize) -> bool,
}

const PATTERNS: &[Pattern] = &[
    Pattern {
        id: "popover",
        component: "a shared picker: ModelPicker, PickerView or menu_overlay",
        counts_line: popover,
    },
    Pattern {
        id: "select-agent-host",
        component: "ModelPicker for an agent, model or effort, PickerView for a host",
        counts_line: select_agent_host,
    },
    Pattern {
        id: "dialog",
        component: "flow_dialog",
        counts_line: dialog,
    },
    Pattern {
        id: "menu",
        component: "menu_overlay with a row_menu(entries) builder",
        counts_line: menu,
    },
    Pattern {
        id: "kind-icon",
        component: "identity_mark(item), the one resolver for kind and agent icons",
        counts_line: kind_icon,
    },
];

/// The labels that name an agent, model, effort or host choice.
const AGENT_HOST_LABELS: &[&str] = &[
    ".label(\"Agent\")",
    ".label(\"Model\")",
    ".label(\"Effort\")",
    ".label(\"Host\")",
];

/// Whether line `at` calls `Popover::new`.
fn popover(lines: &[&str], at: usize) -> bool {
    calls(lines[at], "Popover::new(")
}

/// Whether line `at` builds a select whose label, on the call or the four lines after it, names
/// an agent, model, effort or host.
fn select_agent_host(lines: &[&str], at: usize) -> bool {
    calls(lines[at], "SelectView::new(")
        && lines[at..(at + 5).min(lines.len())]
            .iter()
            .any(|line| AGENT_HOST_LABELS.iter().any(|label| line.contains(label)))
}

/// Whether line `at` calls `Dialog::new`.
fn dialog(lines: &[&str], at: usize) -> bool {
    calls(lines[at], "Dialog::new(")
}

/// Whether line `at` calls `MenuView::new`.
fn menu(lines: &[&str], at: usize) -> bool {
    calls(lines[at], "MenuView::new(")
}

/// Whether line `at` calls `kind_icon`.
fn kind_icon(lines: &[&str], at: usize) -> bool {
    calls(lines[at], "kind_icon(")
}

/// Whether `line` calls `callee`: the name must start the call rather than end a longer name.
fn calls(line: &str, callee: &str) -> bool {
    line.match_indices(callee).any(|(at, _)| {
        line[..at]
            .chars()
            .next_back()
            .is_none_or(|before| !(before.is_alphanumeric() || before == '_'))
    })
}

/// Every `.rs` file under `dir`, at any depth.
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).expect("the source folder") {
        let path = entry.expect("a folder entry").path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}

/// The count of every pattern in every Rust file under `src`, for the files that have one.
fn counts(src: &Path) -> Counts {
    let mut counts = Counts::new();
    for path in rust_files(src) {
        let text = fs::read_to_string(&path).expect("a source file");
        let lines: Vec<&str> = text.lines().collect();
        let relative = path
            .strip_prefix(src)
            .expect("a file under src")
            .to_string_lossy()
            .replace('\\', "/");
        for pattern in PATTERNS {
            let hits = (0..lines.len())
                .filter(|&at| (pattern.counts_line)(&lines, at))
                .count();
            if hits > 0 {
                counts.insert(key(pattern.id, &relative), hits);
            }
        }
    }
    counts
}

/// The baseline as counts: `pattern path count` per line, with blank lines and `#` comments
/// skipped.
fn parse_baseline(text: &str) -> Counts {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut fields = line.split_whitespace();
            let id = fields.next().expect("a pattern id");
            let path = fields.next().expect("a path");
            let count = fields
                .next()
                .expect("a count")
                .parse::<usize>()
                .expect("a whole number");
            (key(id, path), count)
        })
        .collect()
}

fn key(id: &str, path: &str) -> (String, String) {
    (id.to_owned(), path.to_owned())
}

/// The shared component that replaces the pattern `id`, named in failure messages.
fn component(id: &str) -> &'static str {
    PATTERNS
        .iter()
        .find(|pattern| pattern.id == id)
        .map_or("the shared component for this pattern", |pattern| {
            pattern.component
        })
}

/// Each way `actual` breaks the ratchet against `baseline`, each saying what to do about it.
fn failures(actual: &Counts, baseline: &Counts) -> Vec<String> {
    let mut found = Vec::new();
    for ((id, path), &count) in actual {
        let allowed = baseline.get(&key(id, path)).copied().unwrap_or(0);
        if count > allowed {
            found.push(format!(
                "{path} has {count} {id} uses, above the baseline of {allowed}: use {component}.",
                component = component(id),
            ));
        }
    }
    for ((id, path), &allowed) in baseline {
        let count = actual.get(&key(id, path)).copied().unwrap_or(0);
        if count < allowed {
            found.push(format!(
                "{path} has {count} {id} uses, below the baseline of {allowed}: lower the baseline \
                 in crates/desktop/tests/duplicate_operations.baseline in this same commit."
            ));
        }
    }
    found
}

#[test]
fn hand_built_duplicates_only_go_down() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let found = failures(&counts(&src), &parse_baseline(BASELINE));
    assert!(
        found.is_empty(),
        "the duplicate-operation ratchet failed:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_baseline_reads_one_count_per_pattern_and_file() {
    let baseline = parse_baseline("# a comment\n\npopover shell/home_start.rs 2\n");
    assert_eq!(
        baseline.get(&key("popover", "shell/home_start.rs")),
        Some(&2)
    );
    assert_eq!(baseline.len(), 1);
}

#[test]
fn a_count_above_the_baseline_names_the_component_to_use() {
    let actual = Counts::from([(key("popover", "shell/home_start.rs"), 2)]);
    let baseline = Counts::from([(key("popover", "shell/home_start.rs"), 1)]);
    let found = failures(&actual, &baseline);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("above the baseline of 1"), "{found:?}");
    assert!(found[0].contains("ModelPicker"), "{found:?}");
}

#[test]
fn a_count_below_the_baseline_asks_for_the_baseline_to_be_lowered() {
    let actual = Counts::from([(key("dialog", "shell/a.rs"), 1)]);
    let baseline = Counts::from([(key("dialog", "shell/a.rs"), 2)]);
    let found = failures(&actual, &baseline);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("lower the baseline"), "{found:?}");
}

#[test]
fn a_file_missing_from_the_baseline_fails_as_a_new_duplicate() {
    let actual = Counts::from([(key("menu", "shell/new.rs"), 1)]);
    let found = failures(&actual, &Counts::new());
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("above the baseline of 0"), "{found:?}");
}

#[test]
fn a_count_at_the_baseline_passes() {
    let counts = Counts::from([(key("dialog", "shell/a.rs"), 3)]);
    assert!(failures(&counts, &counts).is_empty());
}

#[test]
fn a_select_counts_only_when_its_label_names_an_agent_model_effort_or_host() {
    let agent = ["SelectView::new(kinds, cx)", "    .label(\"Agent\")"];
    assert!(select_agent_host(&agent, 0));
    let ssh = ["SelectView::new(keys, cx)", "    .label(\"SSH key\")"];
    assert!(!select_agent_host(&ssh, 0));
    let near = [
        "SelectView::new(kinds, cx)",
        "a",
        "b",
        "c",
        "    .label(\"Agent\")",
    ];
    assert!(select_agent_host(&near, 0));
    let far = [
        "SelectView::new(kinds, cx)",
        "a",
        "b",
        "c",
        "d",
        "    .label(\"Agent\")",
    ];
    assert!(!select_agent_host(&far, 0));
}

#[test]
fn a_call_inside_a_longer_name_is_not_counted() {
    assert!(!kind_icon(&["let icon = agent_kind_icon(kind);"], 0));
    assert!(kind_icon(&["let icon = kind_icon(kind);"], 0));
    assert!(!dialog(&["let dialog = ConfirmDialog::new(id);"], 0));
    assert!(dialog(&["let dialog = Dialog::new(id, title);"], 0));
}
