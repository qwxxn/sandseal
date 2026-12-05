use anyhow::{bail, Context, Result};
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing::{debug, info};

use crate::cli::{BuildArgs, DestroyArgs, StartArgs};
use crate::config::load::{self, ProfileChoice};
use crate::config::Settings;
use crate::docker::{build, compose, headless, image, runtime};
use crate::sandbox::cleanup::{register_signal_handler, CleanupGuard};
use crate::sandbox::registry::{self, InstanceRecord};
use crate::sandbox::{gc, heartbeat, hooks};

/// The agent CLI baked into the sandbox image. Only Claude Code is supported today.
const AGENT: &str = "claude";

/// Resolve the project directory to an absolute canonical path.
fn resolve_project_dir(path: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(path)
        .with_context(|| format!("project directory does not exist: {}", path.display()))
}

/// Create a docker-safe project name: `{basename}-{first8chars(sha1)}`.
fn create_project_name(project_dir: &Path) -> String {
    let dir_str = project_dir.to_string_lossy();
    let mut hasher = Sha1::new();
    hasher.update(dir_str.as_bytes());
    let hash = format!("{:x}", hasher.finalize());
    format!("{}-{}", sanitize_basename(project_dir), &hash[..8])
}

/// Docker-safe lowercase basename of the project directory.
fn sanitize_basename(project_dir: &Path) -> String {
    project_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
        .replace(|c: char| !c.is_alphanumeric() && c != '-', "-")
}

/// Load the effective settings (organization defaults → global → parent directories → project
/// → profile → organization enforced) and announce what was inherited, so neither a parent
/// directory's settings, a profile from state nor an organization's ever applies invisibly.
fn load_settings(
    project_dir: &Path,
    choice: &ProfileChoice,
    org: &crate::org::config::Resolution,
) -> Result<load::Resolved> {
    if let Some(warning) = &org.warning {
        tracing::warn!("{warning}");
    }
    let layers = org.applied.as_ref().map(|a| a.config.layers());
    let resolved = load::resolve(project_dir, choice, layers.as_ref())?;

    if let Some(applied) = &org.applied {
        println!(
            "  Organization: {} ({} matched {})",
            applied.config.name, applied.config.remote, applied.config.pattern
        );
    }
    for source in &resolved.sources {
        if let load::LayerSource::Inherited(path) = source {
            println!("  Settings: {}", path.display());
        }
    }

    match &resolved.profile {
        Some((name, source)) => println!("  Profile: {name} (from {source})"),
        None => debug!("no configuration profile applied"),
    }

    Ok(resolved)
}

/// The configured setup hook script as a host path — which may not exist.
fn setup_script_path(settings: &Settings, project_dir: &Path) -> Option<PathBuf> {
    settings.hooks.as_ref()
        .and_then(|h| h.setup.as_ref())
        .and_then(|s| s.script.as_ref())
        .map(|s| crate::path::resolve::resolve_host_path(s, project_dir))
}

/// Resolve the setup hook script to an existing host path, if configured.
fn resolve_setup_script(settings: &Settings, project_dir: &Path) -> Option<PathBuf> {
    setup_script_path(settings, project_dir)
        .filter(|p| {
            if p.exists() {
                true
            } else {
                tracing::warn!(
                    "setup hook skipped: script not found. \
                     hooks.setup.script is a PATH to a script file, not a shell command."
                );
                tracing::debug!("setup hook resolved to {}", p.display());
                false
            }
        })
}

/// Extra apt packages and a setup hook, destined for one image layer.
#[derive(Default)]
struct ImagePayload {
    dependencies: Vec<String>,
    setup_script: Option<PathBuf>,
}

impl ImagePayload {
    fn as_spec(&self) -> image::Payload<'_> {
        image::Payload {
            dependencies: &self.dependencies,
            setup_script: self.setup_script.as_deref(),
        }
    }
}

