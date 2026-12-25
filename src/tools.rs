use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::protocol::read_all_limited;
use crate::providers::ToolSpec;
use crate::state::CancelToken;

pub struct ToolResult {
    pub model_content: String,
    pub summary: String,
    pub diff: Option<String>,
    pub output: Option<String>,
    pub language: Option<String>,
}

pub fn language_for_path(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.eq_ignore_ascii_case("dockerfile") {
        return Some("dockerfile".to_string());
    }
    if name.eq_ignore_ascii_case("makefile") {
        return Some("makefile".to_string());
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let language = match ext.as_str() {
        "rs" => "rust",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "cs" => "csharp",
        "go" => "go",
        "py" | "pyi" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "sh" | "bash" | "zsh" => "shell",
        "fish" => "fish",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "scala" => "scala",
        "swift" => "swift",
        "rb" => "ruby",
        "php" => "php",
        "lua" => "lua",
        "pl" | "pm" => "perl",
        "r" => "r",
        "jl" => "julia",
        "ex" | "exs" => "elixir",
        "erl" | "hrl" => "erlang",
        "hs" => "haskell",
        "ml" | "mli" => "ocaml",
        "clj" | "cljs" | "cljc" => "clojure",
        "dart" => "dart",
        "zig" => "zig",
        "nim" => "nim",
        "v" => "v",
        "d" => "d",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "json" | "jsonc" => "json",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" | "svg" => "xml",
        "md" | "markdown" => "markdown",
        "sql" => "sql",
        "graphql" | "gql" => "graphql",
        "proto" => "protobuf",
        "vue" => "vue",
        "svelte" => "svelte",
        "astro" => "astro",
        "tf" | "tfvars" => "hcl",
        "nix" => "nix",
        "cmake" => "cmake",
        "diff" | "patch" => "diff",
        "tex" => "latex",
        "crl" | "coral" => "coral",
        "asm" | "s" => "assembly",
        "ps1" => "powershell",
        "bat" | "cmd" => "batch",
        "ini" | "cfg" | "conf" => "ini",
        "env" => "dotenv",
        "csv" => "csv",
        "log" => "log",
        _ => return None,
    };
    Some(language.to_string())
}

pub enum Mutation {
    Write {
        path: PathBuf,
        rel: String,
        old: String,
        new: String,
        diff: String,
    },
    Command {
        command: String,
        cwd: Option<PathBuf>,
        cwd_rel: Option<String>,
    },
    Noop {
        summary: String,
    },
}

impl Mutation {
    pub fn is_noop(&self) -> bool {
        matches!(self, Mutation::Noop { .. })
    }

    pub fn permission(&self) -> (String, Option<String>, bool) {
        match self {
            Mutation::Write { rel, diff, .. } => (
                format!("Allow the agent to modify `{rel}`?"),
                Some(diff.clone()),
                true,
            ),
            Mutation::Command {
                command, cwd_rel, ..
            } => {
                let detail = match cwd_rel {
                    Some(cwd) => format!("$ {command}\n\ncwd: {cwd}"),
                    None => format!("$ {command}"),
                };
                (
                    "Allow the agent to run this command?".to_string(),
                    Some(detail),
                    false,
                )
            }
            Mutation::Noop { .. } => ("No changes".to_string(), None, false),
        }
    }
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "read_file".to_string(),
            description: "Read a UTF-8 text file in the workspace. Optionally provide 1-based start_line and end_line.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path relative to the workspace root" },
                    "start_line": { "type": "integer", "description": "First line to read (1-based)" },
                    "end_line": { "type": "integer", "description": "Last line to read (1-based, inclusive)" }
                },
                "required": ["path"]
            }),
        },
        ToolSpec {
            name: "list_files".to_string(),
            description: "List files and directories in one workspace directory.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory relative to the workspace root; defaults to ." }
                }
            }),
        },
        ToolSpec {
            name: "search_text".to_string(),
            description: "Search workspace text files for a substring (case-insensitive) and return matching lines.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Text to find" },
                    "path": { "type": "string", "description": "Directory or file relative to the workspace root; defaults to ." }
                },
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: "set_todos".to_string(),
            description: "Set or update the current chat's todo list. Use this to plan multi-step work and mark items as done. Status may be pending, in_progress, done, blocked, or cancelled.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "description": "Complete replacement todo list for this chat",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": "Stable short id like t1" },
                                "text": { "type": "string", "description": "Todo text" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "done", "blocked", "cancelled"] }
                            },
                            "required": ["text"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        },
        ToolSpec {
            name: "write_file".to_string(),
            description: "Create or overwrite a file with the given content. Requires user approval and shows a diff.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        },
        ToolSpec {
            name: "replace_in_file".to_string(),
            description: "Replace exact text in a file. Requires user approval and shows a diff.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old": { "type": "string" },
                    "new": { "type": "string" },
                    "replace_all": { "type": "boolean" }
                },
                "required": ["path", "old", "new"]
            }),
        },
        ToolSpec {
            name: "run_command".to_string(),
            description: "Run a non-interactive shell command in the workspace and return stdout, stderr, and exit code. Requires user approval.".to_string(),
            schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "cwd": { "type": "string", "description": "Working directory relative to the workspace root" }
                },
                "required": ["command"]
            }),
        },
    ]
}

