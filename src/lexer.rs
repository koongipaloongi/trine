//! Indentation-aware lexer. Emits Newline / Indent / Dedent tokens like Python.

use crate::ast::Span;
use crate::error::Error;

/// A piece of an f-string (`f"x = {x}"`): literal text, or an expression's source text with
/// where it starts and an optional `:.N` (decimal places for a Float).
#[derive(Clone, Debug, PartialEq)]
pub enum FPart {
    Lit(String),
    /// `{src:[align][width][.decimals]}`: align is `<`, `>` or `^` (Python's format spec, minus
    /// fill and sign)
    Expr { src: String, line: u32, col: u32, decimals: Option<u32>, width: Option<u32>, align: Option<char> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    FStr(Vec<FPart>),
    Ident(String),
    // keywords
    Fn, Let, Var, If, Elif, Else, While, For, In, Return, Break, Continue, Match, Type, True, False, And, Or, Not, Trait, Impl, Where,
    // symbols
    LParen, RParen, LBracket, RBracket, LBrace, RBrace, Comma, Colon, Arrow, FatArrow, Assign,
    EqEq, Ne, Lt, Le, Gt, Ge, Plus, Minus, Star, Slash, SlashSlash, Percent, Pipe, Underscore, Question, Coalesce, Dot,
    Newline, Indent, Dedent, Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

pub fn lex(src: &str) -> Result<Vec<Token>, Error> {
    let mut out: Vec<Token> = Vec::new();
    let mut indents: Vec<usize> = vec![0];
    let mut depth: i32 = 0; // bracket nesting; newlines ignored inside brackets

    for (lineno, raw_line) in src.lines().enumerate() {
        let line_no = lineno as u32 + 1;
        let chars: Vec<char> = raw_line.chars().collect();

        // measure indentation
        let mut i = 0;
        let mut width = 0;
        while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
            if chars[i] == '\t' {
                return Err(Error::new(Span { line: line_no, col: i as u32 + 1 }, "tabs are not allowed for indentation; use spaces"));
            }
            width += 1;
            i += 1;
        }
        // blank or comment-only line
        if i >= chars.len() || chars[i] == '#' {
            continue;
        }

        if depth == 0 {
            let cur = *indents.last().unwrap();
            let sp = Span { line: line_no, col: 1 };
            if width > cur {
                indents.push(width);
                out.push(Token { tok: Tok::Indent, span: sp });
            } else if width < cur {
                while width < *indents.last().unwrap() {
                    indents.pop();
                    out.push(Token { tok: Tok::Dedent, span: sp });
                }
                if width != *indents.last().unwrap() {
                    return Err(Error::new(sp, "inconsistent indentation: this line doesn't line up with any enclosing block"));
                }
            }
        }

        while i < chars.len() {
            let c = chars[i];
            let sp = Span { line: line_no, col: i as u32 + 1 };
            if c == ' ' {
                i += 1;
                continue;
            }
            if c == '#' {
                break;
            }
            let push = |out: &mut Vec<Token>, t: Tok| out.push(Token { tok: t, span: sp });

            if c.is_ascii_digit() {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                    i += 1;
                }
                let mut is_float = false;
                if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                    is_float = true;
                    i += 1;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                        i += 1;
                    }
                }
                // an exponent: 1e9, 2.5e-3, 6.02E+23
                if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                    let d = if i + 1 < chars.len() && (chars[i + 1] == '+' || chars[i + 1] == '-') { i + 2 } else { i + 1 };
                    if d < chars.len() && chars[d].is_ascii_digit() {
                        is_float = true;
                        i = d;
                        while i < chars.len() && chars[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
                let text: String = chars[start..i].iter().filter(|c| **c != '_').collect();
                if is_float {
                    push(&mut out, Tok::Float(text.parse().unwrap()));
                } else {
                    match text.parse::<i64>() {
                        Ok(v) => push(&mut out, Tok::Int(v)),
                        Err(_) => return Err(Error::new(sp, "integer literal too large for Int")),
                    }
                }
                continue;
            }
            if c == 'f' && chars.get(i + 1) == Some(&'"') {
                // f-string: "{expr}" and "{expr:.N}" are interpolated, "{{" and "}}" are braces
                i += 2;
                let mut parts = Vec::new();
                let mut lit = String::new();
                loop {
                    if i >= chars.len() {
                        return Err(Error::new(sp, "unterminated string literal"));
                    }
                    let ch = chars[i];
                    if ch == '"' {
                        i += 1;
                        break;
                    }
                    if ch == '\\' && i + 1 < chars.len() {
                        lit.push(match chars[i + 1] {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            '"' => '"',
                            '\\' => '\\',
                            other => return Err(Error::new(Span { line: line_no, col: i as u32 + 2 }, format!("unknown escape \\{}", other))),
                        });
                        i += 2;
                        continue;
                    }
                    if ch == '{' && chars.get(i + 1) == Some(&'{') || ch == '}' && chars.get(i + 1) == Some(&'}') {
                        lit.push(ch);
                        i += 2;
                        continue;
                    }
                    if ch == '}' {
                        return Err(Error::new(Span { line: line_no, col: i as u32 + 1 }, "a lone `}` in an f-string: write `}}` for a brace"));
                    }
                    if ch == '{' {
                        let start = i + 1;
                        let mut j = start;
                        let mut depth = 0;
                        let mut in_str = false;
                        while j < chars.len() {
                            let d = chars[j];
                            if in_str {
                                if d == '\\' {
                                    j += 1;
                                } else if d == '"' {
                                    in_str = false;
                                }
                            } else if d == '"' {
                                in_str = true;
                            } else if "([{".contains(d) {
                                depth += 1;
                            } else if ")]".contains(d) || (d == '}' && depth > 0) {
                                depth -= 1;
                            } else if d == '}' {
                                break;
                            }
                            j += 1;
                        }
                        if j >= chars.len() {
                            return Err(Error::new(Span { line: line_no, col: i as u32 + 1 }, "unclosed `{` in an f-string"));
                        }
                        let inner: String = chars[start..j].iter().collect();
                        // an optional format at the end: `:[<>^][width][.decimals]` after the last `:`
                        let (expr_src, spec) = match inner.rfind(':') {
                            Some(k) => match format_spec(&inner[k + 1..]) {
                                Some(sp) => (inner[..k].to_string(), sp),
                                None => (inner.clone(), (None, None, None)),
                            },
                            None => (inner.clone(), (None, None, None)),
                        };
                        let (align, width, decimals) = spec;
                        if expr_src.trim().is_empty() {
                            return Err(Error::new(Span { line: line_no, col: i as u32 + 1 }, "empty `{}` in an f-string"));
                        }
                        if !lit.is_empty() {
                            parts.push(FPart::Lit(std::mem::take(&mut lit)));
                        }
                        parts.push(FPart::Expr { src: expr_src, line: line_no, col: start as u32 + 1, decimals, width, align });
                        i = j + 1;
                        continue;
                    }
                    lit.push(ch);
                    i += 1;
                }
                if !lit.is_empty() || parts.is_empty() {
                    parts.push(FPart::Lit(lit));
                }
                push(&mut out, Tok::FStr(parts));
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let t = match word.as_str() {
                    "fn" => Tok::Fn,
                    "let" => Tok::Let,
                    "var" => Tok::Var,
                    "if" => Tok::If,
                    "elif" => Tok::Elif,
                    "else" => Tok::Else,
                    "while" => Tok::While,
                    "for" => Tok::For,
                    "in" => Tok::In,
                    "return" => Tok::Return,
                    "break" => Tok::Break,
                    "continue" => Tok::Continue,
                    "match" => Tok::Match,
                    "type" => Tok::Type,
                    "trait" => Tok::Trait,
                    "impl" => Tok::Impl,
                    "where" => Tok::Where,
                    "true" => Tok::True,
                    "false" => Tok::False,
                    "and" => Tok::And,
                    "or" => Tok::Or,
                    "not" => Tok::Not,
                    "_" => Tok::Underscore,
                    _ => Tok::Ident(word),
                };
                push(&mut out, t);
                continue;
            }
            if c == '"' {
                i += 1;
                let mut s = String::new();
                loop {
                    if i >= chars.len() {
                        return Err(Error::new(sp, "unterminated string literal"));
                    }
                    let ch = chars[i];
                    if ch == '"' {
                        i += 1;
                        break;
                    }
                    if ch == '\\' && i + 1 < chars.len() {
                        i += 1;
                        s.push(match chars[i] {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            '"' => '"',
                            '\\' => '\\',
                            other => {
                                return Err(Error::new(Span { line: line_no, col: i as u32 + 1 }, format!("unknown escape \\{}", other)))
                            }
                        });
                        i += 1;
                        continue;
                    }
                    s.push(ch);
                    i += 1;
                }
                push(&mut out, Tok::Str(s));
                continue;
            }
            let next = chars.get(i + 1).copied();
            let (t, len) = match (c, next) {
                ('-', Some('>')) => (Tok::Arrow, 2),
                ('=', Some('>')) => (Tok::FatArrow, 2),
                ('=', Some('=')) => (Tok::EqEq, 2),
                ('!', Some('=')) => (Tok::Ne, 2),
                ('<', Some('=')) => (Tok::Le, 2),
                ('>', Some('=')) => (Tok::Ge, 2),
                ('?', Some('?')) => (Tok::Coalesce, 2),
                ('(', _) => (Tok::LParen, 1),
                (')', _) => (Tok::RParen, 1),
                ('[', _) => (Tok::LBracket, 1),
                ('{', _) => (Tok::LBrace, 1),
                ('}', _) => (Tok::RBrace, 1),
                (']', _) => (Tok::RBracket, 1),
                (',', _) => (Tok::Comma, 1),
                (':', _) => (Tok::Colon, 1),
                ('=', _) => (Tok::Assign, 1),
                ('<', _) => (Tok::Lt, 1),
                ('>', _) => (Tok::Gt, 1),
                ('+', _) => (Tok::Plus, 1),
                ('-', _) => (Tok::Minus, 1),
                ('*', _) => (Tok::Star, 1),
                ('/', Some('/')) => (Tok::SlashSlash, 2),
                ('/', _) => (Tok::Slash, 1),
                ('%', _) => (Tok::Percent, 1),
                ('|', _) => (Tok::Pipe, 1),
                ('.', _) => (Tok::Dot, 1),
                ('?', _) => (Tok::Question, 1),
                _ => return Err(Error::new(sp, format!("unexpected character '{}'", c))),
            };
            match t {
                Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
                Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
                _ => {}
            }
            push(&mut out, t);
            i += len;
        }
        if depth == 0 {
            out.push(Token { tok: Tok::Newline, span: Span { line: line_no, col: chars.len() as u32 + 1 } });
        }
    }
    let end = Span { line: src.lines().count() as u32 + 1, col: 1 };
    while indents.len() > 1 {
        indents.pop();
        out.push(Token { tok: Tok::Dedent, span: end });
    }
    out.push(Token { tok: Tok::Eof, span: end });
    Ok(out)
}

