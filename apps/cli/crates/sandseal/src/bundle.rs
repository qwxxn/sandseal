//! Hook scripts that travel with settings: in a template, an organization's configuration and
//! what `sandseal publish` sends. In the stored settings a hook names its script `bundle:<name>`
//! instead of a path; whoever applies the settings writes the script out and puts its path there.
//!
//! A script that runs on the host (`setupHost`, `cleanupHost`) runs outside the sandbox, so one
//! that arrives with settings is never run before the user has seen and approved it.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::path::resolve::resolve_host_path;

pub const PREFIX: &str = "bundle:";
const HOST_HOOKS: [&str; 2] = ["setupHost", "cleanupHost"];

pub type Scripts = BTreeMap<String, String>;

/// Settings with the instructions and the hook scripts that go with them — what
/// `sandseal config export` writes and `sandseal publish --from` reads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bundle {
    #[serde(default = "empty_object")]
    pub settings: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default)]
    pub scripts: Scripts,
}

fn empty_object() -> Value {
    json!({})
}

pub fn digest(content: &str) -> String {
    Sha256::digest(content.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Calls `f` with every hook's script field, and whether that hook runs on the host.
fn for_each_script(settings: &mut Value, mut f: impl FnMut(&mut String, bool)) {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    for (kind, hook) in hooks.iter_mut() {
        let host = HOST_HOOKS.contains(&kind.as_str());
        let entries: Vec<&mut Value> = match hook {
            Value::Array(items) => items.iter_mut().collect(),
            other => vec![other],
        };
        for entry in entries {
            if let Some(Value::String(script)) = entry.get_mut("script") {
                f(script, host);
            }
        }
    }
}

/// Every `bundle:<name>` the hooks reference, with whether it runs on the host.
pub fn refs(settings: &Value) -> Vec<(String, bool)> {
    let mut found = Vec::new();
    for_each_script(&mut settings.clone(), |script, host| {
        if let Some(name) = script.strip_prefix(PREFIX) {
            found.push((name.to_string(), host));
        }
    });
    found
}

/// Points the hooks that run `bundle:<from>` at `bundle:<to>`.
pub fn rename(settings: &mut Value, from: &str, to: &str) {
    let old = format!("{PREFIX}{from}");
    for_each_script(settings, |script, _| {
        if *script == old {
            *script = format!("{PREFIX}{to}");
        }
    });
}

/// Replaces every hook's path with `bundle:<name>`, reading the scripts the paths point at.
/// Relative paths resolve against the project, as they do at start.
pub fn collect(settings: &mut Value, project_dir: &Path) -> Result<Scripts> {
    let mut scripts = Scripts::new();
    let mut failure = None;

    for_each_script(settings, |script, _| {
        if failure.is_some() || script.starts_with(PREFIX) {
            return;
        }
        let path = resolve_host_path(script, project_dir);
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(err) => {
                failure = Some(anyhow::anyhow!("hook script {} cannot be read: {err}", path.display()));
                return;
            }
        };
        let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "hook.sh".into());
        let name = free_name(&base, |candidate| match scripts.get(candidate) {
            None => false,
            Some(existing) => *existing != content,
        });
        scripts.insert(name.clone(), content);
        *script = format!("{PREFIX}{name}");
    });

    match failure {
        Some(err) => Err(err),
        None => Ok(scripts),
    }
}

/// `base`, or `base` with `-2`, `-3`… before its extension, the first one `taken` refuses.
pub fn free_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    let (stem, ext) = match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (base, String::new()),
    };
    (2..)
        .map(|n| format!("{stem}-{n}{ext}"))
        .find(|candidate| !taken(candidate))
        .expect("an unbounded range always finds a free name")
}

/// Host scripts that were not approved, and the digests of the ones approved just now.
pub struct Approval {
    pub approved: Vec<String>,
    pub dropped: Vec<String>,
}

