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
    /// a file being read line by line (M2): `open_lines(dir, name)`, read with `next_line`
    Lines { shown: String, r: std::cell::RefCell<Option<std::io::BufReader<std::fs::File>>> },
    /// a TCP connection (M2): `tcp_connect(sys, host, port)`; closed when dropped or by `tcp_close`
    Conn { shown: String, s: std::cell::RefCell<Option<(std::io::BufReader<std::net::TcpStream>, std::net::TcpStream)>> },
    /// a database (sqlite.rs): `open_db(dir, name)`
    Db { shown: String, db: DbFile },
    /// a server (serve.rs): `listen(sys, port)`
    Listen { shown: String, l: Listening },
    /// the network part of Sys (M4): `net(sys)`; http and tcp_connect to granted hosts, nothing
    /// else, so tasks may hold it
    Net,
}

pub struct Listening(std::cell::RefCell<crate::serve::Server>);

impl std::fmt::Debug for Listening {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Listening")
    }
}

pub struct DbFile(pub crate::sqlite::Database);

impl std::fmt::Debug for DbFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DbFile")
    }
}

/// The Python bridge (37a). The script runs in its own `python3` process under a small driver
/// (`PY_DRIVER`) that imports it and answers one request per two lines: the function name as a
/// JSON string, then the arguments as a JSON array. Answers are one line: `O <json>` or
/// `E <message>`. Line framing means the arguments can't smuggle in another request or name.
pub struct PyProc {
    pub shown: String,
    io: std::cell::RefCell<Option<(Running, std::process::ChildStdin, std::io::BufReader<std::process::ChildStdout>)>>,
}

impl std::fmt::Debug for PyProc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PyProc({})", self.shown)
    }
}

