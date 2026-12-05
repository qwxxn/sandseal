//! The checklist `template apply` shows at a terminal: what the template would add to the
//! project, each part ticked, so a person takes only some of it.

use anyhow::{bail, Result};
use serde_json::Value;

use super::apply::{self, Offer};
use crate::config::items;

/// The part of a template the user wants.
pub struct Picked {
    pub settings: Value,
    pub instructions: Option<String>,
}

/// `project` and `below` are what the template would land on; for a profile, which takes the
/// template whole, both are empty. `instructions_into` says where instructions would go.
pub fn choose(
    settings: &Value,
    instructions: Option<&str>,
    project: &Value,
    below: &Value,
    instructions_into: Option<&str>,
) -> Result<Picked> {
    let (offered, kept) = apply::offers(settings, project, below);
    if !kept.is_empty() {
        println!("  Kept as they are — your settings already decide them:");
        for label in &kept {
            println!("    {label}");
        }
    }
    let instructions = instructions.filter(|text| !text.trim().is_empty());
    if offered.is_empty() && instructions.is_none() {
        bail!("nothing to apply: the project already has everything this template sets");
    }

    let mut rows: Vec<(String, bool)> = offered
        .iter()
        .map(|offer| {
            let label = items::label(&offer.path, &offer.value);
            let on_host = matches!(items::keys(&offer.path).as_slice(), ["hooks", "setupHost" | "cleanupHost"]);
            let note = if on_host { "  — runs on the host" } else { "" };
            (format!("{label}{note}"), true)
        })
        .collect();
    if let (Some(text), Some(into)) = (instructions, instructions_into) {
        let first: String = text.trim().lines().next().unwrap_or("").chars().take(48).collect();
        rows.push((format!("instructions: {first}…  → {into}"), true));
    }

    let chosen = dialoguer::MultiSelect::new()
        .with_prompt("What to apply (space toggles, enter applies)")
        .items_checked(&rows)
        .max_length(20)
        .report(false)
        .interact_opt()?;
    let Some(chosen) = chosen else {
        bail!("nothing applied");
    };

    let picked: Vec<&Offer> = chosen.iter().filter_map(|&i| offered.get(i)).collect();
    let with_instructions = instructions_into.is_some() && chosen.contains(&offered.len());
    if picked.is_empty() && !with_instructions {
        bail!("nothing selected, nothing applied");
    }
    println!("  Applying {} settings{}", picked.len(), if with_instructions { " and the instructions" } else { "" });

    Ok(Picked {
        settings: apply::settings_of(&picked),
        instructions: if with_instructions { instructions.map(str::to_string) } else { None },
    })
}
