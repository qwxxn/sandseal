use anyhow::{bail, Context, Result};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde_json::Value;

use crate::auth::token::{load_token, require_valid_token};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Template {
    pub id: String,
    pub slug: String,
    /// What the user types: `<slug>`, or `<org>/<slug>` for an organization's template.
    pub name: String,
    pub scope: String,
    pub description: Option<String>,
    pub settings: Value,
    pub instructions: Option<String>,
    /// Hook scripts the settings reference as `bundle:<name>`.
    #[serde(default)]
    pub scripts: crate::bundle::Scripts,
    pub downloads: u64,
}

/// An organization the user belongs to, as `/api/orgs` lists it.
#[derive(Debug, Clone, Deserialize)]
pub struct OrgSummary {
    pub slug: String,
    pub name: String,
    pub role: String,
}

impl OrgSummary {
    pub fn can_manage(&self) -> bool {
        self.role == "owner" || self.role == "admin"
    }
}

/// The parts of an organization's configuration `sandseal publish` merges into.
#[derive(Debug, Deserialize)]
pub struct OrgConfiguration {
    pub defaults: Option<Value>,
    pub enforced: Option<Value>,
    pub instructions: Option<String>,
    #[serde(default)]
    pub scripts: crate::bundle::Scripts,
    #[serde(rename = "configVersion")]
    pub config_version: u64,
}

#[derive(Deserialize)]
struct OrgList {
    orgs: Vec<OrgSummary>,
}

#[derive(Deserialize)]
struct ListResponse {
    templates: Vec<Template>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: Option<String>,
    details: Option<Vec<String>>,
}

pub struct Client {
    base: String,
    http: reqwest::Client,
    /// None reads as anonymous: curated templates need no account.
    token: Option<String>,
}

impl Client {
    /// For reads. A login is used when there is a valid one, and skipped otherwise.
    pub fn optional_auth(base: &str) -> Result<Self> {
        let token = load_token()?.filter(|t| !t.is_expired()).map(|t| t.access_token);
        Ok(Self { base: base.to_string(), http: reqwest::Client::new(), token })
    }

    /// For writes, which always belong to someone.
    pub fn required_auth(base: &str) -> Result<Self> {
        let token = require_valid_token()?.access_token;
        Ok(Self { base: base.to_string(), http: reqwest::Client::new(), token: Some(token) })
    }

    pub fn is_logged_in(&self) -> bool {
        self.token.is_some()
    }

    fn authed(&self, req: RequestBuilder) -> RequestBuilder {
        match &self.token {
            Some(token) => req.bearer_auth(token),
            None => req,
        }
    }

    pub async fn list(&self, query: Option<&str>) -> Result<Vec<Template>> {
        let mut req = self.http.get(format!("{}/api/templates", self.base));
        if let Some(q) = query {
            req = req.query(&[("q", q)]);
        }
        let res = send(self.authed(req)).await?;
        Ok(res.json::<ListResponse>().await.context("invalid template list")?.templates)
    }

    /// Every template the name can mean; never empty. A bare name may match both your own
    /// template and a curated one — `scope` narrows it to one.
    pub async fn resolve(&self, name: &str, scope: Option<&str>) -> Result<Vec<Template>> {
        let mut req = self
            .http
            .get(format!("{}/api/templates/resolve", self.base))
            .query(&[("name", name)]);
        if let Some(scope) = scope {
            req = req.query(&[("scope", scope)]);
        }
        let res = self.authed(req).send().await.context("failed to reach the Sandseal API")?;
        if res.status() == StatusCode::NOT_FOUND {
            let hint = if self.is_logged_in() || name.contains('/') {
                ""
            } else {
                " (not logged in, so only curated templates are visible — run `sandseal login`)"
            };
            bail!("template \"{name}\" not found{hint}");
        }
        let res = check(res).await?;
        Ok(res.json::<ListResponse>().await.context("invalid template")?.templates)
    }

    /// Bumps the download counter. Best-effort: a failed count never fails an apply.
    pub async fn report_apply(&self, id: &str) {
        let req = self.http.post(format!("{}/api/templates/{id}/apply", self.base));
        if let Err(err) = self.authed(req).send().await {
            tracing::debug!("reporting template apply failed: {err}");
        }
    }

    pub async fn orgs(&self) -> Result<Vec<OrgSummary>> {
        let res = send(self.authed(self.http.get(format!("{}/api/orgs", self.base)))).await?;
        Ok(res.json::<OrgList>().await.context("invalid organization list")?.orgs)
    }

    pub async fn org(&self, slug: &str) -> Result<OrgConfiguration> {
        let req = self.http.get(format!("{}/api/orgs/{slug}", self.base));
        let res = send(self.authed(req)).await.with_context(|| format!("organization {slug}"))?;
        res.json().await.context("invalid organization")
    }

    pub async fn update_org(&self, slug: &str, body: &Value) -> Result<OrgConfiguration> {
        let req = self.http.patch(format!("{}/api/orgs/{slug}", self.base)).json(body);
        let res = send(self.authed(req)).await?;
        res.json().await.context("invalid organization")
    }

    pub async fn publish(&self, body: &Value) -> Result<(Template, bool)> {
        let req = self.http.post(format!("{}/api/templates", self.base)).json(body);
        let res = send(self.authed(req)).await?;
        let created = res.status() == StatusCode::CREATED;
        Ok((res.json().await.context("invalid template")?, created))
    }
}

async fn send(req: RequestBuilder) -> Result<Response> {
    check(req.send().await.context("failed to reach the Sandseal API")?).await
}

/// Turns an error response into a message that carries the server's reasons.
async fn check(res: Response) -> Result<Response> {
    let status = res.status();
    if status.is_success() {
        return Ok(res);
    }
    let body: Option<ErrorBody> = res.json().await.ok();
    let message = body
        .as_ref()
        .and_then(|b| b.error.clone())
        .unwrap_or_else(|| format!("request failed ({status})"));
    let details = body
        .and_then(|b| b.details)
        .map(|d| d.iter().map(|line| format!("\n  - {line}")).collect::<String>())
        .unwrap_or_default();
    bail!("{message}{details}")
}
