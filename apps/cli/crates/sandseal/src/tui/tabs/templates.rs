use super::super::data::{Data, Load};
use super::super::model::{argv, command, item, marked, Action, Detail, Marker, Row};
use crate::bundle;
use crate::template::api::Template;

pub fn rows(data: &Data) -> Vec<Row> {
    let mut rows = Vec::new();
    share(data, &mut rows);
    available(data, &mut rows);
    rows
}

fn share(data: &Data, rows: &mut Vec<Row>) {
    rows.push(Row::Section("Share yours".into()));
    let login = |d: Detail| if data.logged_in() { d } else { d.warn("Needs `sandseal login` — see the Account tab.") };

    let detail = Detail::new("Publish my setup").text(
        "Lists everything you have set up — the settings of every layer, your instruction files, ~/.claude/CLAUDE.md, the hook scripts — and you tick what to share. Then you pick where it goes: a template of your own, or an organization's defaults, rules or templates.\n\nMachine paths, environment variables and your CLAUDE.md start unticked.",
    );
    rows.push(command("Publish my setup…", "", login(detail), &["publish", "."]));

    let publish = Action::input("Template name (lowercase, digits, - and _)", "", |name| argv(&["template", "publish", name]));
    let detail = Detail::new("Publish this project's settings as a template").text(
        "Publishes the project's .sandseal/settings.json, instructions.md and the hook scripts they run, as they are, under the name you give. Publish my setup lets you pick from every layer instead.",
    );
    rows.push(item("Publish this project as a template…", "", login(detail), Some(publish)));
}

fn available(data: &Data, rows: &mut Vec<Row>) {
    match &data.templates {
        Load::Pending => {
            rows.push(Row::Section("Templates".into()));
            rows.push(item("Asking the server…", "", Detail::new("Templates").text("Loading the templates you can apply."), None));
        }
        Load::Failed(err) => {
            rows.push(Row::Section("Templates".into()));
            let detail = Detail::new("The server did not answer").warn(err.clone()).text("Press r to try again.");
            rows.push(marked(item("Templates did not load", "", detail, None), Marker::Warn));
        }
        Load::Ready(list) => {
            rows.push(Row::Section(format!("Templates you can apply ({})", list.len())));
            for t in list {
                let shared = list.iter().filter(|o| o.name == t.name).count() > 1;
                rows.push(template_row(t, shared));
            }
            if list.is_empty() {
                rows.push(item("None yet", "", Detail::new("No templates").text("Publish one above."), None));
            }
        }
    }
    if !data.logged_in() {
        let detail = Detail::new("Log in for more templates")
            .text("Logged out you see the curated templates. Log in to also see your own and your organizations'.");
        rows.push(command("Log in to see yours", "", detail, &["login"]));
    }
}

fn template_row(t: &Template, shared_name: bool) -> Row {
    let scope = match t.scope.as_str() {
        "curated" => "Curated by Sandseal.",
        "private" => "Yours — only you see it.",
        _ => "Your organization's — its members see it.",
    };
    let mut detail = Detail::new(t.name.clone());
    if let Some(d) = &t.description {
        detail = detail.text(d.clone());
    }
    detail = detail
        .field("Who", scope)
        .field("Applied", format!("{} times", t.downloads))
        .gap()
        .text("Enter applies it: you see what it would add to this project and untick what you do not want. Values your settings already decide stay yours. Or save it as a profile instead.")
        .heading("settings.json")
        .json(&t.settings);
    if let Some(text) = t.instructions.as_deref().filter(|t| !t.trim().is_empty()) {
        detail = detail.heading("instructions.md").code(text);
    }
    let host: Vec<String> = bundle::refs(&t.settings).into_iter().filter(|(_, h)| *h).map(|(n, _)| n).collect();
    for (name, content) in &t.scripts {
        let where_ = if host.contains(name) { "runs on your machine — you approve it first" } else { "runs in the sandbox" };
        detail = detail.heading(format!("{name} ({where_})")).code(content);
    }

    let target = |extra: &[&str]| -> Action {
        let mut args = vec!["template", "apply", t.name.as_str()];
        if shared_name {
            args.extend(["--scope", t.scope.as_str()]);
        }
        args.extend(extra);
        Action::run(&args)
    };
    let options = vec![
        ("Apply to this project — pick the parts".to_string(), target(&[])),
        ("Save as a profile and use it here".to_string(), target(&["--as-profile", "--activate"])),
        ("Save as a profile".to_string(), target(&["--as-profile"])),
    ];
    item(t.name.clone(), t.scope.clone(), detail, Some(Action::Choose { title: format!("Template {}", t.name), options }))
}
