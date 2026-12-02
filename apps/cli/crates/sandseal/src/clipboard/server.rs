//! The host side: one request per connection, over a unix socket in the instance tmp dir or,
//! on macOS, loopback TCP behind a token.
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use super::host::HostClipboard;
use super::{Endpoint, Request, Response, Target};

/// A client that connects and says nothing is not allowed to hold a connection open forever.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Requests are a few words; anything longer is not one, and is not read into memory.
const MAX_LINE: u64 = 256;

/// Where the clipboard comes from. The host implementation shells out to platform tools;
/// tests substitute a fixed one.
pub trait Source: Send + Sync + 'static {
    fn targets(&self) -> impl Future<Output = Vec<Target>> + Send;
    fn read(&self, target: Target) -> impl Future<Output = Result<Option<Vec<u8>>>> + Send;
}

/// A bridge serving the host clipboard, alive until the handle is dropped or aborted.
pub struct Bridge {
    pub endpoint: Endpoint,
    task: JoinHandle<()>,
}

impl Bridge {
    pub fn stop(&self) {
        self.task.abort();
    }
}

/// Starts serving the host clipboard for one sandbox, or explains why it cannot.
///
/// Never fatal: a sandbox without image paste is still a sandbox, so the platform having no
/// clipboard tool the CLI knows, or the listener failing to bind, degrades to "no bridge".
pub fn start(tmp_dir: &Path) -> Option<Bridge> {
    let host = HostClipboard::detect();
    if let Some(host) = &host {
        debug!("clipboard bridge reads the {:?} clipboard", host.platform());
    }
    // In an SSH session the clipboard the user pastes from is on the other end of it.
    if let Some(pairing) = super::upstream::forwarded() {
        debug!("SSH session: the clipboard forwarded to port {} goes first", pairing.port);
        return listen(tmp_dir, super::upstream::Upstream::new(pairing, host));
    }
    let Some(host) = host else {
        debug!("clipboard bridge unavailable: no clipboard reader for this platform");
        return None;
    };
    listen(tmp_dir, host)
}

fn listen<S: Source>(tmp_dir: &Path, source: S) -> Option<Bridge> {
    let started = if cfg!(target_os = "macos") {
        start_tcp(source)
    } else {
        let socket = super::host_socket(tmp_dir);
        bind(&socket).map(|listener| Bridge { endpoint: Endpoint::Socket(socket), task: spawn(listener, source, None) })
    };
    match started {
        Ok(bridge) => Some(bridge),
        Err(err) => {
            warn!("clipboard bridge disabled, image paste will not work in the sandbox: {err:#}");
            None
        }
    }
}

fn start_tcp<S: Source>(source: S) -> Result<Bridge> {
    // Loopback only: the docker runtimes on macOS forward host.docker.internal to it, and
    // nothing off the machine can reach it.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").context("cannot listen on loopback")?;
    listener.set_nonblocking(true)?;
    let listener = TcpListener::from_std(listener)?;
    let port = listener.local_addr()?.port();
    let token = new_token();
    let task = spawn_tcp(listener, source, token.clone());
    Ok(Bridge { endpoint: Endpoint::Tcp { port, token }, task })
}

pub fn new_token() -> String {
    rand::random::<[u8; 32]>().iter().map(|b| format!("{b:02x}")).collect()
}

