//! Fast `trine run` (roadmap #43): native code when it's ready, the interpreter when it isn't.
//!
//! * **Cache hit** — the program (source bytes, schedule, path, and this compiler build) was built
//!   before: the cached native executable (in the user's private cache, `run/`) runs directly,
//!   before parsing anything.
//! * **Cache miss** — the program runs in the interpreter right away (no waiting for the C
//!   compiler), and a background `trine` builds the native executable for next time.
//! * **Adaptive** — if this file's last interpreter run took longer than its native build does, a
//!   miss compiles first and runs native instead (compute-heavy programs don't pay twice).
//!
//! Everything here is a cache: any failure (no C compiler, unwritable store, a corrupt entry)
//! falls back to the interpreter, which is the reference semantics. Outputs are identical across
//! engines; the differential fuzzer checks that.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// Flags that select an engine or change the build: with any of them, `run` bypasses the cache.
pub const ENGINE_FLAGS: &[&str] = &["--native", "--vm", "--interp", "--stats", "--debug", "--schedule", "--no-schedule", "--native-cpu", "--naive", "--no-borrow", "--reuse", "--no-reuse", "--prove"];

fn compiler_identity() -> String {
    let exe = std::env::current_exe().ok();
    let meta = exe.as_ref().and_then(|e| std::fs::metadata(e).ok());
    let mtime = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}:{}", meta.map(|m| m.len()).unwrap_or(0), mtime)
}

/// The cache key of running `path` now: its bytes, its schedule's bytes, the path as given (it
/// appears in error messages) and the compiler build.
pub fn key(path: &str, src: &[u8]) -> String {
    let sched = std::fs::read(Path::new(path).with_extension("sched")).unwrap_or_default();
    let mut data = b"trine-run-v1\0".to_vec();
    data.extend_from_slice(compiler_identity().as_bytes());
    data.push(0);
    data.extend_from_slice(path.as_bytes());
    data.push(0);
    data.extend_from_slice(&(src.len() as u64).to_le_bytes());
    data.extend_from_slice(src);
    data.push(0);
    data.extend_from_slice(&sched);
    // imported modules are part of the program
    for (f, bytes) in crate::modules::import_closure(path) {
        data.extend_from_slice(f.to_string_lossy().as_bytes());
        data.push(0);
        data.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        data.extend_from_slice(&bytes);
    }
    // a build that counts steps (for --max-steps) is a different executable
    if crate::cgen::COUNT_STEPS.load(std::sync::atomic::Ordering::Relaxed) {
        data.extend_from_slice(b"\0count-steps");
    }
    // one built with --allow-c may be linked to C libraries, which load as soon as it starts
    if crate::sysio::grants().allow_c {
        data.extend_from_slice(b"\0allow-c");
    }
    crate::hash::hex(&crate::hash::sha256(&data))
}

pub fn root_of(path: &str) -> PathBuf {
    Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf()
}

/// Where cached executables live: the user's private cache, never the project. A project folder
/// is untrusted (it may come from anywhere), so an executable found there must not be run in
/// place of compiling its source.
fn bin_dir(_root: &Path) -> Option<PathBuf> {
    crate::packages::private_dir("run")
}

/// The cached executable for `key`, if there is one.
pub fn lookup(root: &Path, key: &str) -> Option<PathBuf> {
    let p = bin_dir(root)?.join(&key[..32]);
    p.is_file().then_some(p)
}

/// Run a cached executable; `None` if it couldn't be started (the entry is then removed).
pub fn run_exe(exe: &Path, path: &str) -> Option<i32> {
    let r = run_exe_skipping(exe, 0, path);
    if r.is_none() {
        std::fs::remove_file(exe).ok();
    }
    r
}