/// Split what has to be installed into the machine-wide part and this project's own.
///
/// Whatever the project layer did not touch is identical for every project on this machine,
/// so it belongs in the shared base image — the difference between one apt install and one
/// per project. A project that drops an inherited dependency (`$replace`) narrows the shared
/// set instead of contradicting it, which earns it a base image of its own rather than a
/// wrong one.
fn split_image_payload(resolved: &load::Resolved, project_dir: &Path) -> (ImagePayload, ImagePayload) {
    let merged = resolved.settings.dependencies.clone().unwrap_or_default();
    let shared_dependencies: Vec<String> = resolved.shared.dependencies.iter()
        .flat_map(|deps| deps.iter())
        .filter(|dep| merged.contains(dep))
        .cloned()
        .collect();
    let project_dependencies: Vec<String> = merged.into_iter()
        .filter(|dep| !shared_dependencies.contains(dep))
        .collect();

    // A project that points `hooks.setup` somewhere else replaces the inherited hook, so the
    // inherited one must not be baked into the base either — only ever one hook runs.
    let setup_script = resolve_setup_script(&resolved.settings, project_dir);
    let inherited = setup_script_path(&resolved.shared, project_dir).filter(|p| p.exists());
    let (shared_setup, project_setup) = if setup_script == inherited {
        (setup_script, None)
    } else {
        (None, setup_script)
    };

    (
        ImagePayload { dependencies: shared_dependencies, setup_script: shared_setup },
        ImagePayload { dependencies: project_dependencies, setup_script: project_setup },
    )
}

fn resolve_base_image(settings: &Settings) -> String {
    settings.container.as_ref()
        .and_then(|c| c.base_image.clone())
        .unwrap_or_else(|| "ubuntu:24.04".to_string())
}

fn resolve_apt_mirror(settings: &Settings) -> Option<String> {
    settings.container.as_ref()
        .and_then(|c| c.apt_mirror.clone())
        .filter(|m| !m.trim().is_empty())
}

/// Build the image spec shared by `start` and `build`.
#[allow(clippy::too_many_arguments)]
fn image_spec<'a>(
    project_basename: &'a str,
    base_image: &'a str,
    apt_mirror: Option<&'a str>,
    shared: &'a ImagePayload,
    project: &'a ImagePayload,
    script_dir: &'a Path,
    uid: u32,
    gid: u32,
    username: &'a str,
    home: &'a str,
    rebuild: bool,
) -> image::ImageSpec<'a> {
    image::ImageSpec {
        agent: AGENT,
        project_basename,
        base_image,
        apt_mirror,
        uid,
        gid,
        username,
        home,
        shared: shared.as_spec(),
        project: project.as_spec(),
        script_dir,
        rebuild,
    }
}

fn generate_instance_id() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    let bytes: [u8; 3] = rng.random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What to call the host terminal window running this sandbox.
///
/// The project alone is not enough — several sessions over one repo is the case that sends
/// people renaming windows by hand — so the instance id rides along as the discriminator.
/// An active profile is worth seeing too: it decides what the sandbox may reach.
fn window_name(project_basename: &str, instance_id: &str, profile: Option<&str>) -> String {
    match profile {
        Some(profile) => format!("{project_basename}·{instance_id} [{profile}]"),
        None => format!("{project_basename}·{instance_id}"),
    }
}

/// Find the sandseal script/assets directory.
fn find_script_dir() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("SANDSEAL_DIR") {
        return Ok(PathBuf::from(dir));
    }

    let exe = std::env::current_exe()?;
    let exe_dir = exe.parent().unwrap();

    let home_dir = dirs::home_dir().unwrap_or_default();

    // Order matters: paths next to the BINARY come before ~/.sandseal. A freshly built
    // debug binary must use the repo's assets, not whatever an older `install-dev.sh` left
    // in ~/.sandseal — otherwise a changed entrypoint.sh or a new skill is silently ignored
    // and the sandbox runs stale assets while the CLI reports success.
    for candidate in &[
        exe_dir.join("../.."),                // cargo build: target/debug -> apps/cli (holds agents/)
        exe_dir.to_path_buf(),                // installed: same dir as binary
        exe_dir.join(".."),                   // installed: parent of binary
        home_dir.join(".sandseal"),           // installed: ~/.sandseal/agents/
        PathBuf::from("."),                   // current dir
    ] {
        let agents = candidate.join("agents");
        if agents.is_dir() {
            let resolved = std::fs::canonicalize(candidate)
                .context("failed to canonicalize script dir")?;
            debug!("using sandbox assets from {}", resolved.display());
            return Ok(resolved);
        }
    }

    bail!("cannot find sandseal agents directory. Set SANDSEAL_DIR env var.")
}

