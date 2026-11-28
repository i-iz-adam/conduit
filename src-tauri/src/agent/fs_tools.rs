//! Scoped file tools. Every path goes through `Scope`: relative only, no `..`, no drive/UNC forms, no
//! `.git`, and the canonical target must stay inside the worktree (symlinks and junctions included).
//! Reads work in any workspace folder; writes require an active worktree and never touch the main tree.

use super::{Preview, Tool, ToolContext, ToolError, ToolRisk, WorktreeCtx};
use crate::cards::{trim_args, CardDraft, CardInput, CardMode, Export};
use crate::router::types::ToolSpec;
use crate::scope::{Scope, ScopeError};
use crate::textdiff;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WHOLE_FILE: u64 = 2 * 1024 * 1024;
const MAX_WRITE_BYTES: usize = 1024 * 1024;
const READ_CHAR_CAP: usize = 60_000;
const DEFAULT_LINES: usize = 400;
const MAX_LINES: usize = 2000;
const LIST_CAP: usize = 400;

impl From<ScopeError> for ToolError {
    fn from(e: ScopeError) -> Self {
        ToolError(e.to_string())
    }
}

pub(crate) fn scope_of(ctx: &ToolContext) -> Result<Scope, ToolError> {
    let root = ctx.root.as_ref().ok_or_else(|| ToolError("no workspace is open; open a folder first".into()))?;
    Ok(Scope::new(root)?)
}

pub(crate) fn require_worktree(ctx: &ToolContext) -> Result<(Scope, WorktreeCtx), ToolError> {
    let wt = ctx.worktree.clone().ok_or_else(|| {
        ToolError("no worktree is active, and Conduit never modifies your main working tree. Ask the user to create or select a worktree in the Director view, then try again.".into())
    })?;
    Ok((scope_of(ctx)?, wt))
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    args[key].as_str().ok_or_else(|| ToolError(format!("missing string argument `{key}`")))
}

fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