impl Drop for PyProc {
    fn drop(&mut self) {
        if let Some((child, stdin, _)) = self.io.borrow_mut().take() {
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
if sys.argv[1] == "--objects":
    # 37b: any importable module, its objects kept here and named by number
    import importlib, math, types
    objs = {}
    def keep(o):
        k = len(objs) + 1
        while k in objs:
            k += 1
        objs[k] = o
        return k
    def obj(k):
        if k not in objs:
            raise KeyError("no Python object %r (freed?)" % (k,))
        return objs[k]
    def arg(v):
        if isinstance(v, dict):
            if len(v) == 1 and "$py" in v:
                return obj(v["$py"])
            return {k: arg(x) for k, x in v.items()}
        if isinstance(v, list):
            return [arg(x) for x in v]
        return v
    def tojson(o, depth=0):
        if depth > 100:
            raise ValueError("nested too deeply to convert")
        if o is None or isinstance(o, (bool, int, str)):
            return o
        if isinstance(o, float):
            return None if math.isnan(o) or math.isinf(o) else o
        if isinstance(o, (list, tuple)):
            return [tojson(x, depth + 1) for x in o]
        if isinstance(o, dict):
            return {str(k): tojson(x, depth + 1) for k, x in o.items()}
        for conv in ("to_dict", "tolist"):
            f = getattr(o, conv, None)
            if callable(f):
                return tojson(f(), depth + 1)
        f = getattr(o, "item", None)
        if callable(f):
            return tojson(f(), depth + 1)
        raise TypeError("a %s can't be converted to JSON (keep it as an object, or call a method that gives numbers, text or lists)" % type(o).__name__)
    m = types.SimpleNamespace(**{
        "import": lambda name: keep(importlib.import_module(name)),
        "attr": lambda k, name: keep(getattr(obj(k), name)),
        "call": lambda k, args, kwargs: keep(obj(k)(*arg(args), **arg(kwargs))),
        "item": lambda k, key: keep(obj(k)[arg(key)]),
        "value": lambda v: keep(arg(v)),
        "json": lambda k: tojson(obj(k)),
        "str": lambda k: str(obj(k)),
        "free": lambda k: objs.pop(k, None) and None,
    })
else:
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

fn py_start(path: &std::ffi::OsStr, shown: &str) -> Result<PyProc, String> {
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
    Ok(PyProc { shown: shown.to_string(), io: std::cell::RefCell::new(Some((Running::new(child), stdin, stdout))) })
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
    /// `--allow-listen=8080,0.0.0.0:9000`: ports a server may answer on, and whether to the network
    pub listen: Vec<(bool, u16)>,
    /// `--allow-net[=host,host:port]` (M2): None: no network; Some(empty): any host
    pub net: Option<Vec<String>>,
    /// `--allow-run[=prog,prog]` (M2): None: no processes; Some(empty): any program
    pub run: Option<Vec<String>>,
    pub max_mem: Option<u64>,
    pub max_time: Option<f64>,
    pub max_output: Option<u64>,
    /// `--max-depth=N` (#17): how deep calls may nest; DEFAULT_DEPTH unless given
    pub max_depth: Option<u64>,
    /// `--untrusted`: limits on by default (UNTRUSTED_*), and no grant that gives everything
    pub untrusted: bool,
    /// the memory limit came from `--untrusted`, not from `--max-mem` (so `--interp`, which
    /// can't enforce it, runs without it instead of refusing)
    pub mem_from_preset: bool,
    /// an option whose value can't be understood: the command stops with this message, because
    /// ignoring it would run the program without the protection it asked for
    pub bad: Option<String>,
}

/// Calls may nest this deep unless `--max-depth` says otherwise, on every engine (NATIVE.md)
pub const DEFAULT_DEPTH: u64 = 20_000;
/// the most `--max-depth` accepts (each level needs stack reserved for it)
pub const MAX_DEPTH_LIMIT: u64 = 10_000_000;

/// The recursion-depth limit for this run
pub fn max_depth() -> usize {
    grants().max_depth.unwrap_or(DEFAULT_DEPTH) as usize
}

/// `--max-depth=N` among the command line's arguments, read before anything else runs (the
/// interpreter's thread needs a stack sized for it): None when absent or not a number in range
pub fn depth_arg(args: &[String]) -> Option<u64> {
    args.iter().take_while(|a| *a != "--").find_map(|a| a.strip_prefix("--max-depth=")).and_then(parse_depth)
}

/// `1000`, `1_000`
fn parse_count(v: &str) -> Option<u64> {
    v.replace('_', "").parse().ok().filter(|n| *n <= i64::MAX as u64)
}

/// `10`, `0.5`, `10s`: seconds, above 0 (and not `inf`)
fn parse_time(v: &str) -> Option<f64> {
    v.strip_suffix('s').unwrap_or(v).parse().ok().filter(|t: &f64| *t > 0.0 && *t <= 1e9)
}

fn parse_depth(v: &str) -> Option<u64> {
    v.replace('_', "").parse().ok().filter(|n| (1..=MAX_DEPTH_LIMIT).contains(n))
}

/// `--untrusted`'s limits, unless given explicitly
pub const UNTRUSTED_TIME: f64 = 30.0;
pub const UNTRUSTED_OUTPUT: u64 = 16 << 20;
pub const UNTRUSTED_MEM: u64 = 1 << 30;

/// The grants `--untrusted` refuses: each gives a program everything (any C function, any Python
/// code, any program). None if there are none.
pub fn untrusted_conflict(g: &Grants) -> Option<String> {
    if !g.untrusted {
        return None;
    }
    let flag = if g.allow_c {
        "--allow-c"
    } else if g.allow_python {
        "--allow-python"
    } else if g.run.as_ref().map_or(false, |r| r.is_empty()) {
        "--allow-run (with no program names)"
    } else if g.listen.iter().any(|(network, _)| *network) {
        return Some("--untrusted refuses --allow-listen on 0.0.0.0: it would open the program to the network (use the port alone, for this computer only)".into());
    } else {
        return None;
    };
    Some(format!("--untrusted refuses {}: it would give the program everything (drop one of the two)", flag))
}

/// `512`, `64K`, `256M`, `2G` (powers of 1024)
pub fn parse_size(s: &str) -> Option<u64> {
    let (num, mul) = match s.chars().last()? {
        'k' | 'K' => (&s[..s.len() - 1], 1u64 << 10),
        'm' | 'M' => (&s[..s.len() - 1], 1 << 20),
        'g' | 'G' => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    num.parse::<u64>().ok()?.checked_mul(mul).filter(|n| *n <= i64::MAX as u64)
}

/// Options that mean nothing without `=value`
pub const NEEDS_VALUE: &[&str] = &["--allow-read", "--allow-write", "--max-steps", "--max-mem", "--max-time", "--max-output", "--max-depth"];

static GRANTS: OnceLock<Grants> = OnceLock::new();

/// Parse grant flags (`--allow-read=P`, `--allow-write=P`, `--allow-env[=A,B]`) and program
/// arguments (everything after `--`). Returns the grants and the remaining (trine) flags.
pub fn parse_cli(args: &[String]) -> (Grants, Vec<String>) {
    let mut g = Grants::default();
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut bad = |why: &str| {
            if g.bad.is_none() {
                g.bad = Some(format!("{}: {}", a, why));
            }
        };
        const LISTEN: &str = "names a port, like 8080 (this computer only) or 0.0.0.0:8080 (the network)";
        if a == "--allow-listen" {
            bad(LISTEN);
            continue;
        }
        const SIZE: &str = "the size is a number of bytes, or one with K, M or G after it, like 64M";
        if let Some((flag, v)) = a.split_once('=') {
            let why = match flag {
                "--allow-read" | "--allow-write" if v.is_empty() => "names no folder",
                "--allow-net" | "--allow-run" | "--allow-env" if v.split(',').all(|x| x.is_empty()) => "names nothing to allow (without the `=`, it allows everything)",
                "--allow-listen" if crate::serve::parse_grant(v).is_none() => LISTEN,
                "--max-steps" if parse_count(v).is_none() => "the limit is a whole number, like 1000000",
                "--max-mem" | "--max-output" if parse_size(v).is_none() => SIZE,
                "--max-time" if parse_time(v).is_none() => "the time is a number of seconds above 0, like 10 or 0.5",
                "--max-depth" if parse_depth(v).is_none() => "the depth is a whole number from 1 to 10000000",
                _ => "",
            };
            if !why.is_empty() {
                bad(why);
                continue;
            }
        }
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
        } else if let Some(v) = a.strip_prefix("--allow-listen=") {
            g.listen.extend(crate::serve::parse_grant(v).unwrap_or_default());
        } else if a == "--allow-net" {
            g.net = Some(vec![]);
        } else if let Some(hs) = a.strip_prefix("--allow-net=") {
            let mut v = g.net.take().unwrap_or_default();
            v.extend(hs.split(',').filter(|s| !s.is_empty()).map(|h| h.to_ascii_lowercase()));
            g.net = Some(v);
        } else if a == "--allow-run" {
            g.run = Some(vec![]);
        } else if let Some(ps) = a.strip_prefix("--allow-run=") {
            let mut v = g.run.take().unwrap_or_default();
            v.extend(ps.split(',').filter(|s| !s.is_empty()).map(String::from));
            g.run = Some(v);
        } else if let Some(v) = a.strip_prefix("--max-steps=") {
            g.max_steps = parse_count(v);
        } else if let Some(v) = a.strip_prefix("--max-mem=") {
            g.max_mem = parse_size(v);
        } else if let Some(v) = a.strip_prefix("--max-time=") {
            g.max_time = parse_time(v);
        } else if let Some(v) = a.strip_prefix("--max-output=") {
            g.max_output = parse_size(v);
        } else if let Some(v) = a.strip_prefix("--max-depth=") {
            g.max_depth = parse_depth(v);
        } else if a == "--untrusted" {
            g.untrusted = true;
        } else if let Some(ns) = a.strip_prefix("--allow-env=") {
            let mut names = g.env.take().unwrap_or_default();
            names.extend(ns.split(',').filter(|s| !s.is_empty()).map(String::from));
            g.env = Some(names);
        } else {
            rest.push(a.clone());
        }
    }
    if g.untrusted {
        g.max_time = g.max_time.or(Some(UNTRUSTED_TIME));
        g.max_output = g.max_output.or(Some(UNTRUSTED_OUTPUT));
        if g.max_mem.is_none() {
            g.max_mem = Some(UNTRUSTED_MEM);
            g.mem_from_preset = true;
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
    for (flag, list) in [("--allow-net", &g.net), ("--allow-run", &g.run)] {
        match list {
            Some(n) if n.is_empty() => v.push(flag.into()),
            Some(n) => v.push(format!("{}={}", flag, n.join(","))),
            None => {}
        }
    }
    v.extend(g.listen.iter().map(|(network, port)| format!("--allow-listen={}{}", if *network { "0.0.0.0:" } else { "" }, port)));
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
    if let Some(n) = g.max_depth {
        v.push(format!("--max-depth={}", n));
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

/// The program's standard input, when the real one is a debugger's (`trine debug --input=FILE`)
static INPUT: std::sync::Mutex<Option<std::io::Cursor<Vec<u8>>>> = std::sync::Mutex::new(None);

pub fn set_input(bytes: Vec<u8>) {
    *INPUT.lock().unwrap() = Some(std::io::Cursor::new(bytes));
}

pub fn set_grants(g: Grants) {
    let _ = GRANTS.set(g);
}

pub fn grants() -> &'static Grants {
    // SAFETY: null, or a Grants that `fake` leaked, which is never freed or changed
    match unsafe { FAKED.load(std::sync::atomic::Ordering::Relaxed).as_ref() } {
        Some(g) => g,
        None => GRANTS.get_or_init(Grants::default),
    }
}

// ---- a test's pretend world (std/fake.tr, docs/TESTING.md) ----
//
// `fake_sys` swaps what a Sys reaches: the grants become one temporary folder and nothing else,
// so every check that refuses a real program refuses the test too. A test gets a Sys only from
// `fake_sys`, so nothing real is reachable while one is in place.

/// The grants while a test has a `fake_sys`
static FAKED: std::sync::atomic::AtomicPtr<Grants> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

struct Fake {
    /// where the pretend folders are made: `root/1`, `root/2`...
    root: PathBuf,
    made: usize,
    /// of the test's `fake_sys`: its environment and the time
    world: Option<(Vec<(String, String)>, f64)>,
}
static FAKE: std::sync::Mutex<Option<Fake>> = std::sync::Mutex::new(None);

/// A temporary folder that only this process uses. The caller removes it.
pub fn temp_folder(name: &str) -> Result<PathBuf, String> {
    for n in 0..1000 {
        let d = std::env::temp_dir().join(format!("trine-{}-{}-{}", name, std::process::id(), n));
        // (creating it fails if anything is there already, so nobody can prepare it)
        match std::fs::create_dir(&d) {
            Ok(()) => return Ok(crate::modules::canonical(&d)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("can't create {}: {}", d.display(), e)),
        }
    }
    Err("can't create a temporary folder".into())
}

/// A test starts (its pretend folders go in `root`) or, with None, is over
pub fn fake_root(root: Option<PathBuf>) {
    FAKED.store(std::ptr::null_mut(), std::sync::atomic::Ordering::Relaxed);
    *INPUT.lock().unwrap() = None;
    *FAKE.lock().unwrap() = root.map(|root| Fake { root, made: 0, world: None });
}

/// `fake_sys_from(files, env, args, input, now)`, `fake_dir_from(files)`
pub fn fake(args: &[Value]) -> Result<Value, String> {
    let text = |v: &Value| if let Value::Str(s) = v { s.to_string() } else { String::new() };
    let pairs = |v: &Value| if let Value::Map(m) = v { m.iter().map(|(k, v)| (text(k), text(v))).collect() } else { vec![] };
    let mut lock = FAKE.lock().unwrap();
    let f = lock.as_mut().ok_or("fake_sys and fake_dir work only under `trine test`")?;
    if args.len() > 1 && f.world.is_some() {
        return Err("a test can have only one fake_sys".into());
    }
    f.made += 1;
    let root = f.root.join(f.made.to_string());
    std::fs::create_dir(&root).map_err(|_| "can't create a pretend folder")?;
    let root = std::fs::canonicalize(&root).map_err(|_| "can't create a pretend folder")?;
    for (name, content) in pairs(&args[0]) {
        fake_file(&root, &name, &content).map_err(|m| format!("a pretend file: {}", m))?;
    }
    let [_, env, argv, input, Value::Float(now)] = args else {
        return Ok(Value::Cap(Rc::new(Cap::Dir { root, write: true, shown: "fake".into() })));
    };
    let argv = if let Value::List(xs) = argv { xs.iter().map(text).collect() } else { vec![] };
    let real = GRANTS.get_or_init(Grants::default);
    let g = Grants { read: vec![root.clone()], write: vec![root], env: Some(vec![]), args: argv, max_steps: real.max_steps, max_mem: real.max_mem, max_time: real.max_time, max_output: real.max_output, max_depth: real.max_depth, ..Grants::default() };
    f.world = Some((pairs(env), *now));
    set_input(text(input).into_bytes());
    FAKED.store(Box::leak(Box::new(g)), std::sync::atomic::Ordering::Relaxed);
    Ok(Value::Cap(Rc::new(Cap::Sys)))
}

/// One file of a pretend folder, with the folders in its name (checked as any name in a Dir is)
fn fake_file(root: &Path, name: &str, content: &str) -> Result<(), String> {
    for (i, _) in name.match_indices('/') {
        let d = resolve(root, &name[..i], true)?;
        if !d.is_dir() {
            std::fs::create_dir(&d).map_err(|_| format!("can't write '{}'", name))?;
        }
    }
    let p = resolve(root, name, true)?;
    if p.is_dir() {
        return Err(format!("'{}' is a directory", name));
    }
    std::fs::write(&p, content).map_err(|_| format!("can't write '{}'", name))
}

/// The pretend world's (time, environment), while a test has one
fn faked<T>(f: impl Fn(&[(String, String)], f64) -> T) -> Option<T> {
    if FAKED.load(std::sync::atomic::Ordering::Relaxed).is_null() {
        return None;
    }
    FAKE.lock().unwrap().as_ref().and_then(|x| x.world.as_ref()).map(|(env, now)| f(env, *now))
}

thread_local! {
    static EFFECTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Has the program read input or touched files? (Then it can't be replayed natively: tier-up stops.)
/// `seed(sys)`: 64 bits from the operating system's cryptographic random source, or None if it
/// has none (never a guessable fallback such as the clock: a seed may be used as a secret)
pub fn seed() -> Option<i64> {
    effect();
    if faked(|_, _| ()).is_some() {
        return Some(1); // (a test gives the same result every time)
    }
    os_random().map(|v| v as i64)
}

/// 8 bytes from the OS: getrandom-backed /dev/urandom on Unix, BCryptGenRandom on Windows,
/// WASI's random_get in WebAssembly
fn os_random() -> Option<u64> {
    let mut b = [0u8; 8];
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(alg: *mut core::ffi::c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;
        // SAFETY: b is 8 writable bytes; a null algorithm handle with this flag is the documented use
        let status = unsafe { BCryptGenRandom(core::ptr::null_mut(), b.as_mut_ptr(), 8, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        return if status == 0 { Some(u64::from_le_bytes(b)) } else { None };
    }
    #[cfg(target_os = "wasi")]
    {
        #[link(wasm_import_module = "wasi_snapshot_preview1")]
        unsafe extern "C" {
            fn random_get(buf: *mut u8, len: usize) -> u16;
        }
        // SAFETY: b is 8 writable bytes
        let errno = unsafe { random_get(b.as_mut_ptr(), 8) };
        return if errno == 0 { Some(u64::from_le_bytes(b)) } else { None };
    }
    #[cfg(not(any(windows, target_os = "wasi")))]
    {
        let got = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b));
        got.ok().map(|_| u64::from_le_bytes(b))
    }
}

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

/// Is this part of a path a Windows device's name (with any extension)?
fn is_device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        s => s.strip_prefix("COM").or_else(|| s.strip_prefix("LPT")).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")),
    }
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
    // Windows drops a trailing dot or space from a name ("a.txt." opens "a.txt"), but only
    // where the path goes through Win32's normalization: refused in every engine instead, so
    // they agree and a check on names can't be fooled by it (#11)
    if cfg!(windows) && name.split('/').any(|p| p != "." && p != ".." && (p.ends_with('.') || p.ends_with(' '))) {
        return Err(format!("'{}': Windows doesn't keep a name that ends in a dot or a space", name));
    }
    // `NUL`, `con.txt`: devices, whatever the folder. Win32 opens the device, a `\\?\` path makes
    // a file few programs can open or delete: refused in every engine, so they agree
    if cfg!(windows) && name.split('/').any(is_device) {
        return Err(format!("'{}': Windows keeps that name for a device", name));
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
                let value = match faked(|env, _| env.iter().find(|(k, _)| k == &**name).map(|(_, v)| v.clone())) {
                    Some(v) => v,
                    None => std::env::var(&**name).ok(),
                };
                match value {
                    Some(v) => ok(s(&v)),
                    None => err(format!("${} is not set", name)),
                }
            }
        }
        ("now", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => {
            effect();
            if let Some(t) = faked(|_, now| now) {
                return Some(Value::Float(t));
            }
            Value::Float(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0))
        }
        ("read_line", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => {
            effect();
            use std::io::BufRead;
            let mut raw = Vec::new();
            let read = match INPUT.lock().unwrap().as_mut() {
                Some(i) => i.read_until(b'\n', &mut raw),
                None => std::io::stdin().lock().read_until(b'\n', &mut raw),
            };
            match read {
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
            let _ = match INPUT.lock().unwrap().as_mut() {
                Some(i) => std::io::Read::read_to_end(i, &mut buf),
                None => std::io::Read::read_to_end(&mut std::io::stdin(), &mut buf),
            };
            s(&lossy(&buf))
        }
        ("dir", [Value::Cap(c), Value::Str(p)]) if matches!(**c, Cap::Sys) => {
            effect();
            if faked(|_, _| ()).is_some() {
                return Some(match resolve(&grants().read[0], p, false) {
                    Ok(c) if c.is_dir() => ok(Value::Cap(Rc::new(Cap::Dir { root: c, write: true, shown: p.to_string() }))),
                    Ok(_) => err(format!("'{}' is not a directory", p)),
                    Err(m) => err(m),
                });
            }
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
                Ok(p) => match py_start(p.as_os_str(), name) {
                    Ok(pp) => ok(Value::Cap(Rc::new(Cap::Py(pp)))),
                    Err(m) => err(m),
                },
            }
        }
        // 37b: Python with any importable module, objects kept by number (library python.tr)
        ("web_listen", [Value::Cap(c), Value::Int(port)]) if matches!(**c, Cap::Sys) => {
            effect();
            match crate::serve::allowed(*port).and_then(|network| Ok((network, crate::serve::Server::open(*port as u16, network)?))) {
                Err(m) => err(m),
                Ok((network, l)) => {
                    let port = l.port();
                    let shown = format!("{}:{}", if network { "0.0.0.0" } else { "127.0.0.1" }, port);
                    let c = Value::Cap(Rc::new(Cap::Listen { shown, l: Listening(std::cell::RefCell::new(l)) }));
                    ok(Value::Ctor(crate::parser::tuple_name(3).as_str().into(), Rc::new(vec![c, Value::Bool(network), Value::Int(port as i64)])))
                }
            }
        }
        ("web_next", [c, Value::Int(most)]) => {
            let c = cap(c)?;
            let Cap::Listen { l, .. } = &*c else { return None };
            effect();
            use std::io::Write;
            std::io::stdout().flush().ok();
            let next = l.0.borrow_mut().next((*most).max(0) as usize);
            match next {
                None => none(),
                Some((id, head, body)) => some(Value::Ctor(crate::parser::tuple_name(3).as_str().into(), Rc::new(vec![Value::Int(id), s(&lossy(&head)), s(&lossy(&body))]))),
            }
        }
        ("web_reply", [c, Value::Int(id), Value::Str(head), Value::Str(body)]) => {
            let c = cap(c)?;
            let Cap::Listen { l, .. } = &*c else { return None };
            effect();
            l.0.borrow_mut().reply(*id, [head.as_bytes(), body.as_bytes()].concat(), None);
            Value::Unit
        }
        ("web_file", [c, Value::Int(id), Value::Str(head), d, Value::Str(name)]) => {
            let (c, d) = (cap(c)?, cap(d)?);
            let Cap::Listen { l, .. } = &*c else { return None };
            let Cap::Dir { root, .. } = &*d else { return None };
            effect();
            match resolve(root, name, false) {
                Err(m) => err(m),
                Ok(p) if p.is_dir() => err(format!("'{}' is a directory", name)),
                Ok(p) => match open_nofollow(&p, READ).ok().and_then(|f| f.metadata().ok().filter(|m| m.is_file()).map(|m| (f, m.len()))) {
                    None => err(format!("can't read '{}'", name)),
                    Some((f, size)) => {
                        l.0.borrow_mut().reply(*id, format!("{}Content-Length: {}\r\n\r\n", head, size).into_bytes(), Some((f, size)));
                        ok(Value::Unit)
                    }
                },
            }
        }
        ("db_open", [c, Value::Str(name)]) => {
            let c = cap(c)?;
            let Cap::Dir { root, write, .. } = &*c else { return None };
            effect();
            match resolve(root, name, *write) {
                Err(m) => err(m),
                Ok(p) if p.is_dir() => err(format!("'{}' is a directory", name)),
                Ok(p) => match crate::sqlite::Database::open(&crate::modules::plain(&p), name, *write) {
                    Ok(db) => ok(Value::Cap(Rc::new(Cap::Db { shown: name.to_string(), db: DbFile(db) }))),
                    Err(m) => err(m),
                },
            }
        }
        ("db_run", [c, Value::Str(sql), Value::List(kinds), Value::List(ints), Value::List(floats), Value::List(strs)]) => {
            let c = cap(c)?;
            let Cap::Db { db, .. } = &*c else { return None };
            effect();
            let int = |v: &Value| if let Value::Int(i) = v { *i } else { 0 };
            let kinds: Vec<i64> = kinds.iter().map(int).collect();
            let ints: Vec<i64> = ints.iter().map(int).collect();
            let floats: Vec<f64> = floats.iter().map(|v| if let Value::Float(f) = v { *f } else { 0.0 }).collect();
            let strs: Vec<String> = strs.iter().map(|v| if let Value::Str(s) = v { s.to_string() } else { String::new() }).collect();
            match db.0.run(sql, &kinds, &ints, &floats, &strs) {
                Err(m) => err(m),
                Ok(a) => {
                    let list = |xs: Vec<Value>| Value::List(Rc::new(xs));
                    let tuple = |xs: Vec<Value>| Value::Ctor(crate::parser::tuple_name(xs.len()).as_str().into(), Rc::new(xs));
                    ok(tuple(vec![
                        tuple(vec![Value::Int(a.changed), list(a.names.iter().map(|x| s(x)).collect()), list(a.kinds.into_iter().map(Value::Int).collect())]),
                        tuple(vec![list(a.ints.into_iter().map(Value::Int).collect()), list(a.floats.into_iter().map(Value::Float).collect()), list(a.strs.iter().map(|x| s(x)).collect())]),
                    ]))
                }
            }
        }
        ("py_start", [c]) => {
            let c = cap(c)?;
            if !matches!(&*c, Cap::Sys) {
                return None;
            }
            effect();
            if !grants().allow_python {
                return Some(err("running Python needs permission (run with --allow-python)".to_string()));
            }
            match py_start(std::ffi::OsStr::new("--objects"), "objects") {
                Ok(pp) => ok(Value::Cap(Rc::new(Cap::Py(pp)))),
                Err(m) => err(m),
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
            match read_dir_beneath(root) {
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
        ("append_file", [d, Value::Str(name), Value::Str(text)]) => {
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
                    match open_nofollow(&p, APPEND).and_then(|mut f| f.write_all(text.as_bytes())) {
                        Ok(()) => ok(Value::Unit),
                        Err(_) => err(format!("can't write '{}'", name)),
                    }
                }
            }
        }
        ("open_lines", [d, Value::Str(name)]) => {
            let c = cap(d)?;
            let Cap::Dir { root, .. } = &*c else { return None };
            effect();
            match resolve(root, name, false) {
                Err(m) => err(m),
                Ok(p) if p.is_dir() => err(format!("'{}' is a directory", name)),
                Ok(p) => match open_nofollow(&p, READ) {
                    Err(_) => err(format!("can't read '{}'", name)),
                    Ok(f) => ok(Value::Cap(Rc::new(Cap::Lines { shown: name.to_string(), r: std::cell::RefCell::new(Some(std::io::BufReader::new(f))) }))),
                },
            }
        }
        ("next_line", [d]) => {
            let c = cap(d)?;
            let Cap::Lines { r, .. } = &*c else { return None };
            effect();
            use std::io::BufRead;
            let mut raw = Vec::new();
            let mut g = r.borrow_mut();
            let got = match g.as_mut() {
                Some(rd) => rd.read_until(b'\n', &mut raw).unwrap_or(0),
                None => 0,
            };
            if got == 0 {
                *g = None; // at the end: the file is closed
                none()
            } else {
                some(s(&strip_eol(&raw)))
            }
        }
        ("run", [Value::Cap(c), Value::List(cmd)]) if matches!(**c, Cap::Sys) => {
            effect();
            run_process(cmd, None)
        }
        ("run_input", [Value::Cap(c), Value::List(cmd), Value::Str(input)]) if matches!(**c, Cap::Sys) => {
            effect();
            run_process(cmd, Some(input))
        }
        ("net", [Value::Cap(c)]) if matches!(**c, Cap::Sys) => Value::Cap(Rc::new(Cap::Net)),
        ("tcp_connect", [Value::Cap(c), Value::Str(host), Value::Int(port)]) if matches!(**c, Cap::Sys | Cap::Net) => {
            effect();
            match tcp_open(host, *port) {
                Err(m) => err(m),
                Ok(st) => match st.try_clone() {
                    Err(_) => err(format!("can't connect to {}:{}", host, port)),
                    Ok(w) => ok(Value::Cap(Rc::new(Cap::Conn { shown: format!("{}:{}", host, port), s: std::cell::RefCell::new(Some((std::io::BufReader::new(st), w))) }))),
                },
            }
        }
        ("tcp_send", [d, Value::Str(text)]) => {
            let c = cap(d)?;
            let Cap::Conn { shown, s: st } = &*c else { return None };
            effect();
            use std::io::Write;
            match st.borrow_mut().as_mut() {
                None => err(format!("the connection to {} is closed", shown)),
                Some((_, w)) => match w.write_all(text.as_bytes()).and_then(|_| w.flush()) {
                    Ok(()) => ok(Value::Unit),
                    Err(_) => err(format!("can't send to {}", shown)),
                },
            }
        }
        ("tcp_read_line", [d]) => {
            let c = cap(d)?;
            let Cap::Conn { shown, s: st } = &*c else { return None };
            effect();
            use std::io::BufRead;
            match st.borrow_mut().as_mut() {
                None => err(format!("the connection to {} is closed", shown)),
                Some((r, _)) => {
                    let mut raw = Vec::new();
                    match r.read_until(b'\n', &mut raw) {
                        Err(_) => err(format!("can't read from {}", shown)),
                        Ok(0) => ok(none()),
                        Ok(_) => ok(some(s(&strip_eol(&raw)))),
                    }
                }
            }
        }
        ("tcp_read_all", [d]) => {
            let c = cap(d)?;
            let Cap::Conn { shown, s: st } = &*c else { return None };
            effect();
            match st.borrow_mut().as_mut() {
                None => err(format!("the connection to {} is closed", shown)),
                Some((r, _)) => {
                    let mut raw = Vec::new();
                    match std::io::Read::read_to_end(r, &mut raw) {
                        Err(_) => err(format!("can't read from {}", shown)),
                        Ok(_) => ok(s(&lossy(&raw))),
                    }
                }
            }
        }
        ("tcp_close", [d]) => {
            let c = cap(d)?;
            let Cap::Conn { s: st, .. } = &*c else { return None };
            effect();
            if let Some((_, w)) = st.borrow_mut().take() {
                let _ = w.shutdown(std::net::Shutdown::Both);
            }
            Value::Unit
        }
        ("http", [Value::Cap(c), Value::Str(method), Value::Str(url), Value::Map(hs), Value::Str(body)]) if matches!(**c, Cap::Sys | Cap::Net) => {
            effect();
            let mut headers = Vec::new();
            for (k, v) in hs.iter() {
                match (k, v) {
                    (Value::Str(k), Value::Str(v)) => headers.push((k.to_string(), v.to_string())),
                    _ => return None,
                }
            }
            match http_request(method, url, &headers, body) {
                Err(m) => err(m),
                Ok((status, hdrs, text)) => {
                    let m = crate::collections::map_from(hdrs.into_iter().map(|(k, v)| (s(&k), s(&v))).collect());
                    ok(Value::Ctor("#T3".into(), Rc::new(vec![Value::Int(status), m, s(&text)])))
                }
            }
        }
        _ => return None,
    })
}

fn none() -> Value {
    Value::Ctor("None".into(), Rc::new(vec![]))
}
fn some(v: Value) -> Value {
    Value::Ctor("Some".into(), Rc::new(vec![v]))
}

/// A line without its `\n` (or `\r\n`), invalid UTF-8 replaced (as `read_all` does)
fn strip_eol(raw: &[u8]) -> String {
    let mut b = raw;
    if b.last() == Some(&b'\n') {
        b = &b[..b.len() - 1];
        if b.last() == Some(&b'\r') {
            b = &b[..b.len() - 1];
        }
    }
    lossy(b)
}

/// The network grant: `--allow-net` (any host) or a list of `host` / `host:port`
pub fn net_allowed(host: &str, port: i64) -> Result<(), String> {
    let h = host.to_ascii_lowercase();
    let ok = match &grants().net {
        None => false,
        Some(hs) => hs.is_empty() || hs.iter().any(|g| *g == h || *g == format!("{}:{}", h, port)),
    };
    if ok {
        Ok(())
    } else {
        Err(format!("no permission to connect to {}:{} (run with --allow-net={})", host, port, host))
    }
}

/// Connect (60 seconds at most, for connecting and for each read or write)
fn tcp_open(host: &str, port: i64) -> Result<std::net::TcpStream, String> {
    net_allowed(host, port)?;
    if !(1..=65535).contains(&port) {
        return Err(format!("port {} is out of range (1 to 65535)", port));
    }
    if cfg!(target_os = "wasi") {
        return Err("the network isn't available in WebAssembly".into());
    }
    use std::net::ToSocketAddrs;
    let fail = || format!("can't connect to {}:{}", host, port);
    let addrs = (host, port as u16).to_socket_addrs().map_err(|_| format!("can't find the host '{}'", host))?;
    let t = std::time::Duration::from_secs(60);
    for a in addrs {
        if let Ok(st) = std::net::TcpStream::connect_timeout(&a, t) {
            let _ = st.set_read_timeout(Some(t));
            let _ = st.set_write_timeout(Some(t));
            return Ok(st);
        }
    }
    Err(fail())
}

/// The programs this one started and waits for (`run`, Python, curl), so a time limit stops them too
static CHILDREN: std::sync::Mutex<Vec<std::sync::Arc<std::sync::Mutex<std::process::Child>>>> = std::sync::Mutex::new(Vec::new());

/// A started program that `kill_children` can stop meanwhile
struct Running(std::sync::Arc<std::sync::Mutex<std::process::Child>>);

impl Running {
    fn new(child: std::process::Child) -> Running {
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        CHILDREN.lock().unwrap().push(child.clone());
        Running(child)
    }
    /// (the lock is never held while waiting)
    fn wait(&self) -> std::io::Result<std::process::ExitStatus> {
        loop {
            if let Some(s) = self.0.lock().unwrap().try_wait()? {
                return Ok(s);
            }
            std::thread::sleep(std::time::Duration::from_micros(500));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        CHILDREN.lock().unwrap().retain(|c| !std::sync::Arc::ptr_eq(c, &self.0));
    }
}

/// Stop every program in CHILDREN (the process is about to end)
pub fn kill_children() {
    for c in CHILDREN.lock().unwrap().iter() {
        let _ = c.lock().unwrap().kill();
    }
}

/// `Child::wait_with_output`, for a child `kill_children` can stop meanwhile
fn wait_child(mut child: std::process::Child) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let child = Running::new(child);
    let errs = std::thread::spawn(move || {
        let mut v = Vec::new();
        err.map(|mut e| e.read_to_end(&mut v));
        v
    });
    let mut stdout = Vec::new();
    let read = out.map_or(Ok(0), |mut o| o.read_to_end(&mut stdout));
    let stderr = errs.join().unwrap_or_default();
    let status = child.wait(); // (it has closed its outputs, so it is ending)
    read?;
    Ok(std::process::Output { status: status?, stdout, stderr })
}

/// `run(sys, [program, args...])`: the exit status, the output and the error output (invalid
/// UTF-8 replaced). The program is found on the PATH; there is no shell.
fn run_process(cmd: &[Value], input: Option<&str>) -> Value {
    let parts: Vec<String> = cmd.iter().filter_map(|v| if let Value::Str(x) = v { Some(x.to_string()) } else { None }).collect();
    let Some(prog) = parts.first() else { return err("run needs a program to run".into()) };
    let allowed = match &grants().run {
        None => false,
        Some(ps) => ps.is_empty() || ps.iter().any(|p| p == prog),
    };
    if !allowed {
        return err(format!("no permission to run '{}' (run with --allow-run={})", prog, prog));
    }
    if cfg!(target_os = "wasi") {
        return err("processes aren't available in WebAssembly".into());
    }
    use std::process::{Command, Stdio};
    let child = Command::new(prog)
        .args(&parts[1..])
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(_) => return err(format!("can't run '{}'", prog)),
    };
    // feed the input on its own thread, so a child that writes a lot before reading can't block us
    let feeder = input.and_then(|i| {
        let mut stdin = child.stdin.take()?;
        let i = i.to_string();
        Some(std::thread::spawn(move || {
            let _ = std::io::Write::write_all(&mut stdin, i.as_bytes());
        }))
    });
    let out = wait_child(child);
    if let Some(f) = feeder {
        let _ = f.join();
    }
    match out {
        Err(_) => err(format!("can't run '{}'", prog)),
        Ok(o) => {
            #[cfg(unix)]
            let code = {
                use std::os::unix::process::ExitStatusExt;
                o.status.code().unwrap_or_else(|| 128 + o.status.signal().unwrap_or(0))
            };
            #[cfg(not(unix))]
            let code = o.status.code().unwrap_or(-1);
            ok(Value::Ctor("#T3".into(), Rc::new(vec![Value::Int(code as i64), s(&lossy(&o.stdout)), s(&lossy(&o.stderr))])))
        }
    }
}

/// A parsed URL: (https?, host, port, path with query)
fn parse_url(url: &str) -> Result<(bool, String, i64, String), String> {
    let bad = || format!("'{}' is not an http:// or https:// URL", url);
    let (tls, rest) = if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else {
        return Err(bad());
    };
    let (hostport, path) = match rest.find(|c| c == '/' || c == '?' || c == '#') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let path = path.split('#').next().unwrap_or("");
    let path = if path.starts_with('?') { format!("/{}", path) } else if path.is_empty() { "/".to_string() } else { path.to_string() };
    if hostport.is_empty() || hostport.contains('@') || hostport.contains(|c: char| c.is_whitespace()) || path.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(bad());
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => match p.parse::<i64>() {
            Ok(n) if p.bytes().all(|b| b.is_ascii_digit()) => (h.to_string(), n),
            _ => return Err(bad()),
        },
        _ => (hostport.to_string(), if tls { 443 } else { 80 }),
    };
    // an IPv6 address is in brackets, and they are nowhere else
    let host = match host.strip_prefix('[') {
        Some(h) => h.strip_suffix(']').ok_or_else(bad)?.to_string(),
        None => host,
    };
    if host.is_empty() || host.contains(['[', ']']) {
        return Err(bad());
    }
    Ok((tls, host, port, path))
}

/// `http(sys, method, url, headers, body)`: (status, headers with lowercase names, body).
/// http:// is spoken directly (HTTP/1.1, `Connection: close`); https:// goes through `curl`.
/// Redirects are not followed (a redirect's host may not be granted): the status and the
/// `location` header say where.
pub fn http_request(method: &str, url: &str, headers: &[(String, String)], body: &str) -> Result<(i64, Vec<(String, String)>, String), String> {
    let (tls, host, port, path) = parse_url(url)?;
    net_allowed(&host, port)?;
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(format!("'{}' is not an HTTP method (GET, POST, ...)", method));
    }
    for (k, v) in headers {
        // names are RFC 9110 tokens (so never an option or `@file` to curl); values have no line breaks
        if !is_token(k) || v.contains(|c: char| c == '\r' || c == '\n' || c == '\0') {
            return Err(format!("bad header '{}'", k));
        }
    }
    let raw = if tls { curl(method, url, headers, body)? } else { http_plain(method, &host, port, &path, headers, body)? };
    parse_response(&raw, method == "HEAD").ok_or_else(|| format!("{} sent a response that isn't HTTP", host))
}

/// An HTTP header name: letters, digits and `!#$%&'*+-.^_`|~`
pub fn is_token(k: &str) -> bool {
    !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// The request text for http://
pub fn http_head(method: &str, host: &str, port: i64, path: &str, headers: &[(String, String)], body: &str) -> String {
    let mut req = format!("{} {} HTTP/1.1\r\n", method, path);
    let lower: Vec<String> = headers.iter().map(|(k, _)| k.to_ascii_lowercase()).collect();
    let has = |n: &str| lower.iter().any(|k| k == n);
    if !has("host") {
        let host = if host.contains(':') { format!("[{}]", host) } else { host.to_string() };
        req += &if port == 80 { format!("Host: {}\r\n", host) } else { format!("Host: {}:{}\r\n", host, port) };
    }
    if !has("user-agent") {
        req += "User-Agent: trine\r\n";
    }
    if !has("accept") {
        req += "Accept: */*\r\n";
    }
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("connection") || k.eq_ignore_ascii_case("content-length") {
            continue;
        }
        req += &format!("{}: {}\r\n", k, v);
    }
    req += "Connection: close\r\n";
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        req += &format!("Content-Length: {}\r\n", body.len());
    }
    req += "\r\n";
    req += body;
    req
}

