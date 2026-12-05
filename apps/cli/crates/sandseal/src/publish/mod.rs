//! `sandseal publish`: pick from the setup that applies to a project — every settings layer the
//! user wrote, the instruction files, the hook scripts — and publish it as a template, or add it
//! to an organization's configuration. `sandseal config export` writes the same setup as a file
//! that `publish --from` reads, for doing it without a terminal.

mod agent_files;
pub mod capture;
pub mod pick;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::Path;

use crate::bundle::{self, Bundle, Scripts};
use crate::cli::{self, PublishArgs};
use crate::config::load::{self, ProfileChoice};
use crate::template::api::{Client, OrgConfiguration};

pub enum Target {
    Template { name: Option<String>, org: Option<String> },
    OrgConfig { org: String, layer: String },
}

pub async fn run(args: PublishArgs) -> Result<()> {
    let project_dir = std::fs::canonicalize(&args.path)
        .with_context(|| format!("project directory does not exist: {}", args.path.display()))?;
    let base = cli::resolve_api_url(args.api_url.as_deref()).to_string();
    let client = Client::required_auth(&base)?;
    let interactive = crate::tui::is_interactive();

    let target = match (&args.template, &args.layer, &args.org) {
        (Some(name), _, org) => Target::Template { name: Some(name.clone()), org: org.clone() },
        (None, Some(layer), Some(org)) => Target::OrgConfig { org: org.clone(), layer: layer.clone() },
        _ if interactive => ask_target(&client, args.org.as_deref()).await?,
        _ => bail!(
            "say where to publish: --template <name> [--org <slug>], or --org <slug> --layer defaults|enforced"
        ),
    };

    let bundle = match &args.from {
        Some(file) => read_bundle(file)?,
        None if interactive => {
            let capture = capture::capture(&project_dir, &ProfileChoice::Active)?;
            pick::choose(&capture, matches!(target, Target::OrgConfig { .. }))?
        }
        None => bail!(
            "picking what to publish needs a terminal — `sandseal config export --out setup.json`, \
             edit it, then `sandseal publish --from setup.json`"
        ),
    };

    match target {
        Target::Template { name, org } => {
            let draft = TemplateDraft { name, org, description: args.description, replace: args.replace };
            publish_template_asking(&client, bundle, draft, interactive).await
        }
        Target::OrgConfig { org, layer } => {
            let (change, preview) = org_change(&client, bundle, &org, &layer, args.replace).await?;
            println!();
            for line in &preview {
                println!("  {line}");
            }
            println!();
            if interactive
                && !dialoguer::Confirm::new()
                    .with_prompt(format!("Publish into {org}?"))
                    .default(true)
                    .interact()?
            {
                bail!("nothing published");
            }
            for line in publish_org(&client, &org, &layer, change).await? {
                println!("  {line}");
            }
            Ok(())
        }
    }
}

/// The whole setup, every item and instruction file, as a bundle. Hooks whose script cannot be
/// read are left out with a warning: nothing could publish them.
pub fn export(project_dir: &Path, out: Option<&Path>) -> Result<()> {
    let capture = capture::capture(project_dir, &ProfileChoice::Active)?;
    let items = capture.items();
    let (unreadable, usable): (Vec<_>, Vec<_>) = items.iter().partition(|i| i.is_unreadable_script());
    for item in unreadable {
        eprintln!("  Left out {} — its script was not found", item.label());
    }
    let instructions: Vec<_> = capture.instructions.iter().collect();
    let bundle = capture.bundle(&usable, &instructions)?;

    let text = format!("{}\n", serde_json::to_string_pretty(&bundle)?);
    match out {
        Some(path) => {
            std::fs::write(path, text).with_context(|| format!("failed to write {}", path.display()))?;
            eprintln!("  Wrote {} ({} hook scripts)", path.display(), bundle.scripts.len());
        }
        None => print!("{text}"),
    }
    if usable.iter().any(|i| i.is_environment()) {
        eprintln!("  It holds your environment variables — mind where the file goes.");
    }
    Ok(())
}

fn read_bundle(path: &Path) -> Result<Bundle> {
    let text = std::fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let bundle: Bundle =
        serde_json::from_str(&text).with_context(|| format!("{} is not a bundle", path.display()))?;
    crate::config::validate::validate_value(&bundle.settings, path)?;
    Ok(bundle)
}

async fn ask_target(client: &Client, only_org: Option<&str>) -> Result<Target> {
    let orgs: Vec<_> = client
        .orgs()
        .await?
        .into_iter()
        .filter(|o| o.can_manage() && only_org.is_none_or(|slug| slug == o.slug))
        .collect();

    let mut options: Vec<(Target, String)> = Vec::new();
    if only_org.is_none() {
        options.push((Target::Template { name: None, org: None }, "A template of your own".into()));
    }
    for o in orgs {
        let config = |layer: &str| Target::OrgConfig { org: o.slug.clone(), layer: layer.into() };
        options.push((config("defaults"), format!("{}: configuration, under members' settings (defaults)", o.name)));
        options.push((config("enforced"), format!("{}: configuration, over members' settings (enforced)", o.name)));
        options.push((
            Target::Template { name: None, org: Some(o.slug.clone()) },
            format!("{}: a template", o.name),
        ));
    }
    if options.is_empty() {
        bail!("you are not an owner or admin of organization {}", only_org.unwrap_or_default());
    }

    let labels: Vec<&str> = options.iter().map(|(_, label)| label.as_str()).collect();
    let index = dialoguer::Select::new()
        .with_prompt("Publish to")
        .items(&labels)
        .default(0)
        .interact_opt()?
        .context("nothing published")?;
    Ok(options.swap_remove(index).0)
}

