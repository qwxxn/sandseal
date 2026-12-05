//! What `sandseal publish` and `sandseal config export` take from this machine: the settings
//! layers the user wrote (an organization's are not theirs to publish), every instruction file
//! that applies to the project, and the hook scripts the settings run.
//!
//! The merged settings are split into items — a scalar, one list entry, one map entry — each
//! with the layer it comes from, so the user picks exactly what leaves the machine.

use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::agent_files;
use crate::bundle::{self, Bundle};
use crate::config::instructions;
use crate::config::load::{self, ProfileChoice};
use crate::path::resolve::resolve_host_path;

/// Keys that steer the merge or describe a file; never settings to publish.
const META: [&str; 4] = ["$schema", "description", "root", "$replace"];

/// Objects that only make sense whole: `workspace.readwrite` without its `dir` is invalid, and
/// `hooks.setup` is one script.
const ATOMIC: [&[&str]; 2] = [&["workspace"], &["hooks", "setup"]];

const HOST_HOOKS: [&str; 2] = ["setupHost", "cleanupHost"];

pub struct Capture {
    pub project_dir: PathBuf,
    layers: Vec<(String, Value)>,
    pub instructions: Vec<Instruction>,
}

pub struct Instruction {
    /// `project`, or the file as `~/…` when it is under the home directory.
    pub label: String,
    pub text: String,
    /// Sandseal's instruction files start checked; the agent's own global file, written for one
    /// person and often naming them, does not.
    pub preselect: bool,
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Key(String),
    /// An entry of a list.
    Item,
}

pub struct Item {
    pub path: Vec<Seg>,
    pub value: Value,
    /// The highest layer that sets it — the one whose value applies.
    pub source: String,
    /// Checked when the list opens. Values tied to this machine or secret are not.
    pub preselect: bool,
    pub note: Option<&'static str>,
}

pub fn capture(project_dir: &Path, choice: &ProfileChoice) -> Result<Capture> {
    let home = dirs::home_dir().context("cannot determine home directory")?;
    let layers = load::own_layers(project_dir, choice)?;

    let mut found = Vec::new();
    for path in instructions::files(project_dir, &home)? {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if text.trim().is_empty() {
            continue;
        }
        let label = if path.starts_with(project_dir.join(".sandseal")) {
            "project".to_string()
        } else {
            match path.strip_prefix(&home) {
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => path.display().to_string(),
            }
        };
        found.push(Instruction { label, text: text.trim().to_string(), preselect: true, note: None });
    }
    for (path, text) in agent_files::read(&home)? {
        let label = match path.strip_prefix(&home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        };
        let note = Some("your agent's own instructions — check them for personal details");
        found.push(Instruction { label, text, preselect: false, note });
    }

    Ok(Capture { project_dir: project_dir.to_path_buf(), layers, instructions: found })
}

impl Capture {
    pub fn items(&self) -> Vec<Item> {
        let values: Vec<Value> = self.layers.iter().map(|(_, v)| v.clone()).collect();
        let merged = load::merge_layers(&values);

        let mut leaves = Vec::new();
        walk(&merged, &mut Vec::new(), &mut leaves);
        leaves
            .into_iter()
            .map(|(path, value)| {
                let (preselect, note) = judge(&path, &value, &self.project_dir);
                let source = self.source(&path, &value);
                Item { path, value, source, preselect, note }
            })
            .collect()
    }

    fn source(&self, path: &[Seg], value: &Value) -> String {
        for (label, layer) in self.layers.iter().rev() {
            let sets = match path.split_last() {
                Some((Seg::Item, parent)) => {
                    get(layer, parent).and_then(Value::as_array).is_some_and(|items| items.contains(value))
                }
                _ => get(layer, path) == Some(value),
            };
            if sets {
                return label.clone();
            }
        }
        "merged".to_string()
    }

    /// The chosen items and instructions as a bundle, with the scripts their hooks run.
    pub fn bundle(&self, items: &[&Item], instructions: &[&Instruction]) -> Result<Bundle> {
        let mut settings = json!({});
        for item in items {
            insert(&mut settings, &item.path, item.value.clone());
        }
        let scripts = bundle::collect(&mut settings, &self.project_dir)?;

        let text = instructions.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n\n");
        Ok(Bundle { settings, instructions: (!text.is_empty()).then_some(text), scripts })
    }
}

