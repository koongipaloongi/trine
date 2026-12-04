//! `trine migrate` (39b): moves a package to a newer edition, and proves the move changed no
//! meaning before writing anything.
//!
//! The edition's rewrite (editions.rs; for 1.0, renaming the reserved words where they are names)
//! is applied to every `.tr` file of the package in a scratch copy. Then each file is loaded
//! before and after and its definitions hashed (the hashes ignore names, so they are what semdiff
//! compares): every definition must be there afterwards with the same hash, under its old name or
//! the name the migration gave it. Only then are the files and `trine.toml` rewritten. A program's
//! store (`.trine/`) remembers the old names, so the rename hints carry old call sites over.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn tr_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut es: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    es.sort();
    for e in es {
        let name = e.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.starts_with('.') || name == "target" {
            continue;
        }
        if e.is_dir() {
            // a nested package is its own: migrated on its own
            if !e.join("trine.toml").is_file() {
                tr_files(&e, out);
            }
        } else if name.ends_with(".tr") {
            out.push(e);
        }
    }
}

/// (definition hash -> names) of a file as a program, or why it doesn't load
fn hashes(path: &Path, src: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    crate::modules::reset();
    let (_, prog) = crate::modules::load_src(&path.to_string_lossy(), src.to_string())?;
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for d in crate::hash::hash_program(&prog) {
        m.entry(d.hash).or_default().push(d.name);
    }
    Ok(m)
}

