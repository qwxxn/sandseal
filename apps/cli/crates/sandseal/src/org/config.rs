//! The organization configuration that applies to a project: which organization (its git
//! remotes decide, on the server), its two settings layers and its instructions.
//!
//! Not a security boundary (ADR-001): a modified binary skips all of it. The server records
//! in the organization's audit log whether a session applied the current configuration.

use anyhow::Result;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{cache, hooks, remotes};
use crate::bundle::Scripts;
use crate::config::load::OrgLayers;
use crate::config::validate::validate_value;

/// Long enough for a slow link, short enough that an unreachable server does not hold up a start.
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OrgConfig {
    pub slug: String,
    pub name: String,
    /// The project's remote that matched, and the organization's pattern it matched.
    pub remote: String,
    pub pattern: String,
    /// Reported back when the session opens, so the audit log can tell a stale copy.
    pub version: u64,
    pub defaults: Option<Value>,
    pub enforced: Option<Value>,
    pub instructions: Option<String>,
    /// Hook scripts the layers reference as `bundle:<name>`; `hooks::prepare` writes them out.
    #[serde(default)]
    pub scripts: Scripts,
}

impl OrgConfig {
    pub fn layers(&self) -> OrgLayers {
        OrgLayers {
            slug: self.slug.clone(),
            defaults: self.defaults.clone(),
            enforced: self.enforced.clone(),
        }
    }

    /// The server validates against its schema; a CLI older than that schema may not know a
    /// key. Better to stop than to silently drop part of an enforced layer.
    fn validate(&self) -> Result<()> {
        for (kind, layer) in [("defaults", &self.defaults), ("enforced", &self.enforced)] {
            if let Some(layer) = layer {
                let name = format!("organization {} ({kind}) — `sandseal update` may help", self.slug);
                validate_value(layer, Path::new(&name))?;
            }
        }
        Ok(())
    }
}

/// What applies to a project, and anything the user should hear about it.
pub struct Resolution {
    pub remotes: Vec<String>,
    pub applied: Option<Applied>,
    /// Printed at start: the server could not be asked, so a cached copy (or nothing) applies.
    pub warning: Option<String>,
}

pub struct Applied {
    pub config: OrgConfig,
    /// Unix seconds of the cached copy in use; None when it came from the server just now.
    pub cached_at: Option<u64>,
}

impl Resolution {
    /// Writes the organization's hook scripts out and points its layers at them, asking before
    /// any script runs on this machine. Only for a sandbox about to be built or started.
    pub fn prepare_hooks(&mut self, interactive: bool) -> Result<()> {
        let Some(applied) = &mut self.applied else { return Ok(()) };
        let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
        for warning in hooks::prepare(&home, &mut applied.config, interactive)? {
            tracing::warn!("{warning}");
        }
        Ok(())
    }

    /// What the CLI tells the server it applied, for the organization's audit log.
    pub fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "remotes": self.remotes,
            "org": self.applied.as_ref().map(|a| serde_json::json!({
                "slug": a.config.slug,
                "version": a.config.version,
            })),
        })
    }
}

/// Decides which organization configuration applies to the project.
///
/// Logged out, nothing applies — the configuration belongs to a membership, and logout also
/// clears the cache. Logged in, the server answers; when it cannot (offline, an expired or
/// rejected login), the last answer for these remotes applies, with a warning.
pub async fn resolve(project_dir: &Path, api_url: Option<&str>) -> Result<Resolution> {
    let remotes = remotes::project_remotes(project_dir);
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    if remotes.is_empty() {
        return Ok(Resolution { remotes, applied: None, warning: None });
    }

    let base = api_base(api_url);
    let fetched = match crate::auth::token::load_token() {
        Ok(None) => return Ok(Resolution { remotes, applied: None, warning: None }),
        Ok(Some(token)) if token.is_expired() => {
            Fetched::Failed("your login expired — run `sandseal login`".into())
        }
        Ok(Some(token)) => fetch(&base, &token.access_token, &remotes).await,
        Err(err) => Fetched::Failed(format!("cannot read the stored login ({err})")),
    };

    let resolution = decide(&home, remotes, fetched, now());
    if let Some(applied) = &resolution.applied {
        applied.config.validate()?;
    }
    Ok(resolution)
}

pub fn api_base(flag: Option<&str>) -> String {
    crate::cli::resolve_api_url(flag).trim_end_matches('/').to_string()
}

enum Fetched {
    /// The server's answer: an organization's configuration, or none.
    Answer(Option<OrgConfig>),
    Failed(String),
}

#[derive(Deserialize)]
struct Response {
    org: Option<OrgRef>,
    remote: Option<String>,
    pattern: Option<String>,
    version: Option<u64>,
    defaults: Option<Value>,
    enforced: Option<Value>,
    instructions: Option<String>,
    #[serde(default)]
    scripts: Scripts,
}

#[derive(Deserialize)]
struct OrgRef {
    slug: String,
    name: String,
}

impl Response {
    fn into_config(self) -> Option<OrgConfig> {
        let org = self.org?;
        Some(OrgConfig {
            slug: org.slug,
            name: org.name,
            remote: self.remote.unwrap_or_default(),
            pattern: self.pattern.unwrap_or_default(),
            version: self.version.unwrap_or_default(),
            defaults: self.defaults,
            enforced: self.enforced,
            instructions: self.instructions,
            scripts: self.scripts,
        })
    }
}

