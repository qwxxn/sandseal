//! The checklist `sandseal publish` shows: every setting, list entry and instruction file of the
//! user's setup, pre-checked unless it is secret or tied to this machine.

use anyhow::{bail, Result};

use super::capture::{Capture, Instruction, Item};
use crate::bundle::Bundle;

/// `environment` is offered only where it may go: an organization's configuration. A template
/// is applied by people the publisher does not know, so it never carries one.
pub fn choose(capture: &Capture, allow_environment: bool) -> Result<Bundle> {
    let items: Vec<Item> = capture
        .items()
        .into_iter()
        .filter(|item| allow_environment || !item.is_environment())
        .collect();
    if items.is_empty() && capture.instructions.is_empty() {
        bail!("there is nothing to publish: no settings and no instructions apply to this project");
    }

    let labels: Vec<String> = items.iter().map(Item::label).collect();
    let width = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0).min(56);

    let mut rows: Vec<(String, bool)> = items
        .iter()
        .zip(&labels)
        .map(|(item, label)| {
            let note = item.note.map(|n| format!(" — {n}")).unwrap_or_default();
            (format!("{label:<width$}  {}{note}", item.source), item.preselect)
        })
        .collect();
    rows.extend(capture.instructions.iter().map(|i| {
        let first = i.text.lines().next().unwrap_or("").chars().take(40).collect::<String>();
        let note = i.note.map(|n| format!(" — {n}")).unwrap_or_default();
        (format!("{:<width$}  {}{note}", format!("instructions: {first}…"), i.label), i.preselect)
    }));

    let chosen = dialoguer::MultiSelect::new()
        .with_prompt("What to publish (space toggles, enter publishes)")
        .items_checked(&rows)
        .max_length(20)
        .report(false)
        .interact_opt()?;
    let Some(chosen) = chosen else {
        bail!("nothing published");
    };

    let picked: Vec<&Item> = chosen.iter().filter_map(|&i| items.get(i)).collect();
    let instructions: Vec<&Instruction> =
        chosen.iter().filter_map(|&i| capture.instructions.get(i.checked_sub(items.len())?)).collect();
    if picked.is_empty() && instructions.is_empty() {
        bail!("nothing selected, nothing published");
    }
    println!("  Picked {} settings and {} instruction files", picked.len(), instructions.len());
    capture.bundle(&picked, &instructions)
}
