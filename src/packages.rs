//! Packages (35b): git dependencies pinned by commit and content hash in `trine.lock`, fetched
//! into a cache shared by every project on the machine.
//!
//! ```text
//! # trine.toml
//! [dependencies]
//! geometry = { path = "../geometry" }                                  # 35a
//! shapes = { git = "https://github.com/me/shapes", rev = "v1.2" }       # rev: tag, branch, commit
//! ```
//!
//! The first build resolves `rev` to a commit, checks it out into the cache, hashes the
//! package's files and records `(git, rev) -> commit, hash` in `trine.lock` beside the root
//! project's `trine.toml` (commit it). Later builds, on any machine, use exactly that commit and
//! refuse files whose hash differs. `--locked` (or TRINE_LOCKED=1) refuses to add entries:
//! a clean checkout builds only what the lock file names. `trine update [name]` re-resolves.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// A dependency as `trine.toml` gives it
#[derive(Clone, Debug, PartialEq)]
pub enum Dep {
    Path(String),
    Git { url: String, rev: String },
}

/// One pinned git dependency
#[derive(Clone, Debug, PartialEq)]
pub struct Locked {
    pub name: String,
    pub git: String,
    pub rev: String,
    pub commit: String,
    pub hash: String,
}

/// The lock file of the project being built (beside the nearest `trine.toml` above the main
/// file), set when a program is loaded; every git dependency in the build, direct or not, is
/// pinned there.
static ROOT_LOCK: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Don't add entries to the lock file (`--locked`)
pub static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Names to re-resolve (`trine update`): their lock entries are ignored and replaced
static UPDATE: Mutex<Option<Vec<String>>> = Mutex::new(None);

pub fn set_root(main_file: &Path) {
    let dir = main_file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    *ROOT_LOCK.lock().unwrap() = find_manifest(dir).map(|m| m.with_file_name("trine.lock"));
}

pub fn set_update(names: Vec<String>) {
    *UPDATE.lock().unwrap() = Some(names);
}

fn locked_mode() -> bool {
    LOCKED.load(std::sync::atomic::Ordering::Relaxed) || std::env::var("TRINE_LOCKED").map_or(false, |v| v == "1")
}

/// The nearest `trine.toml` at or above `dir`
pub fn find_manifest(dir: &Path) -> Option<PathBuf> {
    let mut d = Some(dir);
    while let Some(x) = d {
        let m = x.join("trine.toml");
        if m.is_file() {
            return Some(m);
        }
        d = x.parent().filter(|p| !p.as_os_str().is_empty());
    }
    None
}

/// Where packages and builds shared between projects live: $TRINE_HOME, else the platform's
/// cache directory (`%LOCALAPPDATA%\trine`, `$XDG_CACHE_HOME/trine`, `~/.cache/trine`).
pub fn cache_home() -> PathBuf {
    if let Some(h) = std::env::var_os("TRINE_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    if cfg!(windows) {
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(l).join("trine");
        }
    }
    if let Some(x) = std::env::var_os("XDG_CACHE_HOME").filter(|x| !x.is_empty()) {
        return PathBuf::from(x).join("trine");
    }
    if let Some(h) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(h).join(".cache").join("trine");
    }
    if cfg!(target_family = "wasm") {
        return PathBuf::from("/tmp/trine-cache"); // (asking a WASI system for its temporary folder panics)
    }
    std::env::temp_dir().join("trine-cache")
}

/// A subdirectory of the cache that holds executables (`build`, `run`), or None if it can't be
/// trusted. Whoever can write there can replace a program Trine is about to run, so on Unix the
/// cache is created private (0700) and refused, with one warning, when it or the subdirectory is
/// owned by another user or writable by group or others (as `/tmp/trine-cache` could be when
/// there is no home directory). On Windows the default, %LOCALAPPDATA%, is already per-user.
pub fn private_dir(sub: &str) -> Option<PathBuf> {
    let home = cache_home();
    let dir = home.join(sub);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        unsafe extern "C" {
            fn getuid() -> u32;
        }
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
        // SAFETY: getuid has no preconditions
        let me = unsafe { getuid() };
        for d in [&home, &dir] {
            let ok = std::fs::metadata(d).map_or(false, |m| m.is_dir() && m.uid() == me && m.mode() & 0o022 == 0);
            if !ok {
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| {
                    eprintln!(
                        "trine: not using the cache in {}: it isn't private to you (owned by another user, or writable by others). Builds still work, uncached; set TRINE_HOME to a directory of your own",
                        d.display()
                    )
                });
                return None;
            }
        }
        Some(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }
}