fn clip_chars(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i >= max {
            out.push_str("\n…");
            break;
        }
        out.push(c);
    }
    out
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn workspace_root(workspace: Option<&Path>) -> Result<PathBuf, String> {
    let root = workspace.ok_or_else(|| "No workspace folder is open".to_string())?;
    Ok(fs::canonicalize(root).unwrap_or_else(|_| normalize_lexical(root)))
}

fn resolve_path(workspace: Option<&Path>, raw: &str) -> Result<(PathBuf, String), String> {
    if raw.trim().is_empty() {
        return Err("path is empty".to_string());
    }
    if raw.contains('\0') {
        return Err("path contains a NUL byte".to_string());
    }
    let root = workspace_root(workspace)?;
    let input = Path::new(raw.trim());
    let joined = if input.is_absolute() {
        input.to_path_buf()
    } else {
        root.join(input)
    };
    let normalized = normalize_lexical(&joined);
    if !normalized.starts_with(&root) {
        return Err(format!("path is outside the workspace: {raw}"));
    }
    let resolved = if normalized.exists() {
        fs::canonicalize(&normalized).unwrap_or_else(|_| normalized.clone())
    } else if let Some(parent) = normalized.parent() {
        if let Ok(parent) = fs::canonicalize(parent) {
            parent.join(normalized.file_name().unwrap_or_default())
        } else {
            normalized.clone()
        }
    } else {
        normalized.clone()
    };
    if !resolved.starts_with(&root) {
        return Err(format!("path is outside the workspace: {raw}"));
    }
    let rel = resolved
        .strip_prefix(&root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| raw.trim().to_string());
    Ok((resolved, rel))
}

fn arg_str<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str)
}

fn arg_usize(args: &Value, names: &[&str]) -> Option<usize> {
    for name in names {
        if let Some(n) = args.get(*name).and_then(Value::as_u64) {
            return Some(n as usize);
        }
    }
    None
}

fn arg_bool(args: &Value, name: &str) -> bool {
    args.get(name).and_then(Value::as_bool).unwrap_or(false)
}

pub fn run_read_tool(
    name: &str,
    args: &Value,
    workspace: Option<&Path>,
) -> Result<ToolResult, String> {
    match name {
        "read_file" => read_file(args, workspace),
        "list_files" => list_files(args, workspace),
        "search_text" => search_text(args, workspace),
        _ => Err(format!("unknown tool: {name}")),
    }
}