/// Binds the socket, owner-only: the sandbox runs as the same uid, and nobody else on the
/// machine gets to read the clipboard through it.
pub fn bind(path: &Path) -> Result<UnixListener> {
    if path.exists() {
        std::fs::remove_file(path).with_context(|| format!("cannot replace {}", path.display()))?;
    }
    let listener = UnixListener::bind(path)
        .with_context(|| format!("cannot listen on {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("cannot restrict {}", path.display()))?;
    Ok(listener)
}

/// `token` is for a socket others reach through a forward: the share socket SSH carries to
/// a remote. A sandbox's own socket needs none — only it has the path.
pub fn spawn<S: Source>(listener: UnixListener, source: S, token: Option<String>) -> JoinHandle<()> {
    let source = Arc::new(source);
    let token: Option<Arc<str>> = token.map(Into::into);
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(serve(stream, Arc::clone(&source), token.clone()));
                }
                Err(err) => {
                    debug!("clipboard bridge accept failed: {err}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    })
}

/// Any container on the machine can dial the TCP bridge, so every connection must open
/// with `auth <token>`.
pub fn spawn_tcp<S: Source>(listener: TcpListener, source: S, token: String) -> JoinHandle<()> {
    let source = Arc::new(source);
    let token: Arc<str> = token.into();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(serve(stream, Arc::clone(&source), Some(Arc::clone(&token))));
                }
                Err(err) => {
                    debug!("clipboard bridge accept failed: {err}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    })
}

async fn serve<T, S>(stream: T, source: Arc<S>, token: Option<Arc<str>>)
where
    T: AsyncRead + AsyncWrite + Unpin,
    S: Source,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let request = tokio::time::timeout(REQUEST_TIMEOUT, read_request(&mut reader, token.as_deref())).await;
    let response = match request {
        Ok(Ok(line)) => answer(&line, source.as_ref()).await,
        Ok(Err(why)) => Response::Error(why),
        Err(_) => Response::Error("no request received".to_string()),
    };
    if let Err(err) = writer.write_all(&response.encode()).await {
        debug!("clipboard bridge reply failed: {err}");
    }
    let _ = writer.shutdown().await;
}

/// The request line, after the auth line when a token is required.
async fn read_request<R: AsyncBufRead + Unpin>(reader: &mut R, token: Option<&str>) -> Result<String, String> {
    if let Some(expected) = token {
        let line = read_line(reader).await?;
        let given = line.trim_end_matches(['\r', '\n']).strip_prefix("auth ").unwrap_or("");
        if !same_secret(given.as_bytes(), expected.as_bytes()) {
            return Err("not authorized".to_string());
        }
    }
    read_line(reader).await
}

async fn read_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<String, String> {
    let mut line = String::new();
    reader
        .take(MAX_LINE)
        .read_line(&mut line)
        .await
        .map_err(|err| format!("unreadable request: {err}"))?;
    Ok(line)
}

/// Compares without stopping at the first wrong byte, so the reply time says nothing about
/// how much of a guessed token was right.
fn same_secret(given: &[u8], expected: &[u8]) -> bool {
    given.len() == expected.len() && given.iter().zip(expected).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

async fn answer<S: Source>(line: &str, source: &S) -> Response {
    match Request::parse(line) {
        None => Response::Error(format!("unknown request: {}", line.trim())),
        Some(Request::Targets) => {
            let listing: String = source.targets().await.iter().map(|t| format!("{}\n", t.mime())).collect();
            if listing.is_empty() { Response::None } else { Response::Ok(listing.into_bytes()) }
        }
        Some(Request::Get(target)) => match source.read(target).await {
            Ok(Some(bytes)) => Response::Ok(bytes),
            Ok(None) => Response::None,
            Err(err) => {
                warn!("clipboard read failed: {err:#}");
                Response::Error(format!("{err:#}"))
            }
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A clipboard holding exactly what the test put there.
    pub(crate) struct Fixed {
        pub image: Option<Vec<u8>>,
        pub text: Option<String>,
    }

    impl Source for Fixed {
        async fn targets(&self) -> Vec<Target> {
            let mut targets = Vec::new();
            if self.image.is_some() {
                targets.push(Target::Image);
            }
            if self.text.is_some() {
                targets.push(Target::Text);
            }
            targets
        }

        async fn read(&self, target: Target) -> Result<Option<Vec<u8>>> {
            Ok(match target {
                Target::Image => self.image.clone(),
                Target::Text => self.text.as_ref().map(|t| t.clone().into_bytes()),
            })
        }
    }

    #[tokio::test]
    async fn the_socket_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = super::super::host_socket(dir.path());
        let _listener = bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[tokio::test]
    async fn a_stale_socket_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = super::super::host_socket(dir.path());
        std::fs::write(&path, b"leftover").unwrap();
        assert!(bind(&path).is_ok());
    }

    #[tokio::test]
    async fn targets_list_what_the_clipboard_holds() {
        let both = Fixed { image: Some(vec![1]), text: Some("hi".into()) };
        assert_eq!(answer("targets\n", &both).await, Response::Ok(b"image/png\ntext/plain\n".to_vec()));

        let empty = Fixed { image: None, text: None };
        assert_eq!(answer("targets\n", &empty).await, Response::None);
    }

    #[tokio::test]
    async fn a_missing_kind_is_none_not_an_error() {
        let text_only = Fixed { image: None, text: Some("hi".into()) };
        assert_eq!(answer("get image/png\n", &text_only).await, Response::None);
        assert_eq!(answer("get text/plain\n", &text_only).await, Response::Ok(b"hi".to_vec()));
    }

    async fn tcp_bridge(image: Option<Vec<u8>>) -> (u16, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = spawn_tcp(listener, Fixed { image, text: None }, "s3cret".to_string());
        (port, task)
    }

    async fn ask_tcp(port: u16, message: &[u8]) -> Vec<u8> {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(message).await.unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).await.unwrap();
        reply
    }

    #[tokio::test]
    async fn the_tcp_bridge_answers_whoever_shows_the_token() {
        let (port, _task) = tcp_bridge(Some(b"\x89PNG".to_vec())).await;
        let reply = ask_tcp(port, b"auth s3cret\nget image/png\n").await;
        assert_eq!(reply, Response::Ok(b"\x89PNG".to_vec()).encode());
    }

    #[tokio::test]
    async fn the_tcp_bridge_refuses_everyone_else() {
        let (port, _task) = tcp_bridge(Some(b"\x89PNG".to_vec())).await;
        for message in [&b"get image/png\n"[..], b"auth wrong\nget image/png\n", b"auth s3cre\nget image/png\n"] {
            assert_eq!(ask_tcp(port, message).await, b"error not authorized\n");
        }
    }

    #[test]
    fn tokens_are_long_and_fresh() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn garbage_gets_an_error_line() {
        let empty = Fixed { image: None, text: None };
        assert!(matches!(answer("PUT stuff\n", &empty).await, Response::Error(_)));
    }
}