/// Asks before a bundled script runs on this machine. `trusted` says which content needs no
/// question (approved before, or a flag). Hooks whose script is refused — or cannot be asked
/// about, without a terminal — are taken out of `settings`; the caller says what to do about it.
pub fn approve_host_scripts(
    settings: &mut Value,
    scripts: &Scripts,
    origin: &str,
    interactive: bool,
    trusted: impl Fn(&str) -> bool,
) -> Result<Approval> {
    let mut approval = Approval { approved: Vec::new(), dropped: Vec::new() };
    let mut seen = Vec::new();

    for (name, host) in refs(settings) {
        if !host || seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        let Some(content) = scripts.get(&name) else { continue };
        if trusted(content) {
            continue;
        }

        let yes = interactive && {
            println!();
            println!("  {origin} runs {name} on this machine, outside the sandbox, at every start:");
            println!();
            for line in content.lines() {
                println!("    {line}");
            }
            println!();
            dialoguer::Confirm::new()
                .with_prompt(format!("Allow {name} to run on this machine?"))
                .default(false)
                .interact_opt()?
                .unwrap_or(false)
        };
        if yes {
            approval.approved.push(digest(content));
        } else {
            approval.dropped.push(name);
        }
    }

    drop_hooks(settings, &approval.dropped);
    Ok(approval)
}

/// Removes the hooks that run one of the bundled scripts `names`.
fn drop_hooks(settings: &mut Value, names: &[String]) {
    if names.is_empty() {
        return;
    }
    let runs_one = |entry: &Value| {
        entry
            .get("script")
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix(PREFIX))
            .is_some_and(|name| names.iter().any(|n| n == name))
    };
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    hooks.retain(|_, hook| match hook {
        Value::Array(items) => {
            items.retain(|entry| !runs_one(entry));
            !items.is_empty()
        }
        other => !runs_one(other),
    });
    if hooks.is_empty() {
        settings.as_object_mut().map(|o| o.remove("hooks"));
    }
}

/// Scripts to write, and the settings pointing at where they will be.
pub struct Planned {
    pub settings: Value,
    files: Vec<(PathBuf, String)>,
}

/// Puts every referenced script in `dir` and its path in place of `bundle:<name>`. `file_name`
/// names the file for a script (its name, or with a content hash); a different file already
/// there under that name is left alone and the script gets the next free name. `display` turns
/// the file's path into what the settings say — relative to the project, or absolute.
pub fn plan(
    settings: &Value,
    scripts: &Scripts,
    dir: &Path,
    file_name: impl Fn(&str, &str) -> String,
    display: impl Fn(&Path) -> String,
) -> Result<Planned> {
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    let mut paths: BTreeMap<String, String> = BTreeMap::new();

    for (name, _) in refs(settings) {
        if paths.contains_key(&name) {
            continue;
        }
        let Some(content) = scripts.get(&name) else {
            bail!("hook script {PREFIX}{name} is not part of the bundle");
        };
        let file = free_name(&file_name(&name, content), |candidate| {
            let path = dir.join(candidate);
            files.iter().any(|(p, _)| *p == path)
                || std::fs::read_to_string(&path).is_ok_and(|existing| existing != *content)
        });
        let path = dir.join(file);
        paths.insert(name, display(&path));
        files.push((path, content.clone()));
    }

    let mut settings = settings.clone();
    for_each_script(&mut settings, |script, _| {
        if let Some(path) = script.strip_prefix(PREFIX).and_then(|name| paths.get(name)) {
            *script = path.clone();
        }
    });
    Ok(Planned { settings, files })
}

