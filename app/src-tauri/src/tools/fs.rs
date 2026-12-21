//! File tools: read, write, exact-string edit, atomic multi-edit, directory listing.

use super::{Effect, FileDiff, Tool, ToolCtx, ToolOutput, diff, parse, truncate_middle};
use crate::providers::ToolSpec;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

/// Files above this size are not opened for reading or editing.
pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const DEFAULT_LINES: usize = 2000;
const MAX_LINE_CHARS: usize = 2000;
/// Read output cap, below the general tool cap so a whole read fits.
pub const READ_CAP_CHARS: usize = 50_000;

pub enum Content {
    Text { text: String, lossy: bool },
    Binary { bytes: u64 },
}

/// Read a file as text, refusing huge files and summarising binary ones.
pub fn load(path: &Path) -> Result<Content, String> {
    let meta = std::fs::metadata(path).map_err(|e| io_msg(path, &e))?;
    if meta.is_dir() {
        return Err(format!("{} is a directory; use list_dir", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} is {} bytes, over the {} byte limit",
            path.display(),
            meta.len(),
            MAX_FILE_BYTES
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| io_msg(path, &e))?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Ok(Content::Binary {
            bytes: bytes.len() as u64,
        });
    }
    Ok(match String::from_utf8(bytes) {
        Ok(text) => Content::Text { text, lossy: false },
        Err(e) => Content::Text {
            text: String::from_utf8_lossy(e.as_bytes()).into_owned(),
            lossy: true,
        },
    })
}

fn io_msg(path: &Path, e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("{} does not exist", path.display()),
        _ => format!("{}: {e}", path.display()),
    }
}

/// Text that edits can work on: must exist, be text, and be valid UTF-8 (a lossy round trip
/// would corrupt the bytes it couldn't decode).
fn load_editable(path: &Path) -> Result<String, String> {
    match load(path)? {
        Content::Binary { bytes } => Err(format!(
            "{} is a binary file ({bytes} bytes); it can not be edited",
            path.display()
        )),
        Content::Text { lossy: true, .. } => Err(format!(
            "{} is not valid UTF-8; it can not be edited safely",
            path.display()
        )),
        Content::Text { text, .. } => Ok(text),
    }
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_msg(parent, &e))?;
    }
    std::fs::write(path, text).map_err(|e| io_msg(path, &e))
}

// ---------------------------------------------------------------- read_file

pub struct ReadFile;

#[derive(Deserialize)]
struct ReadArgs {
    path: String,
    /// 1-based first line.
    offset: Option<usize>,
    limit: Option<usize>,
}

#[async_trait]
impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: "Read a text file. Returns numbered lines. Use offset and limit to read part of a long file."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path relative to the project, or absolute"},
                    "offset": {"type": "integer", "minimum": 1, "description": "First line to read (1-based)"},
                    "limit": {"type": "integer", "minimum": 1, "description": "How many lines to read (default 2000)"}
                },
                "required": ["path"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: ReadArgs = parse(args)?;
        Ok(Effect::Read(vec![ctx.check(&a.path)?]))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let a: ReadArgs = match parse(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(e),
        };
        let c = match ctx.check(&a.path) {
            Ok(c) => c,
            Err(e) => return ToolOutput::err(e),
        };
        match load(&c.path) {
            Err(e) => ToolOutput::err(e),
            Ok(Content::Binary { bytes }) => {
                ToolOutput::ok(format!("{} is a binary file ({bytes} bytes); not shown.", c.display))
            }
            Ok(Content::Text { text, lossy }) => {
                ToolOutput::ok(number_lines(&c.display, &text, lossy, a.offset, a.limit))
            }
        }
    }
}