fn http_plain(method: &str, host: &str, port: i64, path: &str, headers: &[(String, String)], body: &str) -> Result<Vec<u8>, String> {
    use std::io::{Read, Write};
    let mut st = tcp_open(host, port)?;
    st.write_all(http_head(method, host, port, path, headers, body).as_bytes()).map_err(|_| format!("can't send to {}:{}", host, port))?;
    let mut raw = Vec::new();
    st.read_to_end(&mut raw).map_err(|_| format!("can't read from {}:{}", host, port))?;
    Ok(raw)
}

fn curl(method: &str, url: &str, headers: &[(String, String)], body: &str) -> Result<Vec<u8>, String> {
    use std::process::{Command, Stdio};
    let mut c = Command::new("curl");
    // -q first: ignore ~/.curlrc (it could follow redirects to hosts that aren't granted);
    // -g: no URL globbing ({a,b} and [1-9] would make one call into many requests)
    // --raw: a chunked body stays as it was sent, for parse_response to decode
    c.args(["-q", "-g", "--proto", "=https", "-s", "-S", "-i", "--raw", "--max-time", "60"]);
    // -X HEAD would still wait for a body (--head can't send one, and a HEAD's means nothing)
    let head = method == "HEAD";
    if head {
        c.arg("--head");
    } else {
        c.args(["-X", method]);
    }
    for (k, v) in headers {
        c.arg("-H").arg(format!("{}: {}", k, v));
    }
    if !head && !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        c.args(["--data-binary", "@-"]);
    }
    c.arg("--").arg(url);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|_| "https:// needs curl (it isn't on the PATH)".to_string())?;
    let mut stdin = child.stdin.take();
    let b = body.to_string();
    let feeder = std::thread::spawn(move || {
        if let Some(i) = stdin.as_mut() {
            let _ = std::io::Write::write_all(i, b.as_bytes());
        }
    });
    let out = wait_child(child).map_err(|_| "https:// needs curl (it isn't on the PATH)".to_string())?;
    let _ = feeder.join();
    if !out.status.success() {
        let msg = lossy(&out.stderr);
        let msg = msg.trim().trim_start_matches("curl: ");
        return Err(format!("can't fetch {}: {}", url, msg.split(") ").last().unwrap_or(msg)));
    }
    Ok(out.stdout)
}

