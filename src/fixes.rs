//! Machine-readable diagnostics for people's tools and AI agents (roadmap #44).
//!
//! Every error gets a stable `code` and, where the change is mechanical, one or more `fixes`:
//! text edits that make the error go away. Fixes carry a confidence:
//! - `certain`: the intent is unambiguous (`let` → `var` for a mutated binding, a missing
//!   `where` clause the message spells out);
//! - `likely`: the usual intent (a typo's nearest name, removing a `?` on a non-Option);
//! - `placeholder`: the program compiles but the new code is `todo("...")`, which stops with
//!   "not implemented" if reached (a missing match case, a missing method).
//! Several fixes for one error are alternatives (`r: A` or `r: B`): choose one.
//!
//! Fixes are computed from the error message (whose wording the error tests pin down) and the
//! source text, after the fact, so the checker stays simple.

use crate::ast::{Item, Program};
use crate::error::Error;

#[derive(Debug, Clone)]
pub struct Edit {
    /// 1-based; the end is exclusive. Insertion: start == end.
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Fix {
    pub title: String,
    pub confidence: &'static str,
    pub edits: Vec<Edit>,
}

/// A stable identifier for the kind of error (agents branch on it; messages may be reworded).
pub fn code(e: &Error) -> &'static str {
    let m = e.msg.as_str();
    let table: &[(&str, &str)] = &[
        // (first: a contract's own message can say anything)
        ("broke its contract", "contract-broken"),
        ("this contract keeps", "contract-copies"),
        ("can't have a contract", "contract-place"),
        ("has a contract but no body", "contract-place"),
        ("a contract is part of what a function promises", "contract-place"),
        ("goes on a line of its own, at the top", "contract-place"),
        ("a contract must fit on one line", "contract-place"),
        ("where `result` is the value returned", "contract-place"),
        ("can't be used in a contract", "contract-effect"),
        ("a contract can't", "contract-effect"),
        ("is only allowed in a generator", "yield-outside-generator"),
        ("moved into the task started at", "task-moved"),
        ("a task started in a loop can't take", "task-moved"),
        ("tasks run alongside the rest of the program", "task-authority"),
        ("runs as a task alongside", "task-authority"),
        ("is an async function: call it", "async-as-value"),
        ("outside a loop", "outside-loop"),
        ("can't return a value: its values come from `yield`", "generator-returns"),
        ("gives a new value and leaves", "unused-result"),
        ("does nothing: its result isn't used", "unused-result"),
        ("a tuple's part is chosen", "tuple-part"),
        ("a tuple can't be changed in place", "tuple-part"),
        ("parts has no part", "tuple-part"),
        ("a function that indexes a tuple", "tuple-part"),
        ("`//` divides Ints", "whole-division"),
        ("is never used", "unused-variable"),
        ("is never reassigned", "var-never-reassigned"),
        ("is never called", "unused-function"),
        ("too large to check", "type-too-large"),
        ("unknown name", "unknown-name"),
        ("unknown type `", "unknown-type"),
        ("have different types", "branch-types"),
        ("is immutable", "immutable"),
        ("is not exhaustive", "non-exhaustive"),
        ("unknown type variable", "unknown-type-variable"),
        ("type argument(s), got", "type-arity"),
        ("this needs `", "missing-where"),
        ("doesn't implement", "missing-impl"),
        ("is missing method", "missing-method"),
        ("missing field(s)", "missing-field"),
        ("named arguments", "named-args-on-function"),
        ("several types have a field", "ambiguous-field"),
        ("has no field", "no-such-field"),
        ("only some variants", "partial-field"),
        ("may return the error of", "try-error-type"),
        ("may return None early", "try-return-type"),
        ("may return Err early", "try-return-type"),
        ("`?` needs an Option or a Result", "try-not-option"),
        ("only works when", "impl-not-general"),
        ("` of ", "field-type"),
        ("can't be a map key or set element", "not-a-key"),
        ("can't tell whether", "ambiguous-collection"),
        ("`in` needs", "bad-in"),
        ("expected comparable", "not-comparable"),
        ("index", "index-out-of-bounds"),
        ("integer overflow", "overflow"),
        ("is not in the map", "missing-key"),
        ("not implemented", "todo"),
        ("limit reached", "limit"),
        ("no `main` function", "no-main"),
        ("works only in a `test` block", "test-only"),
        ("the SQL must be written out here", "sql-text"),
        ("no permission", "permission"),
        ("expected", "type-mismatch"),
    ];
    for (k, c) in table {
        if m.contains(k) {
            return c;
        }
    }
    match e.kind {
        "runtime error" => "runtime",
        "syntax error" => "syntax",
        _ => "error",
    }
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    let j = s[i..].find(b)? + i;
    Some(&s[i..j])
}