#[derive(Clone)]
pub struct TemplateDraft {
    pub name: Option<String>,
    pub org: Option<String>,
    pub description: Option<String>,
    pub replace: bool,
}

pub fn valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && slug.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A publish refused because the name is taken — the one failure worth asking about.
pub fn is_taken(err: &anyhow::Error) -> bool {
    err.to_string().contains("already exists")
}

async fn publish_template_asking(client: &Client, bundle: Bundle, mut draft: TemplateDraft, interactive: bool) -> Result<()> {
    if draft.name.is_none() {
        draft.name = Some(
            dialoguer::Input::<String>::new()
                .with_prompt("Template name")
                .validate_with(|s: &String| {
                    if valid_slug(s) { Ok(()) } else { Err("lowercase letters, digits, '-' and '_'") }
                })
                .interact_text()?,
        );
    }
    if draft.description.is_none() && interactive {
        let d: String = dialoguer::Input::new()
            .with_prompt("Description (optional)")
            .allow_empty(true)
            .interact_text()?;
        draft.description = Some(d).filter(|d| !d.trim().is_empty());
    }

    let lines = match publish_template(client, &bundle, &draft).await {
        Ok(lines) => lines,
        Err(err) if is_taken(&err) => {
            let name = draft.name.clone().unwrap_or_default();
            let replace = interactive
                && dialoguer::Confirm::new()
                    .with_prompt(format!("Template {name} already exists — replace it?"))
                    .default(false)
                    .interact()?;
            if !replace {
                bail!("{err} — pass --replace to overwrite it");
            }
            draft.replace = true;
            publish_template(client, &bundle, &draft).await?
        }
        Err(err) => return Err(err),
    };
    for line in lines {
        println!("  {line}");
    }
    Ok(())
}

/// Publishes without asking anything; a taken name is an error `is_taken` recognizes. Returns
/// what to tell the user.
pub async fn publish_template(client: &Client, bundle: &Bundle, draft: &TemplateDraft) -> Result<Vec<String>> {
    let name = draft.name.as_deref().context("a template needs a name")?;
    let mut body = json!({
        "slug": name,
        "settings": bundle.settings,
        "instructions": bundle.instructions,
        "scripts": bundle.scripts,
        "replace": draft.replace,
    });
    if let Some(d) = &draft.description {
        body["description"] = json!(d);
    }
    if let Some(org) = &draft.org {
        body["org"] = json!(org);
    }

    let (template, created) = client.publish(&body).await?;
    let mut lines = vec![format!("{} template {}", if created { "Published" } else { "Replaced" }, template.name)];
    if !template.scripts.is_empty() {
        lines.push(format!("With {} hook scripts", template.scripts.len()));
    }
    lines.push(format!("Apply it with `sandseal template apply {}`.", template.name));
    Ok(lines)
}

/// What the organization's configuration becomes: the bundle added to the layer (lists add,
/// values win) — or put in its place with `replace` — its instructions appended once.
#[derive(Clone)]
pub struct OrgChange {
    layer: Value,
    /// None leaves the instructions as they are.
    instructions: Option<String>,
    scripts: Scripts,
}

fn merge_into_org(current: &OrgConfiguration, layer: &str, mut bundle: Bundle, replace: bool) -> OrgChange {
    // A script name the organization already uses for something else gets the next free one.
    let clashes: Vec<String> = bundle
        .scripts
        .iter()
        .filter(|(name, content)| current.scripts.get(*name).is_some_and(|existing| existing != *content))
        .map(|(name, _)| name.clone())
        .collect();
    for name in clashes {
        let content = bundle.scripts.remove(&name).expect("listed above");
        let free = bundle::free_name(&name, |candidate| {
            current.scripts.contains_key(candidate) || bundle.scripts.contains_key(candidate)
        });
        bundle::rename(&mut bundle.settings, &name, &free);
        bundle.scripts.insert(free, content);
    }

    let existing = match layer {
        "defaults" => current.defaults.clone(),
        _ => current.enforced.clone(),
    }
    .unwrap_or_else(|| json!({}));
    let merged = if replace { bundle.settings } else { load::merge_layers(&[existing, bundle.settings]) };

    let instructions = bundle.instructions.and_then(|text| match current.instructions.as_deref() {
        Some(old) if !replace && old.contains(text.trim()) => None,
        Some(old) if !replace && !old.trim().is_empty() => Some(format!("{}\n\n{}", old.trim(), text.trim())),
        _ => Some(text),
    });

    let mut scripts = current.scripts.clone();
    scripts.extend(bundle.scripts);
    OrgChange { layer: merged, instructions, scripts }
}

