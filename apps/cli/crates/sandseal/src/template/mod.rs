pub mod api;
pub mod apply;
mod pick;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::cli::{
    self, TemplateApplyArgs, TemplateArgs, TemplateCommand, TemplatePublishArgs, TemplateTarget,
};
use crate::bundle;
use crate::config::state::{self, Scope};
use crate::config::{instructions, load, profile};
use api::Client;
use apply::InstructionsOutcome;

pub async fn run(args: TemplateArgs) -> Result<()> {
    let base = cli::resolve_api_url(args.api_url.as_deref()).to_string();
    let project_dir = std::fs::canonicalize(&args.path)
        .with_context(|| format!("project directory does not exist: {}", args.path.display()))?;

    match args.command {
        TemplateCommand::List { query } => list(&base, query.as_deref()).await,
        TemplateCommand::Show(target) => show(&base, &target).await,
        TemplateCommand::Apply(a) => apply(&base, &project_dir, a).await,
        TemplateCommand::Publish(a) => publish(&base, &project_dir, a).await,
    }
}

async fn list(base: &str, query: Option<&str>) -> Result<()> {
    let client = Client::optional_auth(base)?;
    let templates = client.list(query).await?;

    if templates.is_empty() {
        println!("  No templates found.");
    } else {
        let width = templates.iter().map(|t| t.name.len()).max().unwrap_or(0);
        for t in &templates {
            let description = t.description.as_deref().unwrap_or("");
            println!("  {:width$}  {:8}  {description}", t.name, t.scope);
        }
    }

    if !client.is_logged_in() {
        println!();
        println!("  Curated templates only — `sandseal login` to see yours and your organizations'.");
    }
    Ok(())
}

