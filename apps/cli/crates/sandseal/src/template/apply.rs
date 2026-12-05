use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

use crate::config::instructions;
use crate::config::items::{self, Seg};
use crate::config::validate::validate_value;

const SCHEMA_URL: &str = "https://sandseal.io/schema/settings.schema.json";

/// Puts a template under the project's settings, never over them.
///
/// A template is a starting point, not a source of truth: a scalar the project already sets
/// stays, and a scalar a lower layer (global, a directory above) sets is not written at all —
/// in the project file it would override that layer. Arrays only add, so they always merge.
pub fn merge_under(template: &Value, project: &Value, below: &Value) -> Value {
    fill_in(project, &without_overrides(template, below))
}

/// The project as it is, with what the template adds after it: missing keys, and array items
/// the project does not list yet. Built on the project so its file keeps its key order.
fn fill_in(project: &Value, template: &Value) -> Value {
    match (project, template) {
        (Value::Object(p), Value::Object(t)) => {
            let mut merged = p.clone();
            for (key, value) in t {
                let filled = match p.get(key) {
                    Some(existing) => fill_in(existing, value),
                    None => value.clone(),
                };
                merged.insert(key.clone(), filled);
            }
            Value::Object(merged)
        }
        (Value::Array(p), Value::Array(t)) => {
            let mut merged = p.clone();
            merged.extend(t.iter().filter(|item| !p.contains(item)).cloned());
            Value::Array(merged)
        }
        (existing, _) => existing.clone(),
    }
}

/// The template minus every scalar `below` already sets at the same path.
fn without_overrides(template: &Value, below: &Value) -> Value {
    let (Value::Object(t), Value::Object(b)) = (template, below) else {
        return template.clone();
    };

    let mut kept = Map::new();
    for (key, value) in t {
        match (value, b.get(key)) {
            (Value::Object(_), Some(lower @ Value::Object(_))) => {
                let inner = without_overrides(value, lower);
                if inner.as_object().is_some_and(|o| !o.is_empty()) {
                    kept.insert(key.clone(), inner);
                }
            }
            (Value::Array(_), _) | (_, None) => {
                kept.insert(key.clone(), value.clone());
            }
            // A scalar (or a shape change) over something a lower layer already decided.
            _ => {}
        }
    }
    Value::Object(kept)
}

/// One item of a template that applying would add to the project.
pub struct Offer {
    pub path: Vec<Seg>,
    pub value: Value,
}

/// What applying the template would change, item by item, and the labels of the items it would
/// not touch because the project or a layer below it already decides them. Items already in
/// place are in neither list.
pub fn offers(template: &Value, project: &Value, below: &Value) -> (Vec<Offer>, Vec<String>) {
    let mut offered = Vec::new();
    let mut kept = Vec::new();

    for (path, value) in items::leaves(template) {
        if items::contains(project, &path, &value) {
            continue;
        }
        let is_entry = matches!(path.last(), Some(Seg::Item));
        if !is_entry {
            if items::contains(below, &path, &value) {
                continue;
            }
            let decided_by = if items::get(project, &path).is_some() {
                Some("project")
            } else if items::get(below, &path).is_some_and(|v| !v.is_object()) {
                Some("your global settings")
            } else {
                None
            };
            if let Some(layer) = decided_by {
                kept.push(format!("{} (set by {layer})", items::label(&path, &value)));
                continue;
            }
        }
        offered.push(Offer { path, value });
    }
    (offered, kept)
}

/// The chosen offers back as settings.
pub fn settings_of(chosen: &[&Offer]) -> Value {
    let mut settings = serde_json::json!({});
    for offer in chosen {
        items::insert(&mut settings, &offer.path, offer.value.clone());
    }
    settings
}

/// The project's settings.json as written, or an empty object.
pub fn read_project(project_dir: &Path) -> Result<Value> {
    let path = project_dir.join(".sandseal/settings.json");
    if !path.is_file() {
        return Ok(serde_json::json!({}));
    }
    let text = std::fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("invalid JSON in {}", path.display()))
}