pub struct StartedSandbox {
    pub container_name: String,
    pub project_dir: PathBuf,
    pub guard: Arc<Mutex<CleanupGuard>>,
    /// Session id to close on exit, which is what revokes the memory credential.
    pub memory_session_id: Option<String>,
    /// What to call the host terminal window; empty leaves the title to the agent.
    pub title_prefix: String,
    /// Serves the host clipboard to the sandbox for as long as it runs.
    pub clipboard: Option<crate::clipboard::server::Bridge>,
}

/// Run a local sandbox to the end. Returns the exit code the CLI should exit with: the
/// agent's in headless mode, always 0 interactively.
pub async fn start(args: StartArgs) -> Result<i32> {
    // Before anything is printed, so that nothing but the agent ever reaches stdout.
    let agent_stdout = if args.headless {
        Some(headless::reserve_stdout()?)
    } else {
        None
    };

    let started = prepare_and_launch(&args).await?;

    // Beats until the sandbox ends. Without it the backend cannot tell a session that is
    // still going from one whose CLI was killed hours ago.
    let heartbeat = started
        .memory_session_id
        .clone()
        .map(|id| heartbeat::spawn(args.api_url.clone(), id));

    let code = match agent_stdout {
        // Torn down on failure too: there is nobody at a terminal to notice a sandbox
        // left running.
        Some(agent_stdout) => match headless::run(&started.container_name, agent_stdout).await {
            Ok(code) => code,
            Err(err) => {
                finish(&started, heartbeat);
                return Err(err);
            }
        },
        // Local mode: attach interactively
        None => {
            runtime::wait_and_attach(&started.container_name, &started.title_prefix).await?;
            0
        }
    };

    finish(&started, heartbeat);
    Ok(code)
}

fn finish(started: &StartedSandbox, heartbeat: Option<tokio::task::JoinHandle<()>>) {
    if let Some(task) = heartbeat {
        task.abort();
    }
    if let Some(clipboard) = &started.clipboard {
        clipboard.stop();
    }

    suggest_runtime_packages(&started.project_dir, &crate::config::Settings::default());

    // Tears the sandbox down and closes the session, which revokes the memory credential
    // straight away — a token left in a stopped container is worth nothing.
    let mut guard = started.guard.lock().unwrap();
    guard.cleanup();
}

/// The sweep `start` runs on the way in — a sandbox left over from a killed CLI is still
/// running an agent, and this is the moment someone is here to notice.
///
/// Quiet unless it found something, because most of the time it will not.
async fn collect_dead_sandboxes(settings: &Settings) {
    if !settings.gc_on_start() {
        debug!("gc.onStart is off, leaving abandoned sandboxes alone");
        return;
    }

    let report = gc::sweep(settings.gc_keep_days(), false).await;
    if !report.is_empty() {
        println!("  {}", report.summary());
    }
}

pub async fn start_remote(args: &StartArgs) -> Result<StartedSandbox> {
    let started = prepare_and_launch(args).await?;

    // Wait for container to be running (non-interactive)
    let max_retries = 20;
    let delay = std::time::Duration::from_millis(500);
    for attempt in 1..=max_retries {
        let output = std::process::Command::new("docker")
            .args(["inspect", "--format", "{{.State.Status}}", &started.container_name])
            .output()?;
        let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
        debug!("container state (attempt {attempt}/{max_retries}): {state}");
        match state.as_str() {
            "running" => return Ok(started),
            "exited" | "dead" => bail!("container exited before remote bridge"),
            _ => std::thread::sleep(delay),
        }
    }
    bail!("container did not start in time");
}

