//! Search tools: `glob` (file names) and `grep` (contents, ripgrep's engine). Both respect
//! `.gitignore` and `.ignore` files by default and never descend into `.git`. `grep` skips files
//! the sensitive file guard flags, so secrets can't leak through a search.

use super::{Effect, Tool, ToolCtx, ToolOutput, parse, truncate_middle};
use crate::providers::ToolSpec;
use crate::security::guard::Guard;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const MAX_FILES: usize = 500;
const MAX_MATCHES: usize = 300;
const MAX_MATCH_LINE: usize = 300;

/// Walk `base`, honoring ignore files (even outside a git repository) unless `include_ignored`.
pub fn walker(base: &Path, include_ignored: bool) -> ignore::Walk {
    builder(base, include_ignored).build()
}

/// The entries of `base` down to `depth` levels, gitignore respected (the Files tree).
pub fn walker_depth(base: &Path, depth: usize) -> ignore::Walk {
    builder(base, false).max_depth(Some(depth)).build()
}

fn builder(base: &Path, include_ignored: bool) -> ignore::WalkBuilder {
    let mut b = ignore::WalkBuilder::new(base);
    b.hidden(false)
        .git_global(false)
        .git_ignore(!include_ignored)
        .git_exclude(!include_ignored)
        .ignore(!include_ignored)
        .parents(!include_ignored)
        .require_git(false)
        .follow_links(false)
        // Results in the same order on every machine, whatever order the filesystem lists files.
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(|e| e.file_name() != ".git");
    b
}

fn rel(guard: &Guard, p: &Path) -> String {
    let root = guard.root();
    if crate::security::guard::starts_with(p, root) {
        let r: PathBuf = p.components().skip(root.components().count()).collect();
        r.to_string_lossy().replace('\\', "/")
    } else {
        p.to_string_lossy().into_owned()
    }
}

fn globset(pattern: &str) -> Result<globset::GlobMatcher, String> {
    let p = pattern.trim().replace('\\', "/");
    let p = p.trim_start_matches("./");
    let p = if p.contains('/') {
        p.to_string()
    } else {
        format!("**/{p}")
    };
    globset::GlobBuilder::new(&p)
        .case_insensitive(cfg!(windows))
        .literal_separator(true)
        .backslash_escape(false)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| format!("bad glob `{pattern}`: {e}"))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- glob

pub struct Glob;

#[derive(Deserialize)]
struct GlobArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    include_ignored: bool,
}

fn glob_run(
    guard: &Guard,
    base: &Path,
    pattern: &str,
    include_ignored: bool,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let m = globset(pattern)?;
    let mut hits = Vec::new();
    for entry in walker(base, include_ignored).flatten() {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let relative: PathBuf = entry.path().components().skip(base.components().count()).collect();
        if m.is_match(relative.to_string_lossy().replace('\\', "/")) {
            hits.push(rel(guard, entry.path()));
        }
    }
    hits.sort();
    if hits.is_empty() {
        return Ok(format!("No files match `{pattern}`."));
    }
    let total = hits.len();
    hits.truncate(MAX_FILES);
    let mut out = hits.join("\n");
    if total > MAX_FILES {
        out.push_str(&format!("\n[{} more not shown; narrow the pattern]", total - MAX_FILES));
    }
    Ok(out)
}

#[async_trait]
impl Tool for Glob {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "glob".into(),
            description: "Find files by glob pattern, like **/*.rs or src/**/test_*.py. Skips files ignored by .gitignore unless include_ignored is true.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "Folder to search (default: project root)"},
                    "include_ignored": {"type": "boolean"}
                },
                "required": ["pattern"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: GlobArgs = parse(args)?;
        Ok(Effect::Read(vec![ctx.check(a.path.as_deref().unwrap_or("."))?]))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let a: GlobArgs = match parse(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(e),
        };
        let base = match ctx.check(a.path.as_deref().unwrap_or(".")) {
            Ok(c) => c.path,
            Err(e) => return ToolOutput::err(e),
        };
        let (guard, cancel) = (Arc::clone(&ctx.guard), ctx.cancel.clone());
        match blocking(move || glob_run(&guard, &base, &a.pattern, a.include_ignored, &cancel)).await {
            Ok(Ok(s)) => ToolOutput::ok(s),
            Ok(Err(e)) | Err(e) => ToolOutput::err(e),
        }
    }
}