/// The one template the user means. Several matches — your own and a curated one of the same
/// name — are a choice at a terminal and an error in a script, which has to say `--scope`.
async fn pick(client: &Client, target: &TemplateTarget) -> Result<api::Template> {
    let mut found = client.resolve(&target.name, target.scope.as_deref()).await?;
    if found.len() == 1 {
        return Ok(found.remove(0));
    }

    let labels: Vec<String> = found
        .iter()
        .map(|t| format!("{:8}  {}", t.scope, t.description.as_deref().unwrap_or("")))
        .collect();

    if !crate::tui::is_interactive() {
        bail!(
            "\"{}\" matches several templates — pass --scope to choose:\n{}",
            target.name,
            found
                .iter()
                .map(|t| format!("  --scope {}  {}", t.scope, t.description.as_deref().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    let index = dialoguer::Select::new()
        .with_prompt(format!("\"{}\" matches several templates", target.name))
        .items(&labels)
        .default(0)
        .interact_opt()?
        .context("no template chosen")?;
    Ok(found.remove(index))
}

async fn show(base: &str, target: &TemplateTarget) -> Result<()> {
    let t = pick(&Client::optional_auth(base)?, target).await?;

    println!("  {} ({}, {} applies)", t.name, t.scope, t.downloads);
    if let Some(d) = &t.description {
        println!("  {d}");
    }
    println!();
    println!("settings.json:");
    println!("{}", serde_json::to_string_pretty(&t.settings)?);
    if let Some(text) = &t.instructions {
        println!();
        println!("instructions.md:");
        println!("{text}");
    }
    let host: Vec<String> =
        bundle::refs(&t.settings).into_iter().filter(|(_, host)| *host).map(|(name, _)| name).collect();
    for (name, content) in &t.scripts {
        println!();
        let where_ = if host.contains(name) { "runs on the host" } else { "runs in the sandbox" };
        println!("{}{name} ({where_}):", bundle::PREFIX);
        println!("{content}");
    }
    Ok(())
}

async fn apply(base: &str, project_dir: &Path, args: TemplateApplyArgs) -> Result<()> {
    let client = Client::optional_auth(base)?;
    let t = pick(&client, &args.target).await?;
    println!("  Template: {} ({})", t.name, t.scope);

    // At a terminal the user picks which parts to take; `--all` and scripts take everything.
    let interactive = crate::tui::is_interactive();
    let (settings, instructions) = if interactive && !args.all {
        let (project, below, into) = if args.as_profile {
            (serde_json::json!({}), serde_json::json!({}), None)
        } else {
            let (project, below) = landing(project_dir)?;
            (project, below, Some(instructions_into(project_dir)))
        };
        let picked = pick::choose(&t.settings, t.instructions.as_deref(), &project, &below, into)?;
        (picked.settings, picked.instructions)
    } else {
        (t.settings.clone(), t.instructions.clone())
    };

    let to = if args.as_profile { ApplyTo::Profile { activate: args.activate, force: args.force } } else { ApplyTo::Project };
    let trust = args.trust_host_hooks;
    let lines = apply_parts(&client, project_dir, &t, settings, instructions, to, interactive, |_| trust).await?;
    for line in lines {
        println!("  {line}");
    }
    Ok(())
}

pub enum ApplyTo {
    Project,
    Profile { activate: bool, force: bool },
}

/// What the template lands on in a project: its own settings, and what applies below them.
pub fn landing(project_dir: &Path) -> Result<(Value, Value)> {
    let home = dirs::home_dir().context("cannot determine home directory")?;
    Ok((apply::read_project(project_dir)?, load::layers_below_project(project_dir, &home)?))
}

/// Where a template's instructions go in the project, said for a person.
pub fn instructions_into(project_dir: &Path) -> &'static str {
    if project_dir.join(".sandseal/instructions.md").is_file() {
        "appended to .sandseal/instructions.md"
    } else {
        ".sandseal/instructions.md"
    }
}

/// Writes the parts of `t` that were picked. Host hooks run only when `trusted` says so or —
/// `interactive` — the person approves them at the prompt; the rest are left out and said so.
/// Returns what to tell the user.
#[allow(clippy::too_many_arguments)]
pub async fn apply_parts(
    client: &Client,
    project_dir: &Path,
    t: &api::Template,
    mut settings: Value,
    instructions: Option<String>,
    to: ApplyTo,
    interactive: bool,
    trusted: impl Fn(&str) -> bool,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let origin = format!("Template {}", t.name);
    let approval = bundle::approve_host_scripts(&mut settings, &t.scripts, &origin, interactive, trusted)?;
    for name in &approval.dropped {
        lines.push(format!("Skipped the host hook {name}: not allowed (--trust-host-hooks allows it without asking)"));
    }

    match to {
        ApplyTo::Profile { activate, force } => {
            let path = profile::profile_path(&t.slug)?;
            // A profile is used from any project, so its scripts sit beside it, named absolutely.
            let dir = profile::profiles_dir()?.join(format!("{}.hooks", t.slug));
            let planned = bundle::plan(&settings, &t.scripts, &dir, |name, _| name.to_string(), |p| {
                p.display().to_string()
            })?;
            apply::into_profile(&path, &planned.settings, t.description.as_deref(), force)?;
            planned.write()?;
            lines.push(format!("Wrote profile {}", path.display()));
            if t.instructions.is_some() {
                lines.push("Its instructions are not part of a profile — apply without --as-profile to write them.".into());
            }
            if activate {
                state::set_active_profile(project_dir, Scope::Project, Some(&t.slug))?;
                lines.push(format!("Active profile: {} (project)", t.slug));
            } else {
                lines.push(format!("Activate it with `sandseal config set {}`.", t.slug));
            }
        }
        ApplyTo::Project => {
            let home = dirs::home_dir().context("cannot determine home directory")?;
            let below = load::layers_below_project(project_dir, &home)?;
            let planned = bundle::plan(
                &settings,
                &t.scripts,
                &project_dir.join(".sandseal/hooks"),
                |name, _| name.to_string(),
                |p| p.strip_prefix(project_dir).unwrap_or(p).display().to_string(),
            )?;
            let applied = apply::into_project(project_dir, &planned.settings, instructions.as_deref(), &below)?;
            planned.write()?;

            let verb = if applied.created { "Created" } else { "Updated" };
            lines.push(format!("{verb} {}", applied.settings.display()));
            match applied.instructions {
                Some(InstructionsOutcome::Written(path)) => lines.push(format!("Created {}", path.display())),
                Some(InstructionsOutcome::Appended(path)) => {
                    lines.push(format!("Added the template's instructions after yours in {}", path.display()))
                }
                Some(InstructionsOutcome::AlreadyThere(path)) => {
                    lines.push(format!("{} already holds the template's instructions", path.display()))
                }
                None => {}
            }
            lines.push("Your project and global settings win wherever they already set a value.".into());
        }
    }

    client.report_apply(&t.id).await;
    Ok(lines)
}

async fn publish(base: &str, project_dir: &Path, args: TemplatePublishArgs) -> Result<()> {
    let draft = ProjectDraft { name: args.name, description: args.description, org: args.org, replace: args.replace };
    let lines = publish_project(base, project_dir, &draft).await.map_err(|err| {
        if crate::publish::is_taken(&err) { anyhow::anyhow!("{err} — pass --replace to overwrite it") } else { err }
    })?;
    for line in lines {
        println!("  {line}");
    }
    Ok(())
}

#[derive(Clone)]
pub struct ProjectDraft {
    pub name: String,
    pub description: Option<String>,
    pub org: Option<String>,
    pub replace: bool,
}

/// Publishes the project's own .sandseal/ as a template, asking nothing; a taken name is the
/// error `publish::is_taken` recognizes. Returns what to tell the user.
pub async fn publish_project(base: &str, project_dir: &Path, draft: &ProjectDraft) -> Result<Vec<String>> {
    let dir = project_dir.join(".sandseal");
    let settings_path = dir.join("settings.json");
    if !settings_path.is_file() {
        bail!("{} not found — a template is published from a project's settings", settings_path.display());
    }
    // The project file as written, not the merged result: the global layer and profiles carry
    // machine-specific values and secrets that have no place in something others apply.
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(&settings_path)?)
        .with_context(|| format!("invalid JSON in {}", settings_path.display()))?;
    let mut settings = strip_meta(settings);
    let scripts = bundle::collect(&mut settings, project_dir)?;

    let instructions_path: PathBuf = dir.join(instructions::FILE_NAME);
    let instructions = if instructions_path.is_file() {
        Some(std::fs::read_to_string(&instructions_path)?)
    } else {
        None
    };

    let mut body = json!({
        "slug": draft.name,
        "settings": settings,
        "instructions": instructions,
        "scripts": scripts,
        "replace": draft.replace,
    });
    if let Some(d) = &draft.description {
        body["description"] = json!(d);
    }
    if let Some(org) = &draft.org {
        body["org"] = json!(org);
    }

    let client = Client::required_auth(base)?;
    let (t, created) = client.publish(&body).await?;

    let mut lines = vec![format!("{} template {}", if created { "Published" } else { "Updated" }, t.name)];
    if instructions.is_some() {
        lines.push(format!("Included {}", instructions_path.display()));
    }
    if !scripts.is_empty() {
        lines.push(format!("Included {} hook scripts", scripts.len()));
    }
    lines.push(format!("Apply it elsewhere with `sandseal template apply {}`.", t.name));
    Ok(lines)
}

/// `$schema` points editors at the schema; it is re-added on apply, so it is not part of the
/// template itself.
fn strip_meta(mut settings: Value) -> Value {
    if let Some(obj) = settings.as_object_mut() {
        obj.remove("$schema");
    }
    settings
}
