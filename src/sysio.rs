//! Capability-gated I/O (roadmap #21) for the interpreter and the VM. The native runtime
//! (`trine_rt.h`) implements the same operations with the same messages.
//!
//! Authority is a value. `main(sys)` receives the only `Sys`; nothing can create one, so a
//! function that is never handed a `Sys`, a `Dir`, or a function that holds one can't touch the
//! outside world, and its type says so. File access goes through `Dir` capabilities, which exist
//! only for directories the user granted on the command line (`--allow-read=PATH`,
//! `--allow-write=PATH`) and can only be narrowed (`subdir`, `readonly`), never widened: names
//! that escape the directory, through `..`, absolute paths or symbolic links, are refused.

use crate::interp::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

#[derive(Debug)]
pub enum Cap {
    Sys,
    /// `shown` is the path as the program wrote it (printing never reveals absolute paths)
    Dir { root: PathBuf, write: bool, shown: String },
    /// a running Python script (37a): `python(dir, "script.py")`, called with `py_call`
    Py(PyProc),
}

/// The Python bridge (37a). The script runs in its own `python3` process under a small driver
/// (`PY_DRIVER`) that imports it and answers one request per two lines: the function name as a
/// JSON string, then the arguments as a JSON array. Answers are one line: `O <json>` or
/// `E <message>`. Line framing means the arguments can't smuggle in another request or name.
pub struct PyProc {
    pub shown: String,
    io: std::cell::RefCell<Option<(std::process::Child, std::process::ChildStdin, std::io::BufReader<std::process::ChildStdout>)>>,
}

impl std::fmt::Debug for PyProc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PyProc({})", self.shown)
    }
}

impl Drop for PyProc {
    fn drop(&mut self) {
        if let Some((mut child, stdin, _)) = self.io.borrow_mut().take() {
            drop(stdin); // EOF: the driver's loop ends
            let _ = child.wait();
        }
    }
}

pub const PY_DRIVER: &str = r#"import sys, json, importlib.util
sys.stdin.reconfigure(encoding="utf-8", newline="\n")
sys.stdout.reconfigure(encoding="utf-8", newline="\n")
out = sys.stdout
sys.stdout = sys.stderr
load_error = None
try:
    spec = importlib.util.spec_from_file_location("trine_script", sys.argv[1])
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
except BaseException as e:
    load_error = "can't load the script: %s: %s" % (type(e).__name__, e)
while True:
    name = sys.stdin.readline()
    args = sys.stdin.readline()
    if not args:
        break
    try:
        if load_error:
            raise RuntimeError(load_error)
        name = json.loads(name)
        f = getattr(m, name, None) if isinstance(name, str) and not name.startswith("_") else None
        if not callable(f):
            raise NameError("no function %r in the script" % (name,))
        args = json.loads(args)
        if not isinstance(args, list):
            raise TypeError("the arguments must be a JSON array")
        out.write("O " + json.dumps(f(*args)) + "\n")
    except BaseException as e:
        msg = str(e) if isinstance(e, RuntimeError) and load_error else "%s: %s" % (type(e).__name__, e)
        out.write("E " + msg.replace("\n", " ") + "\n")
    out.flush()
