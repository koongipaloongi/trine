//! Call stacks in runtime errors (M7).
//!
//! ```text
//! util.tr:2:6: runtime error: division by zero
//!    2 |   10 / n
//!             ^
//!   in `util.bad`
//!   called from `helper` at main.tr:4:3
//!   called from `main` at main.tr:8:9
//! ```
//!
//! In the interpreter and the VM an error collects the call sites it unwinds through (so calls
//! that return normally cost nothing). Native code keeps the same in an array indexed by call
//! depth (one store per call) and prints the same text itself (`rt_stack` in trine_rt.h), from a
//! table of function start lines this file also computes (`fn_starts`).

use crate::ast::Span;

/// A runtime error's stack: the call sites it unwound through (innermost first; the last is
/// `main`'s own start), and the frames made of them
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stack {
    pub calls: Vec<Span>,
    pub frames: Vec<Frame>,
}

/// A frame: the function, and the position in it (the error's, or the call's)
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub function: String,
    pub file: String,
    pub line: u32,
    pub col: u32,
    /// the same call this many times in a row (recursion)
    pub times: u64,
}

/// the main file's path and text, for frames in it (set when a program is loaded)
static MAIN: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// the main file's text, as loaded
pub fn main_src() -> String {
    MAIN.lock().unwrap().as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
}

pub fn set_main(path: &str, src: &str) {
    *MAIN.lock().unwrap() = Some((path.to_string(), src.to_string()));
}

/// After a runtime error reached the top of the interpreter or the VM: its frames, from the
/// calls it unwound through
pub fn resolve(e: &mut crate::error::Error) {
    let Some(st) = e.stack.as_mut() else { return };
    if !st.frames.is_empty() {
        return;
    }
    let mut calls: Vec<Span> = st.calls.iter().rev().copied().collect();
    if calls.is_empty() {
        calls.push(Span::default());
    }
    let (p, s) = MAIN.lock().unwrap().clone().unwrap_or_default();
    st.frames = frames(e.span, &calls, &p, &s);
}

/// The function a source line is in: the nearest `fn`/`test` header at or above it. In a module
/// the name is qualified by the module (`util.bad`), as the program calls it.
pub fn function_at(src: &str, line: u32, module: Option<&str>) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut i = (line as usize).min(lines.len());
    while i > 0 {
        if let Some(n) = header_name(lines[i - 1]) {
            return match module {
                Some(m) if !n.starts_with("test ") => format!("{}.{}", m, n),
                _ => n,
            };
        }
        i -= 1;
    }
    "?".into()
}

/// `fn name(...)`, `pub fn name`, `async fn name`, `test "name":` -> the name
pub fn header_name(l: &str) -> Option<String> {
    let t = l.trim_start();
    let t = t.strip_prefix("pub ").unwrap_or(t);
    let t = t.strip_prefix("async ").unwrap_or(t);
    // `extern fn f`, `extern "z" fn f`
    let t = match t.strip_prefix("extern ") {
        Some(r) => match r.trim_start().strip_prefix('"') {
            Some(q) => q.split_once('"').map_or(r, |(_, rest)| rest.trim_start()),
            None => r.trim_start(),
        },
        None => t,
    };
    if let Some(r) = t.strip_prefix("fn ") {
        let n: String = r.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        return (!n.is_empty()).then_some(n);
    }
    if let Some(r) = t.strip_prefix("test ") {
        let r = r.trim_start();
        if r.starts_with('"') {
            let end = r[1..].find('"')? + 2;
            return Some(format!("test {}", &r[..end]));
        }
    }
    None
}

/// (file, line in it, function) for an absolute position (module lines are offset)
fn place(line: u32, main_path: &str, main_src: &str) -> (String, u32, String) {
    match crate::modules::locate(line) {
        Some((p, s, l)) => {
            let module = if p.starts_with('<') { None } else { std::path::Path::new(&p).file_stem().map(|x| x.to_string_lossy().into_owned()) };
            let f = function_at(&s, l, module.as_deref());
            (p, l, f)
        }
        None => (main_path.to_string(), line, function_at(main_src, line, None)),
    }
}