fn indent_of(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// The line index (0-based) of the last line of the block that starts below `head` (lines more
/// indented than `head`).
fn block_end(lines: &[&str], head: usize) -> usize {
    let base = indent_of(lines[head]);
    let mut end = head;
    for (i, l) in lines.iter().enumerate().skip(head + 1) {
        if l.trim().is_empty() {
            continue;
        }
        if indent_of(l) <= base {
            break;
        }
        end = i;
    }
    end
}

fn insert_after_line(lines: &[&str], idx: usize, text: String) -> Edit {
    let line = idx as u32 + 1;
    let col = lines[idx].len() as u32 + 1;
    Edit { line, col, end_line: line, end_col: col, text: format!("\n{}", text) }
}

fn replace_on_line(line_idx: usize, start: usize, len: usize, text: &str) -> Edit {
    let line = line_idx as u32 + 1;
    Edit { line, col: start as u32 + 1, end_line: line, end_col: (start + len) as u32 + 1, text: text.to_string() }
}

/// Find `word` as a whole word in `line`, at or after byte `from`.
fn find_word(line: &str, word: &str, from: usize) -> Option<usize> {
    let mut start = from;
    while let Some(i) = line.get(start..)?.find(word) {
        let at = start + i;
        let before = line[..at].chars().last().map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
        let after = line[at + word.len()..].chars().next().map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
        if before && after {
            return Some(at);
        }
        start = at + word.len();
    }
    None
}

/// The byte index of the bracket matching the one at `open` (same line).
fn matching(line: &str, open: usize) -> Option<usize> {
    let b = line.as_bytes();
    let (o, c) = match b[open] {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    let mut depth = 0;
    let mut in_str = false;
    for (i, &ch) in b.iter().enumerate().skip(open) {
        if in_str {
            if ch == b'"' {
                in_str = false;
            }
            continue;
        }
        if ch == b'"' {
            in_str = true;
        } else if ch == o {
            depth += 1;
        } else if ch == c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Split `s` at top-level commas.
fn top_commas(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0;
    let mut in_str = false;
    for ch in s.chars() {
        match ch {
            '"' => in_str = !in_str,
            '(' | '[' if !in_str => depth += 1,
            ')' | ']' if !in_str => depth -= 1,
            ',' if !in_str && depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        out.last_mut().unwrap().push(ch);
    }
    out.iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// The enclosing `fn` line (0-based) of line index `at`.
fn enclosing_fn(lines: &[&str], at: usize) -> Option<usize> {
    let mut want = indent_of(lines[at]);
    for i in (0..=at).rev() {
        let l = lines[i];
        if l.trim().is_empty() {
            continue;
        }
        if indent_of(l) < want || i == at {
            if l.trim_start().starts_with("fn ") && indent_of(l) <= want {
                return Some(i);
            }
            want = want.min(indent_of(l));
        }
    }
    None
}

fn parse(src: &str) -> Option<Program> {
    crate::parser::parse(crate::lexer::lex(src).ok()?, src).ok()
}

/// Where `name` stands as a type on its own (not `m.name` or a constructor call).
fn type_uses(line: &str, name: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = find_word(line, name, from) {
        if !line[..at].ends_with('.') && !line[at + name.len()..].starts_with('(') {
            out.push(at);
        }
        from = at + name.len();
    }
    out
}

/// The argument of the `to_json(...)` or `to_json_pretty(...)` around `col`, or the only one on the line.
fn json_argument(line: &str, col: usize) -> Option<(usize, usize)> {
    let mut calls = Vec::new();
    for f in ["to_json", "to_json_pretty"] {
        let mut from = 0;
        while let Some(at) = find_word(line, f, from) {
            let open = at + f.len();
            if line[open..].starts_with('(') {
                let close = matching(line, open)?;
                calls.push((open + 1, close - open - 1));
            }
            from = open;
        }
    }
    calls.iter().find(|(s, n)| (*s..=s + n).contains(&col)).or(if calls.len() == 1 { calls.first() } else { None }).copied()
}

/// An expression that makes a Json value of `e`, whose type is written `ty`.
fn json_of(ty: &str, e: &str, depth: usize) -> Option<String> {
    let inner = |head: &str| ty.strip_prefix(head)?.strip_suffix(']').map(top_commas);
    let x = ["x", "y", "z"].get(depth)?;
    Some(match ty {
        "Int" => format!("JNum(float({}))", e),
        "Float" => format!("JNum({})", e),
        "Str" => format!("JStr({})", e),
        "Bool" => format!("JBool({})", e),
        "Json" => e.to_string(),
        _ => {
            if let Some(a) = inner("List[") {
                format!("JArr([{} for {} in {}])", json_of(a.first()?, x, depth + 1)?, x, e)
            } else {
                let kv = inner("Map[")?;
                let simple = e.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
                if kv.first()? != "Str" || !simple {
                    return None;
                }
                format!("JObj({{{}: {} for {} in {}}})", x, json_of(kv.get(1)?, &format!("{}[{}]", e, x), depth + 1)?, x, e)
            }
        }
    })
}

fn wildcards(n: usize) -> String {
    if n == 0 { String::new() } else { format!("({})", vec!["_"; n].join(", ")) }
}

/// Fixes for an error in `src`. Empty when no mechanical change is right.
pub fn suggest(e: &Error, src: &str) -> Vec<Fix> {
    let lines: Vec<&str> = src.lines().collect();
    if e.span.line == 0 || e.span.line as usize > lines.len() {
        return vec![];
    }
    let li = e.span.line as usize - 1;
    let line = lines[li];
    // the error's column counts characters; everything here, and an edit's columns, count bytes
    let col = line.char_indices().nth((e.span.col as usize).saturating_sub(1)).map_or(line.len(), |(i, _)| i);
    let m = e.msg.as_str();
    let fix = |title: String, confidence: &'static str, edits: Vec<Edit>| Fix { title, confidence, edits };
    let mut out = Vec::new();
    match code(e) {
        "yield-outside-generator" => {
            // declare the enclosing function a generator: `fn f(...) yields T:`
            if let Some(t) = between(m, "`yields ", "`") {
                for i in (0..=li).rev() {
                    let l = lines[i];
                    if l.starts_with("fn ") || l.starts_with("pub fn ") {
                        let head = l.trim_end();
                        if let Some(colon) = head.strip_suffix(':').map(|h| h.len()) {
                            out.push(fix(format!("make `{}` a generator: `yields {}`", head.split(|c| c == '(' || c == ' ').nth(if l.starts_with("pub") { 2 } else { 1 }).unwrap_or("it"), t), "certain", vec![replace_on_line(i, colon, 0, &format!(" yields {}", t))]));
                        }
                        break;
                    }
                }
            }
        }
        "var-never-reassigned" => {
            // only when `let` is right for the whole binding (not a `var (a, b)` with b reassigned)
            if let Some(at) = find_word(line, "var", col).filter(|_| m.contains("declare it with `let`")) {
                out.push(fix("declare it with `let`".into(), "certain", vec![replace_on_line(li, at, 3, "let")]));
            }
        }
        "unused-result" => {
            if let Some(new) = m.split("write `").nth(1).and_then(|r| r.split(" = ").next()) {
                if line.trim_start().starts_with(between(m, "`", "`").unwrap_or("#")) {
                    out.push(fix(format!("keep the new value: `{} = ...`", new), "likely", vec![replace_on_line(li, indent_of(line), 0, &format!("{} = ", new))]));
                }
            }
        }
        "unused-variable" => {
            if let Some(name) = between(m, "`", "`") {
                let kw = find_word(line, "let", col).or_else(|| find_word(line, "var", col));
                if let Some(at) = kw.and_then(|k| find_word(line, name, k + 3)) {
                    out.push(fix(format!("rename it `_{}` (kept, marked unused)", name), "likely", vec![replace_on_line(li, at, name.len(), &format!("_{}", name))]));
                }
            }
        }
        "unknown-name" => {
            if let (Some(bad), Some(good)) = (between(m, "unknown name `", "`"), between(m, "did you mean `", "`")) {
                if line[col..].starts_with(bad) {
                    out.push(fix(format!("rename `{}` to `{}`", bad, good), "likely", vec![replace_on_line(li, col, bad.len(), good)]));
                }
            }
        }
        "unknown-type" => {
            // (the message is at the definition: the name may be in any of its lines)
            if let (Some(bad), Some(good)) = (between(m, "unknown type `", "`"), between(m, "did you mean `", "`")) {
                let edits: Vec<Edit> = (li..=block_end(&lines, li)).flat_map(|i| type_uses(lines[i], bad).into_iter().map(move |at| (i, at))).map(|(i, at)| replace_on_line(i, at, bad.len(), good)).collect();
                if !edits.is_empty() {
                    out.push(fix(format!("write the type `{}`", good), "likely", edits));
                }
            }
        }
        "branch-types" => {
            let body = line.trim();
            let inline = ["if ", "elif ", "else", "match "].iter().any(|k| body.starts_with(k)) || body.contains("=>") || body.ends_with(':');
            if m.contains("write `let _ = ` before it") && !inline {
                out.push(fix("ignore this value with `let _ = `".into(), "likely", vec![replace_on_line(li, indent_of(line), 0, "let _ = ")]));
            }
        }
        "type-mismatch" if m.starts_with("expected Json, found ") => {
            // plain data where a Json value is needed: build the value
            let found = &m["expected Json, found ".len()..];
            if let Some((at, len)) = json_argument(line, col) {
                if let Some(built) = json_of(found, &line[at..at + len], 0) {
                    out.push(fix(format!("make it a Json value: `{}`", built), "likely", vec![replace_on_line(li, at, len, &built)]));
                }
            }
        }
        "immutable" => {
            if let Some(name) = between(m, "`", "`") {
                // the nearest `let NAME` above
                for i in (0..=li).rev() {
                    if let Some(at) = find_word(lines[i], "let", 0) {
                        if find_word(lines[i], name, at + 3) == Some(at + 4) {
                            out.push(fix(format!("declare `{}` with `var` so it can change", name), "certain", vec![replace_on_line(i, at, 3, "var")]));
                            break;
                        }
                    }
                }
            }
        }
        "non-exhaustive" => {
            let prog = parse(src);
            if let Some(missing) = m.split("missing ").nth(1).and_then(|r| r.split(" (").next()) {
                let arms_start = (li + 1..lines.len()).find(|&i| !lines[i].trim().is_empty());
                if let Some(first_arm) = arms_start {
                    let ind = " ".repeat(indent_of(lines[first_arm]));
                    let end = block_end(&lines, li);
                    let mut text = Vec::new();
                    for name in missing.split(", ") {
                        let name = name.trim().trim_matches('`');
                        let arity = prog.as_ref().and_then(|p| {
                            p.items.iter().find_map(|it| match it {
                                Item::Type(t) => t.variants.iter().find(|v| v.name == name).map(|v| v.fields.len()),
                                _ => None,
                            })
                        });
                        let pat = match (name, arity) {
                            ("_", _) => "_".to_string(),
                            (_, Some(n)) => format!("{}{}", name, wildcards(n)),
                            (_, None) => continue,
                        };
                        text.push(format!("{}{} => todo(\"{}\")", ind, pat, name));
                    }
                    if !text.is_empty() {
                        out.push(fix(format!("add the missing case(s): {}", missing), "placeholder", vec![insert_after_line(&lines, end, text.join("\n"))]));
                    }
                }
            }
        }
        "unknown-type-variable" => {
            if let Some(decl) = between(m, "declare it as a parameter: `", " = ...`") {
                // `type Pair[a, b]` replaces the head up to `=`
                if let Some(eq) = line.find(" =") {
                    let start = line.find("type ").unwrap_or(0);
                    out.push(fix(format!("declare the parameter: `{}`", decl), "certain", vec![replace_on_line(li, start, eq - start, decl)]));
                }
            }
        }
        "type-arity" => {
            if let (Some(ty), Some(n)) = (between(m, "type `", "`"), between(m, "takes ", " type argument").and_then(|x| x.parse::<usize>().ok())) {
                for i in li..lines.len().min(li + 50) {
                    if let Some(at) = find_word(lines[i], ty, 0) {
                        let open = at + ty.len();
                        if lines[i].as_bytes().get(open) == Some(&b'[') {
                            if let Some(close) = matching(lines[i], open) {
                                let args = top_commas(&lines[i][open + 1..close]);
                                if args.len() > n && n > 0 {
                                    let keep = format!("{}[{}]", ty, args[..n].join(", "));
                                    out.push(fix(format!("keep {} type argument(s): `{}`", n, keep), "likely", vec![replace_on_line(i, at, close + 1 - at, &keep)]));
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
        "missing-where" => {
            if let Some(want) = between(m, "write `", "`") {
                if let Some((head, clause)) = want.split_once(" where ") {
                    for (i, l) in lines.iter().enumerate() {
                        if let Some(at) = l.find(head) {
                            let rest = &l[at + head.len()..];
                            let edit = if rest.trim_start().starts_with("where ") {
                                // add to an existing where clause
                                let colon = l.rfind(':').unwrap_or(l.len());
                                Edit { line: i as u32 + 1, col: colon as u32 + 1, end_line: i as u32 + 1, end_col: colon as u32 + 1, text: format!(", {}", clause) }
                            } else {
                                let p = at + head.len();
                                Edit { line: i as u32 + 1, col: p as u32 + 1, end_line: i as u32 + 1, end_col: p as u32 + 1, text: format!(" where {}", clause) }
                            };
                            out.push(fix(format!("add `where {}`", clause), "certain", vec![edit]));
                            break;
                        }
                    }
                }
            }
        }
        "missing-impl" | "missing-method" => {
            let prog = parse(src);
            let Some(prog) = prog else { return out };
            let (trait_name, head, only): (String, String, Option<String>) = if code(e) == "missing-impl" {
                let Some(add) = between(m, "(add `impl ", "`)") else { return out };
                let Some((tn, ty)) = add.split_once(" for ") else { return out };
                // a generic type needs its parameters in the impl head
                let params = prog.items.iter().find_map(|it| match it {
                    Item::Type(t) if t.name == ty => Some(t.params.clone()),
                    _ => None,
                });
                let head = match params {
                    Some(ps) if !ps.is_empty() => format!("{}[{}]", ty, ps.join(", ")),
                    _ => ty.to_string(),
                };
                (tn.to_string(), head, None)
            } else {
                let Some(rest) = m.strip_prefix("impl ") else { return out };
                let Some((tn, r)) = rest.split_once(" for ") else { return out };
                let Some(ty) = r.split(" is missing").next() else { return out };
                (tn.to_string(), ty.to_string(), between(m, "method `", "`").map(String::from))
            };
            let Some(tr) = prog.items.iter().find_map(|it| match it {
                Item::Trait(t) if t.name == trait_name => Some(t),
                _ => None,
            }) else {
                return out;
            };
            let sigs: Vec<String> = tr
                .methods
                .iter()
                .filter(|ms| only.as_ref().map_or(true, |o| *o == ms.name))
                .filter_map(|ms| lines.get(ms.span.line as usize - 1).map(|l| format!("  {}: todo(\"{}\")", l.trim().trim_end_matches(':'), ms.name)))
                .collect();
            if sigs.is_empty() {
                return out;
            }
            if code(e) == "missing-impl" {
                let last = lines.len() - 1;
                out.push(fix(format!("add `impl {} for {}` with placeholder methods", trait_name, head), "placeholder", vec![insert_after_line(&lines, last, format!("\nimpl {} for {}:\n{}", trait_name, head, sigs.join("\n")))]));
            } else {
                let end = block_end(&lines, li);
                out.push(fix(format!("add the missing method `{}`", only.unwrap_or_default()), "placeholder", vec![insert_after_line(&lines, end, sigs.join("\n"))]));
            }
        }
        "missing-field" => {
            if let Some(fields) = between(m, "missing field(s) ", " in") {
                if line.as_bytes().get(col) == Some(&b'(') {
                    if let Some(close) = matching(line, col) {
                        let names: Vec<&str> = fields.split(", ").map(|f| f.trim_matches('`')).collect();
                        let empty = line[col + 1..close].trim().is_empty();
                        let add = names.iter().map(|n| format!("{}: todo(\"{}\")", n, n)).collect::<Vec<_>>().join(", ");
                        let text = if empty { add } else { format!(", {}", add) };
                        out.push(fix(format!("add the missing field(s) {}", fields), "placeholder", vec![replace_on_line(li, close, 0, &text)]));
                    }
                }
            }
        }
        "named-args-on-function" => {
            if line.as_bytes().get(col) == Some(&b'(') {
                if let Some(close) = matching(line, col) {
                    let callee: String = line[..col].chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
                    let args = top_commas(&line[col + 1..close]);
                    let named: Vec<(String, String)> = args.iter().filter_map(|a| a.split_once(':').map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))).collect();
                    // the parameter order, from the definition's text (this error stops parsing)
                    let order = lines.iter().find_map(|l| {
                        let rest = l.trim_start().strip_prefix("fn ")?.strip_prefix(callee.as_str())?.strip_prefix('(')?;
                        let ps = rest.split(')').next()?;
                        Some(top_commas(ps).iter().map(|p| p.split(':').next().unwrap_or("").trim().to_string()).collect::<Vec<_>>())
                    });
                    if let Some(order) = order {
                        if named.len() == args.len() && named.len() == order.len() {
                            let vals: Option<Vec<String>> = order.iter().map(|p| named.iter().find(|(n, _)| n == p).map(|(_, v)| v.clone())).collect();
                            if let Some(vals) = vals {
                                out.push(fix(format!("pass the arguments by position, in `{}`'s parameter order", callee), "certain", vec![replace_on_line(li, col + 1, close - col - 1, &vals.join(", "))]));
                            }
                        }
                    }
                }
            }
        }
        "ambiguous-field" => {
            // `r.size` with several record types having `size`: annotate the parameter `r`
            let var: String = line[..col].chars().rev().skip_while(|c| *c == '.').take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
            let field = between(m, "field `", "`").unwrap_or("");
            let prog = parse(src);
            if let (Some(f), Some(prog)) = (enclosing_fn(&lines, li), prog) {
                let header = lines[f];
                if let Some(at) = header.find('(').and_then(|o| find_word(header, &var, o)) {
                    let after = &header[at + var.len()..];
                    if !after.trim_start().starts_with(':') {
                        for it in &prog.items {
                            if let Item::Type(t) = it {
                                if t.variants.iter().all(|v| v.names.iter().any(|n| n == field)) && !t.variants.is_empty() {
                                    let ty = if t.params.is_empty() { t.name.clone() } else { format!("{}[{}]", t.name, t.params.join(", ")) };
                                    out.push(fix(format!("say `{}` is a {}", var, ty), "likely", vec![replace_on_line(f, at + var.len(), 0, &format!(": {}", ty))]));
                                }
                            }
                        }
                    }
                }
            }
        }
        "no-such-field" => {
            if let (Some(bad), Some(fields)) = (between(m, "no field `", "`"), between(m, "(fields: ", ")")) {
                if let Some(at) = find_word(line, bad, col) {
                    let mut cands: Vec<(usize, &str)> = fields.split(", ").map(|f| (crate::types::edit_distance(bad, f), f)).collect();
                    cands.sort();
                    let best = cands.first().map(|c| c.0).unwrap_or(usize::MAX);
                    if best <= 2 {
                        for (d, f) in cands.iter().filter(|c| c.0 == best) {
                            let _ = d;
                            out.push(fix(format!("use field `{}`", f), "likely", vec![replace_on_line(li, at, bad.len(), f)]));
                        }
                    }
                }
            }
        }
        "try-not-option" => {
            if line.as_bytes().get(col) == Some(&b'?') {
                out.push(fix("remove the `?`".into(), "likely", vec![replace_on_line(li, col, 1, "")]));
            }
        }
        "try-error-type" => {
            if let (Some(got), Some(want)) = (between(m, "error of ", " early"), between(m, "returns ", "\u{0}").or_else(|| m.split("returns ").nth(1))) {
                let err_of = |t: &str| top_commas(t.strip_prefix("Result[")?.strip_suffix(']')?).get(1).cloned();
                if let (Some(e_got), Some(f)) = (err_of(got), enclosing_fn(&lines, li)) {
                    let header = lines[f];
                    if let (Some(at), Some(ok_part)) = (header.find(want.trim()), want.trim().strip_prefix("Result[").and_then(|r| r.strip_suffix(']'))) {
                        let ok_t = top_commas(ok_part).first().cloned().unwrap_or_default();
                        let new = format!("Result[{}, {}]", ok_t, e_got);
                        out.push(fix(format!("make the function return `{}`", new), "likely", vec![replace_on_line(f, at, want.trim().len(), &new)]));
                    }
                }
            }
        }
        "try-return-type" => {
            // `fn f(..) -> Int:` whose body uses `?` on an Option: return Option[Int], wrap the result
            let wrap = if m.contains("None") { ("Option", "Some") } else { ("Result", "Ok") };
            if let (Some(f), Some(ret)) = (enclosing_fn(&lines, li), m.split("returns ").nth(1)) {
                let header = lines[f];
                let end = block_end(&lines, f);
                let last = lines[end];
                if wrap.0 == "Option" && end > f {
                    if let Some(at) = header.find(&format!("-> {}", ret.trim())) {
                        let ind = indent_of(last);
                        let body = last.trim();
                        // only a plain expression as the last line can be wrapped
                        let stmt = ["let ", "var ", "for ", "while ", "if ", "match ", "return"].iter().any(|k| body.starts_with(k)) || body.ends_with(':');
                        if !stmt {
                            out.push(fix(
                                format!("return `Option[{}]` and wrap the result in `Some`", ret.trim()),
                                "likely",
                                vec![replace_on_line(f, at + 3, ret.trim().len(), &format!("Option[{}]", ret.trim())), replace_on_line(end, ind, body.len(), &format!("Some({})", body))],
                            ));
                        }
                    }
                }
            }
        }
        // "impl-not-general": impls must work for every `a` (specialised heads are not allowed),
        // so the fix is to rewrite the method: a decision, not a mechanical change
        "ambiguous-collection" => {
            // `remove(c, x)` on an unannotated parameter: say which collection it is
            let prog = parse(src);
            if let (Some(f), Some(_)) = (enclosing_fn(&lines, li), prog) {
                let arg = line[col..].split_once('(').and_then(|(_, r)| r.split([',', ')']).next()).map(|a| a.trim().to_string()).unwrap_or_default();
                let header = lines[f];
                if let Some(at) = header.find('(').and_then(|o| find_word(header, &arg, o)) {
                    if !header[at + arg.len()..].trim_start().starts_with(':') {
                        for ty in ["Set[a]", "Map[k, v]"] {
                            out.push(fix(format!("say `{}` is a {}", arg, ty), "likely", vec![replace_on_line(f, at + arg.len(), 0, &format!(": {}", ty))]));
                        }
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

pub fn json_str(s: &str) -> String {
    esc(s)
}

/// One diagnostic as a JSON object (a single line).
pub fn to_json(e: &Error, path: &str, src: &str) -> String {
    let fixes: Vec<String> = suggest(e, src)
        .iter()
        .map(|f| {
            let edits: Vec<String> = f
                .edits
                .iter()
                .map(|d| format!("{{\"line\":{},\"col\":{},\"end_line\":{},\"end_col\":{},\"text\":{}}}", d.line, d.col, d.end_line, d.end_col, esc(&d.text)))
                .collect();
            format!("{{\"title\":{},\"confidence\":\"{}\",\"edits\":[{}]}}", esc(&f.title), f.confidence, edits.join(","))
        })
        .collect();
    let source_line = src.lines().nth((e.span.line as usize).saturating_sub(1)).unwrap_or("");
    format!(
        "{{\"file\":{},\"line\":{},\"col\":{},\"severity\":\"{}\",\"kind\":{},\"code\":\"{}\",\"message\":{},\"source\":{},\"fixes\":[{}]{}}}",
        esc(path),
        e.span.line,
        e.span.col,
        if e.kind == "warning" { "warning" } else { "error" },
        esc(e.kind),
        code(e),
        esc(&e.msg),
        esc(source_line),
        fixes.join(","),
        match &e.stack {
            Some(st) if st.frames.len() > 1 => format!(",\"stack\":{}", crate::stack::json(&st.frames)),
            _ => String::new(),
        }
    )
}

/// Apply edits to `src` (edits must not overlap). Returns the new text.
pub fn apply(src: &str, edits: &[Edit]) -> String {
    // byte offset of (line, col)
    let starts: Vec<usize> = std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let off = |l: u32, c: u32| -> usize {
        let base = starts.get(l as usize - 1).copied().unwrap_or(src.len());
        (base + c as usize - 1).min(src.len())
    };
    let mut es: Vec<(usize, usize, &str)> = edits.iter().map(|e| (off(e.line, e.col), off(e.end_line, e.end_col), e.text.as_str())).collect();
    es.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = src.to_string();
    for (a, b, t) in es {
        out.replace_range(a..b, t);
    }
    out
}
