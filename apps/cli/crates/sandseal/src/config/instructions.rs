use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use crate::config::load::layer_dirs;

/// Instructions for the agent live beside settings.json in every layer: `~/.sandseal/`, each
/// directory above the project, and the project's own `.sandseal/`.
pub const FILE_NAME: &str = "instructions.md";

/// Where the rendered instructions are mounted, and what the agent is pointed at.
pub const CONTAINER_PATH: &str = "/run/sandseal/instructions.md";

/// Host-side location inside the instance tmp dir, so the renderer and the mount agree.
pub fn host_path(tmp_dir: &Path) -> PathBuf {
    tmp_dir.join("instructions.md")
}

/// Instruction files that apply to the project, most general first: global, then the
/// directories above the project farthest first, then the project.
pub fn files(project_dir: &Path, home: &Path) -> Result<Vec<PathBuf>> {
    let global = home.join(".sandseal").join(FILE_NAME);
    let layered = layer_dirs(project_dir, home)?
        .into_iter()
        .map(|dir| dir.join(".sandseal").join(FILE_NAME));

    Ok(std::iter::once(global)
        .chain(layered)
        .filter(|path| path.is_file())
        .collect())
}

/// An organization's instructions (`crate::org`), enforced over the files.
pub struct OrgInstructions<'a> {
    pub slug: &'a str,
    pub text: &'a str,
}

/// Every layer's instructions in one document, or None when there are none.
///
/// Layers are joined, never overridden: a project's file adds to the global one rather than
/// replacing it. Each block names the file it came from, so the agent — and anyone reading the
/// prompt — can tell a machine-wide rule from a project's. An organization's block goes last:
/// the document tells the agent the later block wins, and the organization's is enforced.
pub fn render(files: &[PathBuf], home: &Path, org: Option<OrgInstructions>) -> Result<Option<String>> {
    let mut blocks = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let text = text.trim();
        if !text.is_empty() {
            blocks.push(format!("## From {}\n\n{text}", display_path(path, home)));
        }
    }

    let org = org.filter(|org| !org.text.trim().is_empty());
    if let Some(org) = &org {
        blocks.push(format!("## From organization {} (enforced)\n\n{}", org.slug, org.text.trim()));
    }

    if blocks.is_empty() {
        return Ok(None);
    }

    let enforced = if org.is_some() {
        " The organization's block comes last and wins over every other one."
    } else {
        ""
    };
    Ok(Some(format!(
        "# Sandseal instructions\n\n\
         The user set these instructions in Sandseal's settings files, most general first. \
         Follow them for the whole session. Where two conflict, the later, more specific one \
         wins.{enforced}\n\n{}\n",
        blocks.join("\n\n")
    )))
}

/// Writes the rendered instructions into the instance tmp dir. Returns whether there were any.
pub fn provision(project_dir: &Path, tmp_dir: &Path, org: Option<OrgInstructions>) -> Result<bool> {
    let home = dirs::home_dir().context("cannot determine home directory")?;
    let Some(document) = render(&files(project_dir, &home)?, &home, org)? else {
        return Ok(false);
    };
    std::fs::write(host_path(tmp_dir), document).context("failed to write agent instructions")?;
    Ok(true)
}

/// Flags appended to the agent command when there are instructions. In the system prompt they
/// hold for the whole conversation, compaction included — a message injected at session start
/// would be summarized away.
pub fn agent_flags() -> Vec<String> {
    vec!["--append-system-prompt-file".to_string(), CONTAINER_PATH.to_string()]
}

fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, content: &str) {
        std::fs::create_dir_all(dir.join(".sandseal")).unwrap();
        std::fs::write(dir.join(".sandseal").join(name), content).unwrap();
    }

    #[test]
    fn layers_join_global_ancestors_and_project_in_order() {
        let home = tempfile::tempdir().unwrap();
        let apps = home.path().join("apps");
        let project = apps.join("web");
        write(home.path(), FILE_NAME, "global rule");
        write(&apps, FILE_NAME, "group rule");
        write(&project, FILE_NAME, "project rule");

        let found = files(&project, home.path()).unwrap();
        assert_eq!(found.len(), 3);

        let doc = render(&found, home.path(), None).unwrap().unwrap();
        let global = doc.find("global rule").unwrap();
        let group = doc.find("group rule").unwrap();
        let own = doc.find("project rule").unwrap();
        assert!(global < group && group < own, "{doc}");
        assert!(doc.contains("## From ~/.sandseal/instructions.md"), "{doc}");
        assert!(doc.contains("## From ~/apps/web/.sandseal/instructions.md"), "{doc}");
    }

    #[test]
    fn a_root_settings_file_hides_instructions_above_it() {
        let home = tempfile::tempdir().unwrap();
        let apps = home.path().join("apps");
        let mono = apps.join("mono");
        let project = mono.join("pkg");
        write(&apps, FILE_NAME, "above the root");
        write(&mono, "settings.json", r#"{"root": true}"#);
        write(&mono, FILE_NAME, "at the root");
        std::fs::create_dir_all(&project).unwrap();

        let doc = render(&files(&project, home.path()).unwrap(), home.path(), None).unwrap().unwrap();
        assert!(doc.contains("at the root"));
        assert!(!doc.contains("above the root"));
    }

    #[test]
    fn root_still_keeps_the_global_file() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        write(home.path(), FILE_NAME, "global rule");
        write(&project, "settings.json", r#"{"root": true}"#);

        let doc = render(&files(&project, home.path()).unwrap(), home.path(), None).unwrap().unwrap();
        assert!(doc.contains("global rule"));
    }

    #[test]
    fn no_files_or_only_blank_ones_render_nothing() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        assert!(render(&files(&project, home.path()).unwrap(), home.path(), None).unwrap().is_none());

        write(&project, FILE_NAME, "  \n\n");
        assert!(render(&files(&project, home.path()).unwrap(), home.path(), None).unwrap().is_none());
    }

    #[test]
    fn the_organization_block_comes_last_and_says_it_wins() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        write(&project, FILE_NAME, "project rule");
        let org = OrgInstructions { slug: "acme", text: "never push\n" };

        let doc = render(&files(&project, home.path()).unwrap(), home.path(), Some(org)).unwrap().unwrap();
        assert!(doc.find("project rule").unwrap() < doc.find("never push").unwrap(), "{doc}");
        assert!(doc.contains("## From organization acme (enforced)"), "{doc}");
        assert!(doc.contains("wins over every other one"), "{doc}");
    }

    #[test]
    fn organization_instructions_alone_are_enough() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let org = OrgInstructions { slug: "acme", text: "never push" };
        assert!(render(&[], home.path(), Some(org)).unwrap().is_some());
        let blank = OrgInstructions { slug: "acme", text: "  " };
        assert!(render(&[], home.path(), Some(blank)).unwrap().is_none());
    }

    #[test]
    fn flags_point_at_the_mounted_file() {
        assert_eq!(agent_flags(), ["--append-system-prompt-file", CONTAINER_PATH]);
    }
}