fn number_lines(display: &str, text: &str, lossy: bool, offset: Option<usize>, limit: Option<usize>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total == 0 {
        return format!("{display} is empty.");
    }
    let start = offset.unwrap_or(1).max(1);
    if start > total {
        return format!("{display} has {total} lines; offset {start} is past the end.");
    }
    let limit = limit.unwrap_or(DEFAULT_LINES).max(1);
    let mut out = String::new();
    let mut shown_end = start - 1;
    for (i, line) in lines.iter().enumerate().skip(start - 1).take(limit) {
        let line = if line.chars().count() > MAX_LINE_CHARS {
            format!(
                "{}... [line cut]",
                line.chars().take(MAX_LINE_CHARS).collect::<String>()
            )
        } else {
            line.to_string()
        };
        let row = format!("{:>6}\t{line}\n", i + 1);
        if out.len() + row.len() > READ_CAP_CHARS {
            break;
        }
        out.push_str(&row);
        shown_end = i + 1;
    }
    let mut note = Vec::new();
    if shown_end < total || start > 1 {
        note.push(format!("lines {start}-{shown_end} of {total}"));
        if shown_end < total {
            note.push(format!("read on with offset {}", shown_end + 1));
        }
    }
    if lossy {
        note.push("not valid UTF-8, undecodable bytes shown as \u{FFFD}".into());
    }
    if note.is_empty() {
        out
    } else {
        format!("{out}[{}]", note.join("; "))
    }
}

// ---------------------------------------------------------------- write_file

pub struct WriteFile;

#[derive(Deserialize)]
struct WriteArgs {
    path: String,
    content: String,
}

fn current_text(path: &Path) -> Result<Option<String>, String> {
    if !path.exists() {
        return Ok(None);
    }
    load_editable(path).map(Some)
}

#[async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description:
                "Create a file or replace its whole content. Prefer edit_file for changes to an existing file.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string", "description": "The complete new file content"}
                },
                "required": ["path", "content"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        false
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: WriteArgs = parse(args)?;
        Ok(Effect::Edit(vec![ctx.check(&a.path)?]))
    }
    async fn preview(&self, args: &Value, ctx: &ToolCtx) -> Result<Option<FileDiff>, String> {
        let a: WriteArgs = parse(args)?;
        let c = ctx.check(&a.path)?;
        let old = current_text(&c.path)?;
        Ok(Some(diff(
            &c.display,
            old.as_deref().unwrap_or(""),
            &a.content,
            old.is_none(),
        )))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let run = || -> Result<ToolOutput, String> {
            let a: WriteArgs = parse(&args)?;
            let c = ctx.check(&a.path)?;
            let old = current_text(&c.path)?;
            write(&c.path, &a.content)?;
            let d = diff(&c.display, old.as_deref().unwrap_or(""), &a.content, old.is_none());
            let verb = if old.is_none() { "Created" } else { "Rewrote" };
            Ok(ToolOutput {
                media: Vec::new(),
                spend: None,
                content: format!("{verb} {} ({} bytes).", c.display, a.content.len()),
                is_error: false,
                diff: Some(d),
            })
        };
        run().unwrap_or_else(ToolOutput::err)
    }
}

// ---------------------------------------------------------------- edit_file

#[derive(Debug, Clone, Deserialize)]
pub struct Replace {
    pub old_string: String,
    pub new_string: String,
    #[serde(default)]
    pub replace_all: bool,
}

/// Apply one exact-string replacement. Fails on zero matches, and on several unless
/// `replace_all` is set, with the count in the message.
pub fn apply(text: &str, r: &Replace) -> Result<String, String> {
    if r.old_string.is_empty() {
        return Err("old_string is empty; use write_file to create a file".into());
    }
    if r.old_string == r.new_string {
        return Err("old_string and new_string are the same".into());
    }
    let (old, new) = match text.matches(r.old_string.as_str()).count() {
        // The model usually sends `\n`; match CRLF files too and keep their line endings.
        0 if text.contains("\r\n") && !r.old_string.contains("\r\n") => {
            (r.old_string.replace('\n', "\r\n"), r.new_string.replace('\n', "\r\n"))
        }
        _ => (r.old_string.clone(), r.new_string.clone()),
    };
    match text.matches(old.as_str()).count() {
        0 => Err(
            "old_string was not found (0 matches). Read the file again and copy the text exactly, including whitespace"
                .into(),
        ),
        1 => Ok(text.replacen(old.as_str(), &new, 1)),
        _ if r.replace_all => Ok(text.replace(old.as_str(), &new)),
        n => Err(format!(
            "old_string matches {n} places. Add surrounding lines to make it unique, or set replace_all to change all {n}"
        )),
    }
}