/// `trine tokens FILE` (38a): one token per line in a canonical text form, so another lexer
/// (the self-hosted one in `selfhost/lexer.tr`) can be compared with this one byte for byte.
pub fn dump(src: &str) -> String {
    fn esc(s: &str) -> String {
        let mut o = String::from("\"");
        for c in s.chars() {
            match c {
                '\n' => o.push_str("\\n"),
                '\t' => o.push_str("\\t"),
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                c => o.push(c),
            }
        }
        o.push('"');
        o
    }
    match lex(src) {
        Err(e) => format!("error {}:{} {}\n", e.span.line, e.span.col, e.msg),
        Ok(ts) => {
            let mut out = String::new();
            for t in ts {
                let body = match &t.tok {
                    Tok::Int(v) => format!("Int {}", v),
                    Tok::Float(v) => format!("Float {}", crate::interp::Value::Float(*v)),
                    Tok::Str(s) => format!("Str {}", esc(s)),
                    Tok::Ident(s) => format!("Ident {}", s),
                    Tok::FStr(parts) => {
                        let ps: Vec<String> = parts
                            .iter()
                            .map(|p| match p {
                                FPart::Lit(s) => format!("Lit({})", esc(s)),
                                FPart::Expr { src, line, col, decimals, width, align } => format!(
                                    "Expr({} {}:{} {} {}{})",
                                    esc(src),
                                    line,
                                    col,
                                    decimals.map_or("-".to_string(), |d| d.to_string()),
                                    align.map_or("".to_string(), |a| a.to_string()),
                                    width.map_or("-".to_string(), |w| w.to_string())
                                ),
                            })
                            .collect();
                        format!("FStr {}", ps.join(" "))
                    }
                    other => format!("{:?}", other),
                };
                out += &format!("{}:{} {}\n", t.span.line, t.span.col, body);
            }
            out
        }
    }
}

/// An f-string format `[<>^][width][.decimals]` (non-empty): (align, width, decimals).
fn format_spec(s: &str) -> Option<(Option<char>, Option<u32>, Option<u32>)> {
    let mut cs = s.chars().peekable();
    let align = match cs.peek() {
        Some(c @ ('<' | '>' | '^')) => {
            let c = *c;
            cs.next();
            Some(c)
        }
        _ => None,
    };
    let mut w = String::new();
    while let Some(c) = cs.peek().filter(|c| c.is_ascii_digit()) {
        w.push(*c);
        cs.next();
    }
    let mut d = None;
    if cs.peek() == Some(&'.') {
        cs.next();
        let digits: String = cs.by_ref().collect();
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        d = Some(digits.parse().ok()?);
    }
    if cs.next().is_some() || (align.is_none() && w.is_empty() && d.is_none()) {
        return None;
    }
    let width = if w.is_empty() { None } else { Some(w.parse().ok()?) };
    if align.is_some() && width.is_none() {
        return None;
    }
    Some((align, width, d))
}
