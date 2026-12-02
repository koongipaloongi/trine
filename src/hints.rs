//! Ownership, copy and check hints (33b): what the native code will do at each place in the
//! main file, read off the same IR it is compiled from (after Perceus, borrow inference,
//! drop-reuse and the bounds verifier).
//!
//! - `borrowed` / `owned` after a heap-valued parameter: whether the function borrows it (the
//!   caller keeps it; no reference counting) or takes it over.
//! - `share` at a use that takes another reference to a heap value (a reference-count
//!   increment): from here on two owners hold it, so updating either one copies it.
//! - `may copy` at an update (`xs[i] = v`, `push`) of a value that was shared earlier in the
//!   function: unless the other owner is gone by then, the update copies instead of writing in
//!   place.
//! - `bounds check` / `overflow check`: a run-time check the verifier couldn't remove.
//!
//! `trine hints file.tr` prints them; the language server shows them as inlay hints.

use crate::ast::{Item, Program};
use crate::ir::{Arg, IrFn, Mode, Op, Slot};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub line: u32,
    pub col: u32,
    pub label: String,
    pub tip: String,
}

/// `overflow`: also Int arithmetic not proven free of overflow (there is a lot of it)
pub fn hints(prog: &Program, checked: &crate::types::Checked, src: &str, overflow: bool) -> Vec<Hint> {
    let mut ir = crate::perceus::prepare(&crate::ir::lower_typed(prog, &checked.info), crate::perceus::Strategy::Perceus { borrow: true, reuse: true });
    crate::bounds::verify(&mut ir, false);
    let lines: Vec<&str> = src.lines().collect();
    let in_main = |line: u32| line > 0 && line < crate::modules::LINE_BASE;
    let mut out: Vec<Hint> = Vec::new();
    // parameters
    for it in &prog.items {
        let Item::Fn(f) = it else { continue };
        if !in_main(f.span.line) || f.origin != crate::ast::FnOrigin::User {
            continue;
        }
        let Some(&fi) = ir.index.get(&f.name) else { continue };
        let irf = &ir.fns[fi];
        let Some(text) = lines.get(f.span.line as usize - 1) else { continue };
        let Some(open) = text.find('(') else { continue };
        for (i, p) in f.params.iter().enumerate() {
            if i >= irf.n_params || irf.slot_types.get(i).map_or(false, |r| r.scalar()) {
                continue;
            }
            let Some(col) = find_word(text, &p.name, open) else { continue };
            let end = col + p.name.len() + text[col + p.name.len()..].find([',', ')']).unwrap_or(0);
            let end = text[..end].trim_end().len();
            let (label, tip) = if irf.borrowed[i] {
                ("borrowed", format!("`{}` is borrowed: the caller keeps it, and no reference counting happens for it here", p.name))
            } else {
                ("owned", format!("`{}` is taken over: the caller's value moves in (or is shared, if the caller still needs it)", p.name))
            };
            out.push(Hint { line: f.span.line, col: end as u32 + 1, label: label.into(), tip });
        }
    }
    // shares, copies and checks, in every function compiled from the main file
    for f in &ir.fns {
        let mut shared = HashSet::new();
        walk(&f.body, f, &lines, &in_main, &mut shared, &mut out);
    }
    if !overflow {
        out.retain(|h| h.label != "overflow check");
    }
    out.sort_by(|a, b| (a.line, a.col, &a.label).cmp(&(b.line, b.col, &b.label)));
    out.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.label == b.label);
    out
}

/// the byte column (0-based) of `w` as a whole word in `text`, at or after `from`
fn find_word(text: &str, w: &str, from: usize) -> Option<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut i = from.min(text.len());
    while let Some(k) = text[i..].find(w) {
        let at = i + k;
        let before = text[..at].chars().last().map_or(true, |c| !word(c));
        let after = text[at + w.len()..].chars().next().map_or(true, |c| !word(c));
        if before && after {
            return Some(at);
        }
        i = at + w.len();
        if i >= text.len() {
            break;
        }
    }
    None
}

