//! Errors with source positions and caret rendering.

use crate::ast::Span;
use std::fmt;

/// `--json`: diagnostics as JSON lines (for tools and agents).
pub static JSON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct Error {
    pub span: Span,
    pub msg: String,
    pub kind: &'static str,
    /// a runtime error's call stack, innermost first (stack.rs). Boxed: errors travel in every
    /// `Result` of the engines, so their size is paid on every return
    pub stack: Option<Box<crate::stack::Stack>>,
}

impl Error {
    pub fn new(span: Span, msg: impl Into<String>) -> Self {
        Error { span, msg: msg.into(), kind: "error", stack: None }
    }
    /// A runtime error leaving a call (from `sp`): the call is a frame of its stack. Errors
    /// collect their stack as they unwind, so a call that returns normally costs nothing.
    pub fn unwound(&mut self, sp: Span) {
        if self.kind == "runtime error" {
            self.stack.get_or_insert_with(Default::default).calls.push(sp);
        }
    }

    pub fn kind(mut self, kind: &'static str) -> Self {
        self.kind = kind;
        self
    }

    /// Render like:  path:3:9: type error: ...  followed by the source line and a caret.
    /// With `--json`: one JSON object per line, with a stable code and fixes (see fixes.rs).
    pub fn render(&self, path: &str, src: &str) -> String {
        if self.msg.starts_with(crate::interp::EXIT) {
            return self.msg.clone();
        }
        // an error in an imported module: that module's file and source (see modules.rs)
        if let Some((mpath, msrc, line)) = crate::modules::locate(self.span.line) {
            let mut e = self.clone();
            e.span.line = line;
            return e.render(&mpath, &msrc);
        }
        if JSON.load(std::sync::atomic::Ordering::Relaxed) {
            return crate::fixes::to_json(self, path, src);
        }
        let mut s = format!("{}:{}:{}: {}: {}", path, self.span.line, self.span.col, self.kind, self.msg);
        if self.span.line >= 1 {
            if let Some(line) = src.lines().nth(self.span.line as usize - 1) {
                let gutter = format!("{:>4} | ", self.span.line);
                s.push_str(&format!("\n{}{}\n{}{}^", gutter, line, " ".repeat(gutter.len()), " ".repeat(self.span.col.saturating_sub(1) as usize)));
            }
        }
        if let Some(st) = &self.stack {
            s.push_str(&crate::stack::render(&st.frames));
        }
        s
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}: {}", self.span.line, self.span.col, self.kind, self.msg)
    }
}