/// Replaces a file atomically (temp file + rename in the same folder). The rename also breaks any hard
/// link the target might have had to a file outside the worktree. Retries when Windows reports the file
/// locked by an indexer or antivirus.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("path has no parent"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".conduit-tmp-{}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, bytes)?;
    let mut last = None;
    for attempt in 0..6 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(80 * (attempt + 1)));
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(last.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

fn is_crlf(text: &str) -> bool {
    let crlf = text.matches("\r\n").count();
    crlf > 0 && crlf * 2 >= text.matches('\n').count()
}

/// Keeps a CRLF file CRLF when the model (which writes `\n`) replaces it.
fn match_line_endings(existing: &str, new: &str) -> String {
    if is_crlf(existing) && !new.contains('\r') { new.replace('\n', "\r\n") } else { new.to_string() }
}

struct WritePlan {
    abs: PathBuf,
    rel: String,
    old: Option<String>,
    new: String,
}

fn read_text_for_edit(abs: &Path, rel: &str) -> Result<String, ToolError> {
    let md = std::fs::metadata(abs).map_err(|e| ToolError(format!("{rel}: {e}")))?;
    if md.is_dir() {
        return Err(ToolError(format!("{rel} is a directory")));
    }
    if md.len() > MAX_WHOLE_FILE {
        return Err(ToolError(format!("{rel} is {} bytes; too large to edit with these tools", md.len())));
    }
    let bytes = std::fs::read(abs).map_err(|e| ToolError(format!("{rel}: {e}")))?;
    if looks_binary(&bytes) {
        return Err(ToolError(format!("{rel} looks like a binary file; refusing to edit it")));
    }
    String::from_utf8(bytes).map_err(|_| ToolError(format!("{rel} is not valid UTF-8; refusing to edit it")))
}

fn plan_write_file(ctx: &ToolContext, args: &Value) -> Result<WritePlan, ToolError> {
    let (scope, _wt) = require_worktree(ctx)?;
    let rel_in = str_arg(args, "path")?;
    let content = str_arg(args, "content")?;
    if content.len() > MAX_WRITE_BYTES {
        return Err(ToolError(format!("content is {} bytes; the limit is {MAX_WRITE_BYTES}. Split it into several files", content.len())));
    }
    let abs = scope.resolve_for_write(rel_in)?;
    let rel = scope.rel_display(&abs);
    let (old, new) = if abs.exists() {
        let old = read_text_for_edit(&abs, &rel)?;
        let new = match_line_endings(&old, content);
        (Some(old), new)
    } else {
        (None, content.to_string())
    };
    Ok(WritePlan { abs, rel, old, new })
}

fn plan_str_replace(ctx: &ToolContext, args: &Value) -> Result<WritePlan, ToolError> {
    let (scope, _wt) = require_worktree(ctx)?;
    let rel_in = str_arg(args, "path")?;
    let (old_str, new_str) = (str_arg(args, "old_str")?, str_arg(args, "new_str")?);
    let all = args["replace_all"].as_bool().unwrap_or(false);
    if old_str.is_empty() {
        return Err(ToolError("old_str must not be empty (use write_file to create or overwrite a file)".into()));
    }
    if old_str == new_str {
        return Err(ToolError("old_str and new_str are identical; nothing to change".into()));
    }
    let abs = scope.resolve_existing(rel_in)?;
    let rel = scope.rel_display(&abs);
    let text = read_text_for_edit(&abs, &rel)?;
    // The model writes \n; on a CRLF file, match and insert CRLF so line endings stay consistent.
    let (o, n) = if is_crlf(&text) && !old_str.contains('\r') { (old_str.replace('\n', "\r\n"), new_str.replace('\n', "\r\n")) } else { (old_str.to_string(), new_str.to_string()) };
    let count = text.matches(&o).count();
    if count == 0 {
        return Err(ToolError(format!("old_str was not found in {rel}. Read the file again and copy the text exactly, including indentation")));
    }
    if count > 1 && !all {
        return Err(ToolError(format!("old_str matches {count} places in {rel}. Add surrounding lines to make it unique, or pass replace_all=true")));
    }
    let new = if all { text.replace(&o, &n) } else { text.replacen(&o, &n, 1) };
    Ok(WritePlan { abs, rel, old: Some(text), new })
}

fn diff_preview(plan: &WritePlan) -> Preview {
    let (rows, adds, dels, truncated) = textdiff::preview(plan.old.as_deref().unwrap_or(""), &plan.new, 2, 120);
    Preview {
        summary: format!("{} (+{adds} -{dels}){}", plan.rel, if plan.old.is_none() { " new file" } else { "" }),
        detail: json!({"kind": "diff", "path": plan.rel, "isNew": plan.old.is_none(), "additions": adds, "deletions": dels, "rows": rows, "truncated": truncated}),
    }
}

fn commit_plan(plan: &WritePlan) -> Result<String, ToolError> {
    atomic_write(&plan.abs, plan.new.as_bytes()).map_err(|e| ToolError(format!("could not write {}: {e}", plan.rel)))?;
    Ok(format!("wrote {} ({} bytes, {} lines)", plan.rel, plan.new.len(), plan.new.lines().count()))
}

// ------------------------------------------------------------------ read_file

pub struct ReadFile;

#[async_trait]
impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: "Read a text file in the workspace. Paths are relative to the workspace root (forward slashes). Returns up to 400 lines per call; pass start_line/end_line (1-based) to page through larger files. Set line_numbers=true to prefix lines with numbers (never include those prefixes in edits).".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer"},"end_line":{"type":"integer"},"line_numbers":{"type":"boolean"}},"required":["path"]}),
        }
    }
    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(Preview { summary: args["path"].as_str().unwrap_or("").to_string(), detail: Value::Null })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        read_core(&args, ctx)
    }
    fn card_mode(&self) -> CardMode {
        // Reading is a Conductor-only line unless a later call (for example an edit of this file) consumes it.
        CardMode::OnConsume
    }
    fn card(&self, i: &CardInput<'_>) -> CardDraft {
        let path = i.args["path"].as_str().unwrap_or("").to_string();
        let excerpt: String = i.output.lines().take(30).collect::<Vec<_>>().join("\n");
        CardDraft {
            kind: "file.read".into(),
            title: path.clone(),
            data: json!({ "path": path, "lines": i.output.lines().count(), "excerpt": excerpt }),
            exports: if path.is_empty() { vec![] } else { vec![Export { pointer: "/path".into(), value: path }] },
            ..Default::default()
        }
    }
}