async fn fetch(base: &str, token: &str, remotes: &[String]) -> Fetched {
    let client = match reqwest::Client::builder().timeout(TIMEOUT).build() {
        Ok(client) => client,
        Err(err) => return Fetched::Failed(format!("cannot build an HTTP client ({err})")),
    };
    let query: Vec<(&str, &str)> = remotes.iter().map(|r| ("remote", r.as_str())).collect();
    let response = client
        .get(format!("{base}/api/org-config"))
        .bearer_auth(token)
        .query(&query)
        .send()
        .await;

    match response {
        Ok(res) if res.status() == StatusCode::UNAUTHORIZED => {
            Fetched::Failed(format!("{base} rejected the login — run `sandseal login`"))
        }
        Ok(res) if res.status().is_success() => match res.json::<Response>().await {
            Ok(body) => Fetched::Answer(body.into_config()),
            Err(err) => Fetched::Failed(format!("{base} returned an invalid answer ({err})")),
        },
        Ok(res) => Fetched::Failed(format!("{base} returned {}", res.status())),
        Err(err) => Fetched::Failed(format!("{base} is unreachable ({err})")),
    }
}

fn decide(home: &Path, remotes: Vec<String>, fetched: Fetched, now: u64) -> Resolution {
    let key = cache::key(&remotes);

    match fetched {
        Fetched::Answer(config) => {
            let entry = cache::Entry { fetched_at: now, config: config.clone() };
            if let Err(err) = cache::store(home, &key, entry) {
                tracing::warn!("{err:#}");
            }
            Resolution {
                remotes,
                applied: config.map(|config| Applied { config, cached_at: None }),
                warning: None,
            }
        }
        Fetched::Failed(reason) => match cache::load(home, &key) {
            Some(cache::Entry { fetched_at, config: Some(config) }) => Resolution {
                warning: Some(format!(
                    "organization settings: {reason}; using the copy of {} from {}",
                    config.slug,
                    ago(now.saturating_sub(fetched_at)),
                )),
                applied: Some(Applied { config, cached_at: Some(fetched_at) }),
                remotes,
            },
            // The last answer was "no organization": nothing to warn about.
            Some(cache::Entry { config: None, .. }) => Resolution { remotes, applied: None, warning: None },
            None => Resolution {
                remotes,
                applied: None,
                warning: Some(format!(
                    "organization settings: {reason}; starting without them"
                )),
            },
        },
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".to_string(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn acme(version: u64) -> OrgConfig {
        OrgConfig {
            slug: "acme".into(),
            name: "Acme".into(),
            remote: "gitlab.com/acme/app".into(),
            pattern: "gitlab.com/acme/*".into(),
            version,
            defaults: None,
            enforced: Some(json!({ "clipboard": { "enabled": false } })),
            instructions: None,
            scripts: Scripts::new(),
        }
    }

    fn remotes() -> Vec<String> {
        vec!["gitlab.com/acme/app".to_string()]
    }

    #[test]
    fn a_live_answer_applies_and_is_cached() {
        let home = tempfile::tempdir().unwrap();
        let res = decide(home.path(), remotes(), Fetched::Answer(Some(acme(3))), 100);
        let applied = res.applied.unwrap();
        assert_eq!(applied.config.version, 3);
        assert_eq!(applied.cached_at, None);
        assert!(res.warning.is_none());
        assert_eq!(cache::load(home.path(), &cache::key(&remotes())).unwrap().fetched_at, 100);
    }

    #[test]
    fn offline_the_cached_copy_applies_with_a_warning() {
        let home = tempfile::tempdir().unwrap();
        decide(home.path(), remotes(), Fetched::Answer(Some(acme(3))), 100);

        let res = decide(home.path(), remotes(), Fetched::Failed("x is unreachable".into()), 100 + 7200);
        let applied = res.applied.unwrap();
        assert_eq!(applied.cached_at, Some(100));
        assert_eq!(applied.config, acme(3));
        let warning = res.warning.unwrap();
        assert!(warning.contains("x is unreachable") && warning.contains("2 h ago"), "{warning}");
    }

    #[test]
    fn offline_with_no_organization_last_time_says_nothing() {
        let home = tempfile::tempdir().unwrap();
        decide(home.path(), remotes(), Fetched::Answer(None), 100);
        let res = decide(home.path(), remotes(), Fetched::Failed("x".into()), 200);
        assert!(res.applied.is_none() && res.warning.is_none());
    }

    #[test]
    fn offline_without_any_copy_starts_without_but_says_so() {
        let home = tempfile::tempdir().unwrap();
        let res = decide(home.path(), remotes(), Fetched::Failed("x is unreachable".into()), 200);
        assert!(res.applied.is_none());
        assert!(res.warning.unwrap().contains("starting without them"));
    }

    #[test]
    fn the_report_names_what_was_applied() {
        let home = tempfile::tempdir().unwrap();
        let res = decide(home.path(), remotes(), Fetched::Answer(Some(acme(3))), 100);
        assert_eq!(
            res.report(),
            json!({ "remotes": ["gitlab.com/acme/app"], "org": { "slug": "acme", "version": 3 } })
        );
        let none = decide(home.path(), remotes(), Fetched::Answer(None), 100);
        assert_eq!(none.report(), json!({ "remotes": ["gitlab.com/acme/app"], "org": null }));
    }

    #[test]
    fn a_layer_this_cli_cannot_read_stops_the_start() {
        let mut config = acme(1);
        config.enforced = Some(json!({ "network": { "mode": "warp" } }));
        assert!(config.validate().is_err());
        assert!(acme(1).validate().is_ok());
    }
}
