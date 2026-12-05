use std::path::Path;
use std::time::Duration;

use serde_json::json;

/// Per-session memory credential, obtained on the host at `sandseal start`.
///
/// Never required: the free tier has no memory, and an unreachable backend must not stop a
/// sandbox from starting. A failure means "this session has no memory"; whether to start
/// that way anyway is the user's call when they expected memory (`super::connect`).
pub struct MemorySession {
    pub id: String,
    pub token: String,
    /// Resolved here so the container is told exactly the backend the host talked to.
    pub api_url: String,
    /// Slug of the organization the project belongs to, by its git remote: where the agent is
    /// told work notes go. The server decides whether the user may write there.
    pub org: Option<String>,
}

const TIMEOUT: Duration = Duration::from_secs(10);

/// Why a session has no memory.
pub struct Unavailable {
    pub kind: Missing,
    /// For a person: what failed and what to do about it.
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Missing {
    /// Never logged in: the free tier, which has no memory to miss.
    NoLogin,
    /// This account has no memory.
    NoMemory,
    /// A login is stored but does not work: expired, unreadable, or rejected by the server.
    Login,
    /// The server is unreachable or failed.
    Server,
}

impl Missing {
    /// Whether the user expected memory, so its absence is worth stopping for.
    pub fn is_surprise(self) -> bool {
        matches!(self, Missing::Login | Missing::Server)
    }
}

fn unavailable(kind: Missing, reason: impl Into<String>) -> Unavailable {
    Unavailable { kind, reason: reason.into() }
}

/// `org_report` rides along for the organization's audit log: the project's remotes and the
/// organization configuration this CLI applied (`crate::org::config::Resolution::report`).
/// `start` decides what a failure means (`super::connect`); here it is only explained.
pub async fn open(
    api_url: Option<&str>,
    project_dir: &Path,
    instance_name: &str,
    project_override: Option<&str>,
    org_report: &serde_json::Value,
) -> Result<MemorySession, Unavailable> {
    let token = match crate::auth::token::load_token() {
        Ok(Some(token)) if !token.is_expired() => token,
        Ok(Some(_)) => return Err(unavailable(Missing::Login, "the login expired — run `sandseal login`")),
        Ok(None) => return Err(unavailable(Missing::NoLogin, "not logged in — run `sandseal login`")),
        Err(err) => return Err(unavailable(Missing::Login, format!("cannot read the stored login ({err})"))),
    };

    let base = crate::cli::resolve_api_url(api_url).trim_end_matches('/');
    request(&token.access_token, base, project_dir, instance_name, project_override, org_report).await
}

/// Every reason here is what the user is told — "memory unavailable" alone is what this was
/// before.
async fn request(
    access_token: &str,
    base: &str,
    project_dir: &Path,
    instance_name: &str,
    project_override: Option<&str>,
    org_report: &serde_json::Value,
) -> Result<MemorySession, Unavailable> {
    let server = |reason: String| unavailable(Missing::Server, reason);
    let project_name = project_name(project_dir, project_override).map_err(|r| server(r.to_string()))?;

    let mut payload = json!({
        "projectName": project_name,
        "projectDir": project_dir.to_string_lossy(),
        "instanceName": instance_name,
    });
    if let (Some(fields), Some(extra)) = (payload.as_object_mut(), org_report.as_object()) {
        fields.extend(extra.clone());
    }

    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|err| server(format!("cannot build an HTTP client ({err})")))?;

    let response = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(access_token)
        .json(&payload)
        .send()
        .await;

    let body: serde_json::Value = match response {
        Ok(resp) if resp.status().is_success() => resp
            .json()
            .await
            .map_err(|err| server(format!("{base} returned invalid JSON ({err})")))?,
        // Named separately because it is the one failure a stored token can cause
        // while still looking valid locally: a token signed by another backend
        // verifies nowhere else, which is exactly what a dev login looks like
        // from production.
        Ok(resp) if resp.status() == reqwest::StatusCode::UNAUTHORIZED => {
            return Err(unavailable(Missing::Login, format!("{base} rejected the login — run `sandseal login`")))
        }
        Ok(resp) => return Err(server(format!("{base} returned {}", resp.status()))),
        Err(err) => return Err(server(format!("{base} is unreachable ({err})"))),
    };

    // A backend without memory configured returns a session but no credential. That is a
    // valid answer, not an error.
    let memory_token = body
        .get("memoryToken")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| unavailable(Missing::NoMemory, "this account has no memory"))?;
    let id = body
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| server("the session response carried no id".into()))?;

    Ok(MemorySession {
        id: id.to_string(),
        token: memory_token.to_string(),
        api_url: base.to_string(),
        org: None,
    })
}