/// The frames of an error at `at` with these calls in progress (outermost first, the first being
/// `main`'s own start): innermost first, consecutive repeats of a call grouped
pub fn frames(at: Span, calls: &[Span], main_path: &str, main_src: &str) -> Vec<Frame> {
    let (file, line, function) = place(at.line, main_path, main_src);
    let mut out = vec![Frame { function, file, line, col: at.col, times: 1 }];
    for sp in calls.iter().skip(1).rev() {
        if sp.line == 0 {
            break;
        }
        let (file, line, function) = place(sp.line, main_path, main_src);
        let f = Frame { function, file, line, col: sp.col, times: 1 };
        let n = out.len();
        match out.last_mut() {
            Some(l) if n > 1 && l.function == f.function && l.file == f.file && l.line == f.line && l.col == f.col => l.times += 1,
            _ => out.push(f),
        }
    }
    out
}

/// The text under the error line (empty for an error in `main` itself). At most 12 groups of
/// callers: the first 6 and the last 5 around a count of the rest.
pub fn render(frames: &[Frame]) -> String {
    if frames.len() < 2 {
        return String::new();
    }
    let mut s = format!("\n  in `{}`", frames[0].function);
    let callers = &frames[1..];
    let line = |f: &Frame| {
        if f.function == "..." {
            return format!("\n  ... {} more", f.times);
        }
        let times = if f.times > 1 { format!(", {} times", f.times) } else { String::new() };
        format!("\n  called from `{}` at {}:{}:{}{}", f.function, f.file, f.line, f.col, times)
    };
    if callers.len() <= 12 {
        for f in callers {
            s += &line(f);
        }
    } else {
        for f in &callers[..6] {
            s += &line(f);
        }
        s += &format!("\n  ... {} more", callers.len() - 11);
        for f in &callers[callers.len() - 5..] {
            s += &line(f);
        }
    }
    s
}

/// For `--json`: the frames as a JSON array
pub fn json(frames: &[Frame]) -> String {
    let parts: Vec<String> = frames
        .iter()
        .map(|f| format!("{{\"function\":{},\"file\":{},\"line\":{},\"col\":{},\"times\":{}}}", crate::fixes::json_str(&f.function), crate::fixes::json_str(&f.file), f.line, f.col, f.times))
        .collect();
    format!("[{}]", parts.join(","))
}

/// Native code's printed frames, read back (`trine run` re-renders native errors, and `--json`
/// wants them as data): the lines under an error line
pub fn parse_lines(lines: &[&str]) -> Vec<Frame> {
    let mut out = Vec::new();
    for l in lines {
        if let Some(r) = l.strip_prefix("  in `") {
            let n = r.trim_end_matches('`');
            out.push(Frame { function: n.into(), file: String::new(), line: 0, col: 0, times: 1 });
        } else if let Some(r) = l.strip_prefix("  ... ") {
            // frames left out (native code prints at most 12)
            let n = r.trim_end_matches(" more").parse().unwrap_or(0);
            out.push(Frame { function: "...".into(), file: String::new(), line: 0, col: 0, times: n });
        } else if let Some(r) = l.strip_prefix("  called from `") {
            let Some((n, rest)) = r.split_once("` at ") else { continue };
            let (pos, times) = match rest.split_once(", ") {
                Some((p, t)) => (p, t.trim_end_matches(" times").parse().unwrap_or(1)),
                None => (rest, 1),
            };
            let mut it = pos.rsplitn(3, ':');
            let col = it.next().and_then(|c| c.parse().ok()).unwrap_or(0);
            let line = it.next().and_then(|c| c.parse().ok()).unwrap_or(0);
            let file = it.next().unwrap_or("").to_string();
            out.push(Frame { function: n.into(), file, line, col, times });
        }
    }
    out
}

/// Every function header line in a file: (line, name), for native code's table
pub fn fn_starts(src: &str, module: Option<&str>) -> Vec<(u32, String)> {
    src.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            header_name(l).map(|n| {
                let n = match module {
                    Some(m) if !n.starts_with("test ") => format!("{}.{}", m, n),
                    _ => n,
                };
                (i as u32 + 1, n)
            })
        })
        .collect()
}