"#;

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn py_start(path: &Path, shown: &str) -> Result<PyProc, String> {
    use std::process::{Command, Stdio};
    // Windows installs from python.org name it `python` (the Store's is `python3`)
    let start = |exe: &str| Command::new(exe).arg("-c").arg(PY_DRIVER).arg(path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
    let spawned = match start("python3") {
        Err(e) if cfg!(windows) => start("python").map_err(|_| e),
        r => r,
    };
    let mut child = spawned.map_err(|e| format!("can't start python3: {}", e))?;
    let stdin = child.stdin.take().unwrap();
    let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    Ok(PyProc { shown: shown.to_string(), io: std::cell::RefCell::new(Some((child, stdin, stdout))) })
}

fn py_call(p: &PyProc, name: &str, args: &str) -> Result<String, String> {
    use std::io::{BufRead, Write};
    let mut io = p.io.borrow_mut();
    let Some((_, stdin, stdout)) = io.as_mut() else { return Err("the Python script has stopped".into()) };
    let req = format!("{}\n{}\n", json_str(name), args.replace(['\n', '\r'], " "));
    if stdin.write_all(req.as_bytes()).and_then(|_| stdin.flush()).is_err() {
        return Err("the Python script has stopped".into());
    }
    let mut line = String::new();
    match stdout.read_line(&mut line) {
        Ok(0) | Err(_) => Err("the Python script has stopped".into()),
        Ok(_) => {
            let line = line.trim_end_matches('\n');
            match line.split_at(line.len().min(2)) {
                ("O ", v) => Ok(v.to_string()),
                ("E ", m) => Err(m.to_string()),
                _ => Err("the Python script has stopped".into()),
            }
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct Grants {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    /// None: no environment access; Some(empty): all variables; Some(names): just those
    pub env: Option<Vec<String>>,
    pub args: Vec<String>,
    /// resource limits (S4): calls + loop iterations, heap bytes (native), seconds, output bytes
    pub max_steps: Option<u64>,
    /// `--allow-c`: calling C functions that aren't known-pure math (36a)
    pub allow_c: bool,
    /// `--allow-python`: starting Python scripts (37a)
    pub allow_python: bool,
    pub max_mem: Option<u64>,
    pub max_time: Option<f64>,
    pub max_output: Option<u64>,
}

/// `512`, `64K`, `256M`, `2G` (powers of 1024)
pub fn parse_size(s: &str) -> Option<u64> {
    let (num, mul) = match s.chars().last()? {
        'k' | 'K' => (&s[..s.len() - 1], 1u64 << 10),
        'm' | 'M' => (&s[..s.len() - 1], 1 << 20),
        'g' | 'G' => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    num.parse::<u64>().ok()?.checked_mul(mul)
}

static GRANTS: OnceLock<Grants> = OnceLock::new();

/// Parse grant flags (`--allow-read=P`, `--allow-write=P`, `--allow-env[=A,B]`) and program
/// arguments (everything after `--`). Returns the grants and the remaining (trine) flags.
pub fn parse_cli(args: &[String]) -> (Grants, Vec<String>) {
    let mut g = Grants::default();
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--" {
            g.args = it.cloned().collect();
            break;
        } else if let Some(p) = a.strip_prefix("--allow-read=") {
            g.read.push(PathBuf::from(p));
        } else if let Some(p) = a.strip_prefix("--allow-write=") {
            g.write.push(PathBuf::from(p));
        } else if a == "--allow-env" {
            g.env = Some(vec![]);
        } else if a == "--allow-c" {
            g.allow_c = true;
        } else if a == "--allow-python" {
            g.allow_python = true;
        } else if let Some(v) = a.strip_prefix("--max-steps=") {
            g.max_steps = v.replace('_', "").parse().ok();
        } else if let Some(v) = a.strip_prefix("--max-mem=") {
            g.max_mem = parse_size(v);
        } else if let Some(v) = a.strip_prefix("--max-time=") {
            g.max_time = v.trim_end_matches('s').parse().ok().filter(|t: &f64| *t > 0.0);
        } else if let Some(v) = a.strip_prefix("--max-output=") {
            g.max_output = parse_size(v);
        } else if let Some(ns) = a.strip_prefix("--allow-env=") {
            let mut names = g.env.take().unwrap_or_default();
            names.extend(ns.split(',').filter(|s| !s.is_empty()).map(String::from));
            g.env = Some(names);
        } else {
            rest.push(a.clone());
        }
    }
    (g, rest)
}

/// The same flags, to hand to a native executable.
pub fn to_cli(g: &Grants) -> Vec<String> {
    let mut v = Vec::new();
    v.extend(g.read.iter().map(|p| format!("--allow-read={}", p.display())));
    v.extend(g.write.iter().map(|p| format!("--allow-write={}", p.display())));
    match &g.env {
        Some(n) if n.is_empty() => v.push("--allow-env".into()),
        Some(n) => v.push(format!("--allow-env={}", n.join(","))),
        None => {}
    }
    if g.allow_c {
        v.push("--allow-c".into());
    }
    if g.allow_python {
        v.push("--allow-python".into());
    }
    if let Some(n) = g.max_steps {
        v.push(format!("--max-steps={}", n));
    }
    if let Some(n) = g.max_mem {
        v.push(format!("--max-mem={}", n));
    }
    if let Some(t) = g.max_time {
        v.push(format!("--max-time={}", t));
    }
    if let Some(n) = g.max_output {
        v.push(format!("--max-output={}", n));
    }
    v.push("--".into());
    v.extend(g.args.iter().cloned());
    v
}

/// Was any resource limit given?
pub fn limited() -> bool {
    let g = grants();
    g.max_steps.is_some() || g.max_mem.is_some() || g.max_time.is_some() || g.max_output.is_some()
}

pub fn set_grants(g: Grants) {
    let _ = GRANTS.set(g);
}

pub fn grants() -> &'static Grants {
    GRANTS.get_or_init(Grants::default)
}

thread_local! {
    static EFFECTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Has the program read input or touched files? (Then it can't be replayed natively: tier-up stops.)
pub fn had_effects() -> bool {
    EFFECTS.with(|e| e.get())
}

/// An unchecked C function was called (it may have done anything): no replay.
pub fn c_effect() {
    effect();
}

fn effect() {
    EFFECTS.with(|e| e.set(true));
}

pub fn sys() -> Value {
    Value::Cap(Rc::new(Cap::Sys))
}

fn ok(v: Value) -> Value {
    Value::Ctor("Ok".into(), Rc::new(vec![v]))
}
fn err(m: String) -> Value {
    Value::Ctor("Err".into(), Rc::new(vec![Value::Str(m.into())]))
}
fn s(x: &str) -> Value {
    Value::Str(x.into())
}

fn inside(p: &Path, root: &Path) -> bool {
    p == root || p.starts_with(root)
}

/// Resolve `name` inside `root`: no absolute paths, and the result (after following symbolic
/// links) must stay inside. For a path that doesn't exist yet (`for_write`), its parent must.
fn resolve(root: &Path, name: &str, for_write: bool) -> Result<PathBuf, String> {
    // absolute on any platform ("/x"; Windows also "\\x", "C:x"), and on Windows a second
    // separator ('\\') or an alternate data stream ("a.txt:s"): the same names are refused everywhere
    // a program could be moved to, as the native runtime does
    let b = name.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if name.is_empty() || Path::new(name).is_absolute() || b[0] == b'/' || (cfg!(windows) && (b[0] == b'\\' || drive || name.contains(':') || name.contains('\\'))) {
        return Err(format!("'{}' is outside the directory", name));
    }
    // `..` climbing above the directory is outside, whether or not the target exists (nothing
    // about the outside is revealed, and WASI, which can't see it, says the same)
    let mut depth = 0i64;
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return Err(format!("'{}' is outside the directory", name));
                }
            }
            _ => depth += 1,
        }
    }
    let joined = root.join(name);
    match std::fs::canonicalize(&joined) {
        Ok(c) if inside(&c, root) => Ok(c),
        Ok(_) => Err(format!("'{}' is outside the directory", name)),
        Err(_) if for_write => {
            let file = joined.file_name().map(|f| f.to_owned()).ok_or_else(|| format!("'{}' is outside the directory", name))?;
            if file == ".." || file == "." {
                return Err(format!("'{}' is outside the directory", name));
            }
            let parent = joined.parent().ok_or_else(|| format!("'{}' is outside the directory", name))?;
            match std::fs::canonicalize(parent) {
                Ok(c) if inside(&c, root) => Ok(c.join(file)),
                Ok(_) => Err(format!("'{}' is outside the directory", name)),
                Err(_) => Err(format!("'{}' doesn't exist", name)),
            }
        }
        Err(_) => Err(format!("'{}' doesn't exist", name)),
    }
}