/// Status, headers and body of a raw response (interim 1xx responses and a proxy's
/// "connection established" are skipped; chunked bodies are decoded; the body is decoded as UTF-8
/// with invalid bytes replaced). The answer to a HEAD request, a 204 and a 304 have no body,
/// whatever their headers say (RFC 9112, 6.3).
pub fn parse_response(raw: &[u8], head_only: bool) -> Option<(i64, Vec<(String, String)>, String)> {
    let mut rest = raw;
    loop {
        let end = rest.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = std::str::from_utf8(&rest[..end]).ok()?;
        let after = &rest[end + 4..];
        // lines end with \r\n only: a lone \r or \n in the head is not HTTP (it is how
        // responses are smuggled past parsers that disagree; every engine refuses it)
        if head.split("\r\n").any(|l| l.contains(['\r', '\n'])) {
            return None;
        }
        let mut lines = head.split("\r\n");
        let status_line = lines.next()?;
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next()?;
        if !version.starts_with("HTTP/") {
            return None;
        }
        let status_text = parts.next()?;
        if status_text.len() > 18 {
            return None;
        }
        let status: i64 = status_text.parse().ok()?;
        let reason = parts.next().unwrap_or("");
        if ((100..200).contains(&status) || (status == 200 && reason.eq_ignore_ascii_case("connection established"))) && after.starts_with(b"HTTP/") {
            rest = after;
            continue;
        }
        let mut headers: Vec<(String, String)> = Vec::new();
        for l in lines {
            let (k, v) = l.split_once(':')?;
            let k = k.trim_matches([' ', '\t']).to_ascii_lowercase();
            let v = v.trim_matches([' ', '\t']).to_string();
            match headers.iter_mut().find(|(n, _)| *n == k) {
                Some((_, old)) => {
                    old.push_str(", ");
                    old.push_str(&v);
                }
                None => headers.push((k, v)),
            }
        }
        let get = |n: &str| headers.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        let body: Vec<u8> = if head_only || status == 204 || status == 304 {
            Vec::new()
        } else if get("transfer-encoding").map_or(false, |t| t.to_ascii_lowercase().contains("chunked")) {
            let mut out = Vec::new();
            let mut b = after;
            loop {
                let nl = b.windows(2).position(|w| w == b"\r\n")?;
                // the size in hex; anything after `;` is an extension, ignored (any bytes)
                let line = &b[..nl];
                let digits = line.split(|&c| c == b';').next()?;
                let lead = digits.iter().take_while(|&&c| c == b' ' || c == b'\t').count();
                let digits = &digits[lead..];
                let n = digits.iter().take_while(|c| c.is_ascii_hexdigit()).count();
                if n == 0 || digits[n..].iter().any(|&c| c != b' ' && c != b'\t') {
                    return None;
                }
                let size = usize::from_str_radix(std::str::from_utf8(&digits[..n]).ok()?, 16).ok()?;
                b = &b[nl + 2..];
                if size == 0 {
                    break;
                }
                if b.len() < size {
                    return None;
                }
                out.extend_from_slice(&b[..size]);
                b = &b[size..];
                b = b.strip_prefix(b"\r\n").unwrap_or(b);
            }
            out
        } else if let Some(n) = get("content-length").filter(|n| !n.is_empty() && n.len() < 20 && n.bytes().all(|b| b.is_ascii_digit())).and_then(|n| n.parse::<usize>().ok()) {
            after[..n.min(after.len())].to_vec()
        } else {
            after.to_vec()
        };
        return Some((status, headers, lossy(&body)));
    }
}