async fn prepare_and_launch(args: &StartArgs) -> Result<StartedSandbox> {
    let project_dir = resolve_project_dir(&args.path)?;
    let project_name = create_project_name(&project_dir);
    let project_basename = sanitize_basename(&project_dir);
    let instance_id = generate_instance_id();
    let instance_name = format!("sandseal-sandbox-{project_name}-{instance_id}");
    let script_dir = find_script_dir()?;

    info!("starting sandbox for {}", project_dir.display());
    debug!("project_name={project_name} instance_name={instance_name}");

    let home = dirs::home_dir().context("cannot determine home directory")?;

    // Create tmp dir (holds the compose override + mounted prestart scripts)
    let tmp_base = home.join(".sandseal/tmp");
    std::fs::create_dir_all(&tmp_base)?;
    let tmp_dir = tempfile::tempdir_in(&tmp_base)?;
    let tmp_path = tmp_dir.keep();

    // Load and merge settings
    let mut org = crate::org::config::resolve(&project_dir, args.api_url.as_deref()).await?;
    org.prepare_hooks(crate::tui::is_interactive() && !args.headless)?;
    let profile_choice = ProfileChoice::from_flags(args.profile.as_deref(), args.no_profile);
    let resolved = load_settings(&project_dir, &profile_choice, &org)?;
    let settings = resolved.settings.clone();

    let title_prefix = if settings.terminal_title() {
        let profile = resolved.profile.as_ref().map(|(name, _)| name.as_str());
        window_name(&project_basename, &instance_id, profile)
    } else {
        String::new()
    };

    // Before any of the expensive work, and before this sandbox has a container of its own
    // that the sweep would have to reason about.
    collect_dead_sandboxes(&settings).await;

    // Run setupHost hooks
    if let Some(hooks_cfg) = &settings.hooks {
        if let Some(setup_host) = &hooks_cfg.setup_host {
            hooks::run_setup_host_hooks(setup_host, &project_dir)?;
        }
    }

    let prestart_scripts: Vec<(usize, PathBuf)> = settings.hooks.as_ref()
        .and_then(|h| h.prestart.as_ref())
        .map(|scripts| {
            scripts.iter().enumerate().filter_map(|(i, s)| {
                let path = crate::path::resolve::resolve_host_path(&s.script, &project_dir);
                if path.exists() {
                    Some((i + 1, path))
                } else {
                    // Deliberately does not print the configured value: hooks routinely
                    // contain credentials (a git config with a PAT, for one), and a warning
                    // that echoes them puts a live token in the terminal and in any log.
                    tracing::warn!(
                        "prestart hook #{} skipped: script not found. \
                         hooks.prestart[].script is a PATH to a script file, not a shell command.",
                        i + 1
                    );
                    tracing::debug!("prestart hook #{} resolved to {}", i + 1, path.display());
                    None
                }
            }).collect()
        })
        .unwrap_or_default();

    // Copy prestart scripts into the instance tmp dir (mounted into the container)
    build::copy_prestart_scripts(
        &tmp_path,
        &prestart_scripts.iter().map(|(i, p)| (*i, p.as_path())).collect::<Vec<_>>(),
    )?;

    // System info
    let uid = nix::unistd::getuid().as_raw();
    let gid = nix::unistd::getgid().as_raw();
    let username = std::env::var("USER").unwrap_or_else(|_| "agent".to_string());
    let sandbox_home = home.to_string_lossy().to_string();

    // Build (or reuse) the sandbox image — shared base + optional per-project overlay
    let (shared_payload, project_payload) = split_image_payload(&resolved, &project_dir);
    let base_image = resolve_base_image(&settings);
    let apt_mirror = resolve_apt_mirror(&settings);
    let image = image::ensure_images(&image_spec(
        &project_basename,
        &base_image,
        apt_mirror.as_deref(),
        &shared_payload,
        &project_payload,
        &script_dir,
        uid,
        gid,
        &username,
        &sandbox_home,
        args.rebuild,
    ))?;

    // Memory credential. No login or no memory on the account just means none; a login or a
    // server that stopped working is asked about at a terminal, since the user counts on it.
    let memory = crate::memory::connect::connect(
        args.api_url.as_deref(),
        &project_dir,
        &instance_name,
        settings.memory.as_ref().and_then(|m| m.project()),
        &org.report(),
        crate::tui::is_interactive() && !args.headless,
    )
    .await;
    let memory = match memory {
        Ok(memory) => memory.map(|session| crate::memory::session::MemorySession {
            org: org.applied.as_ref().map(|a| a.config.slug.clone()),
            ..session
        }),
        Err(err) => {
            // Nothing else holds the tmp dir yet: the cleanup guard comes later.
            let _ = std::fs::remove_dir_all(&tmp_path);
            return Err(err);
        }
    };
    if memory.is_some() {
        crate::memory::provision::render(&tmp_path)
            .context("failed to render memory agent config")?;
        info!("memory enabled for this session");
    }

    // Clipboard bridge. Bound before the override is written, since compose bind-mounts the
    // socket file (a path that does not exist yet would become an empty directory) and the
    // TCP bridge's port is only known once it is bound.
    let clipboard = if settings.clipboard_enabled() {
        crate::clipboard::server::start(&tmp_path)
    } else {
        debug!("clipboard.enabled is off, the sandbox gets no host clipboard");
        None
    };

    let org_instructions = org.applied.as_ref().and_then(|a| {
        a.config.instructions.as_deref().map(|text| crate::config::instructions::OrgInstructions {
            slug: &a.config.slug,
            text,
        })
    });
    let instructions = crate::config::instructions::provision(&project_dir, &tmp_path, org_instructions)?;
    if instructions {
        info!("agent instructions loaded from settings layers");
    }

    // Generate compose override
    let compose_ctx = compose::ComposeContext {
        project_dir: &project_dir,
        project_name: &project_name,
        instance_name: &instance_name,
        image: &image,
        sandbox_home: &sandbox_home,
        debug: std::env::var("SANDSEAL_DEBUG").is_ok(),
        headless: args.headless,
        agent_args: &args.agent_args,
        settings: &settings,
        tmp_dir: &tmp_path,
        script_dir: &script_dir,
        memory: memory.as_ref(),
        clipboard: clipboard.as_ref().map(|bridge| &bridge.endpoint),
        instructions,
    };

    let override_yaml = compose::generate_compose_override(&compose_ctx)?;
    let override_path = tmp_path.join("docker-compose.yml");
    std::fs::write(&override_path, &override_yaml)?;
    debug!("wrote compose override to {}", override_path.display());

    // Build compose command
    let compose_cmd = runtime::compose_cmd(&instance_name, &script_dir, &override_path);

    // Setup cleanup guard
    let cleanup_hooks = settings.hooks.as_ref()
        .and_then(|h| h.cleanup_host.as_ref())
        .cloned()
        .unwrap_or_default();

    let mut cleanup = CleanupGuard::new(
        compose_cmd.clone(),
        cleanup_hooks,
        project_dir.clone(),
        tmp_path.to_path_buf(),
    );

    let memory_session_id = memory.map(|m| m.id);
    if let Some(id) = &memory_session_id {
        cleanup.closing_session(args.api_url.clone(), id.clone());
    }

    // Claimed before the container exists, so there is no window in which a running sandbox
    // has no record. A failed `compose up` drops the claim through the guard.
    match registry::claim(&InstanceRecord {
        instance_name: instance_name.clone(),
        project_dir: project_dir.clone(),
        tmp_dir: tmp_path.to_path_buf(),
        session_id: memory_session_id.clone(),
        api_url: args.api_url.clone(),
        started_at: unix_time(),
    }) {
        Ok(claim) => cleanup.holding(claim),
        // Not fatal. Losing the record costs this sandbox its place in the collector's list,
        // which is worth far less than the sandbox itself.
        Err(err) => tracing::warn!("sandbox will not be tracked for cleanup: {err}"),
    }

    let guard = Arc::new(Mutex::new(cleanup));

    register_signal_handler(Arc::clone(&guard));

    // Compose up (images already built by the image module)
    let compose_env = runtime::ComposeEnv {
        project_dir: project_dir.to_string_lossy().to_string(),
    };
    // Headless only creates the container: `headless::run` starts it attached.
    runtime::compose_up(&compose_cmd, &compose_env, args.headless)?;

    let container_name = runtime::get_container_name(&instance_name, args.headless)?;

    Ok(StartedSandbox {
        container_name,
        project_dir,
        guard,
        memory_session_id,
        title_prefix,
        clipboard,
    })
}

