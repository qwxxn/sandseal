//! What the app shows. What is on this machine's disk is read at once; what needs Docker or the
//! server arrives in the background, so the app opens at once and works offline.

use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc::UnboundedSender;

use crate::config::load::{self, LayerSource, OrgLayers, ProfileChoice};
use crate::config::profile::{self, ProfileInfo};
use crate::config::state::{self, Scope};
use crate::config::instructions;
use crate::org::config::Resolution;
use crate::sandbox::registry;
use crate::template::api::{Client, OrgSummary, Template};

pub enum Load<T> {
    Pending,
    Ready(T),
    Failed(String),
}

pub struct Running {
    pub instance: String,
    pub project_dir: PathBuf,
    /// Docker's own words: `Up 2 hours`.
    pub status: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum LayerKind {
    OrgDefaults,
    Global,
    Inherited,
    Project,
    Profile,
    OrgEnforced,
}

pub struct Layer {
    pub kind: LayerKind,
    /// A file's path, a profile's or an organization's name.
    pub name: String,
    pub path: Option<PathBuf>,
    pub value: Value,
}

pub enum Login {
    Out,
    Expired,
    In { expires_in: Option<u64> },
}

pub struct Data {
    pub project_dir: PathBuf,
    pub home: PathBuf,
    pub login: Login,
    pub running: Load<Vec<Running>>,
    /// Sandboxes whose CLI is gone — `sandseal gc` reaps them.
    pub abandoned: usize,
    /// Every layer that applies to the project, lowest first, and what they merge into.
    pub layers: Result<(Vec<Layer>, Value), String>,
    pub profiles: Vec<ProfileInfo>,
    pub active: Option<(String, Scope)>,
    pub instructions: Vec<PathBuf>,
    pub templates: Load<Vec<Template>>,
    pub org: Load<Resolution>,
    pub orgs: Load<Vec<OrgSummary>>,
}

pub enum Update {
    Running(Load<Vec<Running>>, usize),
    Templates(Load<Vec<Template>>),
    Org(Box<Load<Resolution>>),
    Orgs(Load<Vec<OrgSummary>>),
    /// From what runs in the app; the app takes these, not the data.
    Work(super::work::Event),
}

pub fn api_url() -> Option<String> {
    std::env::var("SANDSEAL_API_URL").ok()
}

impl Data {
    pub fn read(project_dir: &Path, home: &Path) -> Data {
        let mut data = Data {
            project_dir: project_dir.to_path_buf(),
            home: home.to_path_buf(),
            login: login(),
            running: Load::Pending,
            abandoned: 0,
            layers: Err(String::new()),
            profiles: profile::list().unwrap_or_default(),
            active: state::active_profile(project_dir).ok().flatten(),
            instructions: instructions::files(project_dir, home).unwrap_or_default(),
            templates: Load::Pending,
            org: Load::Pending,
            orgs: Load::Pending,
        };
        data.read_layers();
        data
    }

    pub fn logged_in(&self) -> bool {
        matches!(self.login, Login::In { .. })
    }

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Running(running, abandoned) => {
                self.running = running;
                self.abandoned = abandoned;
            }
            Update::Templates(t) => self.templates = t,
            Update::Org(org) => {
                self.org = *org;
                // The organization's layers are part of what applies.
                self.read_layers();
            }
            Update::Orgs(orgs) => self.orgs = orgs,
            Update::Work(_) => {}
        }
    }

    pub fn org_layers(&self) -> Option<OrgLayers> {
        match &self.org {
            Load::Ready(Resolution { applied: Some(applied), .. }) => Some(applied.config.layers()),
            _ => None,
        }
    }

    fn read_layers(&mut self) {
        let org = self.org_layers();
        self.layers = layers(&self.project_dir, org.as_ref()).map_err(|err| format!("{err:#}"));
    }
}

fn login() -> Login {
    match crate::auth::token::load_token() {
        Ok(Some(token)) if token.is_expired() => Login::Expired,
        Ok(Some(token)) => Login::In {
            expires_in: token.expires_at.map(|at| at.saturating_sub(crate::org::config::now())),
        },
        _ => Login::Out,
    }
}