pub struct EditFile;

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    #[serde(flatten)]
    replace: Replace,
}

fn edited(
    ctx: &ToolCtx,
    path: &str,
    edits: &[Replace],
) -> Result<(crate::security::guard::PathCheck, String, String), String> {
    let c = ctx.check(path)?;
    let old = load_editable(&c.path)?;
    let mut text = old.clone();
    for (i, r) in edits.iter().enumerate() {
        text = apply(&text, r).map_err(|e| {
            if edits.len() > 1 {
                format!("edit {} of {} failed: {e}. No changes were written", i + 1, edits.len())
            } else {
                e
            }
        })?;
    }
    Ok((c, old, text))
}

#[async_trait]
impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit_file".into(),
            description: "Replace an exact string in a file. old_string must match exactly once (whitespace included) unless replace_all is true.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string", "description": "Exact text to replace"},
                    "new_string": {"type": "string", "description": "Replacement text"},
                    "replace_all": {"type": "boolean", "description": "Replace every match (default false)"}
                },
                "required": ["path", "old_string", "new_string"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        false
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: EditArgs = parse(args)?;
        Ok(Effect::Edit(vec![ctx.check(&a.path)?]))
    }
    async fn preview(&self, args: &Value, ctx: &ToolCtx) -> Result<Option<FileDiff>, String> {
        let a: EditArgs = parse(args)?;
        let (c, old, new) = edited(ctx, &a.path, std::slice::from_ref(&a.replace))?;
        Ok(Some(diff(&c.display, &old, &new, false)))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let run = || -> Result<ToolOutput, String> {
            let a: EditArgs = parse(&args)?;
            let (c, old, new) = edited(ctx, &a.path, std::slice::from_ref(&a.replace))?;
            write(&c.path, &new)?;
            let d = diff(&c.display, &old, &new, false);
            Ok(ToolOutput {
                media: Vec::new(),
                spend: None,
                content: format!("Edited {} (+{} -{}).", c.display, d.added, d.removed),
                is_error: false,
                diff: Some(d),
            })
        };
        run().unwrap_or_else(ToolOutput::err)
    }
}

// ---------------------------------------------------------------- multi_edit

pub struct MultiEdit;

#[derive(Deserialize)]
struct MultiArgs {
    path: String,
    edits: Vec<Replace>,
}

#[async_trait]
impl Tool for MultiEdit {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "multi_edit".into(),
            description: "Apply several exact-string edits to one file, in order. Either all apply or none do.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_string": {"type": "string"},
                                "new_string": {"type": "string"},
                                "replace_all": {"type": "boolean"}
                            },
                            "required": ["old_string", "new_string"]
                        }
                    }
                },
                "required": ["path", "edits"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        false
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: MultiArgs = parse(args)?;
        Ok(Effect::Edit(vec![ctx.check(&a.path)?]))
    }
    async fn preview(&self, args: &Value, ctx: &ToolCtx) -> Result<Option<FileDiff>, String> {
        let a: MultiArgs = parse(args)?;
        let (c, old, new) = edited(ctx, &a.path, &a.edits)?;
        Ok(Some(diff(&c.display, &old, &new, false)))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let run = || -> Result<ToolOutput, String> {
            let a: MultiArgs = parse(&args)?;
            if a.edits.is_empty() {
                return Err("edits is empty".into());
            }
            let (c, old, new) = edited(ctx, &a.path, &a.edits)?;
            write(&c.path, &new)?;
            let d = diff(&c.display, &old, &new, false);
            Ok(ToolOutput {
                media: Vec::new(),
                spend: None,
                content: format!(
                    "Applied {} edits to {} (+{} -{}).",
                    a.edits.len(),
                    c.display,
                    d.added,
                    d.removed
                ),
                is_error: false,
                diff: Some(d),
            })
        };
        run().unwrap_or_else(ToolOutput::err)
    }
}