/// Run a cached executable, discarding the first `skip` bytes of its output (already written by
/// the interpreter before it handed over). Runtime errors are shown exactly as the interpreter
/// shows them (with the source line and a caret). `None` if it couldn't be started.
pub fn run_exe_skipping(exe: &Path, skip: u64, path: &str) -> Option<i32> {
    use std::io::{BufRead, Read, Write};
    crate::interp::no_deadline(); // the executable keeps its own time
    if skip == 0 && !crate::sysio::grants().listen.is_empty() {
        // a server: what it says is shown as it happens, and Ctrl-C is for it to answer
        crate::serve::outlive_interrupt();
        let status = std::process::Command::new(exe).args(crate::sysio::to_cli(crate::sysio::grants())).status().ok()?;
        return Some(status.code().unwrap_or(1));
    }
    let mut child = std::process::Command::new(exe).args(crate::sysio::to_cli(crate::sysio::grants())).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let err = child.stderr.take()?;
    // its error output is shown as it is written; only an error and its stack wait for each other
    let shown = path.to_string();
    let err_reader = std::thread::spawn(move || {
        let mut err = std::io::BufReader::new(err);
        let mut held = String::new();
        loop {
            let mut raw = Vec::new();
            let n = err.read_until(b'\n', &mut raw).unwrap_or(0);
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches('\n').trim_end_matches('\r');
            if !held.is_empty() && (n == 0 || !is_stack_line(line)) {
                eprint!("{}", render_native_stderr(&held, &shown));
                held.clear();
            }
            if n == 0 {
                break;
            }
            if !held.is_empty() || line.contains(": runtime error: ") {
                held += line;
                held.push('\n');
            } else {
                eprintln!("{}", line);
            }
        }
    });
    let mut buf = [0u8; 1 << 16];
    let mut left = skip;
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    loop {
        let n = match out.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let drop_n = left.min(n as u64) as usize;
        left -= drop_n as u64;
        if w.write_all(&buf[drop_n..n]).is_err() {
            break;
        }
    }
    w.flush().ok();
    drop(out); // (if nobody reads our output any more, the program mustn't wait for us to)
    let status = child.wait().ok()?;
    err_reader.join().ok();
    Some(status.code().unwrap_or(1))
}

fn is_stack_line(l: &str) -> bool {
    l.starts_with("  in `") || l.starts_with("  called from `") || l.starts_with("  ... ")
}

/// A native program's error output, as the other engines show it (rerender)
pub fn render_native_stderr(errs: &str, path: &str) -> String {
    let src = std::fs::read_to_string(path).ok().filter(|s| !s.is_empty()).unwrap_or_else(crate::stack::main_src);
    let lines: Vec<&str> = errs.lines().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < lines.len() {
        // an error line, then its stack (stack.rs)
        let mut j = i + 1;
        while j < lines.len() && is_stack_line(lines[j]) {
            j += 1;
        }
        out += &rerender(lines[i], &lines[i + 1..j], path, &src);
        out.push('\n');
        i = j;
    }
    out
}

/// `file:L:C: runtime error: msg` from native code (and the stack lines under it), rendered as
/// the other engines render it: with the source line and caret, or as JSON
fn rerender(line: &str, stack: &[&str], path: &str, src: &str) -> String {
    let parse = || -> Option<(String, crate::error::Error)> {
        let (head, msg) = line.split_once(": runtime error: ")?;
        let mut it = head.rsplitn(3, ':');
        let c: u32 = it.next()?.parse().ok()?;
        let l: u32 = it.next()?.parse().ok()?;
        let file = it.next()?.to_string();
        let mut e = crate::error::Error::new(crate::ast::Span { line: l, col: c }, msg).kind("runtime error");
        let mut frames = crate::stack::parse_lines(stack);
        if let Some(f) = frames.first_mut() {
            f.file = file.clone();
            f.line = l;
            f.col = c;
        }
        e.stack = Some(Box::new(crate::stack::Stack { calls: vec![], frames }));
        Some((file, e))
    };
    match parse() {
        Some((file, e)) => {
            let fsrc = if file == path { src.to_string() } else { crate::modules::sources().into_iter().find(|(p, _)| *p == file).map(|(_, s)| s).unwrap_or_default() };
            e.render(&file, &fsrc)
        }
        None => std::iter::once(line).chain(stack.iter().copied()).collect::<Vec<_>>().join("\n"),
    }
}

/// Per-file timing memory: (last interpreter run, last native build), in milliseconds.
fn timing_path(root: &Path, path: &str) -> PathBuf {
    let id = crate::hash::hex(&crate::hash::sha256(path.as_bytes()));
    root.join(".trine").join("runs").join(&id[..32])
}

pub fn timings(root: &Path, path: &str) -> (Option<u64>, Option<u64>) {
    let t = std::fs::read_to_string(timing_path(root, path)).unwrap_or_default();
    let mut it = t.split_whitespace().map(|x| x.parse::<u64>().ok());
    (it.next().flatten(), it.next().flatten())
}

