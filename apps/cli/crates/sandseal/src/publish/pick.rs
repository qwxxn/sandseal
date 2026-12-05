//! The checklist `sandseal publish` shows: every setting, list entry and instruction file of the
//! user's setup, pre-checked unless it is secret or tied to this machine. The app shows the same
//! list (`tui::flows::publish`); here it is a prompt.

use anyhow::{bail, Result};

use super::capture::{Capture, Instruction, Item};
use crate::bundle::Bundle;

/// One line of the checklist.
pub struct Offered {
    pub label: String,
    /// Where it comes from, and why it starts unticked.
    pub note: String,
    pub on: bool,
}

/// What may be published, settings first, then instruction files. `environment` is offered only
/// where it may go: an organization's configuration. A template is applied by people the
/// publisher does not know, so it never carries one.
pub fn offered(capture: &Capture, allow_environment: bool) -> Result<(Vec<Item>, Vec<Offered>)> {
    let items: Vec<Item> = capture
        .items()
        .into_iter()
        .filter(|item| allow_environment || !item.is_environment())
        .collect();
    if items.is_empty() && capture.instructions.is_empty() {
        bail!("there is nothing to publish: no settings and no instructions apply to this project");
    }

    let note = |source: &str, note: Option<&str>| match note {
        Some(n) => format!("{source} — {n}"),
        None => source.to_string(),
    };
    let mut rows: Vec<Offered> = items
        .iter()
        .map(|item| Offered { label: item.label(), note: note(&item.source, item.note), on: item.preselect })
        .collect();
    rows.extend(capture.instructions.iter().map(|i| {
        let first = i.text.lines().next().unwrap_or("").chars().take(40).collect::<String>();
        Offered { label: format!("instructions: {first}…"), note: note(&i.label, i.note), on: i.preselect }
    }));
    Ok((items, rows))
}

/// The bundle of the rows `chosen` (indices into what `offered` listed).
pub fn bundle_of(capture: &Capture, items: &[Item], chosen: &[usize]) -> Result<Bundle> {
    let picked: Vec<&Item> = chosen.iter().filter_map(|&i| items.get(i)).collect();
    let instructions: Vec<&Instruction> =
        chosen.iter().filter_map(|&i| capture.instructions.get(i.checked_sub(items.len())?)).collect();
    if picked.is_empty() && instructions.is_empty() {
        bail!("nothing selected, nothing published");
    }
    capture.bundle(&picked, &instructions)
}

pub fn choose(capture: &Capture, allow_environment: bool) -> Result<Bundle> {
    let (items, offered) = offered(capture, allow_environment)?;
    let width = offered.iter().map(|o| o.label.chars().count()).max().unwrap_or(0).min(56);
    let rows: Vec<(String, bool)> = offered.iter().map(|o| (format!("{:<width$}  {}", o.label, o.note), o.on)).collect();

    let chosen = dialoguer::MultiSelect::new()
        .with_prompt("What to publish (space toggles, enter publishes)")
        .items_checked(&rows)
        .max_length(20)
        .report(false)
        .interact_opt()?;
    let Some(chosen) = chosen else {
        bail!("nothing published");
    };
    let bundle = bundle_of(capture, &items, &chosen)?;
    println!("  Picked {} of {} items", chosen.len(), rows.len());
    Ok(bundle)
}
