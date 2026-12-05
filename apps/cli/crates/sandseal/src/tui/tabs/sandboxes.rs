use serde_json::Value;

use super::super::data::{Data, Load, Login};
use super::super::flows;
use super::super::model::{command, handoff, item, marked, Action, Detail, Marker, Row};
use super::{project_name, settings_summary};

pub fn rows(data: &Data) -> Vec<Row> {
    let mut rows = Vec::new();
    // Starting is what one comes for; Enter on a running sandbox would stop it.
    this_project(data, &mut rows);
    running(data, &mut rows);
    machine(data, &mut rows);
    rows
}

fn running(data: &Data, rows: &mut Vec<Row>) {
    match &data.running {
        Load::Pending => {
            rows.push(Row::Section("Running".into()));
            rows.push(item("Asking Docker…", "", Detail::new("Running sandboxes").text("Asking Docker which sandboxes run."), None));
        }
        Load::Failed(err) => {
            rows.push(Row::Section("Running".into()));
            let detail = Detail::new("Docker did not answer")
                .warn(err.clone())
                .text("Sandseal runs every sandbox as a Docker container. Start Docker (Docker Desktop, or the docker service) and press r.");
            rows.push(marked(item("Docker is not reachable", "", detail, None), Marker::Warn));
        }
        Load::Ready(list) => {
            rows.push(Row::Section(format!("Running ({})", list.len())));
            if list.is_empty() {
                let detail = Detail::new("No sandbox is running")
                    .text("Start one below. Each runs the agent in its own container over one project, and stops when you leave the agent.");
                rows.push(item("Nothing running", "", detail, None));
            }
            for sandbox in list {
                let dir = sandbox.project_dir.display().to_string();
                let name = sandbox.project_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(dir.clone());
                let here = sandbox.project_dir == data.project_dir;
                let detail = Detail::new(format!("Sandbox of {name}"))
                    .field("Project", dir.clone())
                    .field("Container", sandbox.instance.clone())
                    .field("Status", sandbox.status.clone())
                    .gap()
                    .text("Its agent runs in the terminal that started it. Enter stops and removes it — the agent in that terminal ends, the project's files stay as they are.");
                let destroy = Action::confirm(
                    format!("Stop and remove the sandbox of {name}?"),
                    Action::exec(&["destroy", &dir]),
                );
                let label = if here { format!("{name}  (this project)") } else { name };
                rows.push(marked(item(label, short_status(&sandbox.status), detail, Some(destroy)), Marker::On));
            }
        }
    }
    if data.abandoned > 0 {
        let detail = Detail::new("Sandboxes nobody is attached to")
            .text(format!(
                "{} sandbox(es) keep running although the CLI that started them is gone — a closed terminal, a crash. Clean up stops them and deletes what they left behind.",
                data.abandoned
            ));
        rows.push(marked(command("Clean up abandoned sandboxes", data.abandoned.to_string(), detail, &["gc"]), Marker::Warn));
    }
}

fn this_project(data: &Data, rows: &mut Vec<Row>) {
    let name = project_name(&data.project_dir);
    rows.push(Row::Section(format!("This project — {name}")));

    let merged = data.layers.as_ref().map(|(_, merged)| merged.clone()).unwrap_or(Value::Null);
    let mut start = Detail::new("Start the agent in a sandbox").text(format!(
        "Builds the image if needed and starts the agent in an isolated container over {}. It sees this project and what the settings add; nothing else of this machine.",
        data.project_dir.display()
    ));
    if let Err(err) = &data.layers {
        start = start.warn(format!("The settings do not load: {err}"));
    }
    start = settings_summary(start, &merged, data);
    rows.push(handoff("Start the agent", "", start, &["start", "."]));

    if !data.profiles.is_empty() {
        let options = data
            .profiles
            .iter()
            .map(|p| (p.name.clone(), Action::run(&["start", ".", "--profile", &p.name])))
            .collect();
        let detail = Detail::new("Start with a profile").text(
            "A profile is a named set of settings over the project's own — stricter rules for an unknown repository, more memory for a big build. This run uses the one you pick; the active profile stays as it is.\n\nThe agent takes this terminal: the app steps aside until it ends.",
        );
        let choose = Action::Choose { title: "Start with which profile?".into(), options };
        rows.push(item("Start with a profile…", "", detail, Some(choose)));
    }
    if let Some((profile, _)) = &data.active {
        let detail = Detail::new("Start without the active profile")
            .text(format!("Runs once without the profile {profile}; it stays active for the next start."));
        rows.push(handoff("Start without the profile", "", detail, &["start", ".", "--no-profile"]));
    }

    let rebuild = Detail::new("Rebuild the image, then start").text(
        "Builds the sandbox image again — after you changed dependencies or the setup hook — and starts the agent.",
    );
    rows.push(handoff("Rebuild and start", "", rebuild, &["start", ".", "--rebuild"]));

    let org = match &data.org {
        Load::Ready(r) => r.applied.as_ref().map(|a| &a.config),
        _ => None,
    };
    let build = Detail::new("Build the image only")
        .text("Builds what start would build without starting anything, its output here. The organization's host hooks you have not approved yet are asked about first.")
        .same_as(&["build", "."]);
    let action = flows::build(data.project_dir.clone(), org, data.home.clone());
    rows.push(item("Build the image", "", build, Some(action)));

    let remote = Detail::new("Start as a remote session").text(
        "Starts the sandbox and opens a session in the Sandseal dashboard, so you drive the agent from the browser — from your phone, say — instead of this terminal.",
    );
    let remote = match data.login {
        Login::In { .. } => remote,
        _ => remote.warn("Needs `sandseal login` — see the Account tab."),
    };
    rows.push(handoff("Start as a remote session", "", remote, &["start", ".", "--remote"]));

    let destroy = Action::confirm(format!("Stop and remove every sandbox of {name}?"), Action::exec(&["destroy", "."]));
    let detail = Detail::new("Destroy this project's sandboxes")
        .text("Stops and removes this project's containers and its images; the next start builds them again. The project's files and the agent's home volume stay.");
    rows.push(item("Destroy this project's sandboxes", "", detail, Some(destroy)));
}

fn machine(data: &Data, rows: &mut Vec<Row>) {
    rows.push(Row::Section("This machine".into()));
    if data.abandoned == 0 {
        let detail = Detail::new("Clean up abandoned sandboxes")
            .text("Finds sandboxes whose CLI is gone — a closed terminal, a crash — stops them and deletes what they left behind. None right now.");
        rows.push(command("Clean up abandoned sandboxes", "", detail, &["gc"]));
    }
    let all = Action::confirm("Stop and remove every sandbox on this machine?", Action::exec(&["destroy", "--all"]));
    let detail = Detail::new("Destroy all sandboxes").text("Stops and removes the containers of every project, running or not, and every Sandseal image. The agent's home volume stays.");
    rows.push(item("Destroy all sandboxes", "", detail, Some(all)));
}

/// `Up 2 hours` → `2 hours`.
fn short_status(status: &str) -> String {
    status.strip_prefix("Up ").unwrap_or(status).split(" (").next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reads_as_uptime() {
        assert_eq!(short_status("Up 2 hours"), "2 hours");
        assert_eq!(short_status("Up 5 minutes (healthy)"), "5 minutes");
    }
}