/// The capability builtins. `None`: not one of them (or wrong arguments).
pub fn builtin(b: &str, args: &[Value]) -> Option<Value> {
    let cap = |v: &Value| match v {
        Value::Cap(c) => Some(c.clone()),
        _ => None,
    };
    Some(match (b, args) {
        ("args", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => Value::List(Rc::new(grants().args.iter().map(|a| s(a)).collect())),
        ("env", [Value::Cap(c), Value::Str(name)]) if matches!(**c, Cap::Sys) => {
            let allowed = match &grants().env {
                None => false,
                Some(ns) => ns.is_empty() || ns.iter().any(|n| n == &**name),
            };
            if !allowed {
                err(format!("no permission to read ${} (run with --allow-env={})", name, name))
            } else {
                match std::env::var(&**name) {
                    Ok(v) => ok(s(&v)),
                    Err(_) => err(format!("${} is not set", name)),
                }
            }
        }
        ("now", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => {
            effect();
            Value::Float(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0))
        }
        ("seed", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => {
            effect();
            let mut b = [0u8; 8];
            let got = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b));
            if got.is_err() {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
                b = (t ^ (std::process::id() as u64) << 32).to_le_bytes();
            }
            Value::Int(i64::from_le_bytes(b))
        }
        ("read_line", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => {
            effect();
            use std::io::BufRead;
            let mut raw = Vec::new();
            match std::io::stdin().lock().read_until(b'\n', &mut raw) {
                Ok(0) | Err(_) => Value::Ctor("None".into(), Rc::new(vec![])),
                Ok(_) if std::str::from_utf8(&raw).is_err() => Value::Ctor("None".into(), Rc::new(vec![])),
                Ok(_) => {
                    let mut line = String::from_utf8(raw).unwrap();
                    if line.ends_with('\n') {
                        line.pop();
                        if line.ends_with('\r') {
                            line.pop();
                        }
                    }
                    Value::Ctor("Some".into(), Rc::new(vec![s(&line)]))
                }
            }
        }
        ("read_all", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => {
            effect();
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut buf);
            s(&lossy(&buf))
        }
        ("dir", [Value::Cap(c), Value::Str(p)]) if matches!(**c, Cap::Sys) => {
            effect();
            let denied = || err(format!("no permission for '{}' (run with --allow-read={} or --allow-write={})", p, p, p));
            match std::fs::canonicalize(&**p) {
                Err(_) => {
                    // don't reveal whether an ungranted path exists
                    let any = grants().read.iter().chain(&grants().write).filter_map(|g| std::fs::canonicalize(g).ok()).any(|g| inside(&std::path::absolute(&**p).unwrap_or_default(), &g));
                    if any { err(format!("'{}' doesn't exist", p)) } else { denied() }
                }
                Ok(c) => {
                    let w = grants().write.iter().filter_map(|g| std::fs::canonicalize(g).ok()).any(|g| inside(&c, &g));
                    let r = w || grants().read.iter().filter_map(|g| std::fs::canonicalize(g).ok()).any(|g| inside(&c, &g));
                    if !r {
                        denied()
                    } else if !c.is_dir() {
                        err(format!("'{}' is not a directory", p))
                    } else {
                        ok(Value::Cap(Rc::new(Cap::Dir { root: c, write: w, shown: p.to_string() })))
                    }
                }
            }
        }
        ("python", [d, Value::Str(name)]) => {
            let c = cap(d)?;
            let Cap::Dir { root, .. } = &*c else { return None };
            effect();
            if !grants().allow_python {
                return Some(err(format!("running Python needs permission (run with --allow-python)")));
            }
            match resolve(root, name, false) {
                Err(m) => err(m),
                Ok(p) if !p.is_file() => err(format!("'{}' is not a file", name)),
                Ok(p) => match py_start(&p, name) {
                    Ok(pp) => ok(Value::Cap(Rc::new(Cap::Py(pp)))),
                    Err(m) => err(m),
                },
            }
        }
        ("py_call", [d, Value::Str(name), Value::Str(args)]) => {
            let c = cap(d)?;
            let Cap::Py(p) = &*c else { return None };
            effect();
            match py_call(p, name, args) {
                Ok(v) => ok(s(&v)),
                Err(m) => err(m),
            }
        }
        ("read_file", [d, Value::Str(name)]) => {
            let c = cap(d)?;
            let Cap::Dir { root, .. } = &*c else { return None };
            effect();
            match resolve(root, name, false) {
                Err(m) => err(m),
                Ok(p) if p.is_dir() => err(format!("'{}' is a directory", name)),
                Ok(p) => match read_nofollow(&p) {
                    Err(_) => err(format!("can't read '{}'", name)),
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(t) => ok(s(&t)),
                        Err(_) => err(format!("'{}' is not valid UTF-8", name)),
                    },
                },
            }
        }
        ("write_file", [d, Value::Str(name), Value::Str(text)]) => {
            let c = cap(d)?;
            let Cap::Dir { root, write, .. } = &*c else { return None };
            effect();
            if !write {
                return Some(err(format!("can't write '{}': the directory is read-only", name)));
            }
            match resolve(root, name, true) {
                Err(m) => err(m),
                Ok(p) if p.is_dir() => err(format!("'{}' is a directory", name)),
                Ok(p) => {
                    use std::io::Write;
                    // never follow a symbolic link at the last step (it could point outside)
                    match write_nofollow(&p).and_then(|mut f| f.write_all(text.as_bytes())) {
                        Ok(()) => ok(Value::Unit),
                        Err(_) => err(format!("can't write '{}'", name)),
                    }
                }
            }
        }
        ("list_dir", [d]) => {
            let c = cap(d)?;
            let Cap::Dir { root, .. } = &*c else { return None };
            effect();
            match std::fs::read_dir(root) {
                Err(_) => err(format!("can't read '{}'", d_shown(&c))),
                Ok(rd) => {
                    // byte order, then made valid (as the native runtime does)
                    let mut names: Vec<Vec<u8>> = rd.filter_map(|e| e.ok()).map(|e| name_bytes(&e.file_name())).collect();
                    names.sort();
                    ok(Value::List(Rc::new(names.iter().map(|n| s(&lossy(n))).collect())))
                }
            }
        }
        ("subdir", [d, Value::Str(name)]) => {
            let c = cap(d)?;
            let Cap::Dir { root, write, shown } = &*c else { return None };
            effect();
            match resolve(root, name, false) {
                Err(m) => err(m),
                Ok(p) if !p.is_dir() => err(format!("'{}' is not a directory", name)),
                Ok(p) => ok(Value::Cap(Rc::new(Cap::Dir { root: p, write: *write, shown: format!("{}/{}", shown.trim_end_matches('/'), name) }))),
            }
        }
        ("readonly", [d]) => {
            let c = cap(d)?;
            let Cap::Dir { root, shown, .. } = &*c else { return None };
            Value::Cap(Rc::new(Cap::Dir { root: root.clone(), write: false, shown: shown.clone() }))
        }
        _ => return None,
    })
}

