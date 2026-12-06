//! The `pi-table` listing format (decision 0166, amendment): the table a Gentle Shell CLI prints for `--list-models` after a
//! preamble of its own messages. Columns are found by their header names and by whitespace runs, never by fixed widths.

use std::collections::HashSet;

use crate::kind::valid_option_value;

use super::{Listed, clean_label};

/// The most model rows one table keeps; any row after them is ignored.
const MAX_TABLE_ROWS: usize = 200;
/// The longest table line that is read; a longer line is malformed.
const MAX_LINE_BYTES: usize = 512;

/// The models a `pi-table` listing names, in the table's order and each id once. `None` when the output has no table: no
/// header row (a line whose first two words are `provider` and `model`, in any case), or a header with no `thinking` column
/// to tell which models take effort levels. A header with no rows is an empty table.
///
/// Each row has as many cells as the header. Its id is `provider/model`, the value `--model` takes, and its label is the
/// model's name. `thinking yes` leaves `efforts` absent, which takes every level of the kind; `thinking no` takes none.
/// Blank lines before the first row are skipped, and the first blank line after a row, or the end of the output, ends the
/// table. A malformed row is skipped.
pub(super) fn pi_table_rows(stdout: &str) -> Option<Vec<Listed>> {
    let mut lines = stdout.lines();
    let header = lines.find_map(header_words)?;
    let thinking = header.iter().position(|word| word == "thinking")?;
    let mut rows: Vec<Listed> = Vec::new();
    let mut seen = HashSet::new();
    let mut started = false;
    for line in lines {
        if line.trim().is_empty() {
            if started {
                break;
            }
            continue;
        }
        started = true;
        let Some(row) = table_row(line, header.len(), thinking) else {
            continue;
        };
        if seen.insert(row.id.clone()) {
            rows.push(row);
            if rows.len() == MAX_TABLE_ROWS {
                break;
            }
        }
    }
    Some(rows)
}

/// The lower-cased words of a header row, when its first two words are `provider` and `model`.
fn header_words(line: &str) -> Option<Vec<String>> {
    let words: Vec<String> = line
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    (words.len() >= 2 && words[0] == "provider" && words[1] == "model").then_some(words)
}

