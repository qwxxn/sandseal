//! `sandseal clipboard-share`: serves this machine's clipboard to sandboxes on a remote host.
//!
//! Runs where the user sits (typically a Mac), until stopped. SSH forwards the socket to the
//! remote, where a sandbox started in that SSH session pastes from it.
use anyhow::{Context, Result};

use super::host::HostClipboard;
use super::server;
use super::upstream::{REMOTE_SOCKET, SHARE_SOCKET};

pub async fn run() -> Result<()> {
    let host = HostClipboard::detect().context("this platform has no clipboard sandseal can read")?;
    let dir = dirs::home_dir().context("cannot find the home directory")?.join(".sandseal");
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let socket = dir.join(SHARE_SOCKET);

    let listener = server::bind(&socket)?;
    let bridge = server::spawn(listener, host);

    println!("Sharing this clipboard on {}", socket.display());
    println!();
    println!("Forward it to the machine running sandseal, in ~/.ssh/config here:");
    println!();
    println!("    Host <remote>");
    println!("        RemoteForward <remote home>/.sandseal/{REMOTE_SOCKET} {}", socket.display());
    println!();
    println!("and once, in /etc/ssh/sshd_config on the remote, so a reconnect can replace the");
    println!("socket the last connection left behind:");
    println!();
    println!("    StreamLocalBindUnlink yes");
    println!();
    println!("Then reconnect and start the sandbox from that SSH session. Ctrl+C stops sharing.");

    tokio::signal::ctrl_c().await.context("cannot wait for Ctrl+C")?;
    bridge.abort();
    let _ = std::fs::remove_file(&socket);
    Ok(())
}