fn read_file(args: &Value, workspace: Option<&Path>) -> Result<ToolResult, String> {
    let raw = arg_str(args, "path").unwrap_or("");
    let (path, rel) = resolve_path(workspace, raw)?;
    let meta = fs::metadata(&path).map_err(|e| format!("cannot read {rel}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{rel} is not a file"));
    }
    if meta.len() > 4 * 1024 * 1024 {
        return Err(format!("{rel} is too large to read ({} bytes)", meta.len()));
    }
    let bytes = fs::read(&path).map_err(|e| format!("cannot read {rel}: {e}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let start = arg_usize(args, &["start_line", "start"])
        .unwrap_or(1)
        .max(1);
    let end = arg_usize(args, &["end_line", "end"])
        .unwrap_or(total)
        .min(total.max(1));
    let end = end.max(start);
    let max_lines = 400;
    let actual_end = end
        .min(start.saturating_add(max_lines - 1))
        .min(total.max(1));
    let mut out = String::new();
    if total == 0 {
        out.push_str("(empty file)");
    } else {
        for line_no in start..=actual_end {
            if let Some(line) = lines.get(line_no - 1) {
                out.push_str(&format!("{line_no:>5}: {line}\n"));
            }
        }
        if actual_end < end {
            out.push_str(&format!(
                "\n(truncated at {actual_end}; requested through {end})\n"
            ));
        }
    }
    let out = clip_chars(&out, 30_000);
    Ok(ToolResult {
        model_content: out,
        summary: format!("read {rel} (lines {start}-{actual_end} of {total})"),
        diff: None,
        output: None,
        language: language_for_path(&rel),
    })
}

fn list_files(args: &Value, workspace: Option<&Path>) -> Result<ToolResult, String> {
    let raw = arg_str(args, "path").unwrap_or(".");
    let (path, rel) = resolve_path(workspace, raw)?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(&path).map_err(|e| format!("cannot list {rel}: {e}"))? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata().ok();
        if meta.as_ref().is_some_and(|m| m.is_dir()) {
            entries.push(format!("{name}/"));
        } else if let Some(meta) = meta {
            entries.push(format!("{name} ({} bytes)", meta.len()));
        } else {
            entries.push(name);
        }
    }
    entries.sort();
    let count = entries.len();
    if entries.len() > 500 {
        entries.truncate(500);
        entries.push("… (truncated)".to_string());
    }
    let content = if entries.is_empty() {
        "(empty directory)".to_string()
    } else {
        entries.join("\n")
    };
    Ok(ToolResult {
        model_content: content,
        summary: format!("list {rel} ({count} entries)"),
        diff: None,
        output: None,
        language: None,
    })
}

fn search_text(args: &Value, workspace: Option<&Path>) -> Result<ToolResult, String> {
    let query = arg_str(args, "query").unwrap_or("").trim();
    if query.is_empty() {
        return Err("query is empty".to_string());
    }
    let raw = arg_str(args, "path").unwrap_or(".");
    let (target, _) = resolve_path(workspace, raw)?;
    let root = workspace_root(workspace)?;
    let needle = query.to_lowercase();
    let mut matches = Vec::new();
    let mut files_seen = 0usize;
    walk_search(&target, &root, &needle, &mut matches, &mut files_seen);
    let content = if matches.is_empty() {
        "No matches".to_string()
    } else {
        matches.join("\n")
    };
    Ok(ToolResult {
        model_content: content,
        summary: format!(
            "search \"{}\" ({} matches)",
            clip_chars(query, 60),
            matches.len()
        ),
        diff: None,
        output: None,
        language: None,
    })
}

