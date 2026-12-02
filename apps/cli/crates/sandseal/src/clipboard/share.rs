//! `sandseal clipboard-share`: serves this machine's clipboard to sandboxes on SSH remotes.
//!
//! Runs where the user sits (typically a Mac), in the foreground or as the background service
//! `clipboard-share setup` installs. SSH forwards a loopback port on the remote to the socket
//! here, and a sandbox started in that SSH session pastes from it.
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::host::HostClipboard;
use super::server;

/// In `~/.sandseal` on the machine sharing its clipboard.
pub const SHARE_SOCKET: &str = "clipboard-share.sock";
/// The pairing on the machine sharing its clipboard.
pub const SHARE_CONFIG: &str = "clipboard-share.json";
/// The same pairing, copied to the remote by `setup`.
pub const REMOTE_CONFIG: &str = "clipboard-remote.json";

/// The remote port SSH forwards to the share, and the token every request must open with:
/// anything on the remote can dial a loopback port, only the user can read this file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub port: u16,
    pub token: String,
}

pub fn sandseal_dir() -> Result<PathBuf> {
    Ok(dirs::home_dir().context("cannot find the home directory")?.join(".sandseal"))
}

pub fn load(path: &Path) -> Result<Option<Pairing>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).with_context(|| format!("{} is malformed", path.display()))?)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// The pairing of this machine, made on first use. One for every remote: they all reach the
/// same clipboard, so there is nothing to tell apart.
pub fn load_or_create(dir: &Path) -> Result<Pairing> {
    let path = dir.join(SHARE_CONFIG);
    if let Some(pairing) = load(&path)? {
        return Ok(pairing);
    }
    let pairing = Pairing { port: rand::random_range(40000..60000), token: server::new_token() };
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    write_private(&path, &serde_json::to_vec_pretty(&pairing)?)?;
    Ok(pairing)
}

pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("cannot write {}", path.display()))?;
    file.write_all(bytes)?;
    Ok(())
}

pub async fn serve() -> Result<()> {
    let host = HostClipboard::detect().context("this platform has no clipboard sandseal can read")?;
    let dir = sandseal_dir()?;
    let pairing = load_or_create(&dir)?;
    let socket = dir.join(SHARE_SOCKET);

    // A second share would take the socket over from the first, and then delete it on exit
    // while the first, often the background service, keeps running deaf.
    if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
        bail!("the clipboard is already shared on {} (the background service?)", socket.display());
    }

    let listener = server::bind(&socket)?;
    let bridge = server::spawn(listener, host, Some(pairing.token));
    println!("Sharing this clipboard on {}. Ctrl+C stops sharing.", socket.display());
    println!("To paste from it on a machine you SSH into: sandseal clipboard-share setup <host>");

    tokio::signal::ctrl_c().await.context("cannot wait for Ctrl+C")?;
    bridge.abort();
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_pairing_is_made_once_and_kept_private() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create(dir.path()).unwrap();
        assert_eq!(load_or_create(dir.path()).unwrap(), first);
        assert!((40000..60000).contains(&first.port));
        let mode = std::fs::metadata(dir.path().join(SHARE_CONFIG)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
