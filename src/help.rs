//! `trine help [COMMAND or CODE]`, and `--help` after any command.
//!
//! The text is the documentation itself (docs/CLI.md, docs/AGENTS.md), so the two can't differ.

const CLI: &str = include_str!("../docs/CLI.md");
const AGENTS: &str = include_str!("../docs/AGENTS.md");

/// What the arguments ask help on: None if they don't, "" for the summary
pub fn asked(args: &[String]) -> Option<&str> {
    // (after `--` they are the program's own)
    let own: Vec<&str> = args.iter().map(|a| a.as_str()).take_while(|a| *a != "--").collect();
    match own.first() {
        Some(&"help") => Some(own.get(1).copied().unwrap_or("")),
        Some(&("--help" | "-h")) => Some(""),
        Some(_) if own[1..].iter().any(|a| matches!(*a, "--help" | "-h")) => Some(own[0]),
        _ => None,
    }
}

/// Markdown for a terminal: no backticks or link targets
fn plain(text: &str) -> String {
    text.replace("\\|", "|").replace('`', "")
}

fn command(name: &str) -> Option<String> {
    let start = format!("### `trine {}`", name);
    let mut lines = CLI.lines().skip_while(|l| *l != start);
    lines.next()?;
    let body: Vec<&str> = lines.take_while(|l| !l.starts_with('#')).collect();
    Some(plain(body.join("\n").trim()))
}

/// The codes with what each means and what to do, from the table in AGENTS.md
fn codes() -> Vec<(String, String, String)> {
    AGENTS
        .lines()
        .skip_while(|l| *l != "## Codes")
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .filter_map(|l| {
            let cells: Vec<&str> = l.strip_prefix("| `")?.trim_end_matches(" |").split(" | ").collect();
            let [code, meaning, fix] = cells[..] else { return None };
            Some((code.split('`').next()?.to_string(), plain(meaning), plain(fix)))
        })
        .collect()
}

pub fn show(topic: &str, usage: &str) -> Result<String, String> {
    if topic.is_empty() {
        return Ok(format!("{}\nhelp:\n  trine help <command>    more about one of these\n  trine help <code>       what an error code means, such as unknown-name", usage));
    }
    if let Some(t) = command(topic) {
        return Ok(t);
    }
    let codes = codes();
    if let Some((c, meaning, fix)) = codes.iter().find(|(c, ..)| c == topic) {
        return Ok(format!("{}: {}\nfix: {}", c, meaning, fix));
    }
    let names = CLI.lines().filter_map(|l| l.strip_prefix("### `trine ")).map(|l| l.trim_end_matches('`')).chain(codes.iter().map(|(c, ..)| c.as_str()));
    let near = names.map(|n| (crate::types::edit_distance(n, topic), n)).min().filter(|(d, n)| *d <= 2 && *d < n.len()).map(|(_, n)| format!(" (did you mean `{}`?)", n));
    Err(format!("no command or error code `{}`{}: `trine help` lists the commands", topic, near.unwrap_or_default()))
}
