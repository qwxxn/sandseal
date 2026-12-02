//! `sandseal clipboard-share setup|remove <host>`: everything sharing needs, on both ends.
//!
//! Run where the user sits. Setup copies the pairing to the remote over SSH, adds a
//! `RemoteForward` for the host to `~/.ssh/config` (in a marked block, so it can be taken
//! out again) and, on macOS, installs a LaunchAgent that keeps the share running.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use std::io::Write;

use super::launch_agent;
use super::share::{self, Pairing, REMOTE_CONFIG, SHARE_SOCKET};

const BLOCK_PREFIX: &str = "# >>> sandseal clipboard-share ";
const BLOCK_END_PREFIX: &str = "# <<< sandseal clipboard-share ";

pub fn setup(host: &str) -> Result<()> {
    check_host(host)?;
    let dir = share::sandseal_dir()?;
    let pairing = share::load_or_create(&dir)?;

    let remote = format!("umask 077 && mkdir -p ~/.sandseal && cat > ~/.sandseal/{REMOTE_CONFIG}");
    ssh(host, &remote, Some(&serde_json::to_vec_pretty(&pairing)?))
        .with_context(|| format!("cannot write the pairing to {host}"))?;
    println!("✓ {host}: ~/.sandseal/{REMOTE_CONFIG}");

    let config_path = ssh_config_path()?;
    let config = read_or_empty(&config_path)?;
    let block = forward_block(host, &pairing, &dir.join(SHARE_SOCKET));
    write_ssh_config(&config_path, &with_block(&config, host, Some(&block)))?;
    println!("✓ {}: RemoteForward for {host}", config_path.display());

    if cfg!(target_os = "macos") {
        launch_agent::install(&dir)?;
        println!("✓ background service {} (starts at login)", launch_agent::LABEL);
    } else {
        println!("! no background service on this platform: keep `sandseal clipboard-share` running");
    }

    println!();
    println!("Reconnect to {host} (in VS Code: close the remote window and open it again), start");
    println!("the sandbox from that session, and Ctrl+V pastes from this machine's clipboard.");
    Ok(())
}

pub fn remove(host: &str) -> Result<()> {
    check_host(host)?;
    let config_path = ssh_config_path()?;
    let config = read_or_empty(&config_path)?;
    let updated = with_block(&config, host, None);
    if updated != config {
        write_ssh_config(&config_path, &updated)?;
        println!("✓ {}: RemoteForward for {host} removed", config_path.display());
    }

    match ssh(host, &format!("rm -f ~/.sandseal/{REMOTE_CONFIG}"), None) {
        Ok(()) => println!("✓ {host}: ~/.sandseal/{REMOTE_CONFIG} removed"),
        Err(err) => println!("! {host} not reachable, ~/.sandseal/{REMOTE_CONFIG} stays there: {err:#}"),
    }

    if cfg!(target_os = "macos") && !updated.contains(BLOCK_PREFIX) {
        launch_agent::uninstall()?;
        println!("✓ no remote left, background service removed");
    }
    Ok(())
}

/// A host starting with `-` would reach ssh as an option.
fn check_host(host: &str) -> Result<()> {
    if host.is_empty() || host.starts_with('-') || host.chars().any(char::is_whitespace) {
        bail!("{host:?} is not an SSH host");
    }
    Ok(())
}

/// Runs one command on the host. No forwards of its own: the config may already carry the
/// one this setup adds, and a second connection would only warn that the port is taken.
fn ssh(host: &str, command: &str, stdin: Option<&[u8]>) -> Result<()> {
    let mut child = Command::new("ssh")
        .args(["-o", "ClearAllForwardings=yes", "--", host, command])
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .spawn()
        .context("cannot run ssh")?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(bytes)?;
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("ssh {host} exited with {status}");
    }
    Ok(())
}

fn ssh_config_path() -> Result<PathBuf> {
    Ok(dirs::home_dir().context("cannot find the home directory")?.join(".ssh/config"))
}

