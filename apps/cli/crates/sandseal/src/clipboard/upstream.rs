//! The clipboard of the machine the user sits at, when the CLI runs on another one over SSH.
//!
//! A paste is about the clipboard in front of the user. Over SSH that is not the host's: on a
//! Mac with the repo opened on a WSL machine, the host clipboard is the Windows one, which
//! nobody is looking at. So the machine the user sits at shares its clipboard
//! (`sandseal clipboard-share`), SSH forwards a loopback port here to it, and a bridge started
//! in an SSH session asks that port first.
use anyhow::{Context, Result};
use tokio::net::TcpStream;
use tracing::debug;

use super::client::exchange;
use super::server::Source;
use super::share::{Pairing, REMOTE_CONFIG};
use super::{Request, Target};

/// The pairing `clipboard-share setup` left here, when the CLI runs in an SSH session.
pub fn forwarded() -> Option<Pairing> {
    std::env::var_os("SSH_CONNECTION")?;
    let path = super::share::sandseal_dir().ok()?.join(REMOTE_CONFIG);
    match super::share::load(&path) {
        Ok(pairing) => pairing,
        Err(err) => {
            debug!("ignoring the forwarded clipboard: {err:#}");
            None
        }
    }
}

/// Asks the forwarded clipboard; the local one answers only when nothing is forwarded.
pub struct Upstream<L> {
    pairing: Pairing,
    local: Option<L>,
}

impl<L: Source> Upstream<L> {
    pub fn new(pairing: Pairing, local: Option<L>) -> Self {
        Self { pairing, local }
    }

    /// None when no forward is listening: the SSH connection that carried it is gone.
    async fn connect(&self) -> Option<TcpStream> {
        match TcpStream::connect(("127.0.0.1", self.pairing.port)).await {
            Ok(stream) => Some(stream),
            Err(err) => {
                debug!("no forwarded clipboard on port {}: {err}", self.pairing.port);
                None
            }
        }
    }

    async fn ask(&self, stream: TcpStream, request: Request) -> Result<Option<Vec<u8>>> {
        exchange(stream, Some(&self.pairing.token), request).await.context("forwarded clipboard")
    }
}

impl<L: Source> Source for Upstream<L> {
    async fn targets(&self) -> Vec<Target> {
        if let Some(stream) = self.connect().await {
            return match self.ask(stream, Request::Targets).await {
                Ok(Some(listing)) => {
                    String::from_utf8_lossy(&listing).lines().filter_map(|l| Target::parse(l.trim())).collect()
                }
                Ok(None) => Vec::new(),
                Err(err) => {
                    debug!("{err:#}");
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
            return self.ask(stream, Request::Get(target)).await;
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

    /// The share as the remote sees it: a loopback port that wants the token.
    async fn forward(source: Fixed) -> (Pairing, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let pairing = Pairing { port: listener.local_addr().unwrap().port(), token: "s3cret".into() };
        let task = server::spawn_tcp(listener, source, pairing.token.clone());
        (pairing, task)
    }

    #[tokio::test]
    async fn the_forwarded_clipboard_wins_over_the_local_one() {
        let (pairing, _mac) = forward(fixed(b"mac", "from the mac")).await;
        let upstream = Upstream::new(pairing, Some(fixed(b"windows", "from windows")));
        assert_eq!(upstream.targets().await, vec![Target::Image, Target::Text]);
        assert_eq!(upstream.read(Target::Image).await.unwrap(), Some(b"mac".to_vec()));
        assert_eq!(upstream.read(Target::Text).await.unwrap(), Some(b"from the mac".to_vec()));
    }

    #[tokio::test]
    async fn without_a_forward_the_local_clipboard_answers() {
        // A port nobody listens on: what a closed SSH connection leaves behind.
        let (pairing, mac) = forward(fixed(b"mac", "from the mac")).await;
        mac.abort();
        let _ = mac.await;

        let upstream = Upstream::new(pairing.clone(), Some(fixed(b"windows", "from windows")));
        assert_eq!(upstream.read(Target::Image).await.unwrap(), Some(b"windows".to_vec()));

        let alone = Upstream::<Fixed>::new(pairing, None);
        assert_eq!(alone.read(Target::Image).await.unwrap(), None);
        assert!(alone.targets().await.is_empty());
    }

    #[tokio::test]
    async fn an_empty_or_refusing_forward_does_not_fall_back() {
        let (pairing, _mac) = forward(Fixed { image: None, text: None }).await;
        let upstream = Upstream::new(pairing.clone(), Some(fixed(b"windows", "from windows")));
        assert_eq!(upstream.read(Target::Image).await.unwrap(), None);
        assert!(upstream.targets().await.is_empty());

        let wrong = Pairing { token: "stale".into(), ..pairing };
        let upstream = Upstream::new(wrong, Some(fixed(b"windows", "from windows")));
        let err = upstream.read(Target::Image).await.unwrap_err();
        assert!(format!("{err:#}").contains("not authorized"), "{err:#}");
    }
}