// ---------------- trine.toml ----------------

/// The `[dependencies]` of a trine.toml: `name = { path = "..." }`, `name = "path"`, or
/// `name = { git = "URL", rev = "tag, branch or commit" }` (rev defaults to HEAD).
pub fn manifest_deps(text: &str) -> Result<Vec<(String, Dep)>, String> {
    let mut out = Vec::new();
    let mut section = String::new();
    for (i, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim().to_string();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("line {}: expected `key = value`", i + 1));
        };
        if section != "dependencies" {
            continue;
        }
        let name = k.trim().to_string();
        let v = v.trim();
        let dep = if let Some(inner) = v.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
            let fields: BTreeMap<String, String> = split_fields(inner).into_iter().collect();
            match (fields.get("path"), fields.get("git")) {
                (Some(p), None) if !p.is_empty() => Dep::Path(p.clone()),
                (None, Some(g)) if !g.is_empty() => Dep::Git { url: g.clone(), rev: fields.get("rev").cloned().unwrap_or_else(|| "HEAD".into()) },
                (Some(_), Some(_)) => return Err(format!("line {}: `{}` has both a path and a git URL: choose one", i + 1, name)),
                _ => return Err(format!("line {}: a dependency needs a path or a git URL: `{} = {{ path = \"...\" }}` or `{} = {{ git = \"...\", rev = \"...\" }}`", i + 1, name, name)),
            }
        } else {
            let p = v.trim_matches('"').to_string();
            if p.is_empty() {
                return Err(format!("line {}: a dependency needs a path: `{} = {{ path = \"...\" }}`", i + 1, name));
            }
            Dep::Path(p)
        };
        out.push((name, dep));
    }
    Ok(out)
}

/// A `#` outside quotes starts a comment
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

/// `a = "x", b = "y"` (commas inside quotes are kept)
fn split_fields(inner: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut push = |cur: &mut String| {
        if let Some((a, b)) = cur.split_once('=') {
            out.push((a.trim().to_string(), b.trim().trim_matches('"').to_string()));
        }
        cur.clear();
    };
    for c in inner.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            ',' if !quoted => push(&mut cur),
            _ => cur.push(c),
        }
    }
    push(&mut cur);
    out
}

// ---------------- trine.lock ----------------

pub fn read_lock(path: &Path) -> Vec<Locked> {
    let Ok(text) = std::fs::read_to_string(path) else { return vec![] };
    let mut out = Vec::new();
    let mut cur: Option<BTreeMap<String, String>> = None;
    let flush = |cur: &mut Option<BTreeMap<String, String>>, out: &mut Vec<Locked>| {
        if let Some(f) = cur.take() {
            let g = |k: &str| f.get(k).cloned().unwrap_or_default();
            let l = Locked { name: g("name"), git: g("git"), rev: g("rev"), commit: g("commit"), hash: g("hash") };
            if !l.git.is_empty() && !l.commit.is_empty() && !l.hash.is_empty() {
                out.push(l);
            }
        }
    };
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line == "[[package]]" {
            flush(&mut cur, &mut out);
            cur = Some(BTreeMap::new());
        } else if let (Some(f), Some((k, v))) = (cur.as_mut(), line.split_once('=')) {
            f.insert(k.trim().to_string(), v.trim().trim_matches('"').to_string());
        }
    }
    flush(&mut cur, &mut out);
    out
}

