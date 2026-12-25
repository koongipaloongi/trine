//! `trine repl` (roadmap #31): type a definition and see its inferred type; type an expression
//! and see its value and type; statements (`let`, `var`, loops) build up a session.
//!
//! The session is kept as source text: definitions, plus the statements typed so far as the body
//! of `main`. Each input is checked as part of the whole session and, if it's fine, run by
//! replaying the session (programs are deterministic, so replay reproduces the same state) and
//! printing only the output that is new. Input that doesn't check or fails at run time is
//! reported and left out of the session.

use std::io::{BufRead, IsTerminal, Write};

pub struct Session {
    defs: Vec<String>,
    stmts: Vec<String>,
    /// output already shown (replays reproduce it; only what follows is new)
    shown: usize,
}

const HELP: &str = "\
  fn/type/trait/impl ...   add a definition (end a multi-line block with an empty line)
  let x = ... / var ...    add to the session
  any expression           show its value and type
  :type <expr>             show the type only
  :defs                    show the session's source
  :reset                   start over
  :quit                    leave (or end of input)";

fn indent(text: &str) -> String {
    text.lines().map(|l| format!("  {}", l)).collect::<Vec<_>>().join("\n")
}

impl Session {
    pub fn new() -> Self {
        Session { defs: vec![], stmts: vec![], shown: 0 }
    }

    fn source(&self, defs: &[String], stmts: &[String], tail: &str) -> (String, u32) {
        let mut s = String::new();
        for d in defs {
            s.push_str(d);
            s.push_str("\n\n");
        }
        s.push_str("fn main():\n");
        for st in stmts {
            s.push_str(&indent(st));
            s.push('\n');
        }
        // where the new input starts (to map error positions back to what was typed)
        let offset = s.lines().count() as u32;
        s.push_str(tail);
        if stmts.is_empty() && tail.trim().is_empty() {
            s.push_str("  ()\n");
        }
        (s, offset)
    }

    fn check(src: &str) -> Result<(crate::ast::Program, crate::types::Checked), crate::error::Error> {
        let prog = crate::parser::parse(crate::lexer::lex(src)?, src)?;
        let checked = crate::types::check(&prog)?;
        Ok((prog, checked))
    }

    /// Run `src`; return the new output (after what was already shown) and the total length.
    fn run(&self, src: &str) -> Result<(String, usize), crate::error::Error> {
        let (prog, checked) = Self::check(src)?;
        let prog = if checked.info.contracts { crate::records::desugar(&prog, &checked.info) } else { prog };
        crate::interp::capture_output(true);
        let mut it = crate::interp::Interp::new(&prog);
        let r = it.run_main();
        let out = crate::interp::take_output();
        crate::interp::capture_output(false);
        let total = out.len();
        let new = out.get(self.shown..).unwrap_or("").to_string();
        match r {
            Ok(_) => Ok((new, total)),
            Err(e) => {
                // show what the failing input printed before failing
                print!("{}", new);
                Err(e)
            }
        }
    }

    fn render(e: &crate::error::Error, input: &str, offset: u32, first_input_col: u32) -> String {
        // errors in the typed text: positions relative to it
        if e.span.line > offset {
            let mut e2 = e.clone();
            e2.span.line -= offset;
            e2.span.col = e2.span.col.saturating_sub(first_input_col);
            e2.render("<repl>", input)
        } else {
            e.render("<repl>", "")
        }
    }

    /// Handle one complete input; returns what to print.
    pub fn eval(&mut self, input: &str) -> String {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        match trimmed {
            ":help" | ":h" => return HELP.to_string() + "\n",
            ":reset" => {
                *self = Session::new();
                return "session cleared\n".into();
            }
            ":defs" => {
                let (src, _) = self.source(&self.defs, &self.stmts, "");
                return src;
            }
            _ => {}
        }
        if let Some(e) = trimmed.strip_prefix(":type ") {
            return match self.type_of(e) {
                Ok(t) => format!("{}\n", t),
                Err(m) => m,
            };
        }
        let first = trimmed.split_whitespace().next().unwrap_or("");
        if ["fn", "type", "trait", "impl"].contains(&first) {
            return self.define(input);
        }
        // an expression shows its value; anything else is a statement for the session
        if self.type_of(trimmed).is_ok() && !["let", "var", "for", "while", "return"].contains(&first) && !is_assignment(trimmed) {
            return self.expression(trimmed);
        }
        self.statement(input)
    }

    fn define(&mut self, input: &str) -> String {
        let mut defs = self.defs.clone();
        defs.push(input.trim_end().to_string());
        let (src, _) = self.source(&defs, &self.stmts, "");
        let def_line = self.defs.iter().map(|d| d.lines().count() as u32 + 1).sum::<u32>();
        match Self::check(&src) {
            Err(e) => {
                let mut e2 = e.clone();
                if e2.span.line > def_line {
                    e2.span.line -= def_line;
                    e2.render("<repl>", input) + "\n"
                } else {
                    e.render("<repl>", "") + "\n"
                }
            }
            Ok((prog, checked)) => {
                self.defs = defs;
                // the types of the functions this input defined
                let names: Vec<String> = parse_names(input, &prog);
                let mut out = String::new();
                for (n, t) in &checked.fn_types {
                    if names.contains(n) {
                        out += &format!("{} : {}\n", n, t);
                    }
                }
                if out.is_empty() {
                    out = "defined\n".into();
                }
                out
            }
        }
    }

