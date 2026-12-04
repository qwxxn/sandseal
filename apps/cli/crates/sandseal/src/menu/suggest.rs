use crate::cli::resolve_api_url;
use crate::config::profile;
use crate::template;

pub struct Candidate {
    pub value: String,
    pub label: String,
    /// Arguments the value needs to mean exactly this candidate (`--scope` for a name two
    /// templates share), so the command does not ask the same question again.
    pub extra: Vec<String>,
}

/// Values the CLI can list for a positional argument, so it is picked rather than typed.
/// None means "ask for text"; so does a lookup that fails — the menu must not stop working
/// because the network is down or there are no profiles yet.
pub async fn candidates(path: &[String], arg: &str) -> Option<Vec<Candidate>> {
    let path: Vec<&str> = path.iter().map(String::as_str).collect();
    match (path.as_slice(), arg) {
        (["template", "apply" | "show"], "name") => templates().await,
        (["config", "set" | "show" | "edit" | "delete"], "name") => profiles(),
        _ => None,
    }
}

async fn templates() -> Option<Vec<Candidate>> {
    let api_url = std::env::var("SANDSEAL_API_URL").ok();
    let found = template::list_for_menu(resolve_api_url(api_url.as_deref())).await.ok()?;
    let width = found.iter().map(|t| t.name.len()).max().unwrap_or(0);
    let shared = |name: &str| found.iter().filter(|t| t.name == name).count() > 1;
    Some(
        found
            .iter()
            .map(|t| Candidate {
                label: format!(
                    "{:width$}  {:8}  {}",
                    t.name,
                    t.scope,
                    t.description.as_deref().unwrap_or("")
                ),
                value: t.name.clone(),
                extra: if shared(&t.name) {
                    vec!["--scope".to_string(), t.scope.clone()]
                } else {
                    Vec::new()
                },
            })
            .collect(),
    )
}

fn profiles() -> Option<Vec<Candidate>> {
    let found = profile::list().ok()?;
    let width = found.iter().map(|p| p.name.len()).max().unwrap_or(0);
    Some(
        found
            .into_iter()
            .map(|p| Candidate {
                label: format!("{:width$}  {}", p.name, p.description.as_deref().unwrap_or("")),
                value: p.name,
                extra: Vec::new(),
            })
            .collect(),
    )
}