/// Shared by `read_file` and `read_file_range`. Secret files (`.env*`, keys, certificates) are refused and
/// anything that looks like a credential in the returned text is masked (line count is preserved).
pub(crate) fn read_core(args: &Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let scope = scope_of(ctx)?;
        let abs = scope.resolve_existing(str_arg(args, "path")?)?;
        let rel = scope.rel_display(&abs);
        if crate::index::rules::is_secret_name(abs.file_name().and_then(|n| n.to_str()).unwrap_or("")) {
            return Err(ToolError(format!("{rel} is a secret/key file; the agent cannot read it")));
        }
        let md = std::fs::metadata(&abs).map_err(|e| ToolError(format!("{rel}: {e}")))?;
        if md.is_dir() {
            return Err(ToolError(format!("{rel} is a directory; use list_dir")));
        }
        let ranged = args["start_line"].is_u64() || args["end_line"].is_u64();
        if md.len() > MAX_READ_BYTES || (md.len() > MAX_WHOLE_FILE && !ranged) {
            return Err(ToolError(format!("{rel} is {} bytes; request a range with start_line/end_line", md.len())));
        }
        let bytes = std::fs::read(&abs).map_err(|e| ToolError(format!("{rel}: {e}")))?;
        if looks_binary(&bytes) {
            return Err(ToolError(format!("{rel} looks like a binary file ({} bytes)", bytes.len())));
        }
        let text = String::from_utf8_lossy(&bytes);
        let text = crate::index::redact::redact(&text);
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();
        let start = (args["start_line"].as_u64().unwrap_or(1) as usize).max(1);
        let end = (args["end_line"].as_u64().map(|e| e as usize).unwrap_or(start + DEFAULT_LINES - 1)).min(start + MAX_LINES - 1).min(total);
        if total == 0 {
            return Ok(format!("[{rel} is empty]"));
        }
        if start > total {
            return Err(ToolError(format!("{rel} has only {total} lines")));
        }
        let numbered = args["line_numbers"].as_bool().unwrap_or(false);
        let mut body = String::new();
        for (i, l) in lines[start - 1..end.max(start)].iter().enumerate() {
            if numbered {
                body.push_str(&format!("{:>5}| ", start + i));
            }
            body.push_str(l);
            body.push('\n');
            if body.len() > READ_CHAR_CAP {
                body.push_str("[output cut at 60000 characters; use start_line/end_line for the rest]\n");
                break;
            }
        }
        let more = if end < total { format!("[{} more lines; call again with start_line={}]\n", total - end, end + 1) } else { String::new() };
        Ok(format!("[{rel} | lines {start}-{end} of {total}]\n{body}{more}"))
}

/// `read_file_range(path, start, end)`: the precise companion of `search_code` hits (same implementation as
/// `read_file`, line numbers on by default).
pub struct ReadFileRange;

#[async_trait]
impl Tool for ReadFileRange {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file_range".into(),
            description: "Read lines start..end (1-based, inclusive, at most 400) of a workspace file, with line numbers. Use it on the path and line range returned by search_code.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"start":{"type":"integer"},"end":{"type":"integer"}},"required":["path","start","end"]}),
        }
    }
    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(Preview { summary: format!("{} {}-{}", args["path"].as_str().unwrap_or(""), args["start"], args["end"]), detail: Value::Null })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let (start, end) = (args["start"].as_u64().ok_or_else(|| ToolError("start must be a positive integer".into()))?, args["end"].as_u64().ok_or_else(|| ToolError("end must be a positive integer".into()))?);
        if end < start {
            return Err(ToolError("end must be >= start".into()));
        }
        read_core(&json!({"path": args["path"], "start_line": start, "end_line": end, "line_numbers": true}), ctx)
    }
}

// ------------------------------------------------------------------ list_dir

pub struct ListDir;

