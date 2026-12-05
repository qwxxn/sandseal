//! What takes more than one question: each step asked in the app, the last one doing what the
//! command would. The command it ends in is named on the item, so it can be typed instead.

pub mod apply;
pub mod publish;

use std::path::PathBuf;
use std::sync::Arc;

use super::model::{Action, Outcome, Then};
use crate::org::config::OrgConfig;

pub fn api_base() -> String {
    crate::cli::resolve_api_url(super::data::api_url().as_deref()).to_string()
}

/// A failure that happened while building the next step, shown like any other.
pub fn failed(err: anyhow::Error) -> Action {
    let message = format!("{err:#}");
    Action::work("Could not go on", move || {
        let message = message.clone();
        async move { Err(anyhow::anyhow!(message)) }
    })
}

/// Asks about each script that would run on this machine, outside the sandbox, one at a time;
/// `done` gets the contents approved. No leaves that one out, Esc stops altogether.
pub fn approve(origin: Arc<String>, mut pending: Vec<(String, String)>, approved: Vec<String>, done: Then<Vec<String>>) -> Action {
    if pending.is_empty() {
        return done(approved);
    }
    let (name, content) = pending.remove(0);
    let body: String = content.lines().map(|l| format!("    {l}\n")).collect();
    let text = format!(
        "{origin} runs {name} on this machine, outside the sandbox, at every start:\n\n{body}\nAllow {name} to run on this machine? No leaves it out."
    );
    let mut with = approved.clone();
    with.push(content);
    Action::Confirm {
        title: format!("Runs on your machine: {name}"),
        text,
        then: Box::new(approve(origin.clone(), pending.clone(), with, done.clone())),
        otherwise: Some(Box::new(approve(origin, pending, approved, done))),
    }
}

/// Builds the image — after the organization's host hooks not approved yet were asked about
/// here; one left out is skipped by the build, which says so.
pub fn build(project_dir: PathBuf, org: Option<&OrgConfig>, home: PathBuf) -> Action {
    let argv = super::model::argv(&["build", &project_dir.display().to_string()]);
    let pending = org.map(|c| crate::org::hooks::pending(&home, c)).unwrap_or_default();
    let origin = Arc::new(org.map(|c| format!("Organization {}", c.slug)).unwrap_or_default());
    approve(
        origin,
        pending,
        Vec::new(),
        Arc::new(move |approved: Vec<String>| {
            if approved.is_empty() {
                return Action::Exec(argv.clone());
            }
            let (home, argv) = (home.clone(), argv.clone());
            Action::work("Saving the approval", move || {
                let (home, approved, argv) = (home.clone(), approved.clone(), argv.clone());
                async move {
                    crate::org::hooks::trust(&home, &approved)?;
                    Ok(Outcome::then(Action::Exec(argv)))
                }
            })
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(action: &Action) -> Vec<String> {
        match action {
            Action::Exec(argv) => argv.clone(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn asks_about_each_host_script_and_keeps_only_the_yeses() {
        let done: Then<Vec<String>> = Arc::new(Action::Exec);
        let pending = vec![("a.sh".to_string(), "echo a".to_string()), ("b.sh".to_string(), "echo b".to_string())];
        let first = approve(Arc::new("Template t".into()), pending, Vec::new(), done.clone());

        let Action::Confirm { title, text, then, otherwise } = first else { panic!("expected a question") };
        assert!(title.contains("a.sh") && text.contains("echo a"));
        // Yes to a, no to b.
        let Action::Confirm { otherwise: no_b, .. } = *then else { panic!("expected the second question") };
        assert_eq!(names(&no_b.unwrap()), vec!["echo a"]);
        // No to a, yes to b.
        let Action::Confirm { then: yes_b, .. } = *otherwise.unwrap() else { panic!("expected the second question") };
        assert_eq!(names(&yes_b), vec!["echo b"]);

        assert_eq!(names(&approve(Arc::new(String::new()), Vec::new(), Vec::new(), done)), Vec::<String>::new());
    }
}
