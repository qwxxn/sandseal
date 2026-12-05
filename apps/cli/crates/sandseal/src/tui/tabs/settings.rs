use serde_json::Value;

use super::super::data::{Data, Layer, LayerKind};
use super::super::model::{command, item, marked, Action, Detail, Marker, Row};
use crate::config::instructions::FILE_NAME as INSTRUCTIONS;
use crate::config::profile;
use crate::config::state::Scope;

pub fn rows(data: &Data) -> Vec<Row> {
    let mut rows = Vec::new();
    layers(data, &mut rows);
    profiles(data, &mut rows);
    instructions(data, &mut rows);
    share(&mut rows);
    rows
}

pub fn scope_words(scope: Scope) -> &'static str {
    match scope {
        Scope::Project => "this project",
        Scope::Global => "every project",
    }
}

fn layers(data: &Data, rows: &mut Vec<Row>) {
    rows.push(Row::Section("What applies here — lowest first".into()));
    let (layers, merged) = match &data.layers {
        Ok((layers, merged)) => (layers.as_slice(), merged),
        Err(err) => {
            let detail = Detail::new("The settings do not load")
                .warn(err.clone())
                .text("Fix the file it names — Enter on a layer below opens it — and press r.");
            rows.push(marked(item("Settings do not load", "", detail, None), Marker::Warn));
            (&[][..], &Value::Null)
        }
    };

    for layer in layers {
        rows.push(layer_row(layer));
    }

    let project_file = data.project_dir.join(".sandseal/settings.json");
    if !project_file.is_file() {
        let detail = Detail::new("This project has no settings of its own")
            .text("Enter creates .sandseal/settings.json and opens it in your editor. What you set there overrides the global settings for this project; commit it, and everyone who uses Sandseal on the project gets it.");
        rows.push(item("Create project settings", "", detail, Some(Action::Edit(project_file))));
    }
    let global_file = data.home.join(".sandseal/settings.json");
    if !global_file.is_file() {
        let detail = Detail::new("No global settings")
            .text("Enter creates ~/.sandseal/settings.json: settings for every project on this machine — packages you always want, files never to show an agent.");
        rows.push(item("Create global settings", "", detail, Some(Action::Edit(global_file))));
    }

    if !layers.is_empty() {
        let detail = Detail::new("Effective settings")
            .text("What a sandbox of this project gets: the layers above merged in order. Lists add up; a value set later replaces one set earlier.")
            .json(merged);
        rows.push(item("Effective settings", "merged", detail, None));
    }
}

fn layer_row(layer: &Layer) -> Row {
    let short = |path: &str| path.trim_end_matches("/.sandseal/settings.json").to_string();
    let (label, hint, about) = match layer.kind {
        LayerKind::OrgDefaults => (
            "Organization defaults".to_string(),
            layer.name.clone(),
            "Your organization's starting point for its repositories. Everything below overrides it. Its admins change it on sandseal.io.",
        ),
        LayerKind::Global => (
            "Global settings".to_string(),
            "~/.sandseal".to_string(),
            "Applies to every project on this machine. Enter opens it in your editor.",
        ),
        LayerKind::Inherited => (
            format!("From {}", short(&layer.name)),
            "parent dir".to_string(),
            "A .sandseal/settings.json in a directory above the project applies to every project under it. Enter opens it.",
        ),
        LayerKind::Project => (
            "Project settings".to_string(),
            ".sandseal".to_string(),
            "This project's own settings, over the global ones. Usually committed with the project. Enter opens it.",
        ),
        LayerKind::Profile => (
            format!("Profile {}", layer.name),
            "profile".to_string(),
            "The active profile, over the project's settings. Enter opens it; switch profiles below.",
        ),
        LayerKind::OrgEnforced => (
            "Organization rules".to_string(),
            layer.name.clone(),
            "Enforced by your organization over everything else, the profile included: its values win, its lists add to yours.",
        ),
    };
    let mut detail = Detail::new(label.clone()).text(about);
    if let Some(path) = &layer.path {
        detail = detail.field("File", path.display().to_string()).gap();
    }
    let detail = detail.json(&layer.value);
    let marker = if matches!(layer.kind, LayerKind::OrgDefaults | LayerKind::OrgEnforced) { Marker::On } else { Marker::None };
    marked(item(label, hint, detail, layer.path.clone().map(Action::Edit)), marker)
}

