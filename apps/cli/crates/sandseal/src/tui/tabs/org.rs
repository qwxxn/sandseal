use super::super::data::{Data, Load};
use super::super::model::{argv, command, item, marked, Action, Detail, Marker, Row};
use crate::bundle;
use crate::org::config::{ago, now, Resolution};

const HOW: &str = "An organization's settings apply to the projects whose git remote matches one of its patterns: its defaults under your settings, its rules over them, its instructions beside yours.";

pub fn rows(data: &Data) -> Vec<Row> {
    let mut rows = vec![Row::Section("This project".into())];
    this_project(data, &mut rows);
    rows.push(Row::Section("Your organizations".into()));
    yours(data, &mut rows);
    rows
}

fn this_project(data: &Data, rows: &mut Vec<Row>) {
    let resolution = match &data.org {
        Load::Pending => {
            rows.push(item("Asking the server…", "", Detail::new("Organization").text(HOW), None));
            return;
        }
        Load::Failed(err) => {
            let detail = Detail::new("Could not tell").warn(err.clone()).text(HOW);
            rows.push(marked(item("Could not tell", "", detail, None), Marker::Warn));
            return;
        }
        Load::Ready(r) => r,
    };
    if let Some(warning) = &resolution.warning {
        let detail = Detail::new("Organization settings").warn(warning.clone());
        rows.push(marked(item("The server did not answer", "", detail, None), Marker::Warn));
    }
    if resolution.remotes.is_empty() {
        let detail = Detail::new("No organization applies")
            .text(HOW)
            .text("This project is not a git repository or has no remote, so none can.");
        rows.push(item("No organization applies", "no remote", detail, None));
        return;
    }
    match &resolution.applied {
        Some(_) => applied(resolution, rows),
        None if data.logged_in() => {
            let detail = Detail::new("No organization applies")
                .text(HOW)
                .field("Remotes", resolution.remotes.join(", "))
                .gap()
                .text("None of your organizations has a pattern matching them.");
            rows.push(item("No organization applies", "", detail, None));
        }
        None => {
            let detail = Detail::new("Log in to see").text(HOW).text("Organization settings need a login.");
            rows.push(marked(command("Log in to see", "", detail, &["login"]), Marker::Warn));
        }
    }
}

fn applied(resolution: &Resolution, rows: &mut Vec<Row>) {
    let Some(applied) = &resolution.applied else { return };
    let c = &applied.config;
    let freshness = match applied.cached_at {
        None => "fresh from the server".to_string(),
        Some(at) => format!("saved copy from {}", ago(now().saturating_sub(at))),
    };
    let detail = Detail::new(format!("{} applies to this project", c.name))
        .text(HOW)
        .field("Matched", format!("{} by {}", c.remote, c.pattern))
        .field("Version", format!("{} ({freshness})", c.version))
        .gap()
        .text("Below: what it sets. Its admins change it on sandseal.io or with `sandseal publish`.");
    rows.push(marked(item(c.name.clone(), format!("v{}", c.version), detail, None), Marker::On));

    if let Some(layer) = &c.defaults {
        let detail = Detail::new("Defaults").text("Under your settings: anything you set yourself wins.").json(layer);
        rows.push(item("Defaults", "under yours", detail, None));
    }
    if let Some(layer) = &c.enforced {
        let detail = Detail::new("Rules")
            .text("Over your settings and your profile: its values win, its lists add to yours.")
            .json(layer);
        rows.push(item("Rules", "over yours", detail, None));
    }
    if let Some(text) = c.instructions.as_deref().filter(|t| !t.trim().is_empty()) {
        let detail = Detail::new("Instructions").text("Given to the agent beside your own.").code(text);
        rows.push(item("Instructions", "", detail, None));
    }
    let host: Vec<String> = [&c.defaults, &c.enforced]
        .into_iter()
        .flatten()
        .flat_map(bundle::refs)
        .filter(|(_, h)| *h)
        .map(|(n, _)| n)
        .collect();
    for (name, content) in &c.scripts {
        let where_ = if host.contains(name) {
            "Runs on your machine, not in the sandbox — the first start or build asks you to approve it."
        } else {
            "Runs in the sandbox."
        };
        let detail = Detail::new(format!("Hook script {name}")).text(where_).code(content);
        rows.push(item(format!("Script {name}"), if host.contains(name) { "host" } else { "" }, detail, None));
    }
}

fn yours(data: &Data, rows: &mut Vec<Row>) {
    if !data.logged_in() {
        let detail = Detail::new("Your organizations").text("Log in to see the organizations you belong to.");
        rows.push(command("Log in", "", detail, &["login"]));
        return;
    }
    let list = match &data.orgs {
        Load::Pending => {
            rows.push(item("Asking the server…", "", Detail::new("Your organizations"), None));
            return;
        }
        Load::Failed(err) => {
            let detail = Detail::new("The server did not answer").warn(err.clone()).text("Press r to try again.");
            rows.push(marked(item("Organizations did not load", "", detail, None), Marker::Warn));
            return;
        }
        Load::Ready(list) => list,
    };
    if list.is_empty() {
        let detail = Detail::new("No organizations")
            .text(HOW)
            .text("You are in none. Create one on sandseal.io and invite your colleagues.");
        rows.push(item("You are in none", "", detail, None));
    }
    for org in list {
        let mut detail = Detail::new(org.name.clone()).field("Slug", org.slug.clone()).field("Your role", org.role.clone()).gap().text(HOW);
        let action = if org.can_manage() {
            detail = detail.text("As its admin you can add your setup to it from here: Enter lists what you have and you tick what goes in.");
            let slug = org.slug.clone();
            let template = Action::input("Template name (lowercase, digits, - and _)", "", move |name| {
                argv(&["publish", ".", "--org", &slug, "--template", name])
            });
            Some(Action::Choose {
                title: format!("Add to {}", org.name),
                options: vec![
                    (
                        "Add to its defaults — under members' settings".into(),
                        Action::run(&["publish", ".", "--org", &org.slug, "--layer", "defaults"]),
                    ),
                    (
                        "Add to its rules — over members' settings".into(),
                        Action::run(&["publish", ".", "--org", &org.slug, "--layer", "enforced"]),
                    ),
                    ("Publish a template into it".into(), template),
                ],
            })
        } else {
            detail = detail.text("Its owners and admins manage it.");
            None
        };
        rows.push(item(org.name.clone(), org.role.clone(), detail, action));
    }
}