fn heap(f: &IrFn, s: Slot) -> bool {
    !f.slot_types.get(s as usize).map_or(false, |r| r.scalar())
}

fn walk(ops: &[Op], f: &IrFn, lines: &[&str], in_main: &dyn Fn(u32) -> bool, shared: &mut HashSet<Slot>, out: &mut Vec<Hint>) {
    for op in ops {
        let (sp, args): (Option<crate::ast::Span>, Vec<&Arg>) = match op {
            Op::Call { args, sp, .. } | Op::Builtin { args, sp, .. } => (Some(*sp), args.iter().collect()),
            Op::CallVal { f: fv, args, sp, .. } => (Some(*sp), std::iter::once(fv).chain(args.iter()).collect()),
            Op::Bin { a, b, sp, .. } => (Some(*sp), vec![a, b]),
            Op::Push { list, item, sp, .. } => (Some(*sp), vec![list, item]),
            Op::Index { base, idx, sp, .. } => (Some(*sp), vec![base, idx]),
            Op::SetIndex { idx, val, sp, .. } => (Some(*sp), vec![idx, val]),
            Op::Mov { src, .. } => (None, vec![src]),
            Op::List { items, .. } => (None, items.iter().collect()),
            Op::Ctor { fields, .. } => (None, fields.iter().collect()),
            Op::Closure { caps, .. } => (None, caps.iter().collect()),
            _ => (None, vec![]),
        };
        let here = sp.filter(|s| in_main(s.line));
        // updates of a value with another owner
        if let Some(s) = here {
            let target = match op {
                Op::Push { list, .. } if list.mode == Mode::Move => Some(list.slot),
                Op::SetIndex { list, .. } => Some(*list),
                _ => None,
            };
            if let Some(t) = target {
                // (either way the result is unique: written in place, or a fresh copy)
                if shared.remove(&t) {
                    out.push(Hint { line: s.line, col: s.col, label: "may copy".into(), tip: format!("`{}` was shared earlier in this function: unless that other reference is gone by now, this update copies it instead of writing in place", name(f, t)) });
                }
            }
            match op {
                Op::Index { checked: true, .. } | Op::SetIndex { checked: true, .. } => {
                    out.push(Hint { line: s.line, col: s.col, label: "bounds check".into(), tip: "the verifier couldn't prove this index in range, so it is checked at run time".into() })
                }
                Op::Bin { checked: true, .. } => out.push(Hint { line: s.line, col: s.col, label: "overflow check".into(), tip: "this Int arithmetic isn't proven free of overflow, so it is checked at run time".into() }),
                _ => {}
            }
        }
        for a in &args {
            if a.mode == Mode::Copy && heap(f, a.slot) {
                shared.insert(a.slot);
                let n = name(f, a.slot);
                if let (Some(s), true) = (here, f.is_var.get(a.slot as usize).copied().unwrap_or(false)) {
                    // at the variable's own place on the line, when it can be found
                    let text = lines.get(s.line as usize - 1).copied().unwrap_or("");
                    let col = find_word(text, &n, (s.col as usize).saturating_sub(1)).map_or(s.col, |c| (c + n.len()) as u32 + 1);
                    out.push(Hint { line: s.line, col, label: "share".into(), tip: format!("another reference to `{}` (a reference-count increment): two owners hold it from here, so updating either copies it", n) });
                }
            }
        }
        match op {
            Op::If { then, els, .. } => {
                walk(then, f, lines, in_main, shared, out);
                walk(els, f, lines, in_main, shared, out);
            }
            Op::Loop { body } => walk(body, f, lines, in_main, shared, out),
            Op::Match { arms, .. } => {
                for (_, b) in arms {
                    walk(b, f, lines, in_main, shared, out);
                }
            }
            _ => {}
        }
    }
}

fn name(f: &IrFn, s: Slot) -> String {
    f.slot_names.get(s as usize).cloned().unwrap_or_default()
}

/// `trine hints`: one line per hint
pub fn render(path: &str, hs: &[Hint]) -> String {
    hs.iter().map(|h| format!("{}:{}:{}: {} ({})\n", path, h.line, h.col, h.label, h.tip)).collect()
}
