use std::fs;

use serde_json::json;
use similar::{DiffOp, TextDiff};

use crate::protocol::Outbox;
use crate::state::{FileChange, Hunk, Shared};
use crate::ui;

pub fn build_change(
    id: String,
    path: std::path::PathBuf,
    rel: String,
    old: String,
    new: String,
) -> FileChange {
    let old_lines: Vec<String> = old.split_inclusive('\n').map(str::to_string).collect();
    let new_lines: Vec<String> = new.split_inclusive('\n').map(str::to_string).collect();
    let diff = TextDiff::from_lines(old.as_str(), new.as_str());
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut current: Option<(usize, usize, Vec<String>)> = None;

    let flush = |current: &mut Option<(usize, usize, Vec<String>)>, hunks: &mut Vec<Hunk>| {
        if let Some((old_start, old_len, lines)) = current.take() {
            hunks.push(Hunk {
                old_start,
                old_len,
                new_lines: lines,
                accepted: true,
            });
        }
    };

    for op in diff.ops() {
        match op {
            DiffOp::Equal { .. } => flush(&mut current, &mut hunks),
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                let entry = current.get_or_insert_with(|| (*old_index, 0, Vec::new()));
                entry.0 = entry.0.min(*old_index);
                entry.1 = entry.1.max(*old_index + *old_len - entry.0);
            }
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => {
                let entry = current.get_or_insert_with(|| (*old_index, 0, Vec::new()));
                entry.0 = entry.0.min(*old_index);
                entry.1 = entry.1.max(old_index.saturating_sub(entry.0));
                for line in new_lines.iter().skip(*new_index).take(*new_len) {
                    entry.2.push(line.clone());
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let entry = current.get_or_insert_with(|| (*old_index, 0, Vec::new()));
                entry.0 = entry.0.min(*old_index);
                entry.1 = entry.1.max(*old_index + *old_len - entry.0);
                for line in new_lines.iter().skip(*new_index).take(*new_len) {
                    entry.2.push(line.clone());
                }
            }
        }
    }
    flush(&mut current, &mut hunks);

    if hunks.is_empty() && old != new {
        hunks.push(Hunk {
            old_start: 0,
            old_len: old_lines.len(),
            new_lines,
            accepted: true,
        });
    }

    FileChange {
        id,
        rel,
        path,
        old,
        hunks,
    }
}

pub fn rebuild_text(change: &FileChange) -> String {
    let old_lines: Vec<String> = change
        .old
        .split_inclusive('\n')
        .map(str::to_string)
        .collect();
    let mut out = String::new();
    let mut cursor = 0usize;
    for hunk in &change.hunks {
        let start = hunk.old_start.min(old_lines.len());
        if start > cursor {
            for line in &old_lines[cursor..start] {
                out.push_str(line);
            }
        }
        if hunk.accepted {
            for line in &hunk.new_lines {
                out.push_str(line);
            }
        } else {
            let end = (hunk.old_start + hunk.old_len).min(old_lines.len());
            for line in &old_lines[start..end] {
                out.push_str(line);
            }
        }
        cursor = cursor.max((hunk.old_start + hunk.old_len).min(old_lines.len()));
    }
    if cursor < old_lines.len() {
        for line in &old_lines[cursor..] {
            out.push_str(line);
        }
    }
    out
}

pub fn hunk_diff(change: &FileChange, index: usize) -> String {
    let Some(hunk) = change.hunks.get(index) else {
        return String::new();
    };
    let old_lines: Vec<String> = change
        .old
        .split_inclusive('\n')
        .map(str::to_string)
        .collect();
    let mut out = String::new();
    out.push_str(&format!("--- a/{}\n+++ b/{}\n", change.rel, change.rel));
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        hunk.old_start + 1,
        hunk.old_len,
        hunk.old_start + 1,
        hunk.new_lines.len()
    ));
    for line in old_lines.iter().skip(hunk.old_start).take(hunk.old_len) {
        out.push('-');
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push('\n');
        }
    }
    for line in &hunk.new_lines {
        out.push('+');
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn write_change(change: &FileChange) -> Result<(), String> {
    let text = rebuild_text(change);
    fs::write(&change.path, text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", change.rel))
}

fn open_diff(change: &FileChange, outbox: &Outbox) {
    let current = rebuild_text(change);
    if change.old.len() + current.len() <= 2 * 1024 * 1024 {
        outbox.request(
            "winc/showDiff",
            json!({
                "title": format!("Review · {}", change.rel),
                "id": format!("review-{}", change.id),
                "left": { "title": "Before", "text": change.old },
                "right": { "title": "Current", "text": current }
            }),
        );
    }
}

pub fn set_hunk(shared: &Shared, outbox: &Outbox, change_id: &str, index: usize, accepted: bool) {
    let changed = {
        let Ok(mut state) = shared.lock() else { return };
        let Some(change) = state
            .file_changes
            .iter_mut()
            .find(|change| change.id == change_id)
        else {
            return;
        };
        let Some(hunk) = change.hunks.get_mut(index) else {
            return;
        };
        hunk.accepted = accepted;
        change.clone()
    };
    if write_change(&changed).is_ok() {
        open_diff(&changed, outbox);
        if let Ok(mut state) = shared.lock() {
            state.chat_status = format!("File updated · {}", changed.rel);
        }
        ui::render(shared, outbox);
    }
}

pub fn set_all(shared: &Shared, outbox: &Outbox, change_id: &str, accepted: bool) {
    let changed = {
        let Ok(mut state) = shared.lock() else { return };
        let Some(change) = state
            .file_changes
            .iter_mut()
            .find(|change| change.id == change_id)
        else {
            return;
        };
        for hunk in &mut change.hunks {
            hunk.accepted = accepted;
        }
        change.clone()
    };
    if write_change(&changed).is_ok() {
        open_diff(&changed, outbox);
        if let Ok(mut state) = shared.lock() {
            state.chat_status = format!("File updated · {}", changed.rel);
        }
        ui::render(shared, outbox);
    }
}