fn read_nofollow(p: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut v = Vec::new();
    open_nofollow(p, false)?.read_to_end(&mut v)?;
    Ok(v)
}

fn write_nofollow(p: &Path) -> std::io::Result<std::fs::File> {
    open_nofollow(p, true)
}

/// Open `p` for reading or writing (created, truncated), refusing a symbolic link at the last step.
#[cfg(unix)]
fn open_nofollow(p: &Path, write: bool) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut o = std::fs::OpenOptions::new();
    if write {
        o.write(true).create(true).truncate(true);
    } else {
        o.read(true);
    }
    o.custom_flags(nofollow()).open(p)
}

/// Windows: open the link itself (never its target), then refuse it if it is a link (a symbolic
/// link or a junction), before anything is truncated.
#[cfg(windows)]
fn open_nofollow(p: &Path, write: bool) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let link = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "symbolic link");
    if std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(link());
    }
    let mut o = std::fs::OpenOptions::new();
    if write {
        o.write(true).create(true);
    } else {
        o.read(true);
    }
    let f = o.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(p)?;
    if f.metadata()?.file_type().is_symlink() {
        return Err(link());
    }
    if write {
        f.set_len(0)?;
    }
    Ok(f)
}

/// WebAssembly (WASI): the host's preopened directories confine the program; links are refused
/// by looking first.
#[cfg(not(any(unix, windows)))]
fn open_nofollow(p: &Path, write: bool) -> std::io::Result<std::fs::File> {
    if std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "symbolic link"));
    }
    let mut o = std::fs::OpenOptions::new();
    if write {
        o.write(true).create(true).truncate(true);
    } else {
        o.read(true);
    }
    o.open(p)
}