/// What publishing `bundle` into the organization's `layer` would make of it, and that said for
/// a person to confirm: the layer after, the instructions, who reads the environment.
pub async fn org_change(client: &Client, bundle: Bundle, org: &str, layer: &str, replace: bool) -> Result<(OrgChange, Vec<String>)> {
    let current = client.org(org).await?;
    let change = merge_into_org(&current, layer, bundle, replace);

    let mut lines = vec![format!("{org}'s {layer} layer after publishing:")];
    lines.extend(serde_json::to_string_pretty(&change.layer)?.lines().map(|l| format!("  {l}")));
    if let Some(text) = &change.instructions {
        lines.push(String::new());
        lines.push(format!("Its instructions{}:", if current.instructions.is_some() { " become" } else { "" }));
        lines.extend(text.lines().map(|l| format!("  {l}")));
    }
    let secrets: Vec<&String> = change
        .layer
        .get("environment")
        .and_then(Value::as_object)
        .map(|env| env.keys().collect())
        .unwrap_or_default();
    if !secrets.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "Every member of {org} can read these environment variables: {}",
            secrets.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
    let host: Vec<String> = bundle::refs(&change.layer).into_iter().filter(|(_, h)| *h).map(|(n, _)| n).collect();
    if !host.is_empty() {
        lines.push(format!("Runs on members' machines, once each of them approves it: {}", host.join(", ")));
    }
    Ok((change, lines))
}

pub async fn publish_org(client: &Client, org: &str, layer: &str, change: OrgChange) -> Result<Vec<String>> {
    let mut body = json!({ "scripts": change.scripts });
    body[layer] = change.layer;
    if let Some(text) = change.instructions {
        body["instructions"] = json!(text);
    }
    let updated = client.update_org(org, &body).await?;
    Ok(vec![
        format!("Published into {org} ({layer}), configuration version {}", updated.config_version),
        "Members get it at their next `sandseal start` in a matching repository.".into(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn org(enforced: Value, instructions: Option<&str>, scripts: &[(&str, &str)]) -> OrgConfiguration {
        OrgConfiguration {
            defaults: None,
            enforced: Some(enforced),
            instructions: instructions.map(str::to_string),
            scripts: scripts.iter().map(|(n, c)| (n.to_string(), c.to_string())).collect(),
            config_version: 1,
        }
    }

    fn bundle(settings: Value, instructions: Option<&str>, scripts: &[(&str, &str)]) -> Bundle {
        Bundle {
            settings,
            instructions: instructions.map(str::to_string),
            scripts: scripts.iter().map(|(n, c)| (n.to_string(), c.to_string())).collect(),
        }
    }

    #[test]
    fn adds_to_the_layer_and_appends_instructions_once() {
        let current = org(json!({ "files": { "exclude": [".env"] } }), Some("Never push."), &[]);
        let change = merge_into_org(
            &current,
            "enforced",
            bundle(json!({ "files": { "exclude": ["dist"] } }), Some("Use pnpm."), &[]),
            false,
        );
        assert_eq!(change.layer, json!({ "files": { "exclude": [".env", "dist"] } }));
        assert_eq!(change.instructions.as_deref(), Some("Never push.\n\nUse pnpm."));

        let again = merge_into_org(&current, "enforced", bundle(json!({}), Some("Never push."), &[]), false);
        assert_eq!(again.instructions, None);
    }

    #[test]
    fn replace_puts_the_bundle_in_place_of_the_layer() {
        let current = org(json!({ "files": { "exclude": [".env"] } }), Some("Never push."), &[]);
        let change = merge_into_org(&current, "enforced", bundle(json!({ "dependencies": ["jq"] }), Some("New."), &[]), true);
        assert_eq!(change.layer, json!({ "dependencies": ["jq"] }));
        assert_eq!(change.instructions.as_deref(), Some("New."));
    }

    #[test]
    fn a_script_name_the_organization_uses_otherwise_is_renamed() {
        let current = org(json!({ "hooks": { "prestart": [{ "script": "bundle:lint.sh" }] } }), None, &[("lint.sh", "old")]);
        let change = merge_into_org(
            &current,
            "defaults",
            bundle(json!({ "hooks": { "prestart": [{ "script": "bundle:lint.sh" }] } }), None, &[("lint.sh", "new")]),
            false,
        );
        assert_eq!(change.layer, json!({ "hooks": { "prestart": [{ "script": "bundle:lint-2.sh" }] } }));
        assert_eq!(change.scripts.get("lint.sh").unwrap(), "old");
        assert_eq!(change.scripts.get("lint-2.sh").unwrap(), "new");
    }

    #[test]
    fn template_names_are_the_servers() {
        assert!(valid_slug("node-monorepo_2"));
        assert!(!valid_slug("Node"));
        assert!(!valid_slug("-x"));
        assert!(!valid_slug(""));
    }
}