fn layers(project_dir: &Path, org: Option<&OrgLayers>) -> anyhow::Result<(Vec<Layer>, Value)> {
    let resolved = load::resolve(project_dir, &ProfileChoice::Active, org)?;
    let file = |path: &Path| -> Value {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
    };

    let mut found = Vec::new();
    for source in &resolved.sources {
        let (kind, value) = match source {
            LayerSource::OrgDefaults(_) => (LayerKind::OrgDefaults, org.and_then(|o| o.defaults.clone())),
            LayerSource::OrgEnforced(_) => (LayerKind::OrgEnforced, org.and_then(|o| o.enforced.clone())),
            LayerSource::Global(p) => (LayerKind::Global, Some(file(p))),
            LayerSource::Inherited(p) => (LayerKind::Inherited, Some(file(p))),
            LayerSource::Project(p) => (LayerKind::Project, Some(file(p))),
        };
        if kind == LayerKind::OrgEnforced {
            push_profile(&mut found, &resolved.profile);
        }
        let name = match source {
            LayerSource::OrgDefaults(slug) | LayerSource::OrgEnforced(slug) => slug.clone(),
            other => other.path().map(|p| p.display().to_string()).unwrap_or_default(),
        };
        let path = source.path().map(Path::to_path_buf);
        found.push(Layer { kind, name, path, value: value.unwrap_or(Value::Null) });
    }
    if !found.iter().any(|l| l.kind == LayerKind::Profile) {
        push_profile(&mut found, &resolved.profile);
    }
    Ok((found, resolved.value))
}

fn push_profile(found: &mut Vec<Layer>, selected: &Option<(String, load::ProfileSource)>) {
    if let Some((name, _)) = selected {
        found.push(Layer {
            kind: LayerKind::Profile,
            name: name.clone(),
            path: profile::profile_path(name).ok(),
            value: profile::load(name).unwrap_or(Value::Null),
        });
    }
}

/// Starts what takes a moment: Docker, and the server when logged in.
pub fn fetch(tx: &UnboundedSender<Update>, project_dir: &Path, logged_in: bool) {
    let send = tx.clone();
    tokio::task::spawn_blocking(move || {
        let running = running();
        let abandoned = registry::orphans().len();
        let _ = send.send(Update::Running(running, abandoned));
    });

    let base = crate::cli::resolve_api_url(api_url().as_deref()).to_string();
    let send = tx.clone();
    let from = base.clone();
    tokio::spawn(async move {
        let result = async { Client::optional_auth(&from)?.list(None).await }.await;
        let _ = send.send(Update::Templates(loaded(result)));
    });

    let send = tx.clone();
    let dir = project_dir.to_path_buf();
    tokio::spawn(async move {
        let result = crate::org::config::resolve(&dir, api_url().as_deref()).await;
        let _ = send.send(Update::Org(Box::new(loaded(result))));
    });

    let send = tx.clone();
    tokio::spawn(async move {
        let orgs = if logged_in {
            loaded(async { Client::required_auth(&base)?.orgs().await }.await)
        } else {
            Load::Ready(Vec::new())
        };
        let _ = send.send(Update::Orgs(orgs));
    });
}

fn loaded<T>(result: anyhow::Result<T>) -> Load<T> {
    match result {
        Ok(value) => Load::Ready(value),
        Err(err) => Load::Failed(format!("{err:#}")),
    }
}

fn running() -> Load<Vec<Running>> {
    let output = std::process::Command::new("docker")
        .args([
            "ps",
            "--filter",
            "label=sandseal.project_name",
            "--format",
            "{{.Label \"sandseal.instance_name\"}}\t{{.Label \"sandseal.project_dir\"}}\t{{.Status}}",
        ])
        .output();
    let output = match output {
        Ok(o) if o.status.success() => o,
        Ok(o) => return Load::Failed(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        Err(err) => return Load::Failed(format!("cannot run docker ({err})")),
    };

    let mut found: Vec<Running> = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(instance), Some(dir), Some(status)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        // A sandbox may run several containers; it is one sandbox.
        if found.iter().any(|r| r.instance == instance) {
            continue;
        }
        found.push(Running { instance: instance.into(), project_dir: dir.into(), status: status.into() });
    }
    Load::Ready(found)
}