fn keys(path: &[Seg]) -> Vec<&str> {
    path.iter()
        .filter_map(|s| match s {
            Seg::Key(k) => Some(k.as_str()),
            Seg::Item => None,
        })
        .collect()
}

fn walk(value: &Value, path: &mut Vec<Seg>, out: &mut Vec<(Vec<Seg>, Value)>) {
    let atomic = ATOMIC.iter().any(|whole| *whole == keys(path).as_slice());
    match value {
        Value::Object(map) if !atomic => {
            for (key, child) in map {
                if path.is_empty() && META.contains(&key.as_str()) {
                    continue;
                }
                path.push(Seg::Key(key.clone()));
                walk(child, path, out);
                path.pop();
            }
        }
        Value::Array(items) => {
            for item in items {
                let mut entry = path.clone();
                entry.push(Seg::Item);
                out.push((entry, item.clone()));
            }
        }
        other => out.push((path.clone(), other.clone())),
    }
}

fn get<'a>(value: &'a Value, path: &[Seg]) -> Option<&'a Value> {
    path.iter().try_fold(value, |current, seg| match seg {
        Seg::Key(key) => current.get(key),
        Seg::Item => None,
    })
}

fn insert(target: &mut Value, path: &[Seg], value: Value) {
    match path.split_first() {
        None => *target = value,
        Some((Seg::Item, _)) => {
            if !target.is_array() {
                *target = json!([]);
            }
            target.as_array_mut().expect("just made an array").push(value);
        }
        Some((Seg::Key(key), rest)) => {
            if !target.is_object() {
                *target = json!({});
            }
            let child = target
                .as_object_mut()
                .expect("just made an object")
                .entry(key.clone())
                .or_insert(Value::Null);
            insert(child, rest, value);
        }
    }
}

/// Whether an item starts checked, and what to say about it.
fn judge(path: &[Seg], value: &Value, project_dir: &Path) -> (bool, Option<&'static str>) {
    match keys(path).as_slice() {
        ["environment", ..] => (false, Some("environment variable")),
        ["files", "include", host] if host.starts_with('/') => (false, Some("path on this machine")),
        ["workspace"] => (false, Some("path on this machine")),
        ["memory", "scope", "project"] => (false, Some("this project's memory scope")),
        ["hooks", kind] => {
            let found = value
                .get("script")
                .and_then(Value::as_str)
                .is_some_and(|script| resolve_host_path(script, project_dir).is_file());
            if !found {
                (false, Some("script not found"))
            } else if HOST_HOOKS.contains(kind) {
                (true, Some("runs on the host"))
            } else {
                (true, None)
            }
        }
        _ => (true, None),
    }
}

impl Item {
    pub fn is_environment(&self) -> bool {
        matches!(self.path.first(), Some(Seg::Key(k)) if k == "environment")
    }

    pub fn is_unreadable_script(&self) -> bool {
        self.note == Some("script not found")
    }

    /// `dependencies[] jq`, `files.include["/srv/data"] = "~/data"`, `environment.TOKEN = sk_l…`.
    pub fn label(&self) -> String {
        let mut path = String::new();
        for seg in &self.path {
            match seg {
                Seg::Item => path.push_str("[]"),
                Seg::Key(key) if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(key);
                }
                Seg::Key(key) => path.push_str(&format!("[{key:?}]")),
            }
        }

        let shown = match &self.value {
            Value::String(s) if self.is_environment() => mask(s),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let shown = truncate(&shown, 60);
        if matches!(self.path.last(), Some(Seg::Item)) {
            format!("{path} {shown}")
        } else {
            format!("{path} = {shown}")
        }
    }
}

