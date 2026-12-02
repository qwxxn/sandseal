//! The clipboard of the machine the user sits at, when the CLI runs on another one over SSH.
//!
//! A paste is about the clipboard in front of the user. Over SSH that is not the host's: on a
//! Mac with the repo opened on a WSL machine, the host clipboard is the Windows one, which
//! nobody is looking at. So the machine the user sits at shares its clipboard on a socket
//! (`sandseal clipboard-share`), SSH carries it over (`RemoteForward`), and a bridge started
//! in an SSH session asks that socket first.
use std::path::PathBuf;

use anyhow::{Context, Result};
use tokio::net::UnixStream;
use tracing::debug;

use super::client::exchange;
use super::server::Source;
use super::{Request, Target};

/// In `~/.sandseal` on the machine sharing its clipboard.
pub const SHARE_SOCKET: &str = "clipboard-share.sock";
/// In `~/.sandseal` on the machine running sandseal, where `RemoteForward` puts it.
pub const REMOTE_SOCKET: &str = "clipboard-remote.sock";

/// Where a forwarded clipboard would be, when the CLI runs in an SSH session. Not checked
/// for existence: forwards come and go with connections, so every request looks again.
pub fn forwarded_socket() -> Option<PathBuf> {
    std::env::var_os("SSH_CONNECTION")?;
    Some(dirs::home_dir()?.join(".sandseal").join(REMOTE_SOCKET))
}

/// Asks the forwarded clipboard; the local one answers only when nothing is forwarded.
pub struct Upstream<L> {
    socket: PathBuf,
    local: Option<L>,
}

impl<L: Source> Upstream<L> {
    pub fn new(socket: PathBuf, local: Option<L>) -> Self {
        Self { socket, local }
    }

    /// None when no forward is listening — a stale socket file left by a closed
    /// connection included.
    async fn connect(&self) -> Option<UnixStream> {
        match UnixStream::connect(&self.socket).await {
            Ok(stream) => Some(stream),
            Err(err) => {
                debug!("no forwarded clipboard at {}: {err}", self.socket.display());
                None
            }
        }
    }
}

impl<L: Source> Source for Upstream<L> {
    async fn targets(&self) -> Vec<Target> {
        if let Some(stream) = self.connect().await {
            return match exchange(stream, Request::Targets).await {
                Ok(Some(listing)) => {
                    String::from_utf8_lossy(&listing).lines().filter_map(|l| Target::parse(l.trim())).collect()
                }
                Ok(None) => Vec::new(),
                Err(err) => {
                    debug!("forwarded clipboard probe failed: {err:#}");
                    Vec::new()
                }
            };
        }
        match &self.local {
            Some(local) => local.targets().await,
            None => Vec::new(),
        }
    }

    /// A forward that answers with an error does not fall back: pasting the local clipboard
    /// instead would hand the agent something the user never copied.
    async fn read(&self, target: Target) -> Result<Option<Vec<u8>>> {
        if let Some(stream) = self.connect().await {
            return exchange(stream, Request::Get(target)).await.context("forwarded clipboard");
        }
        match &self.local {
            Some(local) => local.read(target).await,
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::server::{self, tests::Fixed};
    use super::*;

    fn fixed(image: &[u8], text: &str) -> Fixed {
        Fixed { image: Some(image.to_vec()), text: Some(text.to_string()) }
    }

    #[tokio::test]
    async fn the_forwarded_clipboard_wins_over_the_local_one() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join(REMOTE_SOCKET);
        let _mac = server::spawn(server::bind(&socket).unwrap(), fixed(b"mac", "from the mac"));

        let upstream = Upstream::new(socket, Some(fixed(b"windows", "from windows")));
        assert_eq!(upstream.targets().await, vec![Target::Image, Target::Text]);
        assert_eq!(upstream.read(Target::Image).await.unwrap(), Some(b"mac".to_vec()));
        assert_eq!(upstream.read(Target::Text).await.unwrap(), Some(b"from the mac".to_vec()));
    }

    #[tokio::test]
    async fn without_a_forward_the_local_clipboard_answers() {
        let dir = tempfile::tempdir().unwrap();
        // A socket file nobody listens on: what a closed SSH connection leaves behind.
        let socket = dir.path().join(REMOTE_SOCKET);
        drop(server::bind(&socket).unwrap());

        let upstream = Upstream::new(socket, Some(fixed(b"windows", "from windows")));
        assert_eq!(upstream.read(Target::Image).await.unwrap(), Some(b"windows".to_vec()));

        let missing = Upstream::<Fixed>::new(dir.path().join("nothing.sock"), None);
        assert_eq!(missing.read(Target::Image).await.unwrap(), None);
        assert!(missing.targets().await.is_empty());
    }

    #[tokio::test]
    async fn an_empty_forwarded_clipboard_does_not_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join(REMOTE_SOCKET);
        let _mac = server::spawn(server::bind(&socket).unwrap(), Fixed { image: None, text: None });

        let upstream = Upstream::new(socket, Some(fixed(b"windows", "from windows")));
        assert_eq!(upstream.read(Target::Image).await.unwrap(), None);
        assert!(upstream.targets().await.is_empty());
    }
}
