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

pub fn stats(change: &FileChange) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for hunk in &change.hunks {
        if hunk.accepted {
            added += hunk.new_lines.len();
            removed += hunk.old_len;
        }
    }
    (added, removed)
}

fn open_diff(change: &FileChange, outbox: &Outbox) {
    if change.old.len() <= 1024 * 1024 {
        outbox.request(
            "winc/showDiff",
            json!({
                "title": format!("Review · {}", change.rel),
                "id": format!("review-{}", change.id),
                "left": { "title": format!("Before · {}", change.rel), "text": change.old },
                "right": { "title": format!("Current · {}", change.rel), "path": change.path }
            }),
        );
    }
}

pub fn open_change(shared: &Shared, outbox: &Outbox, change_id: &str) {
    let change = {
        let Ok(state) = shared.lock() else { return };
        state
            .file_changes
            .iter()
            .find(|change| change.id == change_id)
            .cloned()
    };
    if let Some(change) = change {
        open_diff(&change, outbox);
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

fn matching_change_id(change: &FileChange, id: &str) -> bool {
    let target = id.strip_prefix("review-").unwrap_or(id);
    change.id == target || change.rel == target
}

/// Apply a Keep/Revert action coming from Winc's native diff tab.
/// `text` is the edited right-hand buffer when Winc provides one.
pub fn apply_diff_action(
    shared: &Shared,
    outbox: &Outbox,
    id: &str,
    accepted: bool,
    text: Option<&str>,
) -> bool {
    let (changed, result) = {
        let Ok(mut state) = shared.lock() else {
            return false;
        };
        let Some(index) = state
            .file_changes
            .iter()
            .position(|change| matching_change_id(change, id))
        else {
            return false;
        };
        let current = state.file_changes[index].clone();
        let mut toggled = current.clone();
        for hunk in &mut toggled.hunks {
            hunk.accepted = accepted;
        }
        let baseline = rebuild_text(&toggled);
        let final_text = if accepted {
            text.unwrap_or(&baseline).to_string()
        } else {
            current.old.clone()
        };
        let updated = if final_text == baseline {
            toggled
        } else {
            let mut rebuilt = build_change(
                current.id.clone(),
                current.path.clone(),
                current.rel.clone(),
                current.old.clone(),
                final_text.clone(),
            );
            for hunk in &mut rebuilt.hunks {
                hunk.accepted = accepted;
            }
            rebuilt
        };
        state.file_changes[index] = updated.clone();
        let result = fs::write(&updated.path, final_text.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", updated.rel));
        (updated, result)
    };
    match result {
        Ok(()) => {
            open_diff(&changed, outbox);
            if let Ok(mut state) = shared.lock() {
                state.chat_status = if accepted {
                    format!("File kept · {}", changed.rel)
                } else {
                    format!("File undone · {}", changed.rel)
                };
            }
            ui::render(shared, outbox);
        }
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                state.chat_status = error;
            }
            ui::render(shared, outbox);
        }
    }
    true
}

fn remove_change_by_index(shared: &Shared, index: usize) -> Option<crate::state::FileChange> {
    let mut state = shared.lock().ok()?;
    if index < state.file_changes.len() {
        Some(state.file_changes.remove(index))
    } else {
        None
    }
}

/// Resolve an inline Keep/Undo action. The row is removed from the review list.
pub fn resolve_change(shared: &Shared, outbox: &Outbox, change_id: &str, accepted: bool) {
    let (index, change, text) = {
        let Ok(state) = shared.lock() else { return };
        let Some(index) = state
            .file_changes
            .iter()
            .position(|change| change.id == change_id)
        else {
            return;
        };
        let change = state.file_changes[index].clone();
        let text = if accepted {
            rebuild_text(&change)
        } else {
            change.old.clone()
        };
        (index, change, text)
    };
    if let Err(error) = fs::write(&change.path, text.as_bytes()) {
        if let Ok(mut state) = shared.lock() {
            state.chat_status = format!("Could not update {}: {error}", change.rel);
        }
        ui::render(shared, outbox);
        return;
    }
    remove_change_by_index(shared, index);
    if let Ok(mut state) = shared.lock() {
        state.chat_status = if accepted {
            format!("File kept · {}", change.rel)
        } else {
            format!("File undone · {}", change.rel)
        };
    }
    crate::history::save_current(shared);
    ui::render(shared, outbox);
}

/// Resolve every pending inline change and clear the review list.
pub fn resolve_all(shared: &Shared, outbox: &Outbox, accepted: bool) {
    let changes: Vec<crate::state::FileChange> = {
        let Ok(state) = shared.lock() else { return };
        state.file_changes.clone()
    };
    let mut failed = String::new();
    for change in &changes {
        let text = if accepted {
            rebuild_text(change)
        } else {
            change.old.clone()
        };
        if let Err(error) = fs::write(&change.path, text.as_bytes()) {
            failed = error.to_string();
        }
    }
    if let Ok(mut state) = shared.lock() {
        state.file_changes.clear();
        state.chat_status = if failed.is_empty() {
            if accepted {
                "All file changes kept.".to_string()
            } else {
                "All file changes undone.".to_string()
            }
        } else {
            format!("Could not update all files: {failed}")
        };
    }
    crate::history::save_current(shared);
    ui::render(shared, outbox);
}

/// Apply text saved through Winc's native diff tab.
pub fn apply_saved_text(
    shared: &Shared,
    outbox: &Outbox,
    change_id: Option<&str>,
    path: &std::path::Path,
    text: &str,
) -> Result<(), String> {
    if !text.is_empty() {
        fs::write(path, text.as_bytes())
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    let index = {
        let Ok(state) = shared.lock() else {
            return Err("state lock poisoned".to_string());
        };
        state.file_changes.iter().position(|change| {
            change_id
                .map(|id| matching_change_id(change, id))
                .unwrap_or(change.path == path)
        })
    };
    if let Some(index) = index {
        let rel = {
            let state = shared
                .lock()
                .map_err(|_| "state lock poisoned".to_string())?;
            state.file_changes[index].rel.clone()
        };
        remove_change_by_index(shared, index);
        if let Ok(mut state) = shared.lock() {
            state.chat_status = format!("File kept · {rel}");
        }
    }
    crate::history::save_current(shared);
    ui::render(shared, outbox);
    Ok(())
}

/// Revert a file from a Winc native diff tab back to the original content.
pub fn revert_path(shared: &Shared, outbox: &Outbox, path: &std::path::Path) -> Result<(), String> {
    let change = {
        let Ok(state) = shared.lock() else {
            return Err("state lock poisoned".to_string());
        };
        state
            .file_changes
            .iter()
            .find(|change| change.path == path)
            .cloned()
    };
    if let Some(change) = change {
        fs::write(&change.path, change.old.as_bytes())
            .map_err(|error| format!("cannot write {}: {error}", change.rel))?;
        let index = shared
            .lock()
            .ok()
            .and_then(|state| state.file_changes.iter().position(|item| item.path == path));
        if let Some(index) = index {
            remove_change_by_index(shared, index);
        }
        if let Ok(mut state) = shared.lock() {
            state.chat_status = format!("File undone · {}", change.rel);
        }
    }
    crate::history::save_current(shared);
    ui::render(shared, outbox);
    Ok(())
}

pub fn set_everything(shared: &Shared, outbox: &Outbox, accepted: bool) {
    let changed: Vec<FileChange> = {
        let Ok(mut state) = shared.lock() else { return };
        for change in &mut state.file_changes {
            for hunk in &mut change.hunks {
                hunk.accepted = accepted;
            }
        }
        state.file_changes.clone()
    };
    for change in &changed {
        let _ = write_change(change);
        open_diff(change, outbox);
    }
    if let Ok(mut state) = shared.lock() {
        state.chat_status = if accepted {
            "All file changes kept.".to_string()
        } else {
            "All file changes undone.".to_string()
        };
    }
    ui::render(shared, outbox);
}

pub fn collapse(changes: &mut Vec<FileChange>) {
    use std::collections::HashMap;
    let mut result: Vec<FileChange> = Vec::new();
    let mut index_by_path: HashMap<std::path::PathBuf, usize> = HashMap::new();
    for change in changes.drain(..) {
        if let Some(&index) = index_by_path.get(&change.path) {
            let old = result[index].old.clone();
            let current = rebuild_text(&change);
            result[index] = build_change(change.id, change.path, change.rel, old, current);
        } else {
            index_by_path.insert(change.path.clone(), result.len());
            result.push(change);
        }
    }
    *changes = result;
}