fn mask(secret: &str) -> String {
    if secret.chars().count() > 8 {
        format!("{}…", secret.chars().take(4).collect::<String>())
    } else {
        "****".to_string()
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        format!("{}…", text.chars().take(max - 1).collect::<String>())
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture_of(layers: Vec<(&str, Value)>, project_dir: &Path) -> Capture {
        Capture {
            project_dir: project_dir.to_path_buf(),
            layers: layers.into_iter().map(|(l, v)| (l.to_string(), v)).collect(),
            instructions: vec![
                Instruction {
                    label: "~/.sandseal/instructions.md".into(),
                    text: "Be brief.".into(),
                    preselect: true,
                    note: None,
                },
                Instruction { label: "project".into(), text: "Use pnpm.".into(), preselect: true, note: None },
            ],
        }
    }

    fn find<'a>(items: &'a [Item], label: &str) -> &'a Item {
        items.iter().find(|i| i.label() == label).unwrap_or_else(|| {
            panic!("{label} not in {:?}", items.iter().map(Item::label).collect::<Vec<_>>())
        })
    }

    #[test]
    fn splits_the_merge_into_items_with_the_layer_that_sets_them() {
        let dir = tempfile::tempdir().unwrap();
        let c = capture_of(
            vec![
                ("global", json!({ "dependencies": ["git"], "network": { "mode": "host" } })),
                ("project", json!({ "$schema": "x", "dependencies": ["jq"], "network": { "mode": "bridge" } })),
            ],
            dir.path(),
        );
        let items = c.items();

        assert_eq!(find(&items, "dependencies[] git").source, "global");
        assert_eq!(find(&items, "dependencies[] jq").source, "project");
        assert_eq!(find(&items, "network.mode = bridge").source, "project");
        assert!(items.iter().all(|i| !i.label().starts_with("$schema")));
    }

    #[test]
    fn secrets_and_machine_paths_start_unchecked() {
        let dir = tempfile::tempdir().unwrap();
        let c = capture_of(
            vec![(
                "global",
                json!({
                    "environment": { "STRIPE_KEY": "sk_test_123456789" },
                    "files": { "include": { "/home/me/.claude": "~/.claude", "~/data": "~/data" } },
                    "workspace": { "dir": "/home/me/dev", "readwrite": true },
                    "memory": { "scope": { "project": "acme", "crossProject": false } }
                }),
            )],
            dir.path(),
        );
        let items = c.items();

        let secret = find(&items, "environment.STRIPE_KEY = sk_t…");
        assert!(!secret.preselect && secret.is_environment());
        assert!(!find(&items, r#"files.include["/home/me/.claude"] = ~/.claude"#).preselect);
        assert!(find(&items, r#"files.include["~/data"] = ~/data"#).preselect);
        // workspace is one item: readwrite alone would be invalid.
        assert!(!find(&items, r#"workspace = {"dir":"/home/me/dev","readwrite":true}"#).preselect);
        assert!(!find(&items, "memory.scope.project = acme").preselect);
        assert!(find(&items, "memory.scope.crossProject = false").preselect);
    }

    #[test]
    fn hooks_are_checked_when_their_script_exists() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("vpn.sh"), "wg-quick up").unwrap();
        let c = capture_of(
            vec![(
                "project",
                json!({ "hooks": { "setupHost": [{ "script": "vpn.sh" }], "prestart": [{ "script": "gone.sh" }] } }),
            )],
            dir.path(),
        );
        let items = c.items();

        let host = find(&items, r#"hooks.setupHost[] {"script":"vpn.sh"}"#);
        assert!(host.preselect);
        assert_eq!(host.note, Some("runs on the host"));
        let gone = find(&items, r#"hooks.prestart[] {"script":"gone.sh"}"#);
        assert!(!gone.preselect && gone.is_unreadable_script());
    }

    #[test]
    fn builds_a_bundle_from_what_was_picked() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lint.sh"), "pnpm lint").unwrap();
        let c = capture_of(
            vec![(
                "project",
                json!({
                    "dependencies": ["jq", "git"],
                    "files": { "exclude": [".env"] },
                    "hooks": { "prestart": [{ "script": "./lint.sh" }] }
                }),
            )],
            dir.path(),
        );
        let items = c.items();
        let picked: Vec<&Item> = items.iter().filter(|i| i.label() != "dependencies[] git").collect();
        let instructions: Vec<&Instruction> = c.instructions.iter().collect();

        let bundle = c.bundle(&picked, &instructions).unwrap();
        assert_eq!(
            bundle.settings,
            json!({
                "dependencies": ["jq"],
                "files": { "exclude": [".env"] },
                "hooks": { "prestart": [{ "script": "bundle:lint.sh" }] }
            })
        );
        assert_eq!(bundle.scripts.get("lint.sh").unwrap(), "pnpm lint");
        assert_eq!(bundle.instructions.as_deref(), Some("Be brief.\n\nUse pnpm."));
    }
}