pub fn run(args: &[String]) -> Result<(), String> {
    let to = match args.iter().position(|a| a == "--to") {
        Some(i) => args.get(i + 1).cloned().ok_or("--to needs an edition, like `--to 1.0`")?,
        None => crate::editions::LATEST.to_string(),
    };
    if !crate::editions::EDITIONS.contains(&to.as_str()) {
        return Err(format!("unknown edition \"{}\" (known: {})", to, crate::editions::EDITIONS.join(", ")));
    }
    let check_only = args.iter().any(|a| a == "--check");
    let target = args.iter().enumerate().find(|(i, a)| !a.starts_with("--") && (*i == 0 || args[i - 1] != "--to")).map(|(_, a)| PathBuf::from(a)).unwrap_or_else(|| PathBuf::from("."));
    // the package: the nearest trine.toml, or the file / directory alone
    let start = if target.is_dir() { target.clone() } else { target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf() };
    let manifest = crate::packages::find_manifest(&start);
    let mut files = Vec::new();
    match (&manifest, target.is_file()) {
        (Some(m), _) => tr_files(m.parent().unwrap(), &mut files),
        (None, true) => files.push(target.clone()),
        (None, false) => tr_files(&target, &mut files),
    }
    if files.is_empty() {
        return Err(format!("no .tr files in {}", target.display()));
    }
    let from = match &manifest {
        Some(m) => crate::editions::manifest_edition(&std::fs::read_to_string(m).map_err(|e| e.to_string())?)?.unwrap_or_else(|| crate::editions::DEFAULT.to_string()),
        None => crate::editions::DEFAULT.to_string(),
    };
    println!("migrating {} file(s) from edition {} to {}", files.len(), from, to);
    // the rewrite, with one set of new names for the whole package (a module's `test` and the
    // `util.test` calling it must become the same name)
    let mut package = crate::editions::Package::default();
    let mut texts = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f).map_err(|e| format!("can't read {}: {}", f.display(), e))?;
        package.add(&src);
        texts.push(src);
    }
    let mut new_texts = Vec::new();
    let mut renames: Vec<(String, String)> = Vec::new();
    for (f, src) in files.iter().zip(&texts) {
        let (t, rs) = crate::editions::migrate_text(src, &to, &package).map_err(|e| format!("{}: {}", f.display(), e))?;
        for (o, n) in rs {
            if !renames.iter().any(|(a, _)| *a == o) {
                println!("  {}: `{}` -> `{}`", f.display(), o, n);
                renames.push((o, n));
            }
        }
        new_texts.push(t);
    }
    let changed: Vec<usize> = (0..files.len()).filter(|&i| new_texts[i] != texts[i]).collect();
    for (f, t) in files.iter().zip(&new_texts) {
        let toks = crate::lexer::lex(t).map_err(|e| e.render(&f.to_string_lossy(), t))?;
        crate::editions::check(&toks, &to).map_err(|e| format!("the migration left a problem (a bug): {}", e.render(&f.to_string_lossy(), t)))?;
    }
    // the proof: every file, as a program, before and after (the scratch copy keeps the
    // package's layout, so imports resolve the same)
    let root = manifest.as_ref().map(|m| m.parent().unwrap().to_path_buf()).unwrap_or_else(|| start.clone());
    let scratch = std::env::temp_dir().join(format!("trine-migrate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let place = |f: &Path| -> PathBuf {
        let rel = crate::modules::canonical(f).strip_prefix(crate::modules::canonical(&root)).map(|r| r.to_path_buf()).unwrap_or_else(|_| f.file_name().unwrap().into());
        scratch.join(rel)
    };
    // the scratch package: its manifest at the new edition (so the new text is read by the new
    // rules), path dependencies made absolute
    if let Some(m) = &manifest {
        let text = std::fs::read_to_string(m).map_err(|e| e.to_string())?;
        let mut out = String::new();
        for l in set_edition(&text, &to).lines() {
            match l.split_once("path = \"") {
                Some((a, rest)) if !rest.starts_with('/') => {
                    let (p, tail) = rest.split_once('"').unwrap_or((rest, ""));
                    let abs = crate::modules::canonical(&root.join(p)).to_string_lossy().replace('\\', "/");
                    out += &format!("{}path = \"{}\"{}\n", a, abs, tail);
                }
                _ => {
                    out += l;
                    out.push('\n');
                }
            }
        }
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        std::fs::write(scratch.join("trine.toml"), out).map_err(|e| e.to_string())?;
        if let Ok(lock) = std::fs::read(m.with_file_name("trine.lock")) {
            let _ = std::fs::write(scratch.join("trine.lock"), lock);
        }
    }
    for (f, t) in files.iter().zip(&new_texts) {
        let p = place(f);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&p, t).map_err(|e| e.to_string())?;
    }
    let renamed = |old: &str, new: &str| -> bool {
        // `util.test` -> `util.test_`: the last part renamed as the migration says
        let (op, ol) = old.rsplit_once('.').map_or(("", old), |(a, b)| (a, b));
        let (np, nl) = new.rsplit_once('.').map_or(("", new), |(a, b)| (a, b));
        op == np && (ol == nl || renames.iter().any(|(o, n)| o == ol && n == nl))
    };
    let mut checked = 0;
    let mut skipped = Vec::new();
    let mut proof_failed = None;
    for (i, f) in files.iter().enumerate() {
        let before = match hashes(f, &texts[i]) {
            Ok(h) => h,
            Err(_) => {
                skipped.push(f.display().to_string()); // (doesn't compile now: nothing to keep)
                continue;
            }
        };
        let after = hashes(&place(f), &new_texts[i]);
        let after = match after {
            Ok(h) => h,
            Err(e) => {
                proof_failed = Some(format!("{} doesn't compile after the migration:\n{}", f.display(), e));
                break;
            }
        };
        for (h, names) in &before {
            let ok = after.get(h).map_or(false, |ns| ns.len() == names.len() && names.iter().all(|o| ns.iter().any(|n| renamed(o, n))));
            if !ok {
                proof_failed = Some(format!("{}: `{}` would change meaning (hash {} is gone): not migrated", f.display(), names.join(", "), &h[..12.min(h.len())]));
                break;
            }
        }
        if proof_failed.is_some() {
            break;
        }
        if before.len() != after.len() {
            proof_failed = Some(format!("{}: definitions were added or lost", f.display()));
            break;
        }
        checked += 1;
    }
    let _ = std::fs::remove_dir_all(&scratch);
    crate::modules::reset();
    if let Some(e) = proof_failed {
        return Err(e);
    }
    println!("meaning unchanged: {} file(s) hashed before and after, every definition the same{}", checked, if renames.is_empty() { String::new() } else { format!(" ({} renamed)", renames.len()) });
    if !skipped.is_empty() {
        println!("not checked (they don't compile as they are): {}", skipped.join(", "));
    }
    if check_only {
        println!("--check: nothing written");
        return Ok(());
    }
    for &i in &changed {
        std::fs::write(&files[i], &new_texts[i]).map_err(|e| format!("can't write {}: {}", files[i].display(), e))?;
    }
    match &manifest {
        Some(m) => {
            let text = std::fs::read_to_string(m).map_err(|e| e.to_string())?;
            std::fs::write(m, set_edition(&text, &to)).map_err(|e| e.to_string())?;
            println!("wrote {} file(s) and {} (edition = \"{}\")", changed.len(), m.display(), to);
        }
        None => println!("wrote {} file(s); no trine.toml: add `edition = \"{}\"` under [package] in one, or pass `--edition {}`", changed.len(), to, to),
    }
    Ok(())
}

/// The manifest with `edition = "to"` in [package] (added, or the section added)
pub fn set_edition(text: &str, to: &str) -> String {
    let line = format!("edition = \"{}\"", to);
    let mut out = Vec::new();
    let mut section = String::new();
    let mut done = false;
    let mut saw_package = false;
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            if section == "package" && !done {
                out.push(line.clone());
                done = true;
            }
            section = t.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            saw_package |= section == "package";
        } else if section == "package" && t.split('=').next().map(str::trim) == Some("edition") {
            out.push(line.clone());
            done = true;
            continue;
        }
        out.push(l.to_string());
    }
    if section == "package" && !done {
        out.push(line.clone());
        done = true;
    }
    let mut s = out.join("\n");
    if !saw_package && !done {
        s = format!("[package]\n{}\n\n{}", line, s);
    }
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}
