//! `sandseal` with no arguments at a terminal: every command in a menu you walk with the arrow
//! keys. The menu only builds the command line — the result is parsed by clap and dispatched like
//! any typed command, so nothing here can drift from what the commands actually accept, and a new
//! command shows up in the menu without touching this module.

mod args;
mod suggest;

use anyhow::Result;
use clap::{Command, CommandFactory};
use dialoguer::Select;
use std::io::IsTerminal;

use crate::cli::Cli;

/// Commands the CLI runs for itself inside the sandbox; nobody picks them from a menu.
const INTERNAL: &[&str] = &["memory"];

/// A person at a terminal on both ends — prompts would hang a script or a pipe.
pub fn is_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Walks the command tree and returns the argv it built, or None when the user quits.
pub async fn run() -> Result<Option<Vec<String>>> {
    let root = Cli::command();
    let mut path: Vec<String> = Vec::new();

    loop {
        let current = descend(&root, &path);
        let entries = entries(current, path.is_empty());

        let labels: Vec<String> = entries.iter().map(|e| e.label.clone()).collect();
        let title = if path.is_empty() {
            "sandseal".to_string()
        } else {
            format!("sandseal {}", path.join(" "))
        };

        let choice = Select::new()
            .with_prompt(format!("{title}  (↑↓ Enter, Esc back)"))
            .items(&labels)
            .default(0)
            .max_length(20)
            .interact_opt()?;

        let Some(index) = choice else {
            // Esc: one level up, or out of the menu from the top.
            if path.pop().is_none() {
                return Ok(None);
            }
            continue;
        };

        match &entries[index].action {
            Action::Quit => return Ok(None),
            Action::Back => {
                path.pop();
            }
            Action::Enter(name) => {
                let next = descend(current, std::slice::from_ref(name));
                path.push(name.clone());
                if has_menu(next) {
                    continue;
                }
                match args::collect(&root, &path).await? {
                    Some(argv) => return Ok(Some(announce(argv))),
                    // Esc while filling in arguments goes back to the list it came from.
                    None => {
                        path.pop();
                    }
                }
            }
            Action::RunHere => match args::collect(&root, &path).await? {
                Some(argv) => return Ok(Some(announce(argv))),
                None => continue,
            },
        }
    }
}

enum Action {
    Enter(String),
    /// The command has subcommands but also runs on its own (`clipboard-share`).
    RunHere,
    Back,
    Quit,
}

struct Entry {
    label: String,
    action: Action,
}

fn entries(cmd: &Command, top: bool) -> Vec<Entry> {
    let subcommands: Vec<&Command> = visible_subcommands(cmd).collect();
    let width = subcommands.iter().map(|c| c.get_name().len()).max().unwrap_or(0);

    let mut entries = Vec::new();
    if !cmd.is_subcommand_required_set() && !top {
        entries.push(Entry {
            label: format!("{:width$}  {}", format!("▶ {}", cmd.get_name()), about(cmd)),
            action: Action::RunHere,
        });
    }
    for sub in subcommands {
        entries.push(Entry {
            label: format!("{:width$}  {}", sub.get_name(), about(sub)),
            action: Action::Enter(sub.get_name().to_string()),
        });
    }
    entries.push(if top {
        Entry { label: "Quit".into(), action: Action::Quit }
    } else {
        Entry { label: "← Back".into(), action: Action::Back }
    });
    entries
}

fn visible_subcommands(cmd: &Command) -> impl Iterator<Item = &Command> {
    cmd.get_subcommands()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help" && !INTERNAL.contains(&c.get_name()))
}

fn has_menu(cmd: &Command) -> bool {
    visible_subcommands(cmd).next().is_some()
}

fn descend<'a>(root: &'a Command, path: &[String]) -> &'a Command {
    path.iter().fold(root, |cmd, name| {
        cmd.find_subcommand(name).expect("menu paths come from the command tree")
    })
}

fn about(cmd: &Command) -> String {
    cmd.get_about().map(|a| a.to_string()).unwrap_or_default()
}

/// The built command, printed so the menu also teaches the command line.
fn announce(argv: Vec<String>) -> Vec<String> {
    let shown: Vec<String> = argv.iter().map(|a| quote(a)).collect();
    println!("  → {}", shown.join(" "));
    argv
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:~@".contains(c)) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_menu_path_resolves() {
        // Walking every visible entry must never hit a subcommand descend() cannot find.
        fn walk(root: &Command, path: &mut Vec<String>) {
            let cmd = descend(root, path);
            for sub in visible_subcommands(cmd) {
                path.push(sub.get_name().to_string());
                walk(root, path);
                path.pop();
            }
        }
        walk(&Cli::command(), &mut Vec::new());
    }

    #[test]
    fn the_top_level_lists_commands_but_not_internal_ones() {
        let root = Cli::command();
        let names: Vec<&str> = visible_subcommands(&root).map(|c| c.get_name()).collect();
        assert!(names.contains(&"start"));
        assert!(names.contains(&"template"));
        assert!(!names.contains(&"memory"));
        assert!(!names.contains(&"clipboard"), "hidden commands stay hidden");
    }

    #[test]
    fn a_command_that_also_runs_alone_offers_to() {
        let root = Cli::command();
        let share = descend(&root, &["clipboard-share".to_string()]);
        assert!(matches!(entries(share, false)[0].action, Action::RunHere));
        let template = descend(&root, &["template".to_string()]);
        assert!(!matches!(entries(template, false)[0].action, Action::RunHere));
    }

    #[test]
    fn quoting_keeps_plain_words_and_wraps_the_rest() {
        assert_eq!(quote("--path"), "--path");
        assert_eq!(quote("acme/node"), "acme/node");
        assert_eq!(quote("two words"), "'two words'");
        assert_eq!(quote("it's"), r"'it'\''s'");
    }
}