fn record(root: &Path, path: &str, interp_ms: Option<u64>, build_ms: Option<u64>) {
    let (oi, ob) = timings(root, path);
    let (i, b) = (interp_ms.or(oi), build_ms.or(ob));
    let p = timing_path(root, path);
    if std::fs::create_dir_all(p.parent().unwrap()).is_ok() {
        let tmp = p.with_extension(format!("tmp{}", std::process::id()));
        if std::fs::write(&tmp, format!("{} {}\n", i.map_or("-".into(), |x| x.to_string()), b.map_or("-".into(), |x| x.to_string()))).is_ok() {
            std::fs::rename(&tmp, &p).ok();
        }
    }
}

pub fn record_interp(root: &Path, path: &str, started: Instant) {
    record(root, path, Some(started.elapsed().as_millis() as u64), None);
}

/// Should a cache miss compile first? Yes when the interpreter took longer last time than a
/// native build takes (with a 300 ms floor so short scripts never wait for the C compiler).
pub fn compile_first(root: &Path, path: &str) -> bool {
    match timings(root, path) {
        (Some(i), Some(b)) => i > b.max(300),
        (Some(i), None) => i > 2000,
        _ => false,
    }
}

/// Build the executable for `key` into the cache (atomically) and return it.
pub fn build_into_cache(prog: &crate::ast::Program, checked: &crate::types::Checked, path: &str, key: &str, sched: Option<&crate::sched::Schedule>) -> Result<PathBuf, String> {
    let root = root_of(path);
    let dir = bin_dir(&root).ok_or("no cache directory")?;
    let t = Instant::now();
    let tmp = dir.join(format!("{}.tmp{}", &key[..32], std::process::id()));
    let (exe, _) = crate::cgen::build_checked(prog, checked, path, Some(&tmp), false, None, sched, false)?;
    let dst = dir.join(&key[..32]);
    std::fs::rename(&exe, &dst).map_err(|e| e.to_string())?;
    record(&root, path, None, Some(t.elapsed().as_millis() as u64));
    prune(&dir, 128);
    Ok(dst)
}

/// Keep the `keep` most recently built executables.
fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut es: Vec<(SystemTime, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().len() == 32)
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if es.len() <= keep {
        return;
    }
    es.sort();
    for (_, p) in &es[..es.len() - keep] {
        std::fs::remove_file(p).ok();
    }
}

/// Start a detached background build of `path` for `key` (at most one per key at a time).
pub fn spawn_background_build(path: &str, key: &str) {
    if std::env::var_os("TRINE_NO_BACKGROUND").is_some() || !crate::cgen::have_cc() {
        return;
    }
    let root = root_of(path);
    let Some(dir) = bin_dir(&root) else { return };
    let lock = dir.join(format!("{}.lock", &key[..32]));
    // a lock older than 10 minutes belongs to a build that died
    if let Ok(m) = std::fs::metadata(&lock) {
        if m.modified().ok().and_then(|t| t.elapsed().ok()).map_or(true, |age| age.as_secs() < 600) {
            return;
        }
        std::fs::remove_file(&lock).ok();
    }
    if std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).is_err() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let spawned = std::process::Command::new(exe)
        .args(["__cache-build", path, key])
        .args(if crate::cgen::COUNT_STEPS.load(std::sync::atomic::Ordering::Relaxed) { &["--count-steps"][..] } else { &[][..] })
        .args(if crate::sysio::grants().allow_c { &["--allow-c"][..] } else { &[][..] })
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if spawned.is_err() {
        std::fs::remove_file(&lock).ok();
    }
}

/// `trine __cache-build <path> <key>`: the background half of a cache miss.
pub fn background_main(path: &str, key: &str, prog: &crate::ast::Program, checked: &crate::types::Checked, sched: Option<&crate::sched::Schedule>) {
    let root = root_of(path);
    let Some(dir) = bin_dir(&root) else { return };
    let lock = dir.join(format!("{}.lock", &key[..32]));
    // the source may have changed since the run that asked for this build: build only if it
    // still has this key (a stale build would never be looked up anyway)
    let fresh = std::fs::read(path).map(|s| self::key(path, &s) == key).unwrap_or(false);
    if fresh && lookup(&root, key).is_none() {
        let _ = build_into_cache(prog, checked, path, key, sched);
    }
    std::fs::remove_file(&lock).ok();
}