fn unix_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// Build (or rebuild) the sandbox image for a project without starting a container.
pub async fn build(args: BuildArgs) -> Result<()> {
    let project_dir = resolve_project_dir(&args.path)?;
    let project_basename = sanitize_basename(&project_dir);
    let script_dir = find_script_dir()?;
    let home = dirs::home_dir().context("cannot determine home directory")?;

    // The organization's layers can add dependencies, so they shape the image too.
    let mut org = crate::org::config::resolve(&project_dir, args.api_url.as_deref()).await?;
    org.prepare_hooks(crate::tui::is_interactive())?;
    let profile_choice = ProfileChoice::from_flags(args.profile.as_deref(), args.no_profile);
    let resolved = load_settings(&project_dir, &profile_choice, &org)?;

    let uid = nix::unistd::getuid().as_raw();
    let gid = nix::unistd::getgid().as_raw();
    let username = std::env::var("USER").unwrap_or_else(|_| "agent".to_string());
    let sandbox_home = home.to_string_lossy().to_string();

    let (shared_payload, project_payload) = split_image_payload(&resolved, &project_dir);
    let base_image = resolve_base_image(&resolved.settings);
    let apt_mirror = resolve_apt_mirror(&resolved.settings);

    info!("building sandbox image for {}", project_dir.display());
    let image = image::ensure_images(&image_spec(
        &project_basename,
        &base_image,
        apt_mirror.as_deref(),
        &shared_payload,
        &project_payload,
        &script_dir,
        uid,
        gid,
        &username,
        &sandbox_home,
        true,
    ))?;

    println!("  Built image: {image}");
    Ok(())
}

