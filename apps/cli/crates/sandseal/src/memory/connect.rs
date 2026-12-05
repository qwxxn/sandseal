//! Memory for a `sandseal start`, and what happens when there is none.
//!
//! Someone who never logged in has no memory to miss, and an account without it neither: the
//! start goes on with a line in the log. But a stored login that stopped working, or a server
//! that does not answer, means memory the user counts on is gone — an agent that silently
//! recalls nothing and saves nothing for a whole session. So that stops the start at a
//! terminal and asks; without one it says so loudly and goes on.

use anyhow::{bail, Result};
use std::path::Path;

use super::session::{self, MemorySession, Missing, Unavailable};

#[derive(Debug, PartialEq)]
enum Choice {
    LogIn,
    Retry,
    WithoutMemory,
    Cancel,
}

impl Choice {
    fn label(&self) -> &'static str {
        match self {
            Choice::LogIn => "Log in and try again",
            Choice::Retry => "Try again",
            Choice::WithoutMemory => "Start without memory",
            Choice::Cancel => "Don't start",
        }
    }
}

fn choices(kind: Missing) -> Vec<Choice> {
    let retry = if kind == Missing::Login { Choice::LogIn } else { Choice::Retry };
    vec![retry, Choice::WithoutMemory, Choice::Cancel]
}

pub async fn connect(
    api_url: Option<&str>,
    project_dir: &Path,
    instance_name: &str,
    project_override: Option<&str>,
    org_report: &serde_json::Value,
    interactive: bool,
) -> Result<Option<MemorySession>> {
    loop {
        let Unavailable { kind, reason } =
            match session::open(api_url, project_dir, instance_name, project_override, org_report).await {
                Ok(session) => return Ok(Some(session)),
                Err(unavailable) => unavailable,
            };

        if !kind.is_surprise() {
            tracing::info!("memory unavailable: {reason}");
            return Ok(None);
        }

        eprintln!();
        eprintln!("  ! Memory is not connected: {reason}");
        eprintln!("    Without it the agent recalls nothing and saves nothing this session.");
        if !interactive {
            eprintln!("    Starting without memory.");
            eprintln!();
            return Ok(None);
        }
        eprintln!();

        let options = choices(kind);
        let labels: Vec<&str> = options.iter().map(Choice::label).collect();
        let picked = dialoguer::Select::new()
            .with_prompt("Start anyway?")
            .items(&labels)
            .default(0)
            .interact_opt()?;
        match picked.map(|i| &options[i]).unwrap_or(&Choice::Cancel) {
            Choice::LogIn => {
                crate::auth::device_flow::login(api_url).await?;
                crate::crypto::keys::ensure_identity()?;
            }
            Choice::Retry => {}
            Choice::WithoutMemory => return Ok(None),
            Choice::Cancel => bail!("not started — memory is not connected"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_login_offers_to_log_in_and_a_failed_server_to_try_again() {
        assert_eq!(choices(Missing::Login), vec![Choice::LogIn, Choice::WithoutMemory, Choice::Cancel]);
        assert_eq!(choices(Missing::Server), vec![Choice::Retry, Choice::WithoutMemory, Choice::Cancel]);
    }

    #[test]
    fn only_memory_one_counts_on_is_worth_asking_about() {
        assert!(Missing::Login.is_surprise());
        assert!(Missing::Server.is_surprise());
        assert!(!Missing::NoLogin.is_surprise());
        assert!(!Missing::NoMemory.is_surprise());
    }
}