/// Which slice of memory this session writes to.
///
/// The directory name is a guess, and a bad one whenever a sandbox spans several projects: it
/// files everything under the parent directory, and the same project opened from elsewhere
/// lands somewhere else again. `memory.project` is how you say what this sandbox actually is,
/// so it wins outright.
fn project_name(project_dir: &Path, project_override: Option<&str>) -> Result<String, String> {
    if let Some(name) = project_override.map(str::trim).filter(|name| !name.is_empty()) {
        return Ok(name.to_string());
    }

    Ok(project_dir
        .file_name()
        .ok_or("the project directory has no name")?
        .to_string_lossy()
        .to_string())
}

/// Ends the session, which revokes the credential immediately — the whole reason it is
/// database-backed rather than signed. Best-effort: an unreachable backend leaves the session
/// marked running and it expires by other means, but the sandbox must still shut down cleanly.
pub async fn close(api_url: Option<&str>, session_id: &str) {
    let Ok(Some(token)) = crate::auth::token::load_token() else { return };
    let base = crate::cli::resolve_api_url(api_url).trim_end_matches('/');

    let Ok(client) = reqwest::Client::builder().timeout(TIMEOUT).build() else { return };
    let result = client
        .patch(format!("{base}/api/sessions/{session_id}"))
        .bearer_auth(&token.access_token)
        .json(&json!({ "status": "stopped" }))
        .send()
        .await;

    match result {
        Ok(resp) if resp.status().is_success() => tracing::debug!("memory session {session_id} closed"),
        Ok(resp) => tracing::debug!("closing memory session returned {}", resp.status()),
        Err(err) => tracing::debug!("closing memory session failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers exactly one request with a canned response, then goes away.
    async fn stub(status_line: &'static str, body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });
        format!("http://{addr}")
    }

    async fn call(base: &str) -> Result<MemorySession, Unavailable> {
        request("token", base, Path::new("/tmp/demo-project"), "agent-1", None, &json!({})).await
    }

    #[test]
    fn the_directory_name_is_only_the_fallback() {
        assert_eq!(project_name(Path::new("/home/me/development"), None).unwrap(), "development");
        assert_eq!(
            project_name(Path::new("/home/me/development"), Some("popitchiweb")).unwrap(),
            "popitchiweb"
        );
    }

    #[test]
    fn a_blank_override_is_not_an_override() {
        // `"memory": { "project": "" }` is someone clearing the key, not asking for a
        // nameless project — the server would reject the empty string anyway.
        assert_eq!(project_name(Path::new("/home/me/demo"), Some("  ")).unwrap(), "demo");
        assert_eq!(project_name(Path::new("/home/me/demo"), Some(" api ")).unwrap(), "api");
    }

    /// Not `unwrap_err`: that needs `MemorySession: Debug`, and a struct holding a
    /// live credential has no business being printable.
    fn reason(result: Result<MemorySession, Unavailable>) -> (Missing, String) {
        match result {
            Ok(_) => panic!("expected the session to fail"),
            Err(u) => (u.kind, u.reason),
        }
    }

    #[tokio::test]
    async fn a_rejected_login_says_which_backend_and_what_to_do() {
        let base = stub("401 Unauthorized", r#"{"error":"unauthorized"}"#).await;
        let (kind, err) = reason(call(&base).await);
        assert_eq!(kind, Missing::Login);
        // The failure a stored token causes while still looking valid locally.
        assert!(err.contains("rejected the login"), "{err}");
        assert!(err.contains("sandseal login"), "{err}");
        assert!(err.contains(&base), "{err}");
    }

    #[tokio::test]
    async fn a_session_without_a_credential_is_reported_as_no_memory() {
        let base = stub("200 OK", r#"{"id":"sess_1"}"#).await;
        let (kind, err) = reason(call(&base).await);
        assert_eq!(kind, Missing::NoMemory);
        assert!(!kind.is_surprise(), "an account without memory has nothing to miss");
        assert!(err.contains("no memory"), "{err}");
    }

    #[tokio::test]
    async fn other_failures_carry_the_status() {
        let base = stub("503 Service Unavailable", r#"{}"#).await;
        let (kind, err) = reason(call(&base).await);
        assert_eq!(kind, Missing::Server);
        assert!(err.contains("503"), "{err}");
    }

    #[tokio::test]
    async fn an_unreachable_backend_says_so_instead_of_a_bare_status() {
        // Nothing is listening on this port.
        let (kind, err) = reason(call("http://127.0.0.1:1").await);
        assert!(kind.is_surprise());
        assert!(err.contains("unreachable"), "{err}");
    }

    #[tokio::test]
    async fn a_complete_response_yields_the_session() {
        let base = stub("200 OK", r#"{"id":"sess_1","memoryToken":"mem_abc"}"#).await;
        let Ok(session) = call(&base).await else { panic!("expected a session") };
        assert_eq!(session.id, "sess_1");
        assert_eq!(session.token, "mem_abc");
        assert_eq!(session.api_url, base);
    }
}
