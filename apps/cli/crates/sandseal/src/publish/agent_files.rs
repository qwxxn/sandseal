//! The agent's own global instructions — `~/.claude/CLAUDE.md` — offered by `sandseal publish`
//! beside Sandseal's instruction files. A project's CLAUDE.md is not among them: it lives in the
//! repository, and whoever clones it has it already.
//!
//! A CLAUDE.md may pull other files in with an `@path` line. Published as is, that line would
//! point at a file only this machine has, so the imported text goes in its place.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Relative to the home directory.
const FILES: [&str; 1] = [".claude/CLAUDE.md"];

/// Claude Code follows imports five levels deep; so does this.
const MAX_DEPTH: u8 = 5;

/// The files that exist and say something, with their imports inlined.
pub fn read(home: &Path) -> Result<Vec<(PathBuf, String)>> {
    let mut found = Vec::new();
    for file in FILES {
        let path = home.join(file);
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
        let dir = path.parent().unwrap_or(home);
        let text = inline_imports(&text, dir, home, 0);
        if !text.trim().is_empty() {
            found.push((path, text.trim().to_string()));
        }
    }
    Ok(found)
}

/// Replaces every line that is only `@path` — outside code blocks, naming a file that exists —
/// with that file's text, its own imports inlined in turn. Anything else stays as written.
fn inline_imports(text: &str, dir: &Path, home: &Path, depth: u8) -> String {
    let mut out = Vec::new();
    let mut in_code = false;

    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        }
        let import = (!in_code && depth < MAX_DEPTH)
            .then(|| line.trim().strip_prefix('@'))
            .flatten()
            .filter(|path| !path.is_empty() && !path.contains(char::is_whitespace))
            .map(|path| resolve(path, dir, home))
            .filter(|path| path.is_file());

        match import.and_then(|path| Some((std::fs::read_to_string(&path).ok()?, path))) {
            Some((imported, path)) => {
                let base = path.parent().unwrap_or(dir);
                out.push(inline_imports(imported.trim_end(), base, home, depth + 1));
            }
            None => out.push(line.to_string()),
        }
    }
    out.join("\n")
}

fn resolve(path: &str, dir: &Path, home: &Path) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if Path::new(path).is_absolute() => PathBuf::from(path),
        None => dir.join(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inlines_import_lines_recursively_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let claude = home.path().join(".claude");
        std::fs::create_dir_all(claude.join("rules")).unwrap();
        std::fs::write(claude.join("RTK.md"), "# RTK\n@rules/inner.md\n").unwrap();
        std::fs::write(claude.join("rules/inner.md"), "inner rule").unwrap();
        std::fs::write(home.path().join("abs.md"), "from home").unwrap();
        std::fs::write(
            claude.join("CLAUDE.md"),
            "@RTK.md\n\n# Rules\nMention @someone in a comment.\n@missing.md\n@~/abs.md\n```\n@RTK.md\n```\n",
        )
        .unwrap();

        let files = read(home.path()).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].1,
            "# RTK\ninner rule\n\n# Rules\nMention @someone in a comment.\n@missing.md\nfrom home\n```\n@RTK.md\n```"
        );
    }

    #[test]
    fn an_import_loop_ends() {
        let home = tempfile::tempdir().unwrap();
        let claude = home.path().join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(claude.join("CLAUDE.md"), "top\n@CLAUDE.md").unwrap();

        let text = &read(home.path()).unwrap()[0].1;
        assert_eq!(text.matches("top").count(), (MAX_DEPTH + 1) as usize);
    }

    #[test]
    fn no_file_no_entry() {
        let home = tempfile::tempdir().unwrap();
        assert!(read(home.path()).unwrap().is_empty());
    }
}
