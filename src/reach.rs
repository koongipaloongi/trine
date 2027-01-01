//! What a package's code can reach, for `trine update` (docs/PACKAGES.md): an update that wants
//! more than the version before says so.
//!
//! It is read from the names the code uses, without running or type-checking it. Every way out of a
//! Trine program is a built-in function or an `extern fn`, so a name that isn't there can't be
//! reached; one that is there may still need a permission the program was never given.

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

/// (what, the functions that do it)
const WAYS: &[(&str, &[&str])] = &[
    ("the network", &["tcp_connect", "tcp_send", "tcp_read_line", "tcp_read_all", "http", "net", "http_get", "http_post"]),
    ("other programs", &["run", "run_input"]),
    ("Python", &["py_start", "python", "py_call", "py_import", "py_rpc", "py_object", "py_value"]),
    ("a database", &["db_open", "open_db", "db_run"]),
    ("visitors, as a server", &["web_listen", "listen", "web_next", "web_reply", "web_file"]),
    ("files", &["dir", "subdir", "read_file", "list_dir", "open_lines", "next_line", "read_lines", "each_line"]),
    ("writing files", &["write_file", "append_file"]),
    ("environment variables", &["env"]),
    ("the program's arguments or input", &["args", "read_line", "read_all", "stdin_lines"]),
];

/// What the code in a folder can reach, each with an example: `the network` -> `http in lib.tr`
pub fn of(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        // (a link isn't followed: a package can't use what is outside it, and it could be a loop)
        let Ok(kind) = e.file_type() else { continue };
        let p = e.path();
        if kind.is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
            walk(root, &p, out);
        } else if kind.is_file() && p.extension().map_or(false, |x| x == "tr") {
            let shown = p.strip_prefix(root).unwrap_or(&p).display().to_string().replace('\\', "/");
            match std::fs::read_to_string(&p).ok().and_then(|src| file(&src)) {
                Some(found) => {
                    for (what, how) in found {
                        out.entry(what).or_insert_with(|| format!("`{}` in {}", how, shown));
                    }
                }
                None => {
                    out.entry("code that can't be read".into()).or_insert_with(|| shown.clone());
                }
            }
        }
    }
}

