use serde::{Deserialize, Serialize};
use similar::{DiffTag, TextDiff};

/// The line kinds the editor uses to paint a diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffLineKind {
    Context,
    Add,
    Remove,
}

/// A diff packed for the editor: the text, the line numbers, and the kinds.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLines {
    pub value: String,
    pub line_numbers: Vec<u32>,
    pub line_kinds: Vec<DiffLineKind>,
}

/// How many lines a change added and removed.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LineCounts {
    pub added: u32,
    pub removed: u32,
}

fn split_lines(source: &str) -> Vec<&str> {
    if source.is_empty() {
        Vec::new()
    } else {
        source.split('\n').collect()
    }
}

/// The net line change between two versions of a file.
pub fn line_counts(before: &str, after: &str) -> LineCounts {
    let diff = TextDiff::from_lines(before, after);
    let mut added = 0u32;
    let mut removed = 0u32;
    for op in diff.ops() {
        match op.tag() {
            DiffTag::Delete => removed += op.old_range().len() as u32,
            DiffTag::Insert => added += op.new_range().len() as u32,
            DiffTag::Replace => {
                removed += op.old_range().len() as u32;
                added += op.new_range().len() as u32;
            }
            DiffTag::Equal => {}
        }
    }
    LineCounts { added, removed }
}

/// The diff of two versions of a file, with the context lines around a change.
pub fn diff_lines(before: &str, after: &str, context: usize) -> DiffLines {
    if before == after {
        return DiffLines {
            value: after.to_string(),
            line_numbers: Vec::new(),
            line_kinds: Vec::new(),
        };
    }
    let old = split_lines(before);
    let new = split_lines(after);
    let diff = TextDiff::from_lines(before, after);
    let mut rows: Vec<(DiffLineKind, String, u32)> = Vec::new();
    for op in diff.ops() {
        let old_range = op.old_range();
        let new_range = op.new_range();
        match op.tag() {
            DiffTag::Equal => {
                for offset in 0..old_range.len() {
                    rows.push((
                        DiffLineKind::Context,
                        old[old_range.start + offset].to_string(),
                        (new_range.start + offset + 1) as u32,
                    ));
                }
            }
            DiffTag::Delete => {
                for offset in 0..old_range.len() {
                    rows.push((
                        DiffLineKind::Remove,
                        old[old_range.start + offset].to_string(),
                        (old_range.start + offset + 1) as u32,
                    ));
                }
            }
            DiffTag::Insert => {
                for offset in 0..new_range.len() {
                    rows.push((
                        DiffLineKind::Add,
                        new[new_range.start + offset].to_string(),
                        (new_range.start + offset + 1) as u32,
                    ));
                }
            }
            DiffTag::Replace => {
                for offset in 0..old_range.len() {
                    rows.push((
                        DiffLineKind::Remove,
                        old[old_range.start + offset].to_string(),
                        (old_range.start + offset + 1) as u32,
                    ));
                }
                for offset in 0..new_range.len() {
                    rows.push((
                        DiffLineKind::Add,
                        new[new_range.start + offset].to_string(),
                        (new_range.start + offset + 1) as u32,
                    ));
                }
            }
        }
    }
    let keep = keep_rows(&rows, context);
    let mut value: Vec<String> = Vec::new();
    let mut line_numbers: Vec<u32> = Vec::new();
    let mut line_kinds: Vec<DiffLineKind> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if !keep[index] {
            continue;
        }
        value.push(row.1.clone());
        line_numbers.push(row.2);
        line_kinds.push(row.0);
    }
    DiffLines {
        value: value.join("\n"),
        line_numbers,
        line_kinds,
    }
}

/// A context line stays when a change is close to it.
fn keep_rows(rows: &[(DiffLineKind, String, u32)], context: usize) -> Vec<bool> {
    let changed: Vec<bool> = rows
        .iter()
        .map(|row| row.0 != DiffLineKind::Context)
        .collect();
    let mut keep = vec![false; rows.len()];
    for index in 0..rows.len() {
        if changed[index] {
            keep[index] = true;
            continue;
        }
        let start = index.saturating_sub(context);
        let end = (index + context + 1).min(rows.len());
        if (start..end).any(|near| changed[near]) {
            keep[index] = true;
        }
    }
    keep
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffTextInput {
    pub before: String,
    pub after: String,
    #[serde(default)]
    pub context: Option<usize>,
}

/// The diff of two versions of a file, packed for the editor.
#[tauri::command]
pub fn diff_text(input: DiffTextInput) -> DiffLines {
    diff_lines(&input.before, &input.after, input.context.unwrap_or(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_lines_a_change_added_and_removed() {
        let counts = line_counts("keep\nold", "keep\nnew\nextra");
        assert_eq!(counts.added, 2);
        assert_eq!(counts.removed, 1);
    }

    #[test]
    fn counts_a_new_file_as_all_added() {
        let counts = line_counts("", "one\ntwo\nthree");
        assert_eq!(counts.added, 3);
        assert_eq!(counts.removed, 0);
    }

    #[test]
    fn counts_a_deleted_file_as_all_removed() {
        let counts = line_counts("gone\nstill", "");
        assert_eq!(counts.added, 0);
        assert_eq!(counts.removed, 2);
    }

    #[test]
    fn diff_marks_the_changed_lines() {
        let diff = diff_lines("a\nb\nc", "a\nB\nc", 1);
        assert_eq!(diff.line_kinds.len(), diff.line_numbers.len());
        assert!(diff.line_kinds.contains(&DiffLineKind::Add));
        assert!(diff.line_kinds.contains(&DiffLineKind::Remove));
        assert!(diff.value.contains('B'));
    }
}