fn read_or_empty(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn write_ssh_config(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    if path.exists() {
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    } else {
        share::write_private(path, text.as_bytes())
    }
}

/// `RemoteForward` adds up across matching `Host` blocks, so a block of its own works next to
/// whatever the user already has for the host.
pub fn forward_block(host: &str, pairing: &Pairing, socket: &Path) -> String {
    let socket = socket.display().to_string();
    let socket = if socket.contains(char::is_whitespace) { format!("\"{socket}\"") } else { socket };
    format!("Host {host}\n    RemoteForward 127.0.0.1:{} {socket}\n", pairing.port)
}

/// The config with the host's block replaced by `block`, or taken out when it is None.
pub fn with_block(config: &str, host: &str, block: Option<&str>) -> String {
    let (begin, end) = (format!("{BLOCK_PREFIX}{host}"), format!("{BLOCK_END_PREFIX}{host}"));
    let mut kept = Vec::new();
    let mut inside = false;
    for line in config.lines() {
        if line.trim() == begin {
            inside = true;
        } else if inside && line.trim() == end {
            inside = false;
        } else if !inside {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    let mut out = kept.join("\n");
    if let Some(block) = block {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!("{begin}\n{}{end}", block));
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing() -> Pairing {
        Pairing { port: 45678, token: "t".into() }
    }

    #[test]
    fn the_block_goes_after_what_the_user_has_and_comes_out_cleanly() {
        let user = "Host devbox\n    HostName 10.0.0.5\n    User qwuin\n";
        let block = forward_block("devbox", &pairing(), Path::new("/Users/me/.sandseal/clipboard-share.sock"));
        let added = with_block(user, "devbox", Some(&block));
        assert_eq!(
            added,
            "Host devbox\n    HostName 10.0.0.5\n    User qwuin\n\n\
             # >>> sandseal clipboard-share devbox\n\
             Host devbox\n    RemoteForward 127.0.0.1:45678 /Users/me/.sandseal/clipboard-share.sock\n\
             # <<< sandseal clipboard-share devbox\n"
        );
        assert_eq!(with_block(&added, "devbox", None), user);
    }

    #[test]
    fn setting_up_twice_replaces_the_block() {
        let first = with_block("", "devbox", Some("Host devbox\n    RemoteForward 1 a\n"));
        let second = with_block(&first, "devbox", Some("Host devbox\n    RemoteForward 2 b\n"));
        assert_eq!(second.matches(BLOCK_PREFIX).count(), 1);
        assert!(second.contains("RemoteForward 2 b") && !second.contains("RemoteForward 1 a"));
    }

    #[test]
    fn other_hosts_blocks_stay() {
        let both = with_block(&with_block("", "a", Some("Host a\n")), "b", Some("Host b\n"));
        let left = with_block(&both, "a", None);
        assert!(left.contains("# >>> sandseal clipboard-share b") && !left.contains("Host a"));
    }

    #[test]
    fn a_socket_path_with_spaces_is_quoted() {
        let block = forward_block("h", &pairing(), Path::new("/Users/Jan Novák/.sandseal/x.sock"));
        assert!(block.contains("\"/Users/Jan Novák/.sandseal/x.sock\""), "{block}");
    }

    #[test]
    fn hosts_that_ssh_would_read_as_options_are_refused() {
        assert!(check_host("-oProxyCommand=evil").is_err());
        assert!(check_host("a b").is_err());
        assert!(check_host("devbox").is_ok());
    }

    #[test]
    fn the_launch_agent_runs_this_binary() {
        let plist = launch_agent::plist(Path::new("/opt/a&b/sandseal"), Path::new("/tmp/log"));
        assert!(plist.contains("<string>/opt/a&amp;b/sandseal</string>"), "{plist}");
        assert!(plist.contains("<string>clipboard-share</string>"));
    }
}