fn suggest_runtime_packages(project_dir: &Path, settings: &crate::config::Settings) {
    let log_path = project_dir.join(".sandseal/.runtime-packages");
    let content = match std::fs::read_to_string(&log_path) {
        Ok(c) if !c.trim().is_empty() => c,
        _ => return,
    };

    let existing: Vec<&str> = settings.dependencies.as_ref()
        .map(|d| d.iter().map(|s| s.as_str()).collect())
        .unwrap_or_default();

    let new_packages: Vec<&str> = content
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !existing.contains(l))
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();

    if new_packages.is_empty() {
        let _ = std::fs::remove_file(&log_path);
        return;
    }

    println!();
    println!("  Packages installed at runtime (not in settings.json):");
    for pkg in &new_packages {
        println!("    - {pkg}");
    }
    println!();
    println!("  Add to \"dependencies\" in .sandseal/settings.json to pre-install next time.");

    let _ = std::fs::remove_file(&log_path);
}

pub fn destroy(args: DestroyArgs) -> Result<()> {
    if args.all {
        return destroy_all();
    }

    let project_dir = resolve_project_dir(&args.path)?;
    let project_name = create_project_name(&project_dir);

    info!("destroying sandbox for {}", project_dir.display());

    // Find and stop all containers with this project name
    let output = std::process::Command::new("docker")
        .args([
            "ps", "-a",
            "--filter", &format!("label=sandseal.project_name={project_name}"),
            "--format", "{{.Names}}",
        ])
        .output()
        .context("failed to list containers")?;

    let containers: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if containers.is_empty() {
        info!("no sandbox found for {}", project_dir.display());
        return Ok(());
    }

    for name in &containers {
        info!("stopping container: {name}");
        let _ = std::process::Command::new("docker")
            .args(["rm", "-f", name])
            .output();
    }

    // Remove the project's overlay images (the shared base is left intact for other projects)
    image::remove_project_overlays(AGENT, &sanitize_basename(&project_dir));

    info!("sandbox destroyed");
    Ok(())
}