fn read_nofollow(p: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut v = Vec::new();
    open_nofollow(p, READ)?.read_to_end(&mut v)?;
    Ok(v)
}

fn write_nofollow(p: &Path) -> std::io::Result<std::fs::File> {
    open_nofollow(p, WRITE)
}

/// Ways to open a file: read; write (created, truncated); append (created)
const READ: u8 = 0;
const WRITE: u8 = 1;
const APPEND: u8 = 2;

fn set_mode(o: &mut std::fs::OpenOptions, mode: u8) {
    match mode {
        WRITE => o.write(true).create(true).truncate(true),
        APPEND => o.append(true).create(true),
        _ => o.read(true),
    };
}

/// Open `p` for reading or writing (created, truncated), refusing a symbolic link at the last step.
#[cfg(unix)]
fn open_nofollow(p: &Path, mode: u8) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(target_os = "linux")]
    {
        let flags = match mode {
            WRITE => 0o1 | 0o100 | 0o1000,  // O_WRONLY | O_CREAT | O_TRUNC
            APPEND => 0o1 | 0o100 | 0o2000, // O_WRONLY | O_CREAT | O_APPEND
            _ => 0,                         // O_RDONLY
        };
        if let Some(r) = open_beneath(p, flags | nofollow(), 0o666) {
            return r;
        }
    }
    let mut o = std::fs::OpenOptions::new();
    set_mode(&mut o, mode);
    o.custom_flags(nofollow()).open(p)
}