fn human(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn walk(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| (!e.file_type().map(|t| t.is_dir()).unwrap_or(false), e.file_name().to_string_lossy().to_lowercase()));
    for e in entries {
        if out.len() >= LIST_CAP {
            return;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if crate::scope::is_git_component(&name) {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            out.push(format!("{prefix}{name} (symlink, not followed)"));
        } else if ft.is_dir() {
            let heavy = matches!(name.as_str(), "target" | "node_modules" | "dist" | ".next" | "__pycache__");
            out.push(format!("{prefix}{name}/{}", if heavy { " (not expanded)" } else { "" }));
            if depth > 1 && !heavy {
                walk(&e.path(), &format!("{prefix}{name}/"), depth - 1, out);
            }
        } else {
            let size = e.metadata().map(|m| human(m.len())).unwrap_or_default();
            out.push(format!("{prefix}{name} ({size})"));
        }
    }
}

#[async_trait]
impl Tool for ListDir {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_dir".into(),
            description: "List a folder in the workspace (default: the root). depth 1-3 expands sub-folders. .git is hidden; target/ and node_modules/ are not expanded.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"depth":{"type":"integer"}}}),
        }
    }
    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(Preview { summary: args["path"].as_str().unwrap_or(".").to_string(), detail: Value::Null })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let scope = scope_of(ctx)?;
        let abs = scope.resolve_existing(args["path"].as_str().unwrap_or("."))?;
        if !abs.is_dir() {
            return Err(ToolError(format!("{} is not a directory", scope.rel_display(&abs))));
        }
        let depth = args["depth"].as_u64().unwrap_or(1).clamp(1, 3) as usize;
        let mut out = vec![];
        walk(&abs, "", depth, &mut out);
        let more = if out.len() >= LIST_CAP { format!("\n[listing cut at {LIST_CAP} entries]") } else { String::new() };
        Ok(format!("[{}]\n{}{more}", scope.rel_display(&abs), if out.is_empty() { "(empty)".to_string() } else { out.join("\n") }))
    }
}

// ------------------------------------------------------------------ write_file / str_replace

/// The Workbench card for an executed edit: the same diff rows the approval card showed, plus the outcome.
fn diff_card(i: &CardInput<'_>) -> CardDraft {
    let mut data = if i.detail.is_object() { i.detail.clone() } else { json!({}) };
    data["output"] = json!(i.output);
    data["args"] = trim_args(i.args);
    let path = i.detail["path"].as_str().or_else(|| i.args["path"].as_str()).unwrap_or("file").to_string();
    CardDraft { kind: "code.diff".into(), title: path, data, ..Default::default() }
}

pub struct WriteFile;

#[async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description: "Create or overwrite a UTF-8 text file inside the active worktree (parent folders are created). Prefer str_replace for small edits to existing files. Needs the user's approval.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}),
        }
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }
    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(diff_preview(&plan_write_file(ctx, args)?))
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        commit_plan(&plan_write_file(ctx, &args)?)
    }
    fn card_mode(&self) -> CardMode {
        CardMode::Always
    }
    fn card(&self, i: &CardInput<'_>) -> CardDraft {
        diff_card(i)
    }
}

pub struct StrReplace;