// ---------------------------------------------------------------- list_dir

pub struct ListDir;

#[derive(Deserialize)]
struct ListArgs {
    #[serde(default)]
    path: Option<String>,
}

const MAX_ENTRIES: usize = 1000;

#[async_trait]
impl Tool for ListDir {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_dir".into(),
            description: "List a directory. Folders end with /. Defaults to the project root.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}}
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: ListArgs = parse(args)?;
        Ok(Effect::Read(vec![ctx.check(a.path.as_deref().unwrap_or("."))?]))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let run = || -> Result<String, String> {
            let a: ListArgs = parse(&args)?;
            let c = ctx.check(a.path.as_deref().unwrap_or("."))?;
            let rd = std::fs::read_dir(&c.path).map_err(|e| io_msg(&c.path, &e))?;
            let mut dirs = Vec::new();
            let mut files = Vec::new();
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                match e.file_type() {
                    Ok(t) if t.is_dir() => dirs.push(format!("{name}/")),
                    Ok(t) if t.is_symlink() => files.push(format!("{name} -> (link)")),
                    _ => {
                        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                        files.push(format!("{name} ({size} bytes)"));
                    }
                }
            }
            dirs.sort_by_key(|s| s.to_lowercase());
            files.sort_by_key(|s| s.to_lowercase());
            let total = dirs.len() + files.len();
            let mut all: Vec<String> = dirs.into_iter().chain(files).take(MAX_ENTRIES).collect();
            if all.is_empty() {
                return Ok(format!("{} is empty.", c.display));
            }
            if total > MAX_ENTRIES {
                all.push(format!("[{} more not shown]", total - MAX_ENTRIES));
            }
            Ok(truncate_middle(&all.join("\n"), super::MAX_OUTPUT_CHARS))
        };
        run().map(ToolOutput::ok).unwrap_or_else(ToolOutput::err)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pty::Shells;
    use crate::security::guard::Guard;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    pub fn ctx(root: &Path) -> ToolCtx {
        ToolCtx {
            guard: Arc::new(Guard::new(root, &[]).unwrap()),
            cancel: CancellationToken::new(),
            shells: Arc::new(Shells::default()),
            env: Arc::new(std::env::vars().collect()),
            on_output: Arc::new(|_| {}),
            session_id: "5f0c6d2e-1111-4222-8333-944455556666".into(),
            vault: Arc::default(),
            secrets: vec![],
            mask: Arc::default(),
        }
    }

    fn r(old: &str, new: &str) -> Replace {
        Replace {
            old_string: old.into(),
            new_string: new.into(),
            replace_all: false,
        }
    }

    #[test]
    fn edit_zero_one_and_two_matches() {
        let e = apply("a b c", &r("x", "y")).unwrap_err();
        assert!(e.contains("0 matches"), "{e}");
        assert_eq!(apply("a b c", &r("b", "B")).unwrap(), "a B c");
        let e = apply("x x", &r("x", "y")).unwrap_err();
        assert!(e.contains("matches 2 places"), "{e}");
        let all = Replace {
            replace_all: true,
            ..r("x", "y")
        };
        assert_eq!(apply("x x", &all).unwrap(), "y y");
        assert!(apply("x", &r("x", "x")).is_err());
        assert!(apply("x", &r("", "y")).is_err());
    }

    #[test]
    fn edit_matches_crlf_files_and_keeps_their_line_endings() {
        let text = "fn a() {\r\n    1\r\n}\r\n";
        let out = apply(text, &r("fn a() {\n    1", "fn a() {\n    2")).unwrap();
        assert_eq!(out, "fn a() {\r\n    2\r\n}\r\n");
    }

    #[tokio::test]
    async fn multi_edit_rolls_back_when_one_edit_fails() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("f.txt"), "one two three").unwrap();
        let c = ctx(d.path());
        let out = MultiEdit
            .run(
                json!({"path": "f.txt", "edits": [
                    {"old_string": "one", "new_string": "1"},
                    {"old_string": "missing", "new_string": "x"}
                ]}),
                &c,
            )
            .await;
        assert!(out.is_error);
        assert!(out.content.contains("edit 2 of 2 failed"), "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(d.path().join("f.txt")).unwrap(),
            "one two three"
        );

        let out = MultiEdit
            .run(
                json!({"path": "f.txt", "edits": [
                    {"old_string": "one", "new_string": "1"},
                    {"old_string": "three", "new_string": "3"}
                ]}),
                &c,
            )
            .await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(std::fs::read_to_string(d.path().join("f.txt")).unwrap(), "1 two 3");
        assert_eq!(out.diff.unwrap().added, 1);
    }

    #[tokio::test]
    async fn read_binary_file_is_summarized() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("img.png"), [0x89, b'P', b'N', b'G', 0, 0, 1, 2]).unwrap();
        let out = ReadFile.run(json!({"path": "img.png"}), &ctx(d.path())).await;
        assert!(!out.is_error);
        assert_eq!(out.content, "img.png is a binary file (8 bytes); not shown.");
    }

    #[tokio::test]
    async fn read_file_over_cap_is_truncated() {
        let d = tempfile::tempdir().unwrap();
        let line = "x".repeat(100);
        let body: String = (0..5000).map(|_| format!("{line}\n")).collect();
        std::fs::write(d.path().join("big.txt"), &body).unwrap();
        let out = ReadFile.run(json!({"path": "big.txt"}), &ctx(d.path())).await;
        assert!(out.content.len() <= READ_CAP_CHARS + 200, "{}", out.content.len());
        assert!(
            out.content.contains("of 5000"),
            "{}",
            &out.content[out.content.len() - 120..]
        );
        assert!(out.content.contains("read on with offset"));
        let part = ReadFile
            .run(json!({"path": "big.txt", "offset": 4999, "limit": 5}), &ctx(d.path()))
            .await;
        assert!(part.content.starts_with("  4999\t"), "{}", part.content);
        assert!(part.content.contains("lines 4999-5000 of 5000"));
        // A huge single line is cut too.
        std::fs::write(d.path().join("wide.txt"), "y".repeat(50_000)).unwrap();
        let wide = ReadFile.run(json!({"path": "wide.txt"}), &ctx(d.path())).await;
        assert!(wide.content.contains("[line cut]"));
    }

    #[tokio::test]
    async fn non_utf8_text_is_read_lossy_but_not_edited() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("latin1.txt"), b"caf\xe9 au lait").unwrap();
        let c = ctx(d.path());
        let out = ReadFile.run(json!({"path": "latin1.txt"}), &c).await;
        assert!(out.content.contains("not valid UTF-8"), "{}", out.content);
        let e = EditFile
            .run(
                json!({"path": "latin1.txt", "old_string": "au", "new_string": "of"}),
                &c,
            )
            .await;
        assert!(e.is_error && e.content.contains("not valid UTF-8"));
    }

    #[tokio::test]
    async fn write_creates_folders_and_reports_a_diff() {
        let d = tempfile::tempdir().unwrap();
        let c = ctx(d.path());
        let args = json!({"path": "src/new/mod.rs", "content": "pub fn x() {}\n"});
        let preview = WriteFile.preview(&args, &c).await.unwrap().unwrap();
        assert!(preview.created);
        assert!(!d.path().join("src/new/mod.rs").exists(), "preview must not write");
        let out = WriteFile.run(args, &c).await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/new/mod.rs")).unwrap(),
            "pub fn x() {}\n"
        );
        let diff = out.diff.unwrap();
        assert_eq!((diff.path.as_str(), diff.added, diff.removed), ("src/new/mod.rs", 1, 0));
        assert!(diff.unified.contains("+pub fn x() {}"));
    }

    #[tokio::test]
    async fn list_dir_puts_folders_first() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("zeta")).unwrap();
        std::fs::write(d.path().join("alpha.txt"), "hi").unwrap();
        let out = ListDir.run(json!({}), &ctx(d.path())).await;
        assert_eq!(out.content, "zeta/\nalpha.txt (2 bytes)");
    }
}
