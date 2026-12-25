//! Contracts (K1, docs/CONTRACTS.md): `requires COND[, MESSAGE]` and `ensures COND[, MESSAGE]` in
//! the first lines of a function's body.
//!
//! The parser puts each one at the head of the body as a hidden call, so every pass over a body
//! (names, constants, records, hashes) sees its expressions with no special case:
//!
//! ```text
//! #requires(fn() => COND, fn() => MESSAGE)
//! #ensures(fn(result) => COND, fn(result) => MESSAGE)
//! ```
//!
//! Lambdas, so that nothing in a condition can leave the function, and so the message is only
//! computed when it is shown. The text for messages and tools is in `FnDef::contracts`.

use crate::ast::*;
use crate::lexer::{Tok, Token};

pub const REQUIRES: &str = "#requires";
pub const ENSURES: &str = "#ensures";
/// The name of the returned value in an `ensures`
pub const RESULT: &str = "result";

/// The words that start a contract, when a file also uses them as ordinary names: then `requires (x)`,
/// `requires [x]` and `requires -x` stay what they were (a call, an index, a subtraction).
#[derive(Clone, Copy, Default)]
pub struct Bound {
    requires: bool,
    ensures: bool,
}

impl Bound {
    /// A name is bound somewhere other than at the start of a line (`fn requires`, `let requires`,
    /// a parameter), except by a `match` arm.
    pub fn of(toks: &[Token]) -> Bound {
        let used = |word: &str| {
            toks.iter().enumerate().any(|(i, t)| {
                matches!(&t.tok, Tok::Ident(w) if w == word)
                    && match i.checked_sub(1).map(|j| &toks[j].tok) {
                        None | Some(Tok::Newline | Tok::Indent | Tok::Dedent) => toks.get(i + 1).map_or(false, |n| n.tok == Tok::FatArrow),
                        Some(Tok::Dot) => false,
                        _ => true,
                    }
            })
        };
        Bound { requires: used("requires"), ensures: used("ensures") }
    }

    fn has(self, word: &str) -> bool {
        if word == "requires" { self.requires } else { self.ensures }
    }

    /// Does a line that starts with `word`, then `next`, start a contract? Only where it could mean
    /// nothing else.
    pub fn starts(self, word: &Tok, next: &Tok) -> bool {
        let Tok::Ident(w) = word else { return false };
        if w != "requires" && w != "ensures" {
            return false;
        }
        match next {
            Tok::LParen | Tok::LBracket | Tok::Minus => !self.has(w),
            Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::FStr(_) | Tok::True | Tok::False | Tok::Not | Tok::LBrace | Tok::If | Tok::Match | Tok::Fn => true,
            _ => false,
        }
    }
}

/// The hidden call for a contract. No message: an empty one.
pub fn marker(ensures: bool, cond: Expr, message: Option<Expr>, span: Span) -> Stmt {
    let ex = |kind| Expr { kind, span };
    let message = message.unwrap_or_else(|| ex(ExprKind::Str(String::new())));
    let params = if ensures { vec![Param { name: RESULT.into(), ty: None }] } else { vec![] };
    let lambda = |body: Expr| ex(ExprKind::Lambda(params.clone(), Box::new(body)));
    let name = if ensures { ENSURES } else { REQUIRES };
    Stmt::Expr(ex(ExprKind::Call(Box::new(ex(ExprKind::Var(name.into()))), vec![lambda(cond), lambda(message)])))
}
