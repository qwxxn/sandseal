mod auth;
mod bundle;
mod cli;
mod clipboard;
mod config;
mod crypto;
mod docker;
mod logging;
mod memory;
mod org;
mod path;
mod publish;
mod remote;
mod sandbox;
mod template;
mod tui;
mod update;

use anyhow::{Context, Result};
use clap::Parser;

use cli::{Cli, Command};
use sandbox::instance;

#[tokio::main]
async fn main() -> Result<()> {
    // A bare `sandseal` at a terminal opens the app; anywhere else it prints the usual help.
    if std::env::args_os().len() == 1 && tui::is_interactive() {
        return app().await;
    }
    let cli = Cli::parse();
    logging::init(cli.debug);
    let code = dispatch(cli.command).await?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// The app, and each command it hands over run in the plain terminal before it opens again.
async fn app() -> Result<()> {
    logging::init(false);
    let project_dir = std::env::current_dir().context("cannot read the current directory")?;
    let mut view = tui::View::default();

    while let Some(argv) = tui::run(&project_dir, &mut view).await? {
        println!("  $ {}\n", tui::shown(&argv));
        let command = match Cli::try_parse_from(&argv) {
            Ok(cli) => cli.command,
            Err(err) => {
                err.print()?;
                if tui::back_to_app()? { continue } else { break }
            }
        };
        if tui::ends_app(&command) {
            let code = dispatch(command).await?;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        match dispatch(command).await {
            Ok(0) => {}
            Ok(code) => eprintln!("\n  Exited with {code}"),
            Err(err) => eprintln!("\nError: {err:#}"),
        }
        if !tui::back_to_app()? {
            break;
        }
    }
    Ok(())
}

/// Runs one command; the exit code to end with.
async fn dispatch(command: Command) -> Result<i32> {
    match command {
        Command::Start(args) => {
            if args.remote {
                start_remote(args).await?;
            } else {
                return instance::start(args).await;
            }
        }
        Command::Build(args) => instance::build(args).await?,
        Command::Destroy(args) => instance::destroy(args)?,
        Command::Status => instance::status()?,
        Command::Gc(args) => instance::collect_garbage(args).await?,
        Command::Config(args) => config::commands::run(args).await?,
        Command::Template(args) => template::run(args).await?,
        Command::Publish(args) => publish::run(args).await?,
        Command::Org(args) => org::run(args).await?,
        Command::Login(args) => {
            auth::device_flow::login(args.api_url.as_deref()).await?;
            crypto::keys::ensure_identity()?;
            println!("  Identity keys ready.");
        }
        Command::Logout => {
            auth::token::clear_token()?;
            if let Some(home) = dirs::home_dir() {
                org::cache::clear(&home)?;
            }
            println!("Logged out.");
        }
        Command::Whoami => whoami()?,
        Command::Memory(args) => memory::run(args).await?,
        Command::Clipboard(args) => return clipboard::client::run(&args.args).await,
        Command::ClipboardShare(args) => match args.command {
            None => clipboard::share::serve().await?,
            Some(cli::ClipboardShareCommand::Setup { host }) => clipboard::setup::setup(&host)?,
            Some(cli::ClipboardShareCommand::Remove { host }) => clipboard::setup::remove(&host)?,
        },
        Command::Update(args) => update::run(args).await?,
        Command::Connect(args) => {
            let project_dir = std::fs::canonicalize(&args.path)
                .context("project directory does not exist")?;
            remote::connect::connect(
                &project_dir.to_string_lossy(),
                args.api_url.as_deref(),
            )
            .await?;
        }
        Command::Pair(args) => {
            match args.mode {
                cli::PairMode::Qr => remote::pair::pair_qr(args.api_url.as_deref()).await?,
                cli::PairMode::Password => remote::pair::pair_password(args.api_url.as_deref()).await?,
            }
        }
        Command::Chat(args) => {
            let project_dir = std::fs::canonicalize(&args.path)
                .context("project directory does not exist")?;
            let token = auth::token::require_valid_token()?;

            let base = cli::resolve_api_url(args.api_url.as_deref());
            let client = reqwest::Client::new();
            let resp: serde_json::Value = client
                .post(format!("{base}/api/sessions"))
                .bearer_auth(&token.access_token)
                .json(&serde_json::json!({
                    "projectName": project_dir.file_name()
                        .unwrap_or_default().to_string_lossy(),
                    "projectDir": project_dir.to_string_lossy(),
                    "instanceName": "chat",
                }))
                .send()
                .await
                .context("failed to create session")?
                .error_for_status()
                .context("API returned error")?
                .json()
                .await?;

            let session_id = resp["id"].as_str()
                .context("missing id in response")?.to_string();
            let relay_url = resp["relayUrl"].as_str()
                .context("missing relayUrl in response")?.to_string();
            let relay_token = resp["relayToken"].as_str()
                .context("missing relayToken in response")?.to_string();

            let chatted = remote::chat::bridge_chat(
                &project_dir.to_string_lossy(),
                &args.prompt,
                relay_url,
                relay_token,
            )
            .await;

            // A one-shot prompt still opens a session, and one nobody closes is
            // indistinguishable from a sandbox that is still running.
            memory::session::close(args.api_url.as_deref(), &session_id).await;

            chatted?;
        }
    }

    Ok(0)
}

async fn start_remote(args: cli::StartArgs) -> Result<()> {
    let base = cli::resolve_api_url(args.api_url.as_deref());
    let token = auth::token::require_valid_token()?;

    let started = instance::start_remote(&args).await?;

    println!("  Sandbox running: {}", started.container_name);
    println!("  Creating remote session...");

    let client = reqwest::Client::new();
    let resp: serde_json::Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token.access_token)
        .json(&serde_json::json!({
            "projectName": started.project_dir.file_name()
                .unwrap_or_default().to_string_lossy(),
            "projectDir": started.project_dir.to_string_lossy(),
            "instanceName": started.container_name,
        }))
        .send()
        .await
        .context("failed to create session")?
        .error_for_status()
        .context("API returned error")?
        .json()
        .await?;

    let session_id = resp["id"].as_str()
        .context("missing id in response")?;
    let relay_url = resp["relayUrl"].as_str()
        .context("missing relayUrl in response")?.to_string();
    let relay_token = resp["relayToken"].as_str()
        .context("missing relayToken in response")?.to_string();

    println!("  Remote session: {session_id}");
    println!("  Open dashboard to connect.");
    println!();

    let heartbeat = sandbox::heartbeat::spawn(args.api_url.clone(), session_id.to_string());

    let bridged = remote::bridge::bridge_container(
        &started.container_name,
        relay_url,
        relay_token,
    )
    .await;

    heartbeat.abort();
    if let Some(clipboard) = &started.clipboard {
        clipboard.stop();
    }
    // Closed whether or not the bridge ended cleanly: a session nobody ends stays "running"
    // for good, and its memory credential with it.
    memory::session::close(args.api_url.as_deref(), session_id).await;

    bridged?;

    println!("  Session ended.");

    // Also closes the memory session and drops the instance record — see CleanupGuard.
    let mut guard = started.guard.lock().unwrap();
    guard.cleanup();

    Ok(())
}

fn whoami() -> Result<()> {
    match auth::token::load_token()? {
        Some(token) => {
            if token.is_expired() {
                println!("  Session expired. Run `sandseal login` to re-authenticate.");
            } else {
                println!("  Logged in.");
                let t = &token.access_token;
                if t.len() > 12 {
                    println!("  Token: {}...{}", &t[..8], &t[t.len() - 4..]);
                }
                if let Some(exp) = token.expires_at {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs();
                    let remaining = exp.saturating_sub(now);
                    let hours = remaining / 3600;
                    let mins = (remaining % 3600) / 60;
                    println!("  Expires in: {}h {}m", hours, mins);
                }
                if crypto::keys::identity_exists() {
                    let kp = crypto::keys::ensure_identity()?;
                    println!("  Identity: {}", kp.public_key_base64());
                }
            }
        }
        None => {
            println!("  Not logged in. Run `sandseal login`.");
        }
    }
    Ok(())
}