#[async_trait]
impl Tool for StrReplace {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "str_replace".into(),
            description: "Replace exact text in an existing file inside the active worktree. old_str must match exactly once (include enough surrounding lines to be unique) unless replace_all=true. Line endings are matched automatically. Needs the user's approval.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"old_str":{"type":"string"},"new_str":{"type":"string"},"replace_all":{"type":"boolean"}},"required":["path","old_str","new_str"]}),
        }
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }
    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(diff_preview(&plan_str_replace(ctx, args)?))
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        commit_plan(&plan_str_replace(ctx, &args)?)
    }    fn card_mode(&self) -> CardMode {
        CardMode::Always
    }
    fn card(&self, i: &CardInput<'_>) -> CardDraft {
        diff_card(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::approval::{FixedApprover, MemoryAudit, StaticPolicy, Tier};
    use crate::agent::{run_agent, AgentConfig, AgentEvent, SingleProviderBackend, ToolRegistry};
    use crate::router::providers::mock::{MockProvider, MockStep};
    use crate::router::types::ChatMessage;
    use std::sync::{Arc, Mutex};

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        d
    }
    fn wctx(root: &Path) -> ToolContext {
        ToolContext { workspace_id: Some("w".into()), root: Some(root.to_path_buf()), worktree: Some(WorktreeCtx { id: "wt".into(), branch: "conduit/issue-1".into(), base_sha: "x".into() }), run_id: None }
    }
    fn rctx(root: &Path) -> ToolContext {
        ToolContext { worktree: None, ..wctx(root) }
    }
    async fn run(t: &dyn Tool, args: Value, ctx: &ToolContext) -> Result<String, String> {
        t.prepare(&args, ctx).map_err(|e| e.0)?;
        t.execute(args, ctx).await.map_err(|e| e.0)
    }

    #[tokio::test]
    async fn read_file_ranges_numbers_binary_and_missing() {
        let d = dir();
        let big = (1..=1000).map(|i| format!("row {i}")).collect::<Vec<_>>().join("\n");
        std::fs::write(d.join("big.txt"), &big).unwrap();
        std::fs::write(d.join("bin.dat"), [1u8, 0, 2]).unwrap();
        let c = rctx(&d);
        let first = run(&ReadFile, json!({"path":"big.txt"}), &c).await.unwrap();
        assert!(first.starts_with("[big.txt | lines 1-400 of 1000]") && first.contains("row 400") && !first.contains("row 401") && first.contains("start_line=401"));
        let mid = run(&ReadFile, json!({"path":"big.txt","start_line":500,"end_line":502,"line_numbers":true}), &c).await.unwrap();
        assert!(mid.contains("  500| row 500") && mid.contains("  502| row 502") && !mid.contains("row 503"));
        assert!(run(&ReadFile, json!({"path":"bin.dat"}), &c).await.unwrap_err().contains("binary"));
        assert!(run(&ReadFile, json!({"path":"nope.rs"}), &c).await.unwrap_err().contains("no such file"));
        assert!(run(&ReadFile, json!({"path":"src"}), &c).await.unwrap_err().contains("list_dir"));
        assert!(run(&ReadFile, json!({"path":"big.txt","start_line":5000}), &c).await.unwrap_err().contains("only 1000 lines"));
        // Reads work on the main tree (no worktree), because they cannot change anything.
        assert!(run(&ReadFile, json!({"path":"src/lib.rs"}), &rctx(&d)).await.is_ok());
    }

    #[tokio::test]
    async fn every_file_tool_rejects_escapes_and_git_internals() {
        let d = dir();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(d.join(".git/config"), "secret").unwrap();
        let c = wctx(&d);
        for p in ["../x.txt", "..\\x.txt", "/etc/passwd", "C:\\Windows\\win.ini", "\\\\srv\\share\\f", "src/../../x", ".git/config", ".GIT/config", "GIT~1/config", "a:stream", "NUL"] {
            for (name, res) in [
                ("read", run(&ReadFile, json!({"path": p}), &c).await),
                ("list", run(&ListDir, json!({"path": p}), &c).await),
                ("write", run(&WriteFile, json!({"path": p, "content": "x"}), &c).await),
                ("replace", run(&StrReplace, json!({"path": p, "old_str": "a", "new_str": "b"}), &c).await),
            ] {
                assert!(res.is_err(), "{name} must reject {p:?}, got {res:?}");
            }
        }
        assert_eq!(std::fs::read_to_string(d.join(".git/config")).unwrap(), "secret");
        assert!(!d.parent().unwrap().join("x.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_pointing_out_cannot_be_read_or_written_through() {
        let (d, outside) = (dir(), dir());
        std::fs::write(outside.join("secret.txt"), "TOP SECRET").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), d.join("leak.txt")).unwrap();
        std::os::unix::fs::symlink(&outside, d.join("outdir")).unwrap();
        let c = wctx(&d);
        assert!(run(&ReadFile, json!({"path":"leak.txt"}), &c).await.unwrap_err().contains("outside"));
        assert!(run(&WriteFile, json!({"path":"leak.txt","content":"pwned"}), &c).await.unwrap_err().contains("outside"));
        assert!(run(&WriteFile, json!({"path":"outdir/new.txt","content":"pwned"}), &c).await.is_err());
        assert!(run(&StrReplace, json!({"path":"outdir/secret.txt","old_str":"TOP","new_str":"X"}), &c).await.is_err());
        assert_eq!(std::fs::read_to_string(outside.join("secret.txt")).unwrap(), "TOP SECRET");
        assert!(!outside.join("new.txt").exists());
        let listing = run(&ListDir, json!({"depth":2}), &c).await.unwrap();
        assert!(listing.contains("outdir (symlink, not followed)") && !listing.contains("secret.txt"));
    }

    #[tokio::test]
    async fn writes_require_a_worktree_and_never_touch_the_main_tree() {
        let d = dir();
        let before = std::fs::read_to_string(d.join("src/lib.rs")).unwrap();
        let ro = rctx(&d);
        let e = run(&WriteFile, json!({"path":"src/lib.rs","content":"x"}), &ro).await.unwrap_err();
        assert!(e.contains("no worktree is active") && e.contains("main working tree"), "{e}");
        assert!(run(&StrReplace, json!({"path":"src/lib.rs","old_str":"fn a","new_str":"fn z"}), &ro).await.is_err());
        assert_eq!(std::fs::read_to_string(d.join("src/lib.rs")).unwrap(), before);
    }

    #[tokio::test]
    async fn write_file_creates_overwrites_atomically_and_leaves_no_temp_files() {
        let d = dir();
        let c = wctx(&d);
        let r = run(&WriteFile, json!({"path":"new/deep/mod.rs","content":"pub fn f() {}\n"}), &c).await.unwrap();
        assert!(r.contains("new/deep/mod.rs"));
        assert_eq!(std::fs::read_to_string(d.join("new/deep/mod.rs")).unwrap(), "pub fn f() {}\n");
        run(&WriteFile, json!({"path":"new/deep/mod.rs","content":"pub fn g() {}\n"}), &c).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("new/deep/mod.rs")).unwrap(), "pub fn g() {}\n");
        let leftovers: Vec<_> = std::fs::read_dir(d.join("new/deep")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(leftovers, ["mod.rs"]);
        assert!(run(&WriteFile, json!({"path":"src","content":"x"}), &c).await.is_err(), "cannot overwrite a directory");
        assert!(run(&WriteFile, json!({"path":"big","content":"x".repeat(MAX_WRITE_BYTES + 1)}), &c).await.unwrap_err().contains("limit"));
        let prev = WriteFile.prepare(&json!({"path":"src/lib.rs","content":"fn a() {}\nfn c() {}\n"}), &c).unwrap();
        assert!(prev.summary.contains("src/lib.rs (+1 -1)") && prev.detail["kind"] == "diff");
        assert!(prev.detail["rows"].as_array().unwrap().iter().any(|r| r["k"] == "del" && r["t"] == "fn b() {}"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn atomic_write_does_not_modify_a_hard_linked_outside_file() {
        let (d, outside) = (dir(), dir());
        std::fs::write(outside.join("victim.txt"), "original").unwrap();
        std::fs::hard_link(outside.join("victim.txt"), d.join("hl.txt")).unwrap();
        run(&WriteFile, json!({"path":"hl.txt","content":"changed"}), &wctx(&d)).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("hl.txt")).unwrap(), "changed");
        assert_eq!(std::fs::read_to_string(outside.join("victim.txt")).unwrap(), "original", "rename replaced the link instead of writing through it");
    }

    #[tokio::test]
    async fn str_replace_unique_multiple_missing_and_replace_all() {
        let d = dir();
        let c = wctx(&d);
        run(&StrReplace, json!({"path":"src/lib.rs","old_str":"fn a() {}","new_str":"fn alpha() {}"}), &c).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("src/lib.rs")).unwrap(), "fn alpha() {}\nfn b() {}\n");
        let multi = run(&StrReplace, json!({"path":"src/lib.rs","old_str":"fn ","new_str":"pub fn "}), &c).await.unwrap_err();
        assert!(multi.contains("matches 2 places"), "{multi}");
        run(&StrReplace, json!({"path":"src/lib.rs","old_str":"fn ","new_str":"pub fn ","replace_all":true}), &c).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("src/lib.rs")).unwrap(), "pub fn alpha() {}\npub fn b() {}\n");
        assert!(run(&StrReplace, json!({"path":"src/lib.rs","old_str":"zzz","new_str":"y"}), &c).await.unwrap_err().contains("not found"));
        assert!(run(&StrReplace, json!({"path":"src/lib.rs","old_str":"","new_str":"y"}), &c).await.is_err());
        assert!(run(&StrReplace, json!({"path":"src/lib.rs","old_str":"a","new_str":"a"}), &c).await.is_err());
        assert!(run(&StrReplace, json!({"path":"src/missing.rs","old_str":"a","new_str":"b"}), &c).await.is_err());
    }

    #[tokio::test]
    async fn crlf_files_stay_crlf() {
        let d = dir();
        std::fs::write(d.join("win.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        let c = wctx(&d);
        run(&StrReplace, json!({"path":"win.txt","old_str":"one\ntwo","new_str":"uno\ndos\ndos-b"}), &c).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("win.txt")).unwrap(), "uno\r\ndos\r\ndos-b\r\nthree\r\n");
        run(&WriteFile, json!({"path":"win.txt","content":"a\nb\n"}), &c).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("win.txt")).unwrap(), "a\r\nb\r\n", "overwriting a CRLF file keeps CRLF");
        run(&WriteFile, json!({"path":"unix.txt","content":"a\nb\n"}), &c).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("unix.txt")).unwrap(), "a\nb\n", "new files are written as given");
    }

    #[tokio::test]
    async fn binary_and_non_utf8_files_are_not_edited() {
        let d = dir();
        std::fs::write(d.join("img.png"), [0x89u8, b'P', 0, 1]).unwrap();
        std::fs::write(d.join("latin1.txt"), [0x63u8, 0x61, 0x66, 0xe9]).unwrap();
        let c = wctx(&d);
        assert!(run(&StrReplace, json!({"path":"img.png","old_str":"P","new_str":"Q"}), &c).await.unwrap_err().contains("binary"));
        assert!(run(&WriteFile, json!({"path":"img.png","content":"x"}), &c).await.unwrap_err().contains("binary"));
        assert!(run(&StrReplace, json!({"path":"latin1.txt","old_str":"caf","new_str":"x"}), &c).await.unwrap_err().contains("UTF-8"));
    }

    #[tokio::test]
    async fn list_dir_hides_git_and_marks_heavy_folders() {
        let d = dir();
        for p in [".git", "target/debug", "node_modules/x"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        std::fs::write(d.join("target/debug/big.o"), "x").unwrap();
        std::fs::write(d.join("README.md"), "hi").unwrap();
        let out = run(&ListDir, json!({"depth":3}), &rctx(&d)).await.unwrap();
        assert!(out.contains("src/") && out.contains("lib.rs") && out.contains("README.md"));
        assert!(!out.contains(".git") && !out.contains("big.o") && out.contains("target/ (not expanded)") && out.contains("node_modules/ (not expanded)"));
        assert!(run(&ListDir, json!({"path":"README.md"}), &rctx(&d)).await.unwrap_err().contains("not a directory"));
    }

    /// The whole path the model takes: tool call -> approval -> file on disk, with audit rows.
    #[tokio::test]
    async fn approval_gated_edit_end_to_end_through_the_agent_loop() {
        let d = dir();
        let mut reg = ToolRegistry::new();
        reg.register(Arc::new(WriteFile));
        reg.register(Arc::new(StrReplace));
        let script = |approved_path: &str| {
            Arc::new(MockProvider::scripted(vec![
                MockStep::Calls("".into(), vec![("str_replace".into(), json!({"path": approved_path, "old_str": "fn b() {}", "new_str": "fn beta() {}"}))]),
                MockStep::Text("ok".into()),
            ]))
        };
        let audit = Arc::new(MemoryAudit::default());
        let mk = |decision| AgentConfig { approver: Some(Arc::new(FixedApprover(decision))), policy: Some(Arc::new(StaticPolicy(Tier::Card))), audit: Some(audit.clone()), ..Default::default() };
        let noop = |_e: AgentEvent| {};
        let events = Arc::new(Mutex::new(vec![]));
        let ev2 = events.clone();
        let rec = move |e: AgentEvent| ev2.lock().unwrap().push(e);

        // Denied: file unchanged.
        let denied = crate::agent::approval::Decision::Denied(None);
        run_agent(&SingleProviderBackend(script("src/lib.rs")), &reg, &mk(denied), vec![ChatMessage::user("x")], &wctx(&d), &noop).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("src/lib.rs")).unwrap(), "fn a() {}\nfn b() {}\n");
        // Approved: file changed.
        run_agent(&SingleProviderBackend(script("src/lib.rs")), &reg, &mk(crate::agent::approval::Decision::Approved), vec![ChatMessage::user("x")], &wctx(&d), &rec).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("src/lib.rs")).unwrap(), "fn a() {}\nfn beta() {}\n");
        // Escaping path: rejected before any approval, file outside untouched.
        run_agent(&SingleProviderBackend(script("../escape.rs")), &reg, &mk(crate::agent::approval::Decision::Approved), vec![ChatMessage::user("x")], &wctx(&d), &noop).await.unwrap();
        assert_eq!(audit.statuses(), ["DENIED", "APPROVED", "DENIED"]);
        assert!(events.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ToolResult { ok: true, output, .. } if output.contains("wrote src/lib.rs"))));
        // Same flow without a worktree: refused even though an approver would say yes.
        run_agent(&SingleProviderBackend(script("src/lib.rs")), &reg, &mk(crate::agent::approval::Decision::Approved), vec![ChatMessage::user("x")], &rctx(&d), &noop).await.unwrap();
        assert_eq!(audit.statuses()[3], "DENIED");
        assert!(std::fs::read_to_string(d.join("src/lib.rs")).unwrap().contains("beta"), "unchanged by the refused run");
    }
}