/// Windows: open the link itself (never its target), then refuse it if it is a link (a symbolic
/// link or a junction), before anything is truncated.
#[cfg(windows)]
fn open_nofollow(p: &Path, mode: u8) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let link = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "symbolic link");
    if std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(link());
    }
    let mut o = std::fs::OpenOptions::new();
    match mode {
        WRITE => o.write(true).create(true),
        APPEND => o.append(true).create(true),
        _ => o.read(true),
    };
    let f = o.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(p)?;
    if f.metadata()?.file_type().is_symlink() {
        return Err(link());
    }
    if mode == WRITE {
        f.set_len(0)?;
    }
    Ok(f)
}

/// WebAssembly (WASI): the host's preopened directories confine the program; links are refused
/// by looking first.
#[cfg(not(any(unix, windows)))]
fn open_nofollow(p: &Path, mode: u8) -> std::io::Result<std::fs::File> {
    if std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "symbolic link"));
    }
    let mut o = std::fs::OpenOptions::new();
    set_mode(&mut o, mode);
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
        Cap::Net => "net".into(),
        Cap::Py(p) => p.shown.clone(),
        Cap::Lines { shown, .. } | Cap::Conn { shown, .. } | Cap::Db { shown, .. } | Cap::Listen { shown, .. } => shown.clone(),
    }
}