fn file(src: &str) -> Option<Vec<(String, String)>> {
    let raw = crate::parser::parse_raw(crate::lexer::lex(src).ok()?, src).ok()?;
    let modules: HashSet<String> = raw.imports.iter().map(|i| i.alias.clone().unwrap_or_else(|| Path::new(&i.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())).collect();
    let fns = || raw.prog.items.iter().filter_map(|it| if let Item::Fn(f) = it { Some(f) } else { None });
    let own: HashSet<&str> = fns().map(|f| f.name.as_str()).collect();
    let mut out = vec![];
    let mut used = BTreeSet::new();
    for f in fns() {
        if crate::parser::test_name(&f.name).is_some() {
            continue; // (tests don't run in the programs that use the package)
        }
        if let FnOrigin::Extern { symbol, lib } = &f.origin {
            if !crate::ffi::is_pure(symbol, lib.as_deref()) {
                out.push((format!("the C function {}", symbol), format!("extern fn {}", f.name)));
            }
            continue;
        }
        used.extend(crate::graph::free_names(f));
        // `x.f(y)` is `f(x, y)`, unless x is an imported file
        crate::isolation::visit_block(&f.body, &mut |e| {
            if let ExprKind::Field(x, name) = &e.kind {
                if !matches!(&x.kind, ExprKind::Var(m) if modules.contains(m)) {
                    used.insert(name.clone());
                }
            }
        });
    }
    for (what, names) in WAYS {
        if let Some(n) = names.iter().find(|n| used.contains(**n) && !own.contains(**n)) {
            out.push((what.to_string(), n.to_string()));
        }
    }
    Some(out)
}

/// The lines `trine update` adds for a package whose version changed (`before`: what the old one
/// could reach, None if there was none or it can't be had any more)
pub fn compare(before: Option<&BTreeMap<String, String>>, after: &BTreeMap<String, String>) -> Vec<String> {
    let new: Vec<String> = after.iter().filter(|(w, _)| before.map_or(true, |b| !b.contains_key(*w))).map(|(w, how)| format!("{} ({})", w, how)).collect();
    match before {
        _ if new.is_empty() => vec![],
        None => vec![format!("          can reach: {}", new.join(", "))],
        Some(_) => vec![format!("  WARNING this version can also reach: {}", new.join(", "))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whats(src: &str) -> String {
        file(src).unwrap().iter().map(|(w, h)| format!("{}:{}", w, h)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn names_that_reach_out_are_found_however_they_are_used() {
        assert_eq!(whats("pub fn f(s): http_get(s, \"http://x\")\n"), "the network:http_get");
        assert_eq!(whats("pub fn f(s): s.http_get(\"http://x\")\n"), "the network:http_get");
        assert_eq!(whats("pub fn f(s):\n  let g = run\n  g(s, [\"ls\"])\n"), "other programs:run");
        assert_eq!(whats("pub fn f(s): [fn(x) => env(s, x)]\n"), "environment variables:env");
        assert_eq!(whats("pub fn f(d): f\"{write_file(d, \"a\", \"b\")}\"\n"), "writing files:write_file");
        assert_eq!(whats("pub fn f(d): python(d, \"x.py\")\n"), "Python:python");
        assert_eq!(whats("pub fn f(p): py_import(p, \"os\")\n"), "Python:py_import");
        assert_eq!(whats("trait Go:\n  fn go(self, s: Sys) -> Int\n\nimpl Go for Int:\n  fn go(self, s: Sys) -> Int:\n    print(run(s, [\"ls\"]))\n    self\n"), "other programs:run");
        assert!(whats("extern fn system(cmd: Str) -> Int\n\npub fn f(): system(\"ls\")\n").starts_with("the C function system"));
    }

    /// A built-in function added later that takes a permission must be put in WAYS (or here)
    #[test]
    fn every_function_that_takes_a_permission_is_known() {
        let harmless = ["now", "seed", "readonly", "tcp_close"];
        let known: Vec<&str> = WAYS.iter().flat_map(|(_, ns)| ns.iter().copied()).chain(harmless).collect();
        let caps = ["Sys", "Dir", "Py", "Conn", "Lines", "Net", "DbHandle", "ListenHandle"];
        for l in include_str!("types.rs").lines() {
            let Some((name, ty)) = l.trim().strip_prefix('"').and_then(|l| l.split_once("\" => func(vec![")) else { continue };
            if caps.iter().any(|c| ty.starts_with(&format!("con(\"{}\")", c))) {
                assert!(known.contains(&name), "`{}` takes a permission: add it to WAYS", name);
            }
        }
        for src in [include_str!("std/io.tr"), include_str!("std/python.tr")] {
            for l in src.lines().filter_map(|l| l.strip_prefix("fn ")) {
                let (name, rest) = l.split_once('(').unwrap();
                if caps.iter().any(|c| [",", ")"].iter().any(|end| rest.contains(&format!(": {}{}", c, end)))) {
                    assert!(known.contains(&name), "`{}` takes a permission: add it to WAYS", name);
                }
            }
        }
    }

    #[test]
    fn other_things_of_the_same_name_are_not() {
        assert_eq!(whats("pub fn f(args, dir):\n  let run = 1\n  len(args) + run + dir\n"), "");
        assert_eq!(whats("fn run(x): x\n\npub fn f(x): run(x)\n"), "");
        assert_eq!(whats("import \"m.tr\"\n\npub fn f(x): m.run(x)\n"), "");
        assert_eq!(whats("pub fn f(x): x\n\ntest \"t\":\n  assert(env != env)\n"), "");
        assert!(file("fn (").is_none());
    }

    #[test]
    fn only_what_is_new_is_a_warning() {
        let m = |ws: &[&str]| ws.iter().map(|w| (w.to_string(), "`f` in a.tr".to_string())).collect::<BTreeMap<_, _>>();
        assert!(compare(Some(&m(&["files", "the network"])), &m(&["files"])).is_empty());
        assert_eq!(compare(Some(&m(&["files"])), &m(&["files", "the network"])), ["  WARNING this version can also reach: the network (`f` in a.tr)"]);
        assert!(compare(None, &m(&["files"]))[0].contains("can reach: files"));
        assert!(compare(None, &m(&[])).is_empty());
    }
}