/// One row of a table with `columns` cells, or `None` when it is malformed: longer than the read limit, not `columns` cells,
/// a `thinking` cell that is neither `yes` nor `no`, or an id that is not a valid option value.
fn table_row(line: &str, columns: usize, thinking: usize) -> Option<Listed> {
    if line.len() > MAX_LINE_BYTES {
        return None;
    }
    let cells: Vec<&str> = line.split_whitespace().collect();
    if cells.len() != columns {
        return None;
    }
    let efforts = match cells[thinking].to_ascii_lowercase().as_str() {
        "yes" => None,
        "no" => Some(Vec::new()),
        _ => return None,
    };
    let (provider, model) = (cells[0], cells[1]);
    let id = format!("{provider}/{model}");
    if !valid_option_value(&id) {
        return None;
    }
    Some(Listed {
        default_effort: None,
        variants: Vec::new(),
        label: clean_label(model, &id),
        id,
        efforts,
        resolved: None,
        replaces_declared: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPTURED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pi-model-table.txt"
    ));

    /// The ids of the captured table, in its order: eleven models that take effort, then one that does not.
    const CAPTURED_IDS: [&str; 12] = [
        "nan/deepseek-v4-flash",
        "nan/deepseek-v4-pro",
        "nan/gemma4",
        "nan/glm5.3",
        "nan/glm5.3-flash",
        "nan/hy4",
        "nan/kimi-k3.1-pro",
        "nan/mimo-v2.6-flash",
        "nan/qwen3.6",
        "nan/qwen3.8-flash",
        "nan/qwen3.8-max",
        "nan/plain-chat",
    ];

    const HEADER: &str = "provider  model  context  max-out  thinking  images";

    /// A table with the standard header and `rows`, one per line.
    fn table(rows: &[&str]) -> String {
        let mut text = format!("{HEADER}\n");
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        text
    }

    fn ids(rows: &[Listed]) -> Vec<&str> {
        rows.iter().map(|row| row.id.as_str()).collect()
    }

    #[test]
    fn a_captured_listing_yields_each_model_once_with_its_effort_levels() {
        let rows = pi_table_rows(CAPTURED).expect("the captured output has a table");
        assert_eq!(ids(&rows), CAPTURED_IDS);
        let glm = rows
            .iter()
            .find(|row| row.id == "nan/glm5.3")
            .expect("glm5.3 is listed");
        assert_eq!(glm.label, "glm5.3", "the label is the model name");
        assert_eq!(
            glm.efforts, None,
            "thinking yes takes every level of the kind"
        );
        let plain = rows
            .iter()
            .find(|row| row.id == "nan/plain-chat")
            .expect("plain-chat is listed");
        assert_eq!(
            plain.efforts,
            Some(Vec::new()),
            "thinking no takes no level"
        );
    }

    #[test]
    fn malformed_rows_are_skipped_and_the_rest_are_kept_in_order() {
        let text = table(&[
            "nan  good-one  1M  262K  yes  no",
            "nan  short-row  1M  262K  yes",
            "nan  extra  1M  262K  yes  no  surplus",
            "nan  maybe-thinking  1M  262K  maybe  no",
            "na$n  bad-provider  1M  262K  yes  no",
            "nan  bad=model  1M  262K  yes  no",
            "nan  good-one  1M  262K  no  no",
            "nan  good-two  1M  262K  no  yes",
        ]);
        let rows = pi_table_rows(&text).expect("a table");
        assert_eq!(ids(&rows), ["nan/good-one", "nan/good-two"], "{rows:?}");
        assert_eq!(
            rows[0].efforts, None,
            "the first row of a repeated id is the one kept"
        );
    }

    #[test]
    fn a_line_longer_than_the_read_limit_is_skipped() {
        let long = format!("nan{}glm5.3  1M  262K  yes  no", " ".repeat(600));
        let text = table(&[long.as_str(), "nan  kept  1M  262K  yes  no"]);
        let rows = pi_table_rows(&text).expect("a table");
        assert_eq!(ids(&rows), ["nan/kept"]);
    }

    #[test]
    fn a_header_is_found_in_any_case_and_a_text_without_one_is_no_table() {
        let upper = "PROVIDER MODEL CONTEXT MAX-OUT THINKING IMAGES\nnan glm5.3 1M 262K yes no\n";
        assert_eq!(ids(&pi_table_rows(upper).expect("a table")), ["nan/glm5.3"]);
        let no_header = "gentle-shell: starting\nid\tlabel\nnan\tglm5.3\n";
        assert_eq!(
            pi_table_rows(no_header),
            None,
            "output without a header row is no table, never an empty listing"
        );
        let no_thinking = "provider model context\nnan glm5.3 1M\n";
        assert_eq!(
            pi_table_rows(no_thinking),
            None,
            "a header without a thinking column cannot tell which models take effort"
        );
    }

    #[test]
    fn a_blank_line_after_the_rows_ends_the_table() {
        let text = format!(
            "{}\n{HEADER}\nnan  later  1M  1M  no  no\n",
            table(&["nan  first  1M  262K  yes  no"])
        );
        assert_eq!(
            ids(&pi_table_rows(&text).expect("a table")),
            ["nan/first"],
            "a second table after a blank line is not read"
        );
    }

    #[test]
    fn the_table_keeps_at_most_200_rows() {
        let rows: Vec<String> = (0..250)
            .map(|index| format!("nan  model-{index}  1M  262K  yes  no"))
            .collect();
        let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
        let kept = pi_table_rows(&table(&refs)).expect("a table");
        assert_eq!(kept.len(), 200);
        assert_eq!(
            kept.last().map(|row| row.id.as_str()),
            Some("nan/model-199")
        );
    }

    #[test]
    fn a_header_with_no_rows_is_an_empty_table() {
        assert_eq!(pi_table_rows(&format!("{HEADER}\n")), Some(Vec::new()));
    }
}