fn walk_search(
    path: &Path,
    root: &Path,
    needle: &str,
    matches: &mut Vec<String>,
    files_seen: &mut usize,
) {
    if matches.len() >= 80 || *files_seen >= 4000 {
        return;
    }
    let Ok(meta) = fs::metadata(path) else { return };
    if meta.is_file() {
        *files_seen += 1;
        if meta.len() > 1_000_000 {
            return;
        }
        let Ok(bytes) = fs::read(path) else { return };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return;
        };
        let rel = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().into_owned());
        for (line_no, line) in text.lines().enumerate() {
            if matches.len() >= 80 {
                break;
            }
            if line.to_lowercase().contains(needle) {
                matches.push(format!(
                    "{rel}:{}: {}",
                    line_no + 1,
                    clip_chars(line.trim(), 220)
                ));
            }
        }
        return;
    }
    if !meta.is_dir() {
        return;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if matches!(
        name,
        ".git" | "node_modules" | "target" | ".venv" | "dist" | "build" | ".next" | ".idea"
    ) {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for child in paths {
        if matches.len() >= 80 || *files_seen >= 4000 {
            break;
        }
        walk_search(&child, root, needle, matches, files_seen);
    }
}

pub fn prepare_mutation(
    name: &str,
    args: &Value,
    workspace: Option<&Path>,
) -> Result<Mutation, String> {
    match name {
        "write_file" => {
            let raw = arg_str(args, "path").unwrap_or("");
            let (path, rel) = resolve_path(workspace, raw)?;
            let content =
                arg_str(args, "content").ok_or_else(|| "content is required".to_string())?;
            let old = match fs::read(&path) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(format!("cannot read {rel}: {e}")),
            };
            let new = content.to_string();
            if old == new {
                return Ok(Mutation::Noop {
                    summary: format!("write {rel} (no changes)"),
                });
            }
            let diff = diff_text(&old, &new, &rel);
            Ok(Mutation::Write {
                path,
                rel,
                old,
                new,
                diff,
            })
        }
        "replace_in_file" => {
            let raw = arg_str(args, "path").unwrap_or("");
            let (path, rel) = resolve_path(workspace, raw)?;
            let old_text = arg_str(args, "old").ok_or_else(|| "old is required".to_string())?;
            let new_text = arg_str(args, "new").ok_or_else(|| "new is required".to_string())?;
            if old_text.is_empty() {
                return Err("old must not be empty".to_string());
            }
            let content =
                fs::read_to_string(&path).map_err(|e| format!("cannot read {rel}: {e}"))?;
            let count = content.matches(old_text).count();
            if count == 0 {
                return Err(format!("old text was not found in {rel}"));
            }
            if count > 1 && !arg_bool(args, "replace_all") {
                return Err(format!(
                    "old text occurs {count} times in {rel}; set replace_all or make it unique"
                ));
            }
            let updated = if arg_bool(args, "replace_all") {
                content.replace(old_text, new_text)
            } else {
                content.replacen(old_text, new_text, 1)
            };
            if updated == content {
                return Ok(Mutation::Noop {
                    summary: format!("replace in {rel} (no changes)"),
                });
            }
            let diff = diff_text(&content, &updated, &rel);
            Ok(Mutation::Write {
                path,
                rel,
                old: content,
                new: updated,
                diff,
            })
        }
        "run_command" => {
            let command = arg_str(args, "command").unwrap_or("").trim();
            if command.is_empty() {
                return Err("command is empty".to_string());
            }
            let cwd = match arg_str(args, "cwd").filter(|s| !s.trim().is_empty()) {
                Some(raw) => {
                    let (path, rel) = resolve_path(workspace, raw)?;
                    if !path.is_dir() {
                        return Err(format!("cwd is not a directory: {rel}"));
                    }
                    (Some(path), Some(rel))
                }
                None => (workspace_root(workspace).ok(), None),
            };
            Ok(Mutation::Command {
                command: command.to_string(),
                cwd: cwd.0,
                cwd_rel: cwd.1,
            })
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

pub fn apply_mutation(mutation: Mutation, cancel: &CancelToken) -> Result<ToolResult, String> {
    match mutation {
        Mutation::Noop { summary } => Ok(ToolResult {
            model_content: summary.clone(),
            summary,
            diff: None,
            output: None,
            language: None,
        }),
        Mutation::Write {
            path,
            rel,
            old: _,
            new,
            diff,
        } => {
            if cancel.is_cancelled() {
                return Err("cancelled".to_string());
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create parent folder: {e}"))?;
            }
            fs::write(&path, new.as_bytes()).map_err(|e| format!("cannot write {rel}: {e}"))?;
            let summary = format!("wrote {rel}");
            Ok(ToolResult {
                model_content: format!("Wrote {rel} successfully."),
                summary,
                diff: Some(diff),
                output: None,
                language: language_for_path(&rel),
            })
        }
        Mutation::Command {
            command,
            cwd,
            cwd_rel,
        } => {
            let output = run_shell(&command, cwd.as_deref(), cancel)?;
            let mut model = String::new();
            if let Some(code) = output.code {
                model.push_str(&format!("exit code: {code}\n"));
            } else if output.timed_out {
                model.push_str("timed out after 120 seconds\n");
            } else {
                model.push_str("terminated\n");
            }
            if !output.stdout.is_empty() {
                model.push_str("stdout:\n");
                model.push_str(&clip_chars(&output.stdout, 24_000));
                if !model.ends_with('\n') {
                    model.push('\n');
                }
            }
            if !output.stderr.is_empty() {
                model.push_str("stderr:\n");
                model.push_str(&clip_chars(&output.stderr, 12_000));
                if !model.ends_with('\n') {
                    model.push('\n');
                }
            }
            let mut ui_output = String::new();
            if !output.stdout.is_empty() {
                ui_output.push_str(&clip_chars(&output.stdout, 2200));
            }
            if !output.stderr.is_empty() {
                if !ui_output.is_empty() {
                    ui_output.push('\n');
                }
                ui_output.push_str(&clip_chars(&output.stderr, 1200));
            }
            let status = if output.timed_out {
                "timed out".to_string()
            } else if let Some(code) = output.code {
                format!("exit {code}")
            } else {
                "terminated".to_string()
            };
            let summary = match cwd_rel {
                Some(cwd) => format!("$ {command}  [{cwd}]  ({status})"),
                None => format!("$ {command}  ({status})"),
            };
            Ok(ToolResult {
                model_content: model,
                summary: clip_chars(&summary, 300),
                diff: None,
                output: if ui_output.trim().is_empty() {
                    None
                } else {
                    Some(ui_output)
                },
                language: None,
            })
        }
    }
}

struct ShellOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn run_shell(
    command: &str,
    cwd: Option<&Path>,
    cancel: &CancelToken,
) -> Result<ShellOutput, String> {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    } else {
        let mut c = Command::new("bash");
        c.args(["-lc", command]);
        c
    };
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) if !cfg!(windows) => {
            let mut c = Command::new("sh");
            c.args(["-lc", command]);
            if let Some(cwd) = cwd {
                c.current_dir(cwd);
            }
            c.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c.spawn().map_err(|e| format!("cannot start shell: {e}"))?
        }
        Err(e) => return Err(format!("cannot start shell: {e}")),
    };
    let stdout = child.stdout.take().ok_or("cannot capture stdout")?;
    let stderr = child.stderr.take().ok_or("cannot capture stderr")?;
    let out_handle = thread::spawn(move || read_all_limited(stdout, 65536));
    let err_handle = thread::spawn(move || read_all_limited(stderr, 65536));
    let start = Instant::now();
    let mut timed_out = false;
    let mut code = None;
    loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err("cancelled".to_string());
        }
        if start.elapsed() > Duration::from_secs(120) {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status.code();
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(40)),
            Err(e) => {
                let _ = child.kill();
                return Err(format!("command wait failed: {e}"));
            }
        }
    }
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(ShellOutput {
        code,
        stdout,
        stderr,
        timed_out,
    })
}

