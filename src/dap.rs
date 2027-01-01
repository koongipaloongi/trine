//! `trine dap`: the debugger for editors, over the Debug Adapter Protocol on stdio
//! (docs/DEBUGGING.md). One program, one thread, no port.
//!
//! `launch` runs the same command as `trine debug` with this file's front end, so a program is
//! checked, limited and given permissions in one place only.

use crate::debug::{place, short, Control, Front, Next, View, Why};
use crate::interp::Value;
use crate::lsp::{num, obj, parse, s, J};
use std::cell::RefCell;
use std::io::{BufRead, Read, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::Receiver;

static ON: AtomicBool = AtomicBool::new(false);
static SEQ: AtomicUsize = AtomicUsize::new(0);
/// The editor was told that the program ended
static OVER: AtomicBool = AtomicBool::new(false);

/// Values longer than this are cut (they can be expanded), and at most `PARTS` parts are listed
const SHOWN: usize = 180;
const PARTS: usize = 1000;

fn send(mut m: Vec<(&str, J)>) {
    let stdout = std::io::stdout();
    let mut out = stdout.lock(); // (numbered in the order they're written)
    m.insert(0, ("seq", num(SEQ.fetch_add(1, Relaxed) + 1)));
    let body = obj(m).dump();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{}", body.len(), body);
    let _ = out.flush();
}

fn event(name: &str, body: J) {
    send(vec![("type", s("event")), ("event", s(name)), ("body", body)]);
}

fn reply(req: &J, r: Result<J, String>) {
    let mut m = vec![("type", s("response")), ("request_seq", req.get("seq").clone()), ("command", req.get("command").clone())];
    match r {
        Ok(body) => m.extend([("success", J::Bool(true)), ("body", body)]),
        Err(e) => m.extend([("success", J::Bool(false)), ("message", s(&e))]),
    }
    send(m);
}

fn output(category: &str, text: &str) {
    event("output", obj(vec![("category", s(category)), ("output", s(text))]));
}

/// Said once
fn terminated() {
    if !OVER.swap(true, Relaxed) {
        event("terminated", obj(vec![]));
    }
}

/// The process is about to end from another thread (a limit was reached): say why first
pub fn last_words(message: &str) {
    if ON.load(Relaxed) {
        output("stderr", &format!("{}\n", message));
        terminated();
    }
}

enum Read1 {
    Message(J),
    Broken,
    End,
}

fn read(inp: &mut impl BufRead) -> Read1 {
    let mut len = None;
    loop {
        let mut h = Vec::new();
        if inp.read_until(b'\n', &mut h).unwrap_or(0) == 0 {
            return Read1::End;
        }
        let h = String::from_utf8_lossy(&h).trim().to_string();
        if h.is_empty() {
            break;
        }
        if let Some(v) = h.strip_prefix("Content-Length:") {
            len = v.trim().parse::<u64>().ok().filter(|n| *n <= 64 << 20);
        }
    }
    let Some(len) = len else { return Read1::Broken };
    let mut buf = Vec::new();
    match inp.take(len).read_to_end(&mut buf) {
        Ok(n) if n as u64 == len => parse(&String::from_utf8_lossy(&buf)).filter(|m| m.get("command").str().is_some()).map_or(Read1::Broken, Read1::Message),
        _ => Read1::End,
    }
}

fn end(code: i32) -> ! {
    crate::sysio::kill_children();
    std::process::exit(code)
}

thread_local! {
    static FRONT: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

/// The editor's front end, if `trine debug` was started by one
pub fn front() -> Option<Box<dyn Front>> {
    FRONT.with(|f| f.borrow_mut().take()).map(|e| Box::new(e) as Box<dyn Front>)
}

pub struct Editor {
    rx: Rc<Receiver<J>>,
    launch: J,
    /// a request to answer first (it came while the program ran)
    stop_on_entry: bool,
    started: bool,
    /// what each `variablesReference` lists (1 is refs[0]); only while paused
    refs: Vec<Vec<(String, Value)>>,
}

/// `run`: the whole `trine` command, for `trine debug`
pub fn serve(run: impl Fn(Vec<String>) -> Result<(), String>) -> Result<(), String> {
    ON.store(true, Relaxed);
    let (tx, rx) = std::sync::mpsc::channel::<J>();
    let rx = Rc::new(rx);
    std::thread::spawn(move || {
        let mut inp = std::io::stdin().lock();
        loop {
            match read(&mut inp) {
                // here, not in the program's thread: that one may be busy, or waiting for something
                Read1::Message(m) if matches!(m.get("command").str(), Some("disconnect" | "terminate")) => {
                    reply(&m, Ok(obj(vec![])));
                    terminated();
                    end(0)
                }
                Read1::Message(m) => {
                    let _ = tx.send(m);
                }
                Read1::Broken => output("stderr", "trine dap: a message that isn't a request was ignored\n"),
                Read1::End => end(0),
            }
        }
    });
    let launch = loop {
        let Ok(m) = rx.recv() else { return Ok(()) };
        match m.get("command").str().unwrap_or("") {
            "initialize" => {
                let yes = ["supportsConfigurationDoneRequest", "supportsConditionalBreakpoints", "supportsEvaluateForHovers"];
                reply(&m, Ok(obj(yes.iter().map(|k| (*k, J::Bool(true))).collect())));
            }
            "launch" => match command(&m) {
                Ok(args) => break (m, args),
                Err(e) => reply(&m, Err(e)),
            },
            c => reply(&m, Err(format!("`{}` needs a running program: send `launch` first", c))),
        }
    };
    let (m, args) = launch;
    let stop = matches!(m.get("arguments").get("stopOnEntry"), J::Bool(true));
    FRONT.with(|f| *f.borrow_mut() = Some(Editor { rx: rx.clone(), launch: m.clone(), stop_on_entry: stop, started: false, refs: vec![] }));
    crate::interp::output_to(Some(Box::new(|err, text| output(if err { "stderr" } else { "stdout" }, text))));
    let r = run(args);
    crate::interp::no_deadline(); // (this process goes on)
    crate::interp::output_to(None);
    let code = match r {
        Ok(()) => 0,
        Err(e) => match e.strip_prefix(crate::interp::EXIT) {
            Some(code) => code.parse().unwrap_or(1),
            None => {
                // still there: the program never started
                if FRONT.with(|f| f.borrow_mut().take()).is_some() {
                    reply(&m, Err(e.clone()));
                }
                output("stderr", &format!("{}\n", e));
                1
            }
        },
    };
    event("exited", obj(vec![("exitCode", num(code))]));
    terminated();
    // the editor leaves first (`disconnect`, or it closes the pipe: both end this process, above).
    // Until then, what it asked or still asks gets an answer.
    let left = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while let Ok(m) = rx.recv_timeout(left.saturating_duration_since(std::time::Instant::now())) {
        reply(&m, Err("the program has ended".into()));
    }
    end(0)
}

/// The `trine` command a `launch` request asks for
fn command(m: &J) -> Result<Vec<String>, String> {
    let a = m.get("arguments");
    let list = |k: &str| -> Result<Vec<String>, String> {
        let bad = || format!("`{}` is a list of texts", k);
        match a.get(k) {
            J::Null => Ok(vec![]),
            J::Arr(xs) => xs.iter().map(|x| x.str().map(String::from).ok_or_else(bad)).collect(),
            _ => Err(bad()),
        }
    };
    let program = a.get("program").str().filter(|p| !p.is_empty()).ok_or("`launch` needs `program`, the .tr file to run")?;
    if program.starts_with('-') {
        return Err(format!("`{}` is not a file", program));
    }
    let grants = list("grants")?;
    for g in &grants {
        // exactly what `trine run` takes as a permission or a limit, and nothing else
        let (_, rest) = crate::sysio::parse_cli(std::slice::from_ref(g));
        if g == "--" || !rest.is_empty() {
            return Err(format!("`{}` in `grants` is not a permission or a limit of `trine run`, such as --allow-read=DIR or --max-time=10", g));
        }
    }
    let mut args = vec!["debug".to_string(), program.to_string()];
    args.extend(grants);
    match a.get("input") {
        J::Null => {}
        i => args.push(format!("--input={}", i.str().ok_or("`input` is a file name")?)),
    }
    args.push("--".into());
    args.extend(list("args")?);
    Ok(args)
}

/// A program's file as the editor knows it
fn source(file: &str) -> J {
    let p = crate::modules::canonical(Path::new(file));
    obj(vec![("name", s(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())), ("path", s(&p.to_string_lossy()))])
}

impl Editor {
    fn set_breakpoints(&mut self, m: &J, control: &mut Control) -> Result<J, String> {
        let a = m.get("arguments");
        let path = a.get("source").get("path").str().ok_or("`setBreakpoints` needs `source.path`")?.to_string();
        control.clear(&path);
        let J::Arr(wanted) = a.get("breakpoints") else { return Ok(obj(vec![("breakpoints", J::Arr(vec![]))])) };
        let set = wanted.iter().map(|b| {
            let line = b.get("line").num().unwrap_or(0.0) as u32;
            let cond = b.get("condition").str().filter(|c| !c.trim().is_empty());
            match control.add(Some(&path), line, cond) {
                Ok((id, _, line)) => obj(vec![("id", num(id)), ("verified", J::Bool(true)), ("line", num(line as usize))]),
                Err(e) => obj(vec![("verified", J::Bool(false)), ("message", s(&e)), ("line", num(line as usize))]),
            }
        });
        Ok(obj(vec![("breakpoints", J::Arr(set.collect()))]))
    }

    /// The requests that mean the same whether the program is paused or runs
    fn anytime(&mut self, m: &J, control: &mut Control) -> Option<Result<J, String>> {
        Some(match m.get("command").str().unwrap_or("") {
            "setBreakpoints" => self.set_breakpoints(m, control),
            "threads" => Ok(obj(vec![("threads", J::Arr(vec![obj(vec![("id", num(1)), ("name", s("main"))])]))])),
            "setExceptionBreakpoints" => Ok(obj(vec![])),
            _ => return None,
        })
    }

    /// How a value is shown; one with parts gets a reference that lists them
    fn shown(&mut self, view: &View, v: &Value) -> (J, J) {
        let mut parts = view.children(v, PARTS + 1);
        if parts.is_empty() {
            return (s(&short(v, SHOWN)), num(0));
        }
        if parts.len() > PARTS {
            parts[PARTS] = ("...".into(), Value::Unit);
        }
        self.refs.push(parts);
        (s(&short(v, SHOWN)), num(self.refs.len()))
    }

    fn look(&mut self, m: &J, view: &View, control: &Control) -> Result<J, String> {
        let a = m.get("arguments");
        let index = |k: &str| a.get(k).num().filter(|n| *n >= 0.0).map(|n| n as usize);
        match m.get("command").str().unwrap_or("") {
            "stackTrace" => {
                let from = index("startFrame").unwrap_or(0).min(view.depth());
                let n = index("levels").filter(|n| *n > 0).unwrap_or(usize::MAX).min(view.depth() - from);
                let frames = (from..from + n).map(|i| {
                    let (f, at) = view.frame(i);
                    let (file, line) = place(at.line, control.main());
                    obj(vec![("id", num(i + 1)), ("name", s(&f)), ("line", num(line as usize)), ("column", num(at.col.max(1) as usize)), ("source", source(&file))])
                });
                Ok(obj(vec![("stackFrames", J::Arr(frames.collect())), ("totalFrames", num(view.depth()))]))
            }
            "scopes" => {
                let i = index("frameId").filter(|i| (1..=view.depth()).contains(i)).ok_or("no such frame")?;
                self.refs.push(view.vars(i - 1));
                Ok(obj(vec![("scopes", J::Arr(vec![obj(vec![("name", s("Variables")), ("variablesReference", num(self.refs.len())), ("expensive", J::Bool(false))])]))]))
            }
            "variables" => {
                let r = index("variablesReference").and_then(|r| r.checked_sub(1)).and_then(|r| self.refs.get(r)).cloned().ok_or("the program has moved on since")?;
                let vars: Vec<J> = r
                    .iter()
                    .map(|(n, v)| {
                        let (text, r) = if n == "..." { (s("(more)"), num(0)) } else { self.shown(view, v) };
                        obj(vec![("name", s(n)), ("value", text), ("variablesReference", r)])
                    })
                    .collect();
                Ok(obj(vec![("variables", J::Arr(vars))]))
            }
            "evaluate" => {
                let i = index("frameId").filter(|i| (1..=view.depth()).contains(i)).unwrap_or(1);
                let v = view.eval(i - 1, a.get("expression").str().unwrap_or(""))?;
                let (text, r) = self.shown(view, &v);
                Ok(obj(vec![("result", text), ("variablesReference", r)]))
            }
            c => Err(format!("trine dap has no `{}`", c)),
        }
    }

    /// The program is loaded: take breakpoints until the editor says it is ready
    fn start(&mut self, control: &mut Control) {
        event("initialized", obj(vec![]));
        reply(&self.launch.clone(), Ok(obj(vec![])));
        self.started = true;
        while let Ok(m) = self.rx.recv() {
            let done = m.get("command").str() == Some("configurationDone");
            let r = match done {
                true => Ok(obj(vec![])),
                false => self.anytime(&m, control).unwrap_or_else(|| Err("the program hasn't started".into())),
            };
            reply(&m, r);
            if done {
                return;
            }
        }
        end(0)
    }
}

impl Front for Editor {
    fn paused(&mut self, why: &Why, view: &View, control: &mut Control) -> Next {
        let hit;
        let mut why = why;
        if !self.started {
            self.start(control);
            match control.hit(view.frame(0).1.line, view) {
                Some(w) => {
                    hit = w;
                    why = &hit;
                }
                None if !self.stop_on_entry => return Next::Continue,
                None => {}
            }
        }
        let (reason, text) = match why {
            Why::Entry => ("entry", None),
            Why::Step => ("step", None),
            Why::Breakpoint => ("breakpoint", None),
            Why::Condition(m) => ("breakpoint", Some(m)),
            Why::Pause => ("pause", None),
            Why::Failed(m) => ("exception", Some(m)),
        };
        if let Why::Condition(m) = why {
            output("console", &format!("breakpoint: {}\n", m));
        }
        let mut body = vec![("reason", s(reason)), ("threadId", num(1)), ("allThreadsStopped", J::Bool(true))];
        body.extend(text.map(|t| ("text", s(t))));
        event("stopped", obj(body));
        while let Ok(m) = self.rx.recv() {
            let next = match m.get("command").str().unwrap_or("") {
                "continue" => Next::Continue,
                "next" => Next::Over,
                "stepIn" => Next::Into,
                "stepOut" => Next::Out,
                "pause" => {
                    reply(&m, Ok(obj(vec![])));
                    continue;
                }
                _ => {
                    let r = self.anytime(&m, control).unwrap_or_else(|| self.look(&m, view, control));
                    reply(&m, r);
                    continue;
                }
            };
            self.refs.clear();
            reply(&m, Ok(obj(vec![("allThreadsContinued", J::Bool(true))])));
            return next;
        }
        end(0)
    }

    fn poll(&mut self, control: &mut Control) -> bool {
        let mut pause = false;
        while let Ok(m) = self.rx.try_recv() {
            let r = match m.get("command").str() {
                Some("pause") => {
                    pause = true;
                    Ok(obj(vec![]))
                }
                _ => self.anytime(&m, control).unwrap_or_else(|| Err("the program is running: pause it first".into())),
            };
            reply(&m, r);
        }
        pause
    }
}