/// What `apply` changed, for the summary line.
pub struct Applied {
    pub settings: PathBuf,
    pub created: bool,
    /// Some(path) when instructions were written, None when the template has none.
    pub instructions: Option<InstructionsOutcome>,
}

pub enum InstructionsOutcome {
    Written(PathBuf),
    /// Added after the project's own instructions; a template never replaces them.
    Appended(PathBuf),
    /// The project's instructions already hold the template's text.
    AlreadyThere(PathBuf),
}

/// Writes the template into the project's `.sandseal/`. Validates before touching the disk.
pub fn into_project(
    project_dir: &Path,
    settings: &Value,
    template_instructions: Option<&str>,
    below: &Value,
) -> Result<Applied> {
    let dir = project_dir.join(".sandseal");
    let settings_path = dir.join("settings.json");
    let created = !settings_path.is_file();

    let project = if created {
        serde_json::json!({ "$schema": SCHEMA_URL })
    } else {
        let text = std::fs::read_to_string(&settings_path)
            .with_context(|| format!("failed to read {}", settings_path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("invalid JSON in {}", settings_path.display()))?
    };

    let merged = merge_under(settings, &project, below);
    validate_value(&merged, &settings_path)?;

    std::fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    write_json(&settings_path, &merged)?;

    let instructions = template_instructions.map(|text| write_instructions(&dir.join(instructions::FILE_NAME), text));

    Ok(Applied {
        settings: settings_path,
        created,
        instructions: instructions.transpose()?,
    })
}

fn write_instructions(path: &Path, text: &str) -> Result<InstructionsOutcome> {
    let text = text.trim();
    let existing = match std::fs::read_to_string(path) {
        Ok(existing) => existing,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::write(path, format!("{text}\n")).with_context(|| format!("failed to write {}", path.display()))?;
            return Ok(InstructionsOutcome::Written(path.to_path_buf()));
        }
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    if existing.contains(text) {
        return Ok(InstructionsOutcome::AlreadyThere(path.to_path_buf()));
    }
    let joined = format!("{}\n\n{text}\n", existing.trim_end());
    std::fs::write(path, joined).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(InstructionsOutcome::Appended(path.to_path_buf()))
}

/// Saves the template as a profile. A profile is the ceiling of the merge, so unlike a project
/// apply the template wins here — that is what asking for a profile means.
pub fn into_profile(path: &Path, settings: &Value, description: Option<&str>, force: bool) -> Result<()> {
    if path.exists() && !force {
        bail!("profile {} already exists — pass --force to overwrite it", path.display());
    }

    let mut profile = Map::new();
    profile.insert("$schema".into(), SCHEMA_URL.into());
    if let Some(d) = description {
        profile.insert("description".into(), d.into());
    }
    if let Value::Object(fields) = settings {
        profile.extend(fields.clone());
    }
    let profile = Value::Object(profile);
    validate_value(&profile, path)?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_json(path, &profile)
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    std::fs::write(path, format!("{}\n", serde_json::to_string_pretty(value)?))
        .with_context(|| format!("failed to write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_project_wins_over_the_template() {
        let template = json!({"network": {"mode": "bridge"}, "container": {"memoryLimit": "4g"}});
        let project = json!({"network": {"mode": "host"}});

        let merged = merge_under(&template, &project, &json!({}));
        assert_eq!(merged["network"]["mode"], json!("host"));
        assert_eq!(merged["container"]["memoryLimit"], json!("4g"));
    }

    #[test]
    fn a_scalar_the_global_layer_sets_is_not_written() {
        let template = json!({"network": {"mode": "bridge"}, "docker": {"passthrough": false}});
        let below = json!({"network": {"mode": "host"}});

        let merged = merge_under(&template, &json!({}), &below);
        // Written into the project file, it would have overridden the global host mode.
        assert!(merged.get("network").is_none(), "{merged}");
        assert_eq!(merged["docker"]["passthrough"], json!(false));
    }

    #[test]
    fn arrays_always_add() {
        let template = json!({"files": {"exclude": [".env", "node_modules"]}, "dependencies": ["nodejs"]});
        let project = json!({"files": {"exclude": ["dist"]}});
        let below = json!({"files": {"exclude": [".env"]}, "dependencies": ["git"]});

        let merged = merge_under(&template, &project, &below);
        assert_eq!(merged["files"]["exclude"], json!(["dist", ".env", "node_modules"]));
        assert_eq!(merged["dependencies"], json!(["nodejs"]));
    }

    #[test]
    fn writes_a_new_project_file_and_instructions() {
        let project = tempfile::tempdir().unwrap();
        let template = json!({"dependencies": ["nodejs"]});

        let applied = into_project(project.path(), &template, Some("Use pnpm."), &json!({})).unwrap();

        assert!(applied.created);
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&applied.settings).unwrap()).unwrap();
        assert_eq!(written["dependencies"], json!(["nodejs"]));
        assert_eq!(written["$schema"], json!(SCHEMA_URL));
        assert!(matches!(applied.instructions, Some(InstructionsOutcome::Written(_))));
        let text = std::fs::read_to_string(project.path().join(".sandseal/instructions.md")).unwrap();
        assert_eq!(text, "Use pnpm.\n");
    }

    #[test]
    fn offers_only_what_would_change_the_project() {
        let template = json!({
            "dependencies": ["jq", "git"],
            "network": { "mode": "bridge" },
            "docker": { "passthrough": false },
            "container": { "memoryLimit": "4g" }
        });
        let project = json!({ "dependencies": ["jq"], "network": { "mode": "host" } });
        let below = json!({ "docker": { "passthrough": true }, "container": { "memoryLimit": "4g" } });

        let (offered, kept) = offers(&template, &project, &below);
        let labels: Vec<String> = offered.iter().map(|o| items::label(&o.path, &o.value)).collect();
        assert_eq!(labels, vec!["dependencies[] git"]);
        assert_eq!(
            kept,
            vec!["network.mode = bridge (set by project)", "docker.passthrough = false (set by your global settings)"]
        );

        let chosen: Vec<&Offer> = offered.iter().collect();
        assert_eq!(settings_of(&chosen), json!({ "dependencies": ["git"] }));
    }

    #[test]
    fn appends_to_existing_instructions_once() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path().join(".sandseal");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), r#"{"workspace": {"dir": "/w"}, "dependencies": ["jq"]}"#).unwrap();
        std::fs::write(dir.join("instructions.md"), "mine\n").unwrap();

        let applied =
            into_project(project.path(), &json!({"dependencies": ["git"]}), Some("theirs"), &json!({})).unwrap();

        assert!(!applied.created);
        assert!(matches!(applied.instructions, Some(InstructionsOutcome::Appended(_))));
        assert_eq!(std::fs::read_to_string(dir.join("instructions.md")).unwrap(), "mine\n\ntheirs\n");
        let again =
            into_project(project.path(), &json!({}), Some("theirs"), &json!({})).unwrap();
        assert!(matches!(again.instructions, Some(InstructionsOutcome::AlreadyThere(_))));
        let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        // The user's file keeps its key order; the template's values only fill in.
        assert!(text.find("workspace").unwrap() < text.find("dependencies").unwrap(), "{text}");
        let written: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(written["dependencies"], json!(["jq", "git"]));
    }

    #[test]
    fn refuses_a_result_the_schema_rejects_without_writing() {
        let project = tempfile::tempdir().unwrap();
        let err = into_project(project.path(), &json!({"network": {"mode": "nat"}}), None, &json!({}));
        assert!(err.is_err());
        assert!(!project.path().join(".sandseal/settings.json").exists());
    }

    #[test]
    fn a_profile_takes_the_template_whole_and_does_not_overwrite_silently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.json");
        let template = json!({"network": {"mode": "bridge"}});

        into_profile(&path, &template, Some("Node"), false).unwrap();
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["network"]["mode"], json!("bridge"));
        assert_eq!(written["description"], json!("Node"));

        assert!(into_profile(&path, &template, None, false).is_err());
        assert!(into_profile(&path, &template, None, true).is_ok());
    }
}