#[cfg(not(any(unix, windows)))]
fn name_bytes(n: &std::ffi::OsStr) -> Vec<u8> {
    n.to_string_lossy().into_owned().into_bytes()
}

/// A directory entry's name as bytes (UTF-8 on Windows, where names are UTF-16).
#[cfg(unix)]
fn name_bytes(n: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    n.as_bytes().to_vec()
}

#[cfg(windows)]
fn name_bytes(n: &std::ffi::OsStr) -> Vec<u8> {
    n.to_string_lossy().into_owned().into_bytes()
}

/// Invalid UTF-8 bytes each become U+FFFD (the native runtime's `str_lossy` does the same).
fn lossy(mut b: &[u8]) -> String {
    let mut out = String::new();
    loop {
        match std::str::from_utf8(b) {
            Ok(t) => {
                out.push_str(t);
                return out;
            }
            Err(e) => {
                let (ok, rest) = b.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(ok).unwrap());
                out.push('\u{FFFD}');
                b = &rest[1..];
            }
        }
    }
}

/// The next state of the generator (SplitMix64: add the golden gamma, then mix). Every state is
/// also the random value; `random_below(state, n)` maps it to 0..n-1.
pub fn splitmix(state: i64) -> i64 {
    let mut z = (state as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) as i64
}

fn d_shown(c: &Cap) -> String {
    match c {
        Cap::Dir { shown, .. } => shown.clone(),
        Cap::Sys => "sys".into(),
        Cap::Py(p) => p.shown.clone(),
    }
}

#[cfg(unix)]
fn nofollow() -> i32 {
    // O_NOFOLLOW (Linux and the BSDs/macOS differ; these are the common values)
    if cfg!(target_os = "linux") {
        0o400000
    } else {
        0x0100
    }
}

pub fn repr(c: &Cap) -> String {
    match c {
        Cap::Sys => "<sys>".into(),
        Cap::Dir { write: true, shown, .. } => format!("<dir {}>", shown),
        Cap::Dir { write: false, shown, .. } => format!("<dir {} (read-only)>", shown),
        Cap::Py(p) => format!("<python {}>", p.shown),
    }
}
