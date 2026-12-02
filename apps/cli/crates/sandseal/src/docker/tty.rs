//! Terminal-size propagation to the sandbox container.
//!
//! `docker attach` only sets the container TTY size once and ignores later
//! SIGWINCH events (moby/moby#33794), so we push every resize to the daemon
//! ourselves via the `ContainerResize` API. The kernel then delivers SIGWINCH
//! to the agent (PID 1) which re-renders at the new size.

use std::io::IsTerminal;
use std::os::unix::io::AsRawFd;

use bollard::query_parameters::ResizeContainerTTYOptionsBuilder;
use bollard::Docker;
use tracing::debug;

/// Read the controlling terminal size as `(rows, cols)` via TIOCGWINSZ on stdin.
/// Returns `None` when stdin is not a TTY or the ioctl yields a zero size.
pub fn host_terminal_size() -> Option<(u16, u16)> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    let fd = std::io::stdin().as_raw_fd();
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_row > 0 && ws.ws_col > 0 {
            return Some((ws.ws_row, ws.ws_col));
        }
    }
    None
}

/// Connect to the local Docker daemon, honouring `DOCKER_HOST` / contexts.
/// Returns `None` (with a debug log) on failure — resize is best-effort and
/// must never prevent a session from starting.
pub fn connect() -> Option<Docker> {
    let connected = match context_socket() {
        Some(socket) => Docker::connect_with_socket(&socket, 120, bollard::API_DEFAULT_VERSION),
        None => Docker::connect_with_local_defaults(),
    };
    match connected {
        Ok(docker) => Some(docker),
        Err(e) => {
            debug!("docker API connect failed, terminal resize disabled: {e}");
            None
        }
    }
}

/// The socket of the active docker context. bollard only reads `DOCKER_HOST` and otherwise
/// assumes /var/run/docker.sock, while Colima (and OrbStack without its symlink) register
/// their daemon as a docker context, which the docker CLI follows — so the CLI would work
/// and resize would not.
fn context_socket() -> Option<String> {
    if std::env::var_os("DOCKER_HOST").is_some() {
        return None;
    }
    let out = std::process::Command::new("docker")
        .args(["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    unix_socket(&String::from_utf8_lossy(&out.stdout))
}

/// Only a unix socket: a context pointing at tcp:// or ssh:// is left to the defaults.
fn unix_socket(endpoint: &str) -> Option<String> {
    let endpoint = endpoint.trim();
    endpoint.starts_with("unix://").then(|| endpoint.to_string())
}

/// Push a new TTY size to the container. Errors are swallowed: a failed resize
/// must not tear down the session.
pub async fn resize(docker: &Docker, container: &str, rows: u16, cols: u16) {
    let opts = ResizeContainerTTYOptionsBuilder::new()
        .h(rows as i32)
        .w(cols as i32)
        .build();
    if let Err(e) = docker.resize_container_tty(container, opts).await {
        debug!("container resize to {rows}x{cols} failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_colima_context_resolves_to_its_socket() {
        assert_eq!(
            super::unix_socket("unix:///Users/me/.colima/default/docker.sock\n"),
            Some("unix:///Users/me/.colima/default/docker.sock".to_string())
        );
        assert_eq!(super::unix_socket("ssh://me@host"), None);
        assert_eq!(super::unix_socket(""), None);
    }
}
