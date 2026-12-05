//! Settings split into items a person can tick: a scalar, one list entry, one map entry.
//! `sandseal publish` picks from the user's setup this way and `template apply` from a template.

use serde_json::{json, Value};

/// Keys that steer the merge or describe a file; never settings to pick.
const META: [&str; 4] = ["$schema", "description", "root", "$replace"];

/// Objects that only make sense whole: `workspace.readwrite` without its `dir` is invalid, and
/// `hooks.setup` is one script.
const ATOMIC: [&[&str]; 2] = [&["workspace"], &["hooks", "setup"]];

#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Key(String),
    /// An entry of a list.
    Item,
}

/// Every item of `value`, in the file's order.
pub fn leaves(value: &Value) -> Vec<(Vec<Seg>, Value)> {
    let mut out = Vec::new();
    walk(value, &mut Vec::new(), &mut out);
    out
}

fn walk(value: &Value, path: &mut Vec<Seg>, out: &mut Vec<(Vec<Seg>, Value)>) {
    let atomic = ATOMIC.iter().any(|whole| *whole == keys(path).as_slice());
    match value {
        Value::Object(map) if !atomic => {
            for (key, child) in map {
                if path.is_empty() && META.contains(&key.as_str()) {
                    continue;
                }
                path.push(Seg::Key(key.clone()));
                walk(child, path, out);
                path.pop();
            }
        }
        Value::Array(items) => {
            for item in items {
                let mut entry = path.clone();
                entry.push(Seg::Item);
                out.push((entry, item.clone()));
            }
        }
        other => out.push((path.clone(), other.clone())),
    }
}

/// The object keys of a path, without its list entries.
pub fn keys(path: &[Seg]) -> Vec<&str> {
    path.iter()
        .filter_map(|s| match s {
            Seg::Key(k) => Some(k.as_str()),
            Seg::Item => None,
        })
        .collect()
}

/// The value at an object path; a path through a list entry has none.
pub fn get<'a>(value: &'a Value, path: &[Seg]) -> Option<&'a Value> {
    path.iter().try_fold(value, |current, seg| match seg {
        Seg::Key(key) => current.get(key),
        Seg::Item => None,
    })
}

/// Whether `layer` sets this item: holds the entry in its list, or the same value at the path.
pub fn contains(layer: &Value, path: &[Seg], value: &Value) -> bool {
    match path.split_last() {
        Some((Seg::Item, parent)) => get(layer, parent).and_then(Value::as_array).is_some_and(|items| items.contains(value)),
        _ => get(layer, path) == Some(value),
    }
}

/// Puts an item back into settings: list entries are appended, objects made on the way.
pub fn insert(target: &mut Value, path: &[Seg], value: Value) {
    match path.split_first() {
        None => *target = value,
        Some((Seg::Item, _)) => {
            if !target.is_array() {
                *target = json!([]);
            }
            target.as_array_mut().expect("just made an array").push(value);
        }
        Some((Seg::Key(key), rest)) => {
            if !target.is_object() {
                *target = json!({});
            }
            let child = target
                .as_object_mut()
                .expect("just made an object")
                .entry(key.clone())
                .or_insert(Value::Null);
            insert(child, rest, value);
        }
    }
}

/// `dependencies[] jq`, `files.include["/srv/data"] = ~/data`, `environment.TOKEN = sk_l…`.
/// Environment values are masked: the list is on screen, maybe in a recording.
pub fn label(path: &[Seg], value: &Value) -> String {
    let mut name = String::new();
    for seg in path {
        match seg {
            Seg::Item => name.push_str("[]"),
            Seg::Key(key) if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(key);
            }
            Seg::Key(key) => name.push_str(&format!("[{key:?}]")),
        }
    }

    let environment = matches!(path.first(), Some(Seg::Key(k)) if k == "environment");
    let shown = match value {
        Value::String(s) if environment => mask(s),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let shown = truncate(&shown, 60);
    if matches!(path.last(), Some(Seg::Item)) {
        format!("{name} {shown}")
    } else {
        format!("{name} = {shown}")
    }
}

pub fn mask(secret: &str) -> String {
    if secret.chars().count() > 8 {
        format!("{}…", secret.chars().take(4).collect::<String>())
    } else {
        "****".to_string()
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        format!("{}…", text.chars().take(max - 1).collect::<String>())
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_rebuilds_settings() {
        let settings = json!({
            "$schema": "x",
            "dependencies": ["jq", "git"],
            "files": { "include": { "/srv/data": "~/data" } },
            "workspace": { "dir": "/w", "readwrite": true },
            "hooks": { "setup": { "script": "s.sh" }, "prestart": [{ "script": "p.sh" }] }
        });
        let items = leaves(&settings);
        let labels: Vec<String> = items.iter().map(|(p, v)| label(p, v)).collect();
        assert_eq!(
            labels,
            vec![
                "dependencies[] jq",
                "dependencies[] git",
                r#"files.include["/srv/data"] = ~/data"#,
                r#"workspace = {"dir":"/w","readwrite":true}"#,
                r#"hooks.setup = {"script":"s.sh"}"#,
                r#"hooks.prestart[] {"script":"p.sh"}"#,
            ]
        );

        let mut rebuilt = json!({});
        for (path, value) in items {
            insert(&mut rebuilt, &path, value);
        }
        let mut expected = settings.clone();
        expected.as_object_mut().unwrap().remove("$schema");
        assert_eq!(rebuilt, expected);
    }

    #[test]
    fn masks_environment_values() {
        let path = vec![Seg::Key("environment".into()), Seg::Key("TOKEN".into())];
        assert_eq!(label(&path, &json!("sk_live_123456")), "environment.TOKEN = sk_l…");
        assert_eq!(label(&path, &json!("short")), "environment.TOKEN = ****");
    }
}