fn diff_text(old: &str, new: &str, rel: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines: Vec<&str> = if old.is_empty() {
        Vec::new()
    } else {
        old.lines().collect()
    };
    let new_lines: Vec<&str> = if new.is_empty() {
        Vec::new()
    } else {
        new.lines().collect()
    };
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix + prefix < old_lines.len()
        && suffix + prefix < new_lines.len()
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_end = old_lines.len() - suffix;
    let new_end = new_lines.len() - suffix;
    let context = 3usize;
    let start = prefix.saturating_sub(context);
    let old_context_end = (old_end + context).min(old_lines.len());
    let new_context_end = (new_end + context).min(new_lines.len());
    let mut out = String::new();
    out.push_str(&format!("--- a/{rel}\n+++ b/{rel}\n"));
    let old_count = old_context_end.saturating_sub(start);
    let new_count = new_context_end.saturating_sub(start);
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        start + 1,
        old_count,
        start + 1,
        new_count
    ));
    for line in &old_lines[start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[prefix..old_end] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in &new_lines[prefix..new_end] {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    let old_tail_start = old_end;
    let new_tail_start = new_end;
    let tail_old_len = old_context_end.saturating_sub(old_tail_start);
    let tail_new_len = new_context_end.saturating_sub(new_tail_start);
    let tail = tail_old_len.min(tail_new_len);
    for offset in 0..tail {
        out.push(' ');
        out.push_str(old_lines[old_tail_start + offset]);
        out.push('\n');
    }
    if out.chars().count() > 30_000 {
        let clipped: String = out.chars().take(30_000).collect();
        format!("{clipped}\n… (diff truncated; open the native diff for the full change)")
    } else {
        out
    }
}
