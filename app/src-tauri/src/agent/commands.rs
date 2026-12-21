//! Custom slash commands: Markdown files in `.lampcode/commands/` of the project, or in the
//! `commands` folder next to the global memory file. The file name is the command's name, the
//! text is sent as the user's message, and `$ARGUMENTS` stands for what follows the command.

use crate::security::guard::{Guard, starts_with};
use serde::Serialize;
use specta::Type;
use std::path::Path;

pub const PROJECT_DIR: &str = ".lampcode/commands";
const MAX_COMMANDS: usize = 100;
const MAX_BYTES: u64 = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CustomCommand {
    /// Without the slash.
    pub name: String,
    pub description: String,
    pub body: String,
    /// Comes from the project folder, not from the user's own commands.
    pub project: bool,
}

fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Split off a `---` block and take its `description:`.
fn parse(text: &str) -> (Option<String>, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let Some(rest) = text.strip_prefix("---").filter(|r| r.starts_with(['\n', '\r'])) else {
        return (None, text.trim());
    };
    let Some(end) = rest.find("\n---") else {
        return (None, text.trim());
    };
    let description = rest[..end]
        .lines()
        .find_map(|l| l.strip_prefix("description:"))
        .map(|d| d.trim().trim_matches(['"', '\'']).to_string())
        .filter(|d| !d.is_empty());
    let body = rest[end + 4..].split_once('\n').map_or("", |(_, b)| b);
    (description, body.trim())
}

fn read_dir(dir: &Path, project: bool, allowed: impl Fn(&Path) -> bool, out: &mut Vec<CustomCommand>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() >= MAX_COMMANDS || path.extension().is_none_or(|e| e != "md") {
            continue;
        }
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let ok = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES);
        if !ok || !valid_name(&name) || out.iter().any(|c| c.name == name) || !allowed(&path) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (description, body) = parse(&text);
        if body.is_empty() {
            continue;
        }
        let first: String = body
            .lines()
            .next()
            .unwrap_or("")
            .trim_start_matches(['#', ' '])
            .chars()
            .take(80)
            .collect();
        out.push(CustomCommand {
            name,
            description: description.unwrap_or(first),
            body: body.to_string(),
            project,
        });
    }
}

/// The project's commands, then the user's own ones whose name isn't taken.
pub fn load(guard: Option<&Guard>, global: Option<&Path>) -> Vec<CustomCommand> {
    let mut out = Vec::new();
    if let Some(g) = guard {
        // A link must not turn a file from outside the project into a message.
        let inside = |p: &Path| {
            g.check_path(p)
                .is_ok_and(|c| c.secret.is_none() && starts_with(&c.path, g.root()))
        };
        read_dir(&g.root().join(PROJECT_DIR), true, inside, &mut out);
    }
    if let Some(dir) = global {
        read_dir(&dir.join("commands"), false, |_| true, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_is_optional() {
        assert_eq!(
            parse("---\ndescription: \"Review it\"\nx: 1\n---\nReview $ARGUMENTS\n"),
            (Some("Review it".into()), "Review $ARGUMENTS")
        );
        assert_eq!(parse("# Just text\nmore"), (None, "# Just text\nmore"));
        assert_eq!(parse("---\nnever closed"), (None, "---\nnever closed"));
    }

    #[test]
    fn project_commands_win_and_bad_files_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let (p, home) = (dir.path().join("p"), dir.path().join("home"));
        std::fs::create_dir_all(p.join(PROJECT_DIR)).unwrap();
        std::fs::create_dir_all(home.join("commands")).unwrap();
        std::fs::write(p.join(PROJECT_DIR).join("Review.md"), "# Review\nproject").unwrap();
        std::fs::write(p.join(PROJECT_DIR).join("bad name.md"), "x").unwrap();
        std::fs::write(p.join(PROJECT_DIR).join("empty.md"), " ").unwrap();
        std::fs::write(p.join(PROJECT_DIR).join("notes.txt"), "x").unwrap();
        std::fs::write(home.join("commands/review.md"), "mine").unwrap();
        std::fs::write(home.join("commands/ship.md"), "ship it").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("commands/ship.md"), p.join(PROJECT_DIR).join("link.md")).unwrap();
        let g = Guard::new(&p, &[]).unwrap();
        let got: Vec<_> = load(Some(&g), Some(&home))
            .into_iter()
            .map(|c| (c.name, c.description, c.project))
            .collect();
        assert_eq!(
            got,
            [
                ("review".to_string(), "Review".to_string(), true),
                ("ship".to_string(), "ship it".to_string(), false)
            ]
        );
    }
}
