//! A project belongs to an organization through its git remotes. They are reduced to
//! `host/path` here, before they leave the machine: an https remote can carry a token
//! (`https://oauth2:glpat-…@gitlab.com/…`), and the server only needs the host and the path.
//! The web app normalizes the same way (`apps/web/src/lib/orgs/remotes.ts`).

use std::path::Path;
use std::process::Command;

/// Every remote of the repository the project is in, normalized, sorted, without duplicates.
/// Not a git repository, no git, no remotes: an empty list, and no organization applies.
pub fn project_remotes(project_dir: &Path) -> Vec<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(project_dir)
        .args(["config", "--get-regexp", r"^remote\..*\.url$"])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let mut remotes: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, url)| url))
        .filter_map(normalize)
        .collect();
    remotes.sort();
    remotes.dedup();
    remotes
}

/// `https://user:token@GitLab.com:443/acme/app.git`, `git@gitlab.com:acme/app` →
/// `gitlab.com/acme/app`. A local path is no remote anyone shares, so it gives None.
pub fn normalize(raw: &str) -> Option<String> {
    let url = raw.trim();

    let joined = if let Some(index) = url.find("://") {
        let scheme = &url[..index];
        if scheme.is_empty() || scheme.eq_ignore_ascii_case("file") {
            return None;
        }
        let rest = &url[index + 3..];
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap_or(authority);
        let host = match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => host,
        };
        format!("{host}/{path}")
    } else {
        // scp-like `[user@]host:path`
        let (before, path) = url.split_once(':')?;
        if before.contains(['/', '\\']) || path.starts_with("//") {
            return None;
        }
        let host = before.rsplit('@').next()?;
        if host.len() < 2 {
            return None;
        }
        format!("{host}/{path}")
    };

    tidy(&joined)
}

fn tidy(value: &str) -> Option<String> {
    let mut result = value.to_lowercase();
    while result.contains("//") {
        result = result.replace("//", "/");
    }
    let result = result.trim_matches('/');
    let result = result.strip_suffix(".git").unwrap_or(result).trim_end_matches('/');
    let (host, path) = result.split_once('/')?;
    (!host.is_empty() && !path.is_empty()).then(|| result.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_reduce_to_host_and_path() {
        // The same cases as apps/web/src/lib/orgs/__tests__/remotes.test.ts.
        let cases = [
            ("https://gitlab.com/acme/app.git", "gitlab.com/acme/app"),
            ("https://oauth2:glpat-secret@GitLab.com:443/Acme/App.git", "gitlab.com/acme/app"),
            ("git@github.com:acme/app.git", "github.com/acme/app"),
            ("github.com:acme/app", "github.com/acme/app"),
            ("ssh://git@gitlab.example.com:2222/acme/team/app.git", "gitlab.example.com/acme/team/app"),
            ("https://gitlab.com/acme/app/", "gitlab.com/acme/app"),
        ];
        for (raw, expected) in cases {
            assert_eq!(normalize(raw).as_deref(), Some(expected), "{raw}");
        }
    }

    #[test]
    fn local_paths_name_no_remote() {
        for raw in ["/srv/git/app.git", "../app", "file:///srv/git/app", r"C:\repos\app", "https://gitlab.com"] {
            assert_eq!(normalize(raw), None, "{raw}");
        }
    }

    #[test]
    fn a_token_in_the_url_never_survives() {
        let normalized = normalize("https://oauth2:glpat-secret@gitlab.com/acme/app.git").unwrap();
        assert!(!normalized.contains("glpat"));
    }

    #[test]
    fn remotes_are_read_from_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success());
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "git@github.com:me/app.git"]);
        git(&["remote", "add", "upstream", "https://gitlab.com/acme/app.git"]);
        std::fs::create_dir(dir.path().join("pkg")).unwrap();

        // A project inside the repository sees the repository's remotes.
        assert_eq!(project_remotes(&dir.path().join("pkg")), ["github.com/me/app", "gitlab.com/acme/app"]);
    }

    #[test]
    fn a_directory_outside_git_has_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(project_remotes(dir.path()).is_empty());
    }
}