pub fn write_lock(path: &Path, entries: &[Locked]) -> Result<(), String> {
    let mut es = entries.to_vec();
    es.sort_by(|a, b| (&a.name, &a.git, &a.rev).cmp(&(&b.name, &b.git, &b.rev)));
    es.dedup_by(|a, b| a.git == b.git && a.rev == b.rev);
    let mut s = String::from("# trine.lock: every git dependency, pinned to a commit and the hash of its files.\n# Written by trine; commit it. `trine update [name]` re-resolves.\n");
    for e in &es {
        s += &format!("\n[[package]]\nname = \"{}\"\ngit = \"{}\"\nrev = \"{}\"\ncommit = \"{}\"\nhash = \"{}\"\n", e.name, e.git, e.rev, e.commit, e.hash);
    }
    if std::fs::read_to_string(path).map_or(false, |old| old == s) {
        return Ok(());
    }
    std::fs::write(path, s).map_err(|e| format!("can't write {}: {}", path.display(), e))
}

// ---------------- content hash ----------------

/// The package checkout in the cache that `file` is in, and its path in there (links followed)
fn in_checkout(file: &Path) -> Option<(PathBuf, PathBuf)> {
    let pkgs = crate::modules::canonical(&cache_home().join("pkgs"));
    let file = crate::modules::canonical(file);
    let mut parts = file.strip_prefix(&pkgs).ok()?.components();
    let root = parts.next()?;
    Some((pkgs.join(root), parts.as_path().to_path_buf()))
}

/// What a git package imports must be code its hash in trine.lock covers and `trine update` reads
/// (reach.rs): its own `.tr` files, not hidden ones, nor files outside it that it names by path.
pub fn check_import(base: &Path, name: &str, file: &Path) -> Result<(), String> {
    let from = in_checkout(if base.as_os_str().is_empty() { Path::new(".") } else { base });
    let to = in_checkout(file);
    let by_path = name.ends_with(".tr") || name.contains('/');
    let ok = match (&from, &to) {
        (None, None) => true,
        (Some(_), None) => false,
        (_, Some((root, rel))) => {
            let covered = rel.extension().map_or(false, |x| x == "tr") && !rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
            covered && !(by_path && from.as_ref().map_or(false, |(r, _)| r != root))
        }
    };
    if ok || !file.exists() {
        return Ok(()); // (a file that isn't there has its own error)
    }
    Err(format!("`{}` can't be imported: a package can only import its own .tr files that aren't hidden (no name in the path starts with a dot), because those are the ones trine.lock and `trine update` check", name))
}

/// sha256 over the package's files: every file under `dir` except `.git` and other hidden
/// entries, in path order, each as `path \0 length \0 bytes` (paths with `/`)
pub fn content_hash(dir: &Path) -> Result<String, String> {
    let mut files = Vec::new();
    fn walk(base: &Path, d: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
        let rd = std::fs::read_dir(d).map_err(|e| format!("can't read {}: {}", d.display(), e))?;
        for e in rd {
            let e = e.map_err(|e| e.to_string())?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let p = e.path();
            let ft = e.file_type().map_err(|e| e.to_string())?;
            if ft.is_dir() {
                walk(base, &p, out)?;
            } else if ft.is_file() {
                let rel = p.strip_prefix(base).unwrap().components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                out.push((rel, p));
            }
        }
        Ok(())
    }
    walk(dir, dir, &mut files)?;
    files.sort();
    let mut data = Vec::new();
    for (rel, p) in &files {
        let bytes = std::fs::read(p).map_err(|e| format!("can't read {}: {}", p.display(), e))?;
        data.extend_from_slice(rel.as_bytes());
        data.push(0);
        data.extend_from_slice(bytes.len().to_string().as_bytes());
        data.push(0);
        data.extend_from_slice(&bytes);
    }
    Ok(format!("sha256:{}", crate::hash::hex(&crate::hash::sha256(&data))))
}

// ---------------- checking what a project names ----------------
// trine.toml and trine.lock come with the project, so they are untrusted input: checking a
// downloaded project must not let them pick git options, transports or cache paths.

