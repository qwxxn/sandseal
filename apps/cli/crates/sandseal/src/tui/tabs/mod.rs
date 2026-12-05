//! The tabs, each a function of the data to the rows it lists.

mod account;
mod org;
mod sandboxes;
mod settings;
mod templates;

use serde_json::Value;
use std::path::Path;

use super::data::{Data, Load};
use super::model::{Detail, Row};

pub const TITLES: [&str; 5] = ["Sandboxes", "Settings", "Templates", "Organization", "Account"];

pub fn rows(tab: usize, data: &Data) -> Vec<Row> {
    match tab {
        0 => sandboxes::rows(data),
        1 => settings::rows(data),
        2 => templates::rows(data),
        3 => org::rows(data),
        _ => account::rows(data),
    }
}

pub fn project_name(dir: &Path) -> String {
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string())
}

/// The few settings a person wants to know before starting: what the agent cannot see, what
/// it gets besides the project, who decided.
pub fn settings_summary(detail: Detail, merged: &Value, data: &Data) -> Detail {
    let list = |path: &[&str]| -> Vec<String> {
        let value = path.iter().try_fold(merged, |v, key| v.get(key));
        match value {
            Some(Value::Array(items)) => items.iter().map(|i| i.as_str().map(str::to_string).unwrap_or(i.to_string())).collect(),
            Some(Value::Object(map)) => map.keys().cloned().collect(),
            _ => Vec::new(),
        }
    };
    let joined = |items: Vec<String>| -> String {
        if items.is_empty() {
            "—".to_string()
        } else {
            let text = items.join(", ");
            if text.chars().count() > 70 { format!("{}…", text.chars().take(69).collect::<String>()) } else { text }
        }
    };

    let profile = match &data.active {
        Some((name, scope)) => format!("{name} (active for {})", settings::scope_words(*scope)),
        None => "none".to_string(),
    };
    let org = match &data.org {
        Load::Pending => "asking the server…".to_string(),
        Load::Failed(_) => "unknown — the server did not answer".to_string(),
        Load::Ready(r) => match &r.applied {
            Some(applied) => format!("{} — its settings apply too", applied.config.name),
            None => "none".to_string(),
        },
    };
    let hooks: Vec<String> = ["setup", "prestart", "setupHost", "cleanupHost"]
        .into_iter()
        .filter(|kind| merged.get("hooks").and_then(|h| h.get(kind)).is_some())
        .map(str::to_string)
        .collect();

    detail
        .heading("What applies")
        .field("Profile", profile)
        .field("Organization", org)
        .field("Hidden", joined(list(&["files", "exclude"])))
        .field("Also mounted", joined(list(&["files", "include"])))
        .field("Packages", joined(list(&["dependencies"])))
        .field("Environment", joined(list(&["environment"])))
        .field("Hooks", joined(hooks))
        .gap()
}