fn destroy_all() -> Result<()> {
    info!("destroying all sandseal sandboxes...");

    let output = std::process::Command::new("docker")
        .args([
            "ps", "-a",
            "--filter", "label=sandseal.project_name",
            "--format", "{{.Names}}",
        ])
        .output()
        .context("failed to list containers")?;

    let containers: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .collect();

    for name in &containers {
        info!("stopping container: {name}");
        let _ = std::process::Command::new("docker")
            .args(["rm", "-f", name])
            .output();
    }

    // Remove all sandseal images
    let output = std::process::Command::new("docker")
        .args(["images", "--format", "{{.Repository}}:{{.Tag}}", "sandseal-sandbox/*"])
        .output()?;

    let images: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .collect();

    for img in &images {
        let _ = std::process::Command::new("docker")
            .args(["rmi", img])
            .output();
    }

    info!("all sandboxes destroyed");
    Ok(())
}

pub fn status() -> Result<()> {
    let output = std::process::Command::new("docker")
        .args([
            "ps",
            "--filter", "label=sandseal.project_name",
            "--format", "table {{.Names}}\t{{.Status}}\t{{.Label \"sandseal.project_dir\"}}",
        ])
        .output()
        .context("failed to list containers")?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim().is_empty() {
        println!("no running sandboxes");
    } else {
        println!("{stdout}");
    }

    // Reports without touching a container: `status` tells you, `gc` acts. Worth saying
    // because a sandbox whose CLI is gone keeps running and looks perfectly healthy above.
    let abandoned = registry::orphans().len();
    if abandoned > 0 {
        println!("{abandoned} sandbox(es) have no CLI attached. Run `sandseal gc` to clean up.");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A resolved configuration from its two merged views: everything, and everything the
    /// project layer did not contribute.
    fn resolved(all: Value, shared: Value) -> load::Resolved {
        load::Resolved {
            settings: serde_json::from_value(all).unwrap(),
            shared: serde_json::from_value(shared).unwrap(),
            value: Value::Null,
            profile: None,
            sources: Vec::new(),
        }
    }

    #[test]
    fn apt_mirror_reads_from_settings_and_ignores_a_blank_one() {
        let set = |v: Value| -> Settings { serde_json::from_value(v).unwrap() };

        assert_eq!(
            resolve_apt_mirror(&set(
                json!({"container": {"aptMirror": "http://cz.archive.ubuntu.com/ubuntu"}})
            )),
            Some("http://cz.archive.ubuntu.com/ubuntu".to_string())
        );
        // Blank is the same as unset — an empty APT_MIRROR must not rewrite the sources.
        assert_eq!(resolve_apt_mirror(&set(json!({"container": {"aptMirror": "  "}}))), None);
        assert_eq!(resolve_apt_mirror(&set(json!({"container": {"memoryLimit": "8g"}}))), None);
        assert_eq!(resolve_apt_mirror(&set(json!({}))), None);
    }

    #[test]
    fn inherited_dependencies_go_to_the_base_and_the_project_keeps_only_its_own() {
        let (shared, project) = split_image_payload(
            &resolved(
                json!({"dependencies": ["python3", "libnss3", "gcc"]}),
                json!({"dependencies": ["python3", "libnss3"]}),
            ),
            Path::new("/tmp"),
        );

        assert_eq!(shared.dependencies, ["python3", "libnss3"]);
        assert_eq!(project.dependencies, ["gcc"]);
    }

    #[test]
    fn a_project_that_adds_nothing_needs_no_overlay() {
        let deps = json!({"dependencies": ["python3", "libnss3"]});
        let (shared, project) = split_image_payload(&resolved(deps.clone(), deps), Path::new("/tmp"));

        assert_eq!(shared.dependencies, ["python3", "libnss3"]);
        assert!(project.dependencies.is_empty());
        assert!(project.setup_script.is_none());
    }

    /// `$replace` dropping an inherited dependency narrows the shared set rather than
    /// contradicting it — the project gets a base of its own, not one with the package still in.
    #[test]
    fn a_dependency_the_project_dropped_lands_in_neither_payload() {
        let (shared, project) = split_image_payload(
            &resolved(
                json!({"dependencies": ["python3"]}),
                json!({"dependencies": ["python3", "libnss3"]}),
            ),
            Path::new("/tmp"),
        );

        assert_eq!(shared.dependencies, ["python3"]);
        assert!(project.dependencies.is_empty());
    }

    #[test]
    fn an_inherited_setup_hook_is_baked_into_the_base() {
        let dir = tempfile::tempdir().unwrap();
        let hook = dir.path().join("setup.sh");
        std::fs::write(&hook, "#!/bin/sh\n").unwrap();
        let cfg = json!({"hooks": {"setup": {"script": hook.to_string_lossy()}}});

        let (shared, project) = split_image_payload(&resolved(cfg.clone(), cfg), dir.path());

        assert_eq!(shared.setup_script.as_deref(), Some(hook.as_path()));
        assert!(project.setup_script.is_none());
    }

    /// Only ever one hook runs. A project pointing `hooks.setup` elsewhere replaces the
    /// inherited one, so that one must not stay baked into the base.
    #[test]
    fn a_project_hook_replaces_the_inherited_one_in_both_layers() {
        let dir = tempfile::tempdir().unwrap();
        let inherited = dir.path().join("global.sh");
        let own = dir.path().join("project.sh");
        std::fs::write(&inherited, "#!/bin/sh\n").unwrap();
        std::fs::write(&own, "#!/bin/sh\n").unwrap();

        let (shared, project) = split_image_payload(
            &resolved(
                json!({"hooks": {"setup": {"script": own.to_string_lossy()}}}),
                json!({"hooks": {"setup": {"script": inherited.to_string_lossy()}}}),
            ),
            dir.path(),
        );

        assert!(shared.setup_script.is_none());
        assert_eq!(project.setup_script.as_deref(), Some(own.as_path()));
    }

    /// A hook that is configured but not on disk is skipped, and skipping it must not be
    /// mistaken for the project having replaced it.
    #[test]
    fn a_missing_inherited_hook_leaves_both_payloads_empty() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = json!({"hooks": {"setup": {"script": dir.path().join("gone.sh").to_string_lossy()}}});

        let (shared, project) = split_image_payload(&resolved(cfg.clone(), cfg), dir.path());

        assert!(shared.setup_script.is_none());
        assert!(project.setup_script.is_none());
    }
}

