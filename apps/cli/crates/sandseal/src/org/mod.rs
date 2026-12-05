//! Organizations: a project whose git remote matches one of an organization's patterns gets
//! its defaults (under every layer), its enforced settings (over every layer) and its
//! instructions. See docs/architecture.md#organizace.

pub mod cache;
pub mod config;
pub mod hooks;
pub mod remotes;

use anyhow::Result;
use serde_json::Value;

use crate::cli::{OrgArgs, OrgCommand, OrgStatusArgs};

pub async fn run(args: OrgArgs) -> Result<()> {
    match args.command {
        OrgCommand::Status(args) => status(args).await,
    }
}

async fn status(args: OrgStatusArgs) -> Result<()> {
    let project_dir = std::fs::canonicalize(&args.path)?;
    let resolution = config::resolve(&project_dir, args.api_url.as_deref()).await?;

    println!("  Project: {}", project_dir.display());
    if resolution.remotes.is_empty() {
        println!("  Remotes: none — not a git repository, or no remote; no organization applies");
        return Ok(());
    }
    println!("  Remotes: {}", resolution.remotes.join(", "));
    if let Some(warning) = &resolution.warning {
        println!("  Warning: {warning}");
    }

    let Some(applied) = &resolution.applied else {
        let logged_in = matches!(crate::auth::token::load_token(), Ok(Some(_)));
        if logged_in {
            println!("  Organization: none of yours matches these remotes");
        } else {
            println!("  Organization: not logged in — organization settings need `sandseal login`");
        }
        return Ok(());
    };

    let c = &applied.config;
    let freshness = match applied.cached_at {
        None => "from the server".to_string(),
        Some(at) => format!("cached, fetched {}", config::ago(config::now().saturating_sub(at))),
    };
    println!("  Organization: {} ({})", c.name, c.slug);
    println!("  Matched: {} by {}", c.remote, c.pattern);
    println!("  Version: {} ({freshness})", c.version);
    print_layer("Defaults (under your settings)", c.defaults.as_ref());
    print_layer("Enforced (over your settings and profile)", c.enforced.as_ref());
    match c.instructions.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => println!("\n  Instructions:\n{}", indent(text)),
        None => println!("\n  Instructions: none"),
    }
    let host: Vec<String> = [&c.defaults, &c.enforced]
        .into_iter()
        .flatten()
        .flat_map(crate::bundle::refs)
        .filter(|(_, host)| *host)
        .map(|(name, _)| name)
        .collect();
    for (name, content) in &c.scripts {
        let where_ = if host.contains(name) { "runs on this machine, once you approve it" } else { "runs in the sandbox" };
        println!("\n  Hook script {name} ({where_}):\n{}", indent(content));
    }
    Ok(())
}

fn print_layer(title: &str, layer: Option<&Value>) {
    match layer {
        Some(layer) => {
            let json = serde_json::to_string_pretty(layer).unwrap_or_default();
            println!("\n  {title}:\n{}", indent(&json));
        }
        None => println!("\n  {title}: none"),
    }
}

fn indent(text: &str) -> String {
    text.lines().map(|line| format!("    {line}")).collect::<Vec<_>>().join("\n")
}

