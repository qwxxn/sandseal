//! `sandseal template apply` in the app: which parts, which host hooks, then it writes.

use std::path::PathBuf;
use std::sync::Arc;

use super::super::model::{Action, CheckItem, Outcome};
use super::{api_base, approve};
use crate::bundle;
use crate::config::items;
use crate::template::api::{Client, Template};
use crate::template::{self, apply, ApplyTo};

/// Into the project's .sandseal/, picking the parts.
pub fn project(project_dir: PathBuf, t: Template) -> Action {
    let t = Arc::new(t);
    Action::work("Reading the project", move || {
        let (dir, t) = (project_dir.clone(), t.clone());
        async move {
            let (current, below) = template::landing(&dir)?;
            let (offered, kept) = apply::offers(&t.settings, &current, &below);
            let instructions = t.instructions.clone().filter(|text| !text.trim().is_empty());
            if offered.is_empty() && instructions.is_none() {
                return Ok(Outcome::done(vec!["Nothing to apply: the project already has everything this template sets.".into()]));
            }

            let mut checklist: Vec<CheckItem> = offered
                .iter()
                .map(|offer| {
                    let on_host = matches!(items::keys(&offer.path).as_slice(), ["hooks", "setupHost" | "cleanupHost"]);
                    let note = if on_host { "runs on your machine — asked next" } else { "" };
                    CheckItem { label: items::label(&offer.path, &offer.value), note: note.into(), on: true }
                })
                .collect();
            if let Some(text) = &instructions {
                let first: String = text.trim().lines().next().unwrap_or("").chars().take(48).collect();
                checklist.push(CheckItem {
                    label: format!("instructions: {first}…"),
                    note: format!("→ {}", template::instructions_into(&dir)),
                    on: true,
                });
            }
            let mut about = vec![format!("What {} would add to this project. Values your settings already decide stay yours.", t.name)];
            if !kept.is_empty() {
                about.push(format!("Kept as they are: {}", kept.join(", ")));
            }

            let offered = Arc::new(offered);
            Ok(Outcome::then(Action::Pick {
                title: format!("Apply {}", t.name),
                about,
                items: Arc::new(checklist),
                then: Arc::new(move |chosen| {
                    let picked: Vec<&apply::Offer> = chosen.iter().filter_map(|&i| offered.get(i)).collect();
                    let with_instructions = chosen.contains(&offered.len());
                    let settings = apply::settings_of(&picked);
                    let instructions = if with_instructions { instructions.clone() } else { None };
                    let dir = dir.clone();
                    hooks_then(t.clone(), settings, Arc::new(move |t, settings, approved| {
                        write(dir.clone(), t, settings, instructions.clone(), Target::Project, approved)
                    }))
                }),
            }))
        }
    })
}

/// Whole, as a profile — made active for the project, or not.
pub fn profile(project_dir: PathBuf, t: Template, activate: bool) -> Action {
    let t = Arc::new(t);
    let settings = t.settings.clone();
    hooks_then(t, settings, Arc::new(move |t, settings, approved| {
        write(project_dir.clone(), t, settings, None, Target::Profile { activate, force: false }, approved)
    }))
}

type Write = Arc<dyn Fn(Arc<Template>, serde_json::Value, Arc<Vec<String>>) -> Action + Send + Sync>;

/// Asks about each host hook the picked settings would run, then writes.
fn hooks_then(t: Arc<Template>, settings: serde_json::Value, write: Write) -> Action {
    let pending: Vec<(String, String)> = bundle::refs(&settings)
        .into_iter()
        .filter(|(_, host)| *host)
        .filter_map(|(name, _)| t.scripts.get(&name).map(|content| (name, content.clone())))
        .collect();
    let origin = Arc::new(format!("Template {}", t.name));
    approve(origin, pending, Vec::new(), Arc::new(move |approved| write(t.clone(), settings.clone(), Arc::new(approved))))
}

#[derive(Clone, Copy)]
enum Target {
    Project,
    Profile { activate: bool, force: bool },
}

fn write(
    dir: PathBuf,
    t: Arc<Template>,
    settings: serde_json::Value,
    instructions: Option<String>,
    target: Target,
    approved: Arc<Vec<String>>,
) -> Action {
    Action::work(format!("Applying {}", t.name), move || {
        let (dir, t, settings, instructions, approved) = (dir.clone(), t.clone(), settings.clone(), instructions.clone(), approved.clone());
        async move {
            let client = Client::optional_auth(&api_base())?;
            let to = match target {
                Target::Project => ApplyTo::Project,
                Target::Profile { activate, force } => ApplyTo::Profile { activate, force },
            };
            let trusted = |content: &str| approved.iter().any(|a| a == content);
            match template::apply_parts(&client, &dir, &t, settings.clone(), instructions, to, false, trusted).await {
                Ok(lines) => Ok(Outcome::done(lines)),
                Err(err) if crate::publish::is_taken(&err) => {
                    let Target::Profile { activate, .. } = target else { return Err(err) };
                    let again = write(dir, t.clone(), settings, None, Target::Profile { activate, force: true }, approved);
                    Ok(Outcome::then(Action::Confirm {
                        title: "Profile exists".into(),
                        text: format!("A profile {} already exists. Overwrite it with the template?", t.slug),
                        then: Box::new(again),
                        otherwise: None,
                    }))
                }
                Err(err) => Err(err),
            }
        }
    })
}