/// Explicit run of the collector `start` runs quietly.
pub async fn collect_garbage(args: crate::cli::GcArgs) -> Result<()> {
    // Machine-wide settings, plus the project's own when run inside one: `keepDays` is about
    // this machine's disk, and a collector run from anywhere should honour what it says.
    let keep_days = std::env::current_dir()
        .ok()
        .and_then(|cwd| load::resolve(&cwd, &ProfileChoice::Active, None).ok())
        .map(|resolved| resolved.settings.gc_keep_days())
        .unwrap_or(crate::docker::prune::DEFAULT_KEEP_DAYS);

    let report = gc::sweep(keep_days, args.dry_run).await;

    for instance in &report.reaped {
        println!("  {} {instance}", if args.dry_run { "would reap" } else { "reaped" });
    }
    for image in &report.pruned.images {
        println!("  {} {image}", if args.dry_run { "would remove image" } else { "removed image" });
    }
    for volume in &report.pruned.volumes {
        println!(
            "  {} {volume}",
            if args.dry_run { "would remove volume" } else { "removed volume" }
        );
    }

    if report.is_empty() {
        println!("  Nothing to clean up.");
    } else if args.dry_run {
        println!("  {} (dry run — nothing was touched)", report.summary());
    } else {
        println!("  {}", report.summary());
    }

    Ok(())
}