/// A git URL Trine will fetch: https, http, ssh, git or file URLs, `user@host:path`, or a local
/// path. Never an option (`-...`) or a transport helper (`ext::...`, `fd::...`).
pub fn check_git_url(url: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("`{}` isn't a git URL Trine will fetch ({})", url, why));
    if url.starts_with('-') {
        return bad("it would be read as an option");
    }
    if url.contains(|c: char| c.is_control()) {
        return bad("it has a control character");
    }
    if let Some((scheme, _)) = url.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "https" | "http" | "ssh" | "git" | "file" => Ok(()),
            _ => bad("use https://, http://, ssh://, git:// or file://"),
        };
    }
    if url.contains("::") {
        return bad("git transport helpers aren't allowed");
    }
    Ok(())
}

/// A git URL that names another machine (https, http, ssh, git, or scp-style `user@host:path`),
/// not something on this one (a local path or `file://`)
fn is_remote(url: &str) -> bool {
    if let Some((scheme, _)) = url.split_once("://") {
        return matches!(scheme.to_ascii_lowercase().as_str(), "https" | "http" | "ssh" | "git");
    }
    // scp-style: a colon before any slash, and not a Windows drive (`C:\...`, `C:/...`)
    match (url.find(':'), url.find('/')) {
        (Some(c), slash) => c > 1 && slash.map_or(true, |s| c < s),
        _ => false,
    }
}

/// What a fetched package's own trine.toml may name. A package downloaded into the cache comes
/// from someone else, so it may depend on other remote packages and on files inside itself, but
/// not on anything else on this machine (a local path out of its folder, a local git repository).
/// The project being built (the root) may name anything.
pub fn check_package_dep(manifest: &Path, name: &str, dep: &Dep) -> Result<(), String> {
    // offline mirrors and monorepos keep packages as local repositories on purpose: they opt in
    if std::env::var("TRINE_ALLOW_LOCAL_PACKAGES").map_or(false, |v| v == "1") {
        return Ok(());
    }
    let pkgs = crate::modules::canonical(&cache_home().join("pkgs"));
    let dir = crate::modules::canonical(manifest.parent().unwrap_or(Path::new(".")));
    if !dir.starts_with(&pkgs) {
        return Ok(());
    }
    match dep {
        Dep::Path(p) => {
            // the real path when it exists; otherwise `..` resolved in the text, so a path that
            // climbs out can't pass by not existing
            let joined = dir.join(p);
            let target = std::fs::canonicalize(&joined).map(|_| crate::modules::canonical(&joined)).unwrap_or_else(|_| {
                let mut out = PathBuf::new();
                for c in joined.components() {
                    match c {
                        std::path::Component::ParentDir => {
                            out.pop();
                        }
                        std::path::Component::CurDir => {}
                        c => out.push(c),
                    }
                }
                out
            });
            if target.starts_with(&dir) {
                Ok(())
            } else {
                Err(format!("{}: dependency `{}` ({}) is outside the package; a downloaded package can only use paths inside itself", manifest.display(), name, p))
            }
        }
        Dep::Git { url, .. } if !is_remote(url) => Err(format!(
            "{}: dependency `{}` ({}) is on this machine; a downloaded package can only depend on remote git repositories (set TRINE_ALLOW_LOCAL_PACKAGES=1 for local mirrors you trust)",
            manifest.display(),
            name,
            url
        )),
        Dep::Git { .. } => Ok(()),
    }
}