#[cfg(unix)]
fn nofollow() -> i32 {
    // O_NOFOLLOW. Linux's value depends on the processor: on ARM and PowerPC 0o400000 is
    // O_LARGEFILE (so using it there silently dropped this protection); macOS and the BSDs: 0x100.
    if cfg!(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm", target_arch = "powerpc", target_arch = "powerpc64"))) {
        0o100000
    } else if cfg!(target_os = "linux") {
        0o400000
    } else {
        0x0100
    }
}

/// Linux: open `p` through the granted directory that contains it with openat2(RESOLVE_BENEATH),
/// so the kernel refuses every step out of that directory while it opens: a directory swapped
/// for a link between Trine's check and the open can't redirect it. None where openat2 isn't
/// available (Linux before 5.6, or a sandbox that blocks it): the caller then opens by path.
#[cfg(target_os = "linux")]
fn open_beneath(p: &Path, flags: i32, create_mode: u64) -> Option<std::io::Result<std::fs::File>> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::{AsRawFd, FromRawFd};
    unsafe extern "C" {
        fn syscall(num: i64, ...) -> i64;
    }
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    const SYS_OPENAT2: i64 = 437; // the same on every Linux architecture
    const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
    const RESOLVE_BENEATH: u64 = 0x08;
    const O_PATH: i32 = 0o10000000;
    let o_directory: i32 = if cfg!(any(target_arch = "aarch64", target_arch = "arm", target_arch = "powerpc", target_arch = "powerpc64")) { 0o40000 } else { 0o200000 };
    // the innermost granted directory holding p
    let grant = grants().read.iter().chain(&grants().write).filter_map(|g| std::fs::canonicalize(g).ok()).filter(|g| inside(p, g)).max_by_key(|g| g.as_os_str().len())?;
    let rel = p.strip_prefix(&grant).ok()?;
    let rel = if rel.as_os_str().is_empty() { Path::new(".") } else { rel };
    let dir = std::fs::OpenOptions::new().read(true).custom_flags(O_PATH | o_directory).open(&grant).ok()?;
    let name = std::ffi::CString::new(rel.as_os_str().as_bytes()).ok()?;
    // (a mode is only allowed with O_CREAT: openat2 refuses one otherwise)
    let mode = if flags & 0o100 != 0 { create_mode } else { 0 };
    let how = OpenHow { flags: (flags | 0o2000000) as u64, mode, resolve: RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS };
    // SAFETY: a valid directory fd, a NUL-terminated name, and an open_how of the size given
    let fd = unsafe { syscall(SYS_OPENAT2, dir.as_raw_fd() as i64, name.as_ptr(), &how as *const OpenHow, std::mem::size_of::<OpenHow>()) };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        // ENOSYS: no openat2; EPERM: blocked by a seccomp filter; E2BIG: an older open_how
        return match e.raw_os_error() {
            Some(38) | Some(1) | Some(7) => None,
            _ => Some(Err(e)),
        };
    }
    // SAFETY: fd is a new descriptor that nothing else owns
    Some(Ok(unsafe { std::fs::File::from_raw_fd(fd as i32) }))
}