// ---------------------------------------------------------------- grep

pub struct Grep;

#[derive(Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    /// Only search files whose path matches this glob.
    #[serde(default)]
    glob: Option<String>,
    #[serde(default)]
    ignore_case: bool,
    /// `content` (default), `files` or `count`.
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    include_ignored: bool,
}

fn grep_run(guard: &Guard, base: &Path, a: &GrepArgs, cancel: &CancellationToken) -> Result<String, String> {
    use grep_regex::RegexMatcherBuilder;
    use grep_searcher::{BinaryDetection, SearcherBuilder, sinks::Lossy};

    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(a.ignore_case)
        .build(&a.pattern)
        .map_err(|e| format!("bad regex: {e}"))?;
    let filter = a.glob.as_deref().map(globset).transpose()?;
    let mode = a.output.as_deref().unwrap_or("content");
    if !matches!(mode, "content" | "files" | "count") {
        return Err("output must be content, files or count".into());
    }
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(0))
        .line_number(true)
        .build();

    let mut lines: Vec<String> = Vec::new();
    let mut files: Vec<(String, usize)> = Vec::new();
    let mut total = 0usize;
    let mut skipped_secret = 0usize;
    let single = base.is_file();
    let entries: Box<dyn Iterator<Item = PathBuf>> = if single {
        Box::new(std::iter::once(base.to_path_buf()))
    } else {
        Box::new(
            walker(base, a.include_ignored)
                .flatten()
                .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
                .map(|e| e.into_path()),
        )
    };
    for path in entries {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        if let Some(f) = &filter {
            let relative: PathBuf = path.components().skip(base.components().count()).collect();
            if !single && !f.is_match(relative.to_string_lossy().replace('\\', "/")) {
                continue;
            }
        }
        if guard.secret_pattern(&path).is_some() {
            skipped_secret += 1;
            continue;
        }
        if std::fs::metadata(&path)
            .map(|m| m.len() > super::fs::MAX_FILE_BYTES)
            .unwrap_or(true)
        {
            continue;
        }
        let shown = rel(guard, &path);
        let mut count = 0usize;
        let _ = searcher.search_path(
            &matcher,
            &path,
            Lossy(|lnum, line| {
                count += 1;
                total += 1;
                if mode == "content" && lines.len() < MAX_MATCHES {
                    let t = line.trim_end_matches(['\r', '\n']);
                    let t = if t.chars().count() > MAX_MATCH_LINE {
                        format!("{}...", t.chars().take(MAX_MATCH_LINE).collect::<String>())
                    } else {
                        t.to_string()
                    };
                    lines.push(format!("{shown}:{lnum}: {t}"));
                }
                Ok(true)
            }),
        );
        if count > 0 {
            files.push((shown, count));
        }
    }
    let mut out = match mode {
        "files" => files
            .iter()
            .take(MAX_FILES)
            .map(|(f, _)| f.clone())
            .collect::<Vec<_>>()
            .join("\n"),
        "count" => files
            .iter()
            .take(MAX_FILES)
            .map(|(f, n)| format!("{f}: {n}"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => lines.join("\n"),
    };
    if total == 0 {
        out = format!("No matches for `{}`.", a.pattern);
    } else if mode == "content" && total > lines.len() {
        out.push_str(&format!(
            "\n[{} of {total} matches shown, in {} files; narrow the search]",
            lines.len(),
            files.len()
        ));
    }
    if skipped_secret > 0 {
        out.push_str(&format!(
            "\n[{skipped_secret} file(s) that look like they hold secrets were not searched]"
        ));
    }
    Ok(truncate_middle(&out, super::MAX_OUTPUT_CHARS))
}

#[async_trait]
impl Tool for Grep {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".into(),
            description: "Search file contents with a regular expression (Rust regex syntax). Skips ignored and binary files. output: content (matching lines, default), files, or count.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "File or folder (default: project root)"},
                    "glob": {"type": "string", "description": "Only files matching this glob, like *.ts"},
                    "ignore_case": {"type": "boolean"},
                    "output": {"type": "string", "enum": ["content", "files", "count"]},
                    "include_ignored": {"type": "boolean"}
                },
                "required": ["pattern"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: GrepArgs = parse(args)?;
        Ok(Effect::Read(vec![ctx.check(a.path.as_deref().unwrap_or("."))?]))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let a: GrepArgs = match parse(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(e),
        };
        let base = match ctx.check(a.path.as_deref().unwrap_or(".")) {
            Ok(c) => c.path,
            Err(e) => return ToolOutput::err(e),
        };
        let (guard, cancel) = (Arc::clone(&ctx.guard), ctx.cancel.clone());
        match blocking(move || grep_run(&guard, &base, &a, &cancel)).await {
            Ok(Ok(s)) => ToolOutput::ok(s),
            Ok(Err(e)) | Err(e) => ToolOutput::err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::fs::tests::ctx;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("src/deep")).unwrap();
        std::fs::create_dir_all(p.join("target/debug")).unwrap();
        std::fs::create_dir_all(p.join(".git")).unwrap();
        std::fs::write(p.join(".gitignore"), "target/\n*.log\n").unwrap();
        std::fs::write(p.join("src/main.rs"), "fn main() {\n    println!(\"hello\");\n}\n").unwrap();
        std::fs::write(p.join("src/deep/util.rs"), "pub fn hello_world() {}\n").unwrap();
        std::fs::write(p.join("target/debug/out.rs"), "fn hello() {}\n").unwrap();
        std::fs::write(p.join("debug.log"), "hello log\n").unwrap();
        std::fs::write(p.join(".git/config"), "hello git\n").unwrap();
        std::fs::write(p.join(".env"), "HELLO_TOKEN=abc\n").unwrap();
        std::fs::write(p.join("logo.png"), [0u8, 1, 2, b'h', b'e', b'l', b'l', b'o']).unwrap();
        d
    }

    #[tokio::test]
    async fn glob_respects_gitignore() {
        let d = repo();
        let c = ctx(d.path());
        let out = Glob.run(json!({"pattern": "*.rs"}), &c).await;
        assert_eq!(out.content, "src/deep/util.rs\nsrc/main.rs");
        let all = Glob.run(json!({"pattern": "*.rs", "include_ignored": true}), &c).await;
        assert!(all.content.contains("target/debug/out.rs"), "{}", all.content);
        let scoped = Glob.run(json!({"pattern": "src/deep/*.rs"}), &c).await;
        assert_eq!(scoped.content, "src/deep/util.rs");
        let none = Glob.run(json!({"pattern": "*.py"}), &c).await;
        assert!(none.content.starts_with("No files match"));
    }

    #[tokio::test]
    async fn grep_skips_ignored_binary_git_and_secret_files() {
        let d = repo();
        let out = Grep
            .run(json!({"pattern": "hello", "ignore_case": true}), &ctx(d.path()))
            .await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.contains("src/main.rs:2:"), "{}", out.content);
        assert!(out.content.contains("src/deep/util.rs:1:"));
        for absent in ["target/", "debug.log", ".git", "logo.png", "HELLO_TOKEN"] {
            assert!(!out.content.contains(absent), "{absent} leaked: {}", out.content);
        }
        assert!(
            out.content
                .contains("1 file(s) that look like they hold secrets were not searched")
        );
    }

    #[tokio::test]
    async fn grep_modes_and_filters() {
        let d = repo();
        let c = ctx(d.path());
        let files = Grep.run(json!({"pattern": "fn", "output": "files"}), &c).await;
        assert_eq!(
            files.content,
            "src/deep/util.rs\nsrc/main.rs\n[1 file(s) that look like they hold secrets were not searched]"
        );
        let count = Grep
            .run(json!({"pattern": "hello", "output": "count", "glob": "src/deep/*"}), &c)
            .await;
        assert_eq!(
            count.content, "src/deep/util.rs: 1",
            "glob filters paths relative to the search folder"
        );
        let one = Grep.run(json!({"pattern": "println", "path": "src/main.rs"}), &c).await;
        assert_eq!(one.content, "src/main.rs:2:     println!(\"hello\");");
        let bad = Grep.run(json!({"pattern": "("}), &c).await;
        assert!(bad.is_error && bad.content.starts_with("bad regex"));
    }
}