fn profiles(data: &Data, rows: &mut Vec<Row>) {
    rows.push(Row::Section("Profiles".into()));
    let about = "A profile is a named set of settings over the project's own — stricter rules for code you do not trust, more memory for a big build. Make one active for a project or for every project; start can also take one for a single run.";

    for p in &data.profiles {
        let active = data.active.as_ref().filter(|(name, _)| *name == p.name).map(|(_, scope)| *scope);
        let path = profile::profile_path(&p.name).ok();
        let mut detail = Detail::new(format!("Profile {}", p.name));
        if let Some(d) = &p.description {
            detail = detail.text(d.clone());
        }
        if let Some(scope) = active {
            detail = detail.field("Active for", scope_words(scope));
        }
        if let Some(path) = &path {
            detail = detail.field("File", path.display().to_string());
        }
        detail = detail.gap().text(about).json(&profile::load(&p.name).unwrap_or(Value::Null));

        let mut options = vec![
            ("Use it for this project".to_string(), Action::run(&["config", "set", &p.name])),
            ("Use it for every project".to_string(), Action::run(&["config", "set", &p.name, "--global"])),
        ];
        if let Some(path) = path {
            options.push(("Edit it".to_string(), Action::Edit(path)));
        }
        options.push((
            "Delete it".to_string(),
            Action::confirm(format!("Delete the profile {}?", p.name), Action::run(&["config", "delete", &p.name])),
        ));
        let choose = Action::Choose { title: format!("Profile {}", p.name), options };
        let hint = if active.is_some() { "active" } else { "" };
        let row = item(p.name.clone(), hint, detail, Some(choose));
        rows.push(if active.is_some() { marked(row, Marker::On) } else { row });
    }

    if let Some((name, scope)) = &data.active {
        let mut args = vec!["config", "unset"];
        if *scope == Scope::Global {
            args.push("--global");
        }
        let detail = Detail::new(format!("Stop using {name}"))
            .text(format!("Clears the active profile for {}. The profile itself stays.", scope_words(*scope)));
        rows.push(command(format!("Stop using {name}"), "", detail, &args));
    }

    let create = Action::input("Name of the new profile", "", |name| super::super::model::argv(&["config", "create", name]));
    let detail = Detail::new("New profile").text(format!("{about}\n\nAsks for a name and creates an empty profile; Enter on it then opens it in your editor."));
    rows.push(item("New profile…", "", detail, Some(create)));
}

fn instructions(data: &Data, rows: &mut Vec<Row>) {
    rows.push(Row::Section("Instructions for the agent".into()));
    let about = "Sandseal joins these files — global first, this project last — and points the agent at them, beside the agent's own CLAUDE.md or AGENTS.md. Enter opens one in your editor.";

    for path in &data.instructions {
        let shown = match path.strip_prefix(&data.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        };
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let hint = if path.starts_with(&data.project_dir) { "project" } else { "" };
        let detail = Detail::new(shown.clone()).text(about).code(&text);
        rows.push(item(shown, hint, detail, Some(Action::Edit(path.clone()))));
    }

    let project = data.project_dir.join(".sandseal").join(INSTRUCTIONS);
    if !project.is_file() {
        let detail = Detail::new("Instructions for this project")
            .text(format!("{about}\n\nEnter creates .sandseal/{INSTRUCTIONS} in the project."));
        rows.push(item("Write instructions for this project", "", detail, Some(Action::Edit(project))));
    }
    let global = data.home.join(".sandseal").join(INSTRUCTIONS);
    if !global.is_file() {
        let detail = Detail::new("Instructions for every project")
            .text(format!("{about}\n\nEnter creates ~/.sandseal/{INSTRUCTIONS}."));
        rows.push(item("Write instructions for every project", "", detail, Some(Action::Edit(global))));
    }
}

fn share(rows: &mut Vec<Row>) {
    rows.push(Row::Section("Back up".into()));
    let export = Action::input("File to write", "sandseal-setup.json", |out| {
        super::super::model::argv(&["config", "export", "--out", out])
    });
    let detail = Detail::new("Export my setup to a file")
        .text("Writes your settings, instructions and the hook scripts they run into one JSON file: a backup, or something to move to another machine. `sandseal publish --from <file>` publishes it as it is.")
        .warn("It holds your environment variables too — mind where the file goes.");
    rows.push(item("Export my setup…", "", detail, Some(export)));
}
