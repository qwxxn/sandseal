use anyhow::Result;
use clap::{Arg, Command};
use dialoguer::{Input, MultiSelect, Select};

use super::{descend, suggest};

const ROOT_FLAGS_FOR: &[&str] = &["start"];

/// Asks for what the command at `path` needs and returns the full argv, or None on Esc.
///
/// Positional arguments are asked one by one (picked from a list where the CLI knows the
/// candidates); optional flags and options of every level are offered together as checkboxes,
/// then each chosen option that takes a value is asked for. Each argument is placed after the
/// command level that defines it, so clap parses the result exactly like a typed command.
pub async fn collect(root: &Command, path: &[String]) -> Result<Option<Vec<String>>> {
    let levels: Vec<&Command> = (0..=path.len()).map(|depth| descend(root, &path[..depth])).collect();
    let mut per_level: Vec<Vec<String>> = vec![Vec::new(); levels.len()];

    // Positionals in their order, the command's own first need.
    for (depth, cmd) in levels.iter().enumerate() {
        for arg in cmd.get_positionals().filter(|a| askable(a)) {
            match positional(path, arg).await? {
                Prompted::Value(v, extra) => {
                    per_level[depth].push(v);
                    per_level[depth].extend(extra);
                }
                Prompted::Skip => {}
                Prompted::Back => return Ok(None),
            }
        }
    }

    // Required options cannot hide behind a checkbox.
    for (depth, cmd) in levels.iter().enumerate() {
        for arg in options(cmd).filter(|a| a.is_required_set()) {
            per_level[depth].push(flag_name(arg));
            per_level[depth].push(value_of(arg)?);
        }
    }

    // What a picked candidate already supplied is not offered again.
    let given: Vec<String> = per_level.iter().flatten().filter(|a| a.starts_with('-')).cloned().collect();
    let optional: Vec<(usize, &Arg)> = levels
        .iter()
        .enumerate()
        // The root's own flag (`--debug`: a shell instead of the agent) only means something to
        // the commands that start a sandbox; everywhere else it is noise in the list.
        .filter(|(depth, _)| *depth > 0 || ROOT_FLAGS_FOR.contains(&path[0].as_str()))
        .flat_map(|(depth, cmd)| options(cmd).filter(|a| !a.is_required_set()).map(move |a| (depth, a)))
        .filter(|(_, a)| !given.contains(&flag_name(a)))
        .collect();

    if !optional.is_empty() {
        let labels: Vec<String> = optional.iter().map(|(_, a)| option_label(a)).collect();
        let Some(chosen) = MultiSelect::new()
            .with_prompt("Options  (Space toggles, Enter runs, Esc back)")
            .items(&labels)
            .max_length(20)
            .interact_opt()?
        else {
            return Ok(None);
        };

        for index in chosen {
            let (depth, arg) = optional[index];
            per_level[depth].push(flag_name(arg));
            if arg.get_action().takes_values() {
                per_level[depth].push(value_of(arg)?);
            }
        }
    }

    let mut argv = vec!["sandseal".to_string()];
    for (depth, values) in per_level.into_iter().enumerate() {
        if depth > 0 {
            argv.push(path[depth - 1].clone());
        }
        argv.extend(values);
    }
    Ok(Some(argv))
}

enum Prompted {
    /// The value, and the arguments it needs to stay unambiguous.
    Value(String, Vec<String>),
    Skip,
    Back,
}

/// Hidden arguments, help and version, and the trailing pass-through list (`start -- <agent
/// args>`) are left to the typed command line.
fn askable(arg: &Arg) -> bool {
    let id = arg.get_id().as_str();
    !arg.is_hide_set() && !arg.is_last_set() && id != "help" && id != "version"
}

fn options(cmd: &Command) -> impl Iterator<Item = &Arg> {
    cmd.get_arguments().filter(|a| !a.is_positional() && askable(a))
}

async fn positional(path: &[String], arg: &Arg) -> Result<Prompted> {
    let name = arg.get_id().as_str();
    let help = arg.get_help().map(|h| h.to_string()).unwrap_or_else(|| name.to_string());

    if let Some(candidates) = suggest::candidates(path, name).await {
        if !candidates.is_empty() {
            let labels: Vec<String> = candidates.iter().map(|c| c.label.clone()).collect();
            return Ok(match Select::new().with_prompt(help).items(&labels).default(0).max_length(20).interact_opt()? {
                Some(i) => Prompted::Value(candidates[i].value.clone(), candidates[i].extra.clone()),
                None => Prompted::Back,
            });
        }
    }

    let default = arg.get_default_values().first().map(|d| d.to_string_lossy().into_owned());
    let required = arg.is_required_set();
    let mut input = Input::<String>::new().with_prompt(help).allow_empty(!required);
    if let Some(default) = default {
        input = input.default(default);
    }
    let value = input.interact_text()?;
    Ok(if value.is_empty() { Prompted::Skip } else { Prompted::Value(value, Vec::new()) })
}

fn value_of(arg: &Arg) -> Result<String> {
    let help = arg.get_help().map(|h| h.to_string()).unwrap_or_else(|| flag_name(arg));
    let possible = arg.get_possible_values();
    if !possible.is_empty() {
        let labels: Vec<String> = possible.iter().map(|p| p.get_name().to_string()).collect();
        let index = Select::new().with_prompt(help).items(&labels).default(0).interact()?;
        return Ok(labels[index].clone());
    }

    let mut input = Input::<String>::new().with_prompt(format!("{}  {help}", flag_name(arg)));
    if let Some(default) = arg.get_default_values().first() {
        input = input.default(default.to_string_lossy().into_owned());
    }
    Ok(input.interact_text()?)
}

fn flag_name(arg: &Arg) -> String {
    match (arg.get_long(), arg.get_short()) {
        (Some(long), _) => format!("--{long}"),
        (None, Some(short)) => format!("-{short}"),
        (None, None) => arg.get_id().to_string(),
    }
}

fn option_label(arg: &Arg) -> String {
    let mut name = flag_name(arg);
    if arg.get_action().takes_values() {
        name.push_str(" <value>");
    }
    let help = arg.get_help().map(|h| h.to_string()).unwrap_or_default();
    format!("{name:22}  {help}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::{CommandFactory, Parser};

    #[test]
    fn trailing_agent_args_are_not_asked_for() {
        let root = Cli::command();
        let start = descend(&root, &["start".to_string()]);
        let asked: Vec<&str> = start.get_positionals().filter(|a| askable(a)).map(|a| a.get_id().as_str()).collect();
        assert_eq!(asked, ["path"]);
    }

    #[test]
    fn options_are_named_the_way_they_are_typed() {
        let root = Cli::command();
        let apply = descend(&root, &["template".to_string(), "apply".to_string()]);
        let names: Vec<String> = options(apply).map(flag_name).collect();
        assert!(names.contains(&"--as-profile".to_string()), "{names:?}");
        assert!(names.contains(&"--scope".to_string()), "{names:?}");
        assert!(!names.iter().any(|n| n == "--help"));
    }

    #[test]
    fn a_built_command_line_parses() {
        // The shape collect() produces: each level's arguments right after that level's name.
        let argv = ["sandseal", "template", "--path", ".", "apply", "node", "--scope", "curated"];
        assert!(Cli::try_parse_from(argv).is_ok());
    }
}