impl Planned {
    pub fn write(&self) -> Result<()> {
        for (path, content) in &self.files {
            if std::fs::read_to_string(path).is_ok_and(|existing| existing == *content) {
                continue;
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
            }
            std::fs::write(path, content).with_context(|| format!("failed to write {}", path.display()))?;
            make_executable(path)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("failed to make {} executable", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hooks() -> Value {
        json!({
            "dependencies": ["jq"],
            "hooks": {
                "setup": { "script": "bundle:setup.sh" },
                "prestart": [{ "script": "bundle:lint.sh" }, { "script": "./local.sh" }],
                "setupHost": [{ "script": "bundle:vpn.sh" }]
            }
        })
    }

    fn scripts() -> Scripts {
        [("setup.sh", "apt-get install -y jq"), ("lint.sh", "pnpm lint"), ("vpn.sh", "wg-quick up acme")]
            .into_iter()
            .map(|(n, c)| (n.to_string(), c.to_string()))
            .collect()
    }

    #[test]
    fn finds_references_and_which_run_on_the_host() {
        let mut found = refs(&hooks());
        found.sort();
        assert_eq!(
            found,
            vec![("lint.sh".into(), false), ("setup.sh".into(), false), ("vpn.sh".into(), true)]
        );
    }

    #[test]
    fn collects_local_scripts_and_names_them_apart() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("a")).unwrap();
        std::fs::create_dir_all(project.path().join("b")).unwrap();
        std::fs::write(project.path().join("a/run.sh"), "one").unwrap();
        std::fs::write(project.path().join("b/run.sh"), "two").unwrap();

        let mut settings = json!({ "hooks": {
            "prestart": [{ "script": "a/run.sh" }, { "script": "b/run.sh" }, { "script": "a/run.sh" }]
        }});
        let scripts = collect(&mut settings, project.path()).unwrap();

        assert_eq!(scripts.get("run.sh").unwrap(), "one");
        assert_eq!(scripts.get("run-2.sh").unwrap(), "two");
        assert_eq!(
            settings["hooks"]["prestart"],
            json!([{ "script": "bundle:run.sh" }, { "script": "bundle:run-2.sh" }, { "script": "bundle:run.sh" }])
        );
    }

    #[test]
    fn a_missing_local_script_is_an_error() {
        let project = tempfile::tempdir().unwrap();
        let mut settings = json!({ "hooks": { "prestart": [{ "script": "gone.sh" }] } });
        assert!(collect(&mut settings, project.path()).is_err());
    }

    #[test]
    fn plans_paths_and_writes_executable_scripts_without_clobbering() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lint.sh"), "someone else's").unwrap();

        let planned = plan(&hooks(), &scripts(), dir.path(), |name, _| name.to_string(), |p| {
            p.display().to_string()
        })
        .unwrap();
        planned.write().unwrap();

        let lint = dir.path().join("lint-2.sh");
        assert_eq!(planned.settings["hooks"]["prestart"][0]["script"], json!(lint.display().to_string()));
        assert_eq!(planned.settings["hooks"]["prestart"][1]["script"], json!("./local.sh"));
        assert_eq!(std::fs::read_to_string(&lint).unwrap(), "pnpm lint");
        assert_eq!(std::fs::read_to_string(dir.path().join("lint.sh")).unwrap(), "someone else's");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&lint).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
    }

    #[test]
    fn a_reference_without_its_script_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let err = plan(&hooks(), &Scripts::new(), dir.path(), |n, _| n.into(), |p| p.display().to_string());
        assert!(err.is_err());
    }

    #[test]
    fn host_scripts_need_approval_and_are_dropped_without_it() {
        let mut settings = hooks();
        let approval = approve_host_scripts(&mut settings, &scripts(), "template x", false, |_| false).unwrap();
        assert_eq!(approval.dropped, vec!["vpn.sh".to_string()]);
        assert!(settings["hooks"].get("setupHost").is_none());
        // Container hooks need nobody's approval.
        assert_eq!(settings["hooks"]["prestart"].as_array().unwrap().len(), 2);

        let mut trusted = hooks();
        let approval = approve_host_scripts(&mut trusted, &scripts(), "template x", false, |_| true).unwrap();
        assert!(approval.dropped.is_empty());
        assert_eq!(trusted, hooks());
    }

    #[test]
    fn free_names_keep_the_extension() {
        assert_eq!(free_name("run.sh", |n| n == "run.sh"), "run-2.sh");
        assert_eq!(free_name("run", |n| n == "run" || n == "run-2"), "run-3");
        assert_eq!(free_name(".hidden", |n| n == ".hidden"), ".hidden-2");
    }
}