/// A tag, branch or commit name from trine.toml
pub fn check_rev(rev: &str) -> Result<(), String> {
    if rev.is_empty() || rev.starts_with('-') || rev.contains(|c: char| c.is_control() || c.is_whitespace()) {
        return Err(format!("`{}` isn't a tag, branch or commit name", rev));
    }
    Ok(())
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A trine.lock entry: a full commit id (SHA-1 or SHA-256) and a `sha256:` content hash
fn check_locked(e: &Locked, lock_path: &Path) -> Result<(), String> {
    let commit_ok = (e.commit.len() == 40 || e.commit.len() == 64) && is_hex(&e.commit);
    let hash_ok = e.hash.strip_prefix("sha256:").map_or(false, |h| h.len() == 64 && is_hex(h));
    if !commit_ok || !hash_ok {
        return Err(format!("{} is damaged: the entry for {} needs a full commit id and a sha256: hash. Delete the entry and run `trine update`", lock_path.display(), e.git));
    }
    check_git_url(&e.git)
}

// ---------------- git ----------------

fn git(args: &[&str], dir: Option<&Path>) -> Result<String, String> {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.current_dir(d);
    }
    // no prompts, no line-ending conversion (hashes must match on every platform), and no
    // transports that run commands even if the user's git config allows them
    c.env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "core.autocrlf=false", "-c", "advice.detachedHead=false", "-c", "protocol.ext.allow=never", "-c", "protocol.fd.allow=never"])
        .args(args);
    let out = c.output().map_err(|_| "git dependencies need git (it isn't on the PATH)".to_string())?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(msg.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("git failed").trim().trim_start_matches("fatal: ").to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A bare mirror of `url` in the cache, fetched (all branches and tags) at most once per run
fn mirror(url: &str) -> Result<PathBuf, String> {
    static FETCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let dir = cache_home().join("git").join(&crate::hash::hex(&crate::hash::sha256(url.as_bytes()))[..24]);
    if FETCHED.lock().unwrap().contains(&url.to_string()) && dir.is_dir() {
        return Ok(dir);
    }
    // say when Trine talks to another machine (in a terminal; `--json` output stays clean)
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        eprintln!("trine: fetching {}", url);
    }
    if dir.join("HEAD").is_file() {
        git(&["fetch", "--quiet", "--force", "--tags", "origin", "+refs/heads/*:refs/heads/*"], Some(&dir)).map_err(|e| format!("can't fetch {}: {}", url, e))?;
    } else {
        std::fs::create_dir_all(dir.parent().unwrap()).map_err(|e| e.to_string())?;
        let tmp = dir.with_extension(format!("tmp{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        git(&["clone", "--quiet", "--bare", "--", url, &tmp.to_string_lossy()], None).map_err(|e| format!("can't fetch {}: {}", url, e))?;
        if std::fs::rename(&tmp, &dir).is_err() {
            let _ = std::fs::remove_dir_all(&tmp); // another run got there first
        }
    }
    FETCHED.lock().unwrap().push(url.to_string());
    Ok(dir)
}

/// The package's files at `commit`, in the cache (`pkgs/<hash>`); checked against `want` if
/// given. Returns the directory and the hash.
fn checkout(url: &str, commit: &str, want: Option<&str>) -> Result<(PathBuf, String), String> {
    let pkgs = cache_home().join("pkgs");
    if let Some(h) = want {
        let d = pkgs.join(h.trim_start_matches("sha256:"));
        // an entry is renamed into place whole, then only read; check it anyway (cheap)
        if d.is_dir() && content_hash(&d).ok().as_deref() == Some(h) {
            return Ok((d, h.to_string()));
        }
    }
    let m = mirror(url)?;
    std::fs::create_dir_all(&pkgs).map_err(|e| e.to_string())?;
    // the commit is a checked hex id here, but the folder name never needs it to be safe
    let tmp = pkgs.join(format!("tmp-{}-{}", std::process::id(), commit.chars().filter(|c| c.is_ascii_hexdigit()).take(12).collect::<String>()));
    let _ = std::fs::remove_dir_all(&tmp);
    git(&["clone", "--quiet", "--no-checkout", "--", &m.to_string_lossy(), &tmp.to_string_lossy()], None)?;
    git(&["checkout", "--quiet", commit], Some(&tmp)).map_err(|e| format!("{} has no commit {}: {}", url, commit, e))?;
    let _ = std::fs::remove_dir_all(tmp.join(".git"));
    let h = content_hash(&tmp)?;
    if let Some(w) = want {
        if w != h {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("{} at commit {} has files with hash {}, but trine.lock says {}: the repository's history was rewritten. If you trust the new files, run `trine update`", url, commit, short(&h), short(w)));
        }
    }
    let d = pkgs.join(h.trim_start_matches("sha256:"));
    if d.is_dir() {
        let _ = std::fs::remove_dir_all(&d); // (a damaged entry: replaced)
    }
    if std::fs::rename(&tmp, &d).is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    Ok((d, h))
}

fn short(h: &str) -> String {
    let x = h.trim_start_matches("sha256:");
    format!("sha256:{}", &x[..x.len().min(12)])
}

/// Package checkouts and how messages name them (`shapes@v1.2`)
static LABELS: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

/// A file for messages: inside a git package it is `name@rev/path`, not the cache path
pub fn display(file: &Path) -> String {
    for (dir, label) in LABELS.lock().unwrap().iter() {
        if let Ok(rest) = file.strip_prefix(dir) {
            return format!("{}/{}", label, rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
        }
    }
    file.display().to_string()
}

fn label(dir: &Path, name: &str, rev: &str) {
    let mut l = LABELS.lock().unwrap();
    if !l.iter().any(|(d, _)| d == dir) {
        l.push((dir.to_path_buf(), format!("{}@{}", name, rev)));
    }
}

/// The directory of git dependency `name` (`url` at `rev`), pinned through the root lock file
/// (or `fallback_lock`, the lock beside the manifest that declared it, when the program has no
/// manifest of its own)
pub fn git_package(name: &str, url: &str, rev: &str, fallback_lock: &Path) -> Result<PathBuf, String> {
    // no manifest beside the main file: the first manifest that declares a git dependency
    // holds the lock for the whole build
    let lock_path = ROOT_LOCK.lock().unwrap().get_or_insert_with(|| fallback_lock.to_path_buf()).clone();
    check_git_url(url).and_then(|_| check_rev(rev)).map_err(|m| format!("dependency `{}`: {}", name, m))?;
    let mut entries = read_lock(&lock_path);
    let updating = UPDATE.lock().unwrap().as_ref().map_or(false, |ns| ns.is_empty() || ns.iter().any(|n| n == name));
    if !updating {
        if let Some(e) = entries.iter().find(|e| e.git == url && e.rev == rev) {
            check_locked(e, &lock_path).map_err(|m| format!("dependency `{}`: {}", name, m))?;
            let (d, _) = checkout(url, &e.commit, Some(&e.hash)).map_err(|m| format!("dependency `{}`: {}", name, m))?;
            label(&d, name, rev);
            return Ok(d);
        }
    }
    if locked_mode() {
        return Err(format!("dependency `{}` ({} at {}) isn't in {} (--locked): run a build without --locked, or `trine update`, and commit the lock file", name, url, rev, lock_path.display()));
    }
    let m = mirror(url).map_err(|e| format!("dependency `{}`: {}", name, e))?;
    let commit = git(&["rev-parse", "--verify", "--quiet", &format!("{}^{{commit}}", rev)], Some(&m)).map_err(|_| format!("dependency `{}`: {} has no tag, branch or commit `{}`", name, url, rev))?;
    let (dir, hash) = checkout(url, &commit, None).map_err(|e| format!("dependency `{}`: {}", name, e))?;
    entries.retain(|e| !(e.git == url && e.rev == rev));
    entries.push(Locked { name: name.to_string(), git: url.to_string(), rev: rev.to_string(), commit, hash });
    write_lock(&lock_path, &entries)?;
    label(&dir, name, rev);
    Ok(dir)
}

/// `trine update [names]`: re-resolve these git dependencies (all when none are named) of the
/// project around `path`, recursively, and rewrite the lock file. Returns one line per package.
pub fn update(path: &Path, names: Vec<String>) -> Result<Vec<String>, String> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let dir = if path.is_dir() { path } else { dir };
    let manifest = find_manifest(dir).ok_or_else(|| format!("no trine.toml at or above {}", dir.display()))?;
    let real_lock = manifest.with_file_name("trine.lock");
    let before = read_lock(&real_lock);
    // work on a copy: trine.lock changes once, when everything could be fetched
    let home = cache_home();
    std::fs::create_dir_all(&home).map_err(|e| format!("can't create {}: {}", home.display(), e))?;
    let lock_path = home.join(format!("update-{}.lock", std::process::id()));
    *ROOT_LOCK.lock().unwrap() = Some(lock_path.clone());
    let r = update_in(&manifest, names, &before, &lock_path);
    std::fs::remove_file(&lock_path).ok();
    *ROOT_LOCK.lock().unwrap() = Some(real_lock.clone());
    *UPDATE.lock().unwrap() = None;
    let after = r?;
    write_lock(&real_lock, &after)?;
    Ok(report(&before, &after, &real_lock))
}

/// Resolve the project's packages again into the lock file `lock_path`: its new entries
fn update_in(manifest: &Path, names: Vec<String>, before: &[Locked], lock_path: &Path) -> Result<Vec<Locked>, String> {
    set_update(names.clone());
    // keep the entries of packages not being updated; drop the rest and resolve again
    let keep: Vec<Locked> = if names.is_empty() { vec![] } else { before.iter().filter(|e| !names.contains(&e.name)).cloned().collect() };
    write_lock(lock_path, &keep)?;
    let mut seen = Vec::new();
    let mut todo = vec![manifest.to_path_buf()];
    while let Some(m) = todo.pop() {
        let text = std::fs::read_to_string(&m).map_err(|e| format!("can't read {}: {}", m.display(), e))?;
        for (name, dep) in manifest_deps(&text).map_err(|e| format!("{}: {}", m.display(), e))? {
            check_package_dep(&m, &name, &dep)?;
            let pkg_dir = match &dep {
                Dep::Path(p) => {
                    let t = m.parent().unwrap().join(p);
                    if p.ends_with(".tr") { t.parent().unwrap().to_path_buf() } else { t }
                }
                Dep::Git { url, rev } => git_package(&name, url, rev, lock_path)?,
            };
            let key = crate::modules::canonical(&pkg_dir);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            if pkg_dir.join("trine.toml").is_file() {
                todo.push(pkg_dir.join("trine.toml"));
            }
        }
    }
    Ok(read_lock(lock_path))
}

/// What an update changed, one line per package
fn report(before: &[Locked], after: &[Locked], lock_path: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    // what a package's code can reach, now and in the version it replaces (another tag of the same
    // repository counts)
    let reach = |e: &Locked| checkout(&e.git, &e.commit, Some(&e.hash)).ok().map(|(d, _)| crate::reach::of(&d));
    for e in after {
        let old = before.iter().find(|b| b.git == e.git && b.rev == e.rev).or_else(|| before.iter().find(|b| b.git == e.git));
        let access = match old {
            Some(b) if b.commit == e.commit => vec![],
            _ => reach(e).map(|now| crate::reach::compare(old.and_then(&reach).as_ref(), &now)).unwrap_or_default(),
        };
        match before.iter().find(|b| b.git == e.git && b.rev == e.rev) {
            Some(b) if b.commit == e.commit => lines.push(format!("unchanged {} {} ({})", e.name, e.rev, &e.commit[..e.commit.len().min(12)])),
            Some(b) => lines.push(format!("updated   {} {}: {} -> {}", e.name, e.rev, &b.commit[..b.commit.len().min(12)], &e.commit[..e.commit.len().min(12)])),
            None => lines.push(format!("added     {} {} ({})", e.name, e.rev, &e.commit[..e.commit.len().min(12)])),
        }
        lines.extend(access);
    }
    for b in before {
        if !after.iter().any(|e| e.git == b.git && e.rev == b.rev) {
            lines.push(format!("removed   {} {}", b.name, b.rev));
        }
    }
    lines.push(format!("wrote {}", lock_path.display()));
    if lines.iter().any(|l| l.starts_with("  WARNING")) {
        lines.push("nothing new has run yet: to go back, restore trine.lock (and the versions in trine.toml)".into());
    }
    lines
}
