//! Abstract syntax tree for Trine v0.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeExpr {
    Named(String, Vec<TypeExpr>), // Int, List[Int], Shape
    Func(Vec<TypeExpr>, Box<TypeExpr>),
}

#[derive(Clone, Debug)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<TypeExpr>,
    /// Field names (`Circle(r: Float)`): empty, or one per field.
    pub names: Vec<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TypeDef {
    pub name: String,
    /// Type parameters: `type Option[a] = ...` has `["a"]`.
    pub params: Vec<String>,
    pub variants: Vec<Variant>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub ty: Option<TypeExpr>,
}

/// `where a: Show, b: Ord` — (type variable, trait, position).
pub type WhereClause = Vec<(String, String, Span)>;

#[derive(Clone, Debug, PartialEq)]
pub enum FnOrigin {
    User,
    /// A method body from `impl Trait for Head`, lifted to a function named `method@Head`.
    Impl { trait_name: String, head: String },
    /// Generated: dispatches a trait method on the run-time type of `self` (`#head(self)`).
    /// Not type-checked (each arm calls a different impl); its type is the trait method's.
    Dispatch { trait_name: String },
    /// `extern fn` (36a): a C function; the body is a generated `#extern(...)` call. `lib`: the
    /// library of `extern "z" fn` (None: the C library or libm).
    Extern { symbol: String, lib: Option<String> },
}

#[derive(Clone, Debug)]
pub struct FnDef {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
    pub span: Span,
    pub where_: WhereClause,
    pub origin: FnOrigin,
    /// `yields T` (20a): a generator; its type is `(params) -> Gen[T]`
    pub yields: Option<TypeExpr>,
    /// `requires` / `ensures` (K1), as written: the conditions themselves are at the head of the
    /// body (contracts.rs)
    pub contracts: Vec<Contract>,
}

/// A contract as the source has it, for messages and tools: in source order, not hashed.
#[derive(Clone, Debug)]
pub struct Contract {
    pub ensures: bool,
    /// the condition, on one line
    pub text: String,
    /// where the condition starts
    pub span: Span,
}

impl Contract {
    pub fn word(&self) -> &'static str {
        if self.ensures { "ensures" } else { "requires" }
    }
}

/// A method signature in a trait. The first parameter is `self`; `Self` names the implementing type.
#[derive(Clone, Debug)]
pub struct MethodSig {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TraitDef {
    pub name: String,
    pub methods: Vec<MethodSig>,
    pub span: Span,
}

/// `impl Trait for Type where ...`. Its method bodies are lifted into `Item::Fn`s (see `FnOrigin`).
#[derive(Clone, Debug)]
pub struct ImplDef {
    pub trait_name: String,
    pub ty: TypeExpr,
    pub where_: WhereClause,
    pub methods: Vec<(String, Span)>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Item {
    Type(TypeDef),
    Fn(FnDef),
    Trait(TraitDef),
    Impl(ImplDef),
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub items: Vec<Item>,
}

pub type Block = Vec<Stmt>;

#[derive(Clone, Debug)]
pub enum Stmt {
    Let { name: String, mutable: bool, ty: Option<TypeExpr>, value: Expr, span: Span },
    Assign { target: String, index: Option<Expr>, value: Expr, span: Span },
    While { cond: Expr, body: Block, span: Span },
    For { var: String, iter: Expr, body: Block, span: Span },
    Return { value: Option<Expr>, span: Span },
    /// `break` / `continue`: the innermost enclosing `while` or `for` of the same function
    Break { span: Span },
    Continue { span: Span },
    Expr(Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add, Sub, Mul, Div, Mod,
    /// `a // b` on Ints: what `/` does there (`records::desugar` makes it a `Div`)
    FloorDiv,
    Eq, Ne, Lt, Le, Gt, Ge,
    And, Or,
    /// `x in c`: membership in a Map's keys, a Set, a List, or a substring of a Str
    In,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, Debug)]
pub enum Pattern {
    Wildcard,
    Bind(String),
    Int(i64),
    Str(String),
    Bool(bool),
    Ctor(String, Vec<Pattern>, Span),
    /// `Point(x: px)` before resolution to positions (only inside the parser).
    CtorNamed(String, Vec<(String, Pattern)>, Span),
    /// `[a, b]`, `[first, ..rest]`, `[..init, last]`, `[x, ..]` (#15): the elements, and where the
    /// rest goes (its position among them, and its name if it is bound). Only inside the parser:
    /// a `match` that uses one is rewritten into tests and bindings (`parser::list_match`).
    List(Vec<Pattern>, Option<(usize, Option<String>)>, Span),
}

#[derive(Clone, Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Unit,
    Var(String),
    List(Vec<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    If(Vec<(Expr, Block)>, Option<Block>),
    Match(Box<Expr>, Vec<Arm>),
    Lambda(Vec<Param>, Box<Expr>),
    /// `{k: v, ...}` (`{}` is the empty map)
    Map(Vec<(Expr, Expr)>),
    /// `e?`: unwrap `Some(v)`/`Ok(v)` to `v`, or return `None`/`Err(x)` from the enclosing function.
    Try(Box<Expr>),
    /// `p.x`: a field every variant of p's type has. Resolved by type, then lowered to `match`.
    Field(Box<Expr>, String),
    /// `p.with(x: 1.0)`: a copy with some fields replaced (in place when p is unique).
    With(Box<Expr>, Vec<(String, Expr)>),
    /// A call with `name: value` arguments before resolution to positions (only inside the parser).
    CallNamed(Box<Expr>, Vec<(Option<String>, Expr)>),
}