/// Linux: the entries of a directory, opened beneath its grant (see open_beneath)
#[cfg(target_os = "linux")]
fn read_dir_beneath(root: &Path) -> std::io::Result<std::fs::ReadDir> {
    use std::os::unix::io::AsRawFd;
    let o_directory: i32 = if cfg!(any(target_arch = "aarch64", target_arch = "arm", target_arch = "powerpc", target_arch = "powerpc64")) { 0o40000 } else { 0o200000 };
    match open_beneath(root, o_directory | nofollow(), 0) {
        // the descriptor pins the directory that was checked; /proc names it
        Some(Ok(d)) if Path::new("/proc/self/fd").is_dir() => std::fs::read_dir(format!("/proc/self/fd/{}", d.as_raw_fd())),
        Some(Err(e)) => Err(e),
        _ => std::fs::read_dir(root),
    }
}

#[cfg(not(target_os = "linux"))]
fn read_dir_beneath(root: &Path) -> std::io::Result<std::fs::ReadDir> {
    std::fs::read_dir(root)
}

pub fn repr(c: &Cap) -> String {
    match c {
        Cap::Sys => "<sys>".into(),
        Cap::Dir { write: true, shown, .. } => format!("<dir {}>", shown),
        Cap::Dir { write: false, shown, .. } => format!("<dir {} (read-only)>", shown),
        Cap::Py(p) => format!("<python {}>", p.shown),
        Cap::Lines { shown, .. } => format!("<lines {}>", shown),
        Cap::Conn { shown, .. } => format!("<connection {}>", shown),
        Cap::Net => "<net>".into(),
        Cap::Db { shown, .. } => format!("<database {}>", shown),
        Cap::Listen { shown, .. } => format!("<listening on {}>", shown),
    }
}