    fn type_of(&self, expr: &str) -> Result<String, String> {
        let tail = format!("  {}\n", expr);
        let (src, offset) = self.source(&self.defs, &self.stmts, &tail);
        match Self::check(&src) {
            Ok((_, checked)) => {
                let t = checked.fn_types.iter().find(|(n, _)| n == "main").map(|(_, t)| t.clone()).unwrap_or_default();
                Ok(t.strip_prefix("() -> ").unwrap_or(&t).to_string())
            }
            Err(e) => Err(Self::render(&e, expr, offset, 2) + "\n"),
        }
    }

    fn expression(&mut self, expr: &str) -> String {
        let ty = match self.type_of(expr) {
            Ok(t) => t,
            Err(m) => return m,
        };
        let (show, prefix) = if ty == "Unit" {
            (format!("  {}\n", expr), 2)
        } else if ty == "Str" {
            (format!("  let it_ = {}\n  print(\"\\\"\" + it_ + \"\\\"\")\n", expr), 12)
        } else {
            (format!("  print({})\n", expr), 8)
        };
        let (src, offset) = self.source(&self.defs, &self.stmts, &show);
        match self.run(&src) {
            Ok((out, _)) => {
                // the value is the last line printed; output from the expression comes first
                if ty == "Unit" {
                    out
                } else {
                    let body = out.strip_suffix('\n').unwrap_or(&out);
                    let (before, value) = match body.rfind('\n') {
                        Some(i) => (&body[..=i], &body[i + 1..]),
                        None => ("", body),
                    };
                    format!("{}{} : {}\n", before, value, ty)
                }
            }
            Err(e) => Self::render(&e, expr, offset, prefix) + "\n",
        }
    }

    fn statement(&mut self, input: &str) -> String {
        let text = input.trim_end().to_string();
        let tail = indent(&text) + "\n";
        let (src, offset) = self.source(&self.defs, &self.stmts, &tail);
        match self.run(&src) {
            Ok((out, total)) => {
                self.stmts.push(text);
                self.shown = total;
                out
            }
            Err(e) => Self::render(&e, input, offset, 2) + "\n",
        }
    }
}

fn is_assignment(s: &str) -> bool {
    // `x = ...` or `xs[i] = ...` (but not `==`, `<=`, `>=`, `!=`, `=>`)
    let b = s.as_bytes();
    let mut depth = 0;
    let mut in_str = false;
    for i in 0..b.len() {
        match b[i] {
            b'"' => in_str = !in_str,
            b'(' | b'[' | b'{' if !in_str => depth += 1,
            b')' | b']' | b'}' if !in_str => depth -= 1,
            b'=' if !in_str && depth == 0 => {
                let prev = if i > 0 { b[i - 1] } else { b' ' };
                let next = b.get(i + 1).copied().unwrap_or(b' ');
                if !b"=<>!".contains(&prev) && next != b'=' && next != b'>' {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn parse_names(input: &str, prog: &crate::ast::Program) -> Vec<String> {
    let mut names = Vec::new();
    for l in input.lines() {
        if let Some(rest) = l.trim_start().strip_prefix("fn ") {
            names.push(rest.split(|c: char| c == '(' || c.is_whitespace()).next().unwrap_or("").to_string());
        }
    }
    // impl methods are lifted to `method@Type`: show them too
    for it in &prog.items {
        if let crate::ast::Item::Fn(f) = it {
            if let Some((m, _)) = f.name.split_once('@') {
                if names.iter().any(|n| n == m) && !names.contains(&f.name) {
                    names.push(f.name.clone());
                }
            }
        }
    }
    names
}

/// The interactive loop (prompts only on a terminal; reads blocks ending in an empty line).
pub fn main() {
    let tty = std::io::stdin().is_terminal();
    if tty {
        println!("Trine REPL. :help for commands, :quit to leave.");
    }
    let mut s = Session::new();
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        if tty {
            print!("> ");
            std::io::stdout().flush().ok();
        }
        let Some(Ok(line)) = lines.next() else { break };
        if line.trim() == ":quit" || line.trim() == ":q" {
            break;
        }
        let mut input = line.clone();
        // a block (`fn f(x):`, `for ...:`, a `type` with variants on the next lines) continues
        // until an empty line
        let opens = line.trim_end().ends_with(':') || line.trim_end().ends_with('=');
        if opens {
            loop {
                if tty {
                    print!(". ");
                    std::io::stdout().flush().ok();
                }
                match lines.next() {
                    Some(Ok(l)) if !l.trim().is_empty() => {
                        input.push('\n');
                        input.push_str(&l);
                    }
                    _ => break,
                }
            }
        }
        print!("{}", s.eval(&input));
        std::io::stdout().flush().ok();
    }
}
