//! The last answer the server gave for each set of remotes, so a sandbox started offline gets
//! the organization's configuration it had the last time it was online — including "no
//! organization", so an offline start does not warn about something that never applied.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::config::OrgConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Unix seconds.
    pub fetched_at: u64,
    pub config: Option<OrgConfig>,
}

#[derive(Default, Serialize, Deserialize)]
struct Cache {
    entries: BTreeMap<String, Entry>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join(".sandseal/org-cache.json")
}

/// The remotes identify the answer: the same repository cloned twice shares it.
pub fn key(remotes: &[String]) -> String {
    remotes.join(" ")
}

fn read(home: &Path) -> Cache {
    // A missing or damaged cache is an empty one; it is rebuilt on the next online start.
    std::fs::read_to_string(path(home))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn load(home: &Path, key: &str) -> Option<Entry> {
    read(home).entries.remove(key)
}

pub fn store(home: &Path, key: &str, entry: Entry) -> Result<()> {
    let mut cache = read(home);
    cache.entries.insert(key.to_string(), entry);

    let target = path(home);
    let dir = target.parent().expect("the cache lives in ~/.sandseal");
    std::fs::create_dir_all(dir)?;
    // Written beside and renamed over, so two sandboxes starting at once never read half a file.
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, &cache)?;
    tmp.persist(&target).context("failed to write the organization cache")?;
    Ok(())
}

/// On logout: what applied to one account must not keep applying with no account at all.
pub fn clear(home: &Path) -> Result<()> {
    match std::fs::remove_file(path(home)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(err).context("failed to remove the organization cache")
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_and_clear() {
        let home = tempfile::tempdir().unwrap();
        let key = key(&["gitlab.com/acme/app".to_string()]);
        assert!(load(home.path(), &key).is_none());

        store(home.path(), &key, Entry { fetched_at: 7, config: None }).unwrap();
        store(home.path(), "other", Entry { fetched_at: 8, config: None }).unwrap();
        assert_eq!(load(home.path(), &key).unwrap().fetched_at, 7);
        assert_eq!(load(home.path(), "other").unwrap().fetched_at, 8);

        clear(home.path()).unwrap();
        assert!(load(home.path(), &key).is_none());
        clear(home.path()).unwrap();
    }

    #[test]
    fn a_damaged_file_reads_as_empty() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".sandseal")).unwrap();
        std::fs::write(path(home.path()), "{ not json").unwrap();
        assert!(load(home.path(), "x").is_none());
        store(home.path(), "x", Entry { fetched_at: 1, config: None }).unwrap();
        assert!(load(home.path(), "x").is_some());
    }
}
