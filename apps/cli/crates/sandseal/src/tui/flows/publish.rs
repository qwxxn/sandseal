//! `sandseal publish` in the app: where to, what of the setup, the name — or, for an
//! organization's configuration, what it becomes — then it publishes.

use std::path::PathBuf;
use std::sync::Arc;

use super::super::model::{Action, CheckItem, Outcome};
use super::{api_base, failed};
use crate::bundle::Bundle;
use crate::config::load::ProfileChoice;
use crate::publish::{self, capture, pick, TemplateDraft};
use crate::template::api::Client;

#[derive(Clone)]
pub enum Dest {
    /// A template: your own, or an organization's.
    Template { org: Option<String> },
    /// An organization's configuration layer, `defaults` or `enforced`.
    Layer { org: String, layer: String },
}

pub fn publish(project_dir: PathBuf, dest: Dest) -> Action {
    Action::work("Reading your setup", move || {
        let (dir, dest) = (project_dir.clone(), dest.clone());
        async move {
            // Before the picking, not after it: everything below ends at the server.
            Client::required_auth(&api_base())?;
            let capture = capture::capture(&dir, &ProfileChoice::Active)?;
            let (items, offered) = pick::offered(&capture, matches!(dest, Dest::Layer { .. }))?;
            let (capture, items) = (Arc::new(capture), Arc::new(items));
            let checklist: Vec<CheckItem> =
                offered.into_iter().map(|o| CheckItem { label: o.label, note: o.note, on: o.on }).collect();
            let about = vec![
                "Everything of your setup that applies to this project. Machine paths, environment variables and your CLAUDE.md start unticked — look at them before you tick them.".to_string(),
            ];
            Ok(Outcome::then(Action::Pick {
                title: "What to publish".into(),
                about,
                items: Arc::new(checklist),
                then: Arc::new(move |chosen| match pick::bundle_of(&capture, &items, &chosen) {
                    Ok(bundle) => to(dest.clone(), bundle),
                    Err(err) => failed(err),
                }),
            }))
        }
    })
}

fn to(dest: Dest, bundle: Bundle) -> Action {
    match dest {
        Dest::Template { org } => Action::Input {
            prompt: "Template name (lowercase, digits, - and _)".into(),
            initial: String::new(),
            check: Some(|name| if publish::valid_slug(name) { Ok(()) } else { Err("lowercase letters, digits, '-' and '_'") }),
            then: Arc::new(move |name| {
                let (org, bundle) = (org.clone(), bundle.clone());
                Action::Input {
                    prompt: "Description, one line (optional)".into(),
                    initial: String::new(),
                    check: Some(|_| Ok(())),
                    then: Arc::new(move |description| {
                        let draft = TemplateDraft {
                            name: Some(name.clone()),
                            org: org.clone(),
                            description: Some(description).filter(|d| !d.is_empty()),
                            replace: false,
                        };
                        template(bundle.clone(), Arc::new(draft))
                    }),
                }
            }),
        },
        Dest::Layer { org, layer } => Action::work(format!("Reading {org}"), move || {
            let (org, layer, bundle) = (org.clone(), layer.clone(), bundle.clone());
            async move {
                let client = Client::required_auth(&api_base())?;
                let (change, preview) = publish::org_change(&client, bundle, &org, &layer, false).await?;
                let change = Arc::new(change);
                let publish = Action::work(format!("Publishing into {org}"), move || {
                    let (org, layer, change) = (org.clone(), layer.clone(), change.clone());
                    async move {
                        let client = Client::required_auth(&api_base())?;
                        let lines = publish::publish_org(&client, &org, &layer, (*change).clone()).await?;
                        Ok(Outcome::done(lines))
                    }
                });
                Ok(Outcome::then(Action::Confirm {
                    title: "Publish?".into(),
                    text: preview.join("\n"),
                    then: Box::new(publish),
                    otherwise: None,
                }))
            }
        }),
    }
}

fn template(bundle: Bundle, draft: Arc<TemplateDraft>) -> Action {
    let title = format!("Publishing {}", draft.name.as_deref().unwrap_or_default());
    Action::work(title, move || {
        let (bundle, draft) = (bundle.clone(), draft.clone());
        async move {
            let client = Client::required_auth(&api_base())?;
            match publish::publish_template(&client, &bundle, &draft).await {
                Ok(lines) => Ok(Outcome::done(lines)),
                Err(err) if publish::is_taken(&err) => {
                    let name = draft.name.clone().unwrap_or_default();
                    let replacing = Arc::new(TemplateDraft { replace: true, ..(*draft).clone() });
                    Ok(Outcome::then(Action::Confirm {
                        title: "Name taken".into(),
                        text: format!("A template {name} already exists. Replace it with this one?"),
                        then: Box::new(template(bundle, replacing)),
                        otherwise: None,
                    }))
                }
                Err(err) => Err(err),
            }
        }
    })
}

/// `sandseal template publish <name>`: the project's own .sandseal/ as it is, under a name.
pub fn project(project_dir: PathBuf) -> Action {
    if let Err(err) = Client::required_auth(&api_base()) {
        return super::failed(err);
    }
    Action::Input {
        prompt: "Template name (lowercase, digits, - and _)".into(),
        initial: String::new(),
        check: Some(|name| if publish::valid_slug(name) { Ok(()) } else { Err("lowercase letters, digits, '-' and '_'") }),
        then: Arc::new(move |name| {
            let dir = project_dir.clone();
            Action::Input {
                prompt: "Description, one line (optional)".into(),
                initial: String::new(),
                check: Some(|_| Ok(())),
                then: Arc::new(move |description| {
                    let draft = crate::template::ProjectDraft {
                        name: name.clone(),
                        description: Some(description).filter(|d| !d.is_empty()),
                        org: None,
                        replace: false,
                    };
                    project_work(dir.clone(), Arc::new(draft))
                }),
            }
        }),
    }
}

fn project_work(dir: PathBuf, draft: Arc<crate::template::ProjectDraft>) -> Action {
    Action::work(format!("Publishing {}", draft.name), move || {
        let (dir, draft) = (dir.clone(), draft.clone());
        async move {
            match crate::template::publish_project(&api_base(), &dir, &draft).await {
                Ok(lines) => Ok(Outcome::done(lines)),
                Err(err) if publish::is_taken(&err) => {
                    let replacing = Arc::new(crate::template::ProjectDraft { replace: true, ..(*draft).clone() });
                    Ok(Outcome::then(Action::Confirm {
                        title: "Name taken".into(),
                        text: format!("Your template {} already exists. Replace it with this project's settings?", draft.name),
                        then: Box::new(project_work(dir, replacing)),
                        otherwise: None,
                    }))
                }
                Err(err) => Err(err),
            }
        }
    })
}
