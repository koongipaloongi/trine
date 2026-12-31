//! Hindley–Milner type inference for Trine v0.
//!
//! - Top-level functions are generalized (let-polymorphism), inferred in call-graph SCC order.
//! - Locals are monomorphic; `let` bindings are immutable, `var` bindings are mutable.
//! - Arithmetic uses deferred constraints (Num / NumOrStr / Ord / Sized), defaulting to Int.
//! - `match` must be exhaustive.

use crate::ast::*;
use crate::error::Error;
use crate::graph;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

/// Type arguments are shared (`Rc`), so cloning a type is O(1) however deeply it nests.
/// (Deep clones made unification cubic in nesting depth: a 1,000-deep list took 36 s to check.)
#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Var(u32),
    Con(String, Rc<Vec<Type>>),
}

fn con(n: &str) -> Type {
    Type::Con(n.into(), Rc::new(vec![]))
}
fn list(t: Type) -> Type {
    Type::Con("List".into(), Rc::new(vec![t]))
}
fn func(mut args: Vec<Type>, ret: Type) -> Type {
    args.push(ret);
    Type::Con("Fn".into(), Rc::new(args))
}

#[derive(Clone, Debug)]
pub struct Scheme {
    pub vars: Vec<u32>,
    pub ty: Type,
    /// Trait requirements on the quantified variables: `(a) -> Str where a: Show`.
    pub preds: Vec<(Type, String)>,
}

impl Scheme {
    fn mono(ty: Type) -> Self {
        Scheme { vars: vec![], ty, preds: vec![] }
    }
}

/// Built-in traits (closed: only these types implement them, through the operators).
const BUILTIN_TRAITS: [(&str, &[&str], &str); 6] = [
    ("Num", &["Int", "Float"], "a number (Int or Float)"),       // - * / unary -, abs, sum
    ("Add", &["Int", "Float", "Str", "List"], "a number, Str or List"), // +
    ("Ord", &["Int", "Float", "Str"], "comparable (Int, Float, Str, or a tuple of those)"), // < <= > >=, min, max, sort
    ("Sized", &["List", "Str", "Map", "Set"], "a List, Str, Map or Set"), // len
    ("Seq", &["List", "Str"], "a List or Str"),                            // x[a:b]
    ("Network", &["Sys", "Net"], "a Sys or a Net (`net(sys)`)"),           // http, tcp_connect
];

fn map_t(k: Type, v: Type) -> Type {
    Type::Con("Map".into(), Rc::new(vec![k, v]))
}
fn res_t(ok: Type) -> Type {
    Type::Con("Result".into(), Rc::new(vec![ok, con("Str")]))
}
fn set_t(a: Type) -> Type {
    Type::Con("Set".into(), Rc::new(vec![a]))
}

fn builtin_trait(t: &str) -> Option<(&'static [&'static str], &'static str)> {
    BUILTIN_TRAITS.iter().find(|(n, _, _)| *n == t).map(|(_, hs, what)| (*hs, *what))
}

/// A user trait: its method names, in order.
struct TraitInfo {
    methods: Vec<String>,
}

/// `impl Trait for Head[p1, p2, ...] where p1: T, ...`
#[derive(Clone)]
struct ImplInfo {
    params: Vec<u32>,
    preds: Vec<(u32, String)>,
}

pub struct CtorInfo {
    pub adt: String,
    /// The type's parameters as type variables; `fields` mention them. Instantiated per use.
    pub params: Vec<u32>,
    pub fields: Vec<Type>,
}

/// Result of checking a program.
pub struct Checked {
    /// The module functions' types (fully resolved), for `check_incremental`
    pub module_schemes: HashMap<String, Scheme>,
    /// Function name -> pretty-printed generalized type, in source order.
    pub fn_types: Vec<(String, String)>,
    /// Function name -> what outside-world authority its parameters can carry (`trine caps`).
    pub authority: Vec<(String, Authority)>,
    /// Constructor name -> (type name, arity)
    pub ctors: HashMap<String, (String, usize)>,
    /// Machine representations of every expression and binding, for unboxed native code.
    pub info: TypeInfo,
    /// Local bindings with their inferred types, for editors (hover, inlay hints): the span of
    /// the `let`/`var`/`for` statement, the name, the type.
    pub locals: Vec<(Span, String, String)>,
}

/// What a function's parameters can give it (roadmap #21). Authority is only ever passed in:
/// there are no global capabilities, and Sys/Dir can't implement traits, so a function whose
/// parameters can't hold a capability or a function can't touch files, input or the environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Authority {
    pub sys: bool,
    pub dir: bool,
    /// a running Python script (37a): code outside Trine's checks
    pub py: bool,
    /// an open network connection (M2)
    pub net: bool,
    /// a function value in a parameter: whatever authority the caller's closure holds
    pub callbacks: bool,
}

impl Checker {
    fn authority_of(&self, t: &Type, a: &mut Authority, seen: &mut Vec<String>) {
        let Type::Con(n, args) = self.resolve(t) else { return };
        match n.as_str() {
            "Sys" => a.sys = true,
            "Dir" => a.dir = true,
            "Py" => a.py = true,
            "Lines" | "DbHandle" => a.dir = true,
            "ListenHandle" => a.net = true,
            "Conn" | "Net" => a.net = true,
            "Fn" => a.callbacks = true,
            _ => {}
        }
        for x in args.iter() {
            self.authority_of(x, a, seen);
        }
        if let Some(cs) = self.adts.get(&n) {
            if seen.contains(&n) {
                return;
            }
            seen.push(n.clone());
            for cn in cs {
                for f in &self.ctors[cn].fields {
                    self.authority_of(f, a, seen);
                }
            }
        }
    }
}

/// How a value can be represented natively. Anything that isn't a concrete scalar (including
/// types still polymorphic in generic functions) is `Any`: a boxed, tagged value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repr {
    Int,
    Float,
    Bool,
    Any,
    /// A record of two or more Floats and nothing else (45a): a C struct in native code, passed
    /// and returned by value; boxed into a constructor cell only where a `V` is needed. The
    /// number indexes `TypeInfo::float_recs`.
    Rec(u16),
}

impl Repr {
    /// Int, Float or Bool: one machine word, no reference count.
    pub fn scalar(self) -> bool {
        matches!(self, Repr::Int | Repr::Float | Repr::Bool)
    }
}

/// Representations keyed by AST node address (the IR is lowered from the same `Program`).
#[derive(Default, Debug, Clone)]
pub struct TypeInfo {
    pub exprs: HashMap<usize, Repr>,
    pub binds: HashMap<usize, Repr>,             // Stmt::Let / Stmt::For
    pub params: HashMap<(usize, usize), Repr>,   // (FnDef, index)
    pub lam_params: HashMap<(usize, usize), Repr>, // (lambda Expr, index)
    pub pats: HashMap<usize, Repr>,              // Pattern::Bind
    /// `e?` (keyed by the Try expression): the success constructor, "Some" or "Ok".
    pub tries: HashMap<usize, &'static str>,
    /// `for` over a Map or Set (keyed by the iterable): "keys" or "#elements"
    pub iters: HashMap<usize, &'static str>,
    /// `m[k]` expressions and `m[k] = v` statements whose base is a Map
    pub map_index: std::collections::HashSet<usize>,
    /// `s * n` / `xs * n`: repetition of a Str or List (lowered to a loop)
    /// (true: a Str)
    pub repeats: HashMap<usize, bool>,
    /// `p[1]` where p is a tuple (keyed by the Index expression): (its number of parts, which one)
    pub tuple_parts: HashMap<usize, (usize, usize)>,
    /// the program has a `//` (lowered to `/`)
    pub floor_div: bool,
    /// `p.x` / `p.with(..)` (keyed by that expression): the record type it resolved to.
    pub records: HashMap<usize, String>,
    /// A trait method used at a known type: the impl function to call directly (`show@Shape`).
    pub devirt: HashMap<usize, String>,
    /// References to trait-constrained generic functions at fully known types (keyed by the `Var`
    /// expression): (function to specialize, parameter types, return type). Used by `mono`.
    pub inst: HashMap<usize, (String, Vec<TypeExpr>, TypeExpr)>,
    pub fn_ret: HashMap<String, Repr>,
    /// expressions whose values are always heap objects (ADT, Str, List, Map, Set, capability):
    /// a list of them is stored as tagged objects, so element access needs no storage test
    pub heap_exprs: std::collections::HashSet<usize>,
    /// expressions of type List[_]
    pub list_exprs: std::collections::HashSet<usize>,
    /// `for` statements over a generator (`Gen[_]`), keyed by the statement (20c)
    pub gen_fors: std::collections::HashSet<usize>,
    /// `for` statements in generic code over any iterable (an `Iter` requirement): decided at
    /// run time unless specialization gives the function a copy at a known type
    pub poly_fors: std::collections::HashSet<usize>,
    /// some function has a contract (lowered by `records::desugar`)
    pub contracts: bool,
    /// all-Float records held unboxed (`Repr::Rec`): constructor name and number of fields
    pub float_recs: Vec<(String, usize)>,
}

impl TypeInfo {
    /// Does the program use syntax that `records::desugar` lowers (record access/update, loops
    /// over maps and sets)?
    pub fn needs_lowering(&self) -> bool {
        !self.records.is_empty() || !self.iters.is_empty() || !self.repeats.is_empty() || !self.tuple_parts.is_empty() || self.floor_div || self.contracts
    }
}

pub fn addr<T>(x: &T) -> usize {
    x as *const T as usize
}

const BUILTINS: &[&str] = &["print", "len", "push", "range", "str", "sqrt", "float", "int", "abs", "chars", "join", "split", "min", "max", "grid", "sum", "get", "keys", "values", "remove", "add", "set", "union", "intersection", "difference", "args", "env", "read_line", "read_all", "dir", "read_file", "write_file", "list_dir", "subdir", "readonly", "parse_int", "parse_float", "starts_with", "ends_with", "trim", "format_float", "todo", "ord", "chr", "now", "seed", "random", "random_below", "par_map", "python", "py_call", "spawn", "wait", "find", "replace", "lower", "upper", "sort", "sort_by", "reverse", "floor", "ceil", "round", "pow", "exp", "log", "log2", "log10", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "hypot", "append_file", "open_lines", "next_line", "run", "run_input", "tcp_connect", "tcp_send", "tcp_read_line", "tcp_read_all", "tcp_close", "http", "eprint", "exit", "net", "py_start", "pop", "truncate", "checked_add", "checked_sub", "checked_mul", "checked_div", "checked_rem", "checked_neg", "swap", "fake_sys_from", "fake_dir_from", "attempt_from", "db_open", "db_run", "web_listen", "web_next", "web_reply", "web_file"];

pub fn is_builtin(n: &str) -> bool {
    // `#head` (the run-time type of a value) is used only by generated trait dispatchers;
    // no source program can name it.
    BUILTINS.contains(&n) || matches!(n, "#head" | "#elements" | "#extern" | "#yield" | "#slice" | "#slice_from" | "#pad" | "#fail" | "#requires" | "#ensures")
}

struct Local {
    ty: Type,
    mutable: bool,
}

struct Checker {
    subst: Vec<Option<Type>>,
    adts: BTreeMap<String, Vec<String>>, // type -> ctor names in order
    adt_params: HashMap<String, usize>,  // type -> number of type parameters
    tries: Vec<(usize, &'static str)>,
    /// `s * n` / `xs * n` repetitions (by expression)
    repeats: Vec<(usize, bool)>,
    tuple_parts: Vec<(usize, (usize, usize))>,
    floor_div: bool,
    /// `a * b` with `a` not yet known: (a, b, span, b's span, at)
    deferred_mul: Vec<(Type, Type, Span, Span, usize)>,
    deferred_try: Vec<(Type, Type, Type, Span, usize)>,
    /// record accesses whose type isn't known yet: (record type, [(field, its type)], span, at)
    deferred_field: Vec<(Type, Vec<(String, Type)>, Span, usize)>,
    ctor_fields: HashMap<String, Vec<String>>,
    records: Vec<(usize, String)>,
    ctors: HashMap<String, CtorInfo>,
    globals: HashMap<String, Scheme>,
    scopes: Vec<HashMap<String, Local>>,
    lambda_floor: Vec<usize>, // scope index where each enclosing lambda begins
    deferred: Vec<(Type, String, Span)>,
    traits: HashMap<String, TraitInfo>,
    /// method name -> (trait, scheme quantified over Self and the method's own type variables)
    methods: HashMap<String, (String, Scheme)>,
    impls: HashMap<(String, String), ImplInfo>,
    /// trait-method references: (expression, receiver type, method) for static dispatch
    rec_devirt: Vec<(usize, Type, String)>,
    /// Requirements assumed while checking an impl's methods (its `where` clause).
    givens: Vec<(Type, String)>,
    /// references to top-level functions and methods: (expression, instantiated type, name)
    rec_inst: Vec<(usize, Type, String)>,
    deferred_index: Vec<(Type, Type, Span, Type, Place)>, // (base, element, span, index, which)
    /// `x in c`, `remove(c, x)`, `for x in c`: (container, element, span, kind, at)
    deferred_member: Vec<(Type, Type, Span, &'static str, usize)>,
    /// `for` loops over a Map or Set (keyed by the loop's iterable): what to iterate instead
    iters: Vec<(usize, &'static str)>,
    /// each `for` statement and its iterable's type (to find loops over generators)
    for_iters: Vec<(usize, Type)>,
    /// types already being checked for `Key` (recursive data types)
    key_seen: std::collections::HashSet<String>,
    /// (Index expression or indexed-assignment statement, its base type): maps are found at the end
    rec_index: Vec<(usize, Type)>,
    ret_stack: Vec<Type>,
    /// what `yield` may produce here: the enclosing generator's `yields T` (None: not a generator)
    yield_stack: Vec<Option<Type>>,
    /// enclosing loops per function or lambda body, innermost last (`break` / `continue` need one)
    loop_depth: Vec<usize>,
    // raw types recorded during inference; resolved into `TypeInfo` at the end
    rec_exprs: Vec<(usize, Type)>,
    /// scoped tasks (28b): set once the program calls `spawn`; then every expression's type with
    /// its position (a task can't be stored inside another value), every lambda's captured
    /// locals (a task can't be captured) and every task's captures (no authority)
    uses_spawn: bool,
    task_exprs: Vec<(Span, Type)>,
    lam_caps: Vec<(Span, String, Type)>,
    spawn_caps: Vec<(Span, String, Type)>,
    /// the values contracts mention (K1), judged once their types are known
    contract_vals: Vec<(Span, String, Type)>,
    /// the type of the next lambda's parameter: `result` in an `ensures`
    result_type: Option<Type>,
    /// inside a contract: how deep in lambdas its own expression is
    contract_floor: Option<usize>,
    rec_binds: Vec<(usize, Type)>,
    /// records of two or more Floats (45a): type, its one constructor, number of fields
    float_recs: Vec<(String, String, usize)>,
    /// local bindings (`let`/`var`, `for` variables) for editors: span, name, type (32b/33a)
    local_tys: Vec<(Span, String, Type)>,
    rec_params: Vec<((usize, usize), Type)>,
    rec_lam: Vec<((usize, usize), Type)>,
    rec_pats: Vec<(usize, Type)>,
    rec_fns: Vec<(String, Type)>,
}

type TResult<T> = Result<T, Error>;

/// The most parts a type may have once written out (real programs: tens). Past it, checking
/// stops with `type-too-large` instead of taking exponential time and memory.
pub const TYPE_SIZE_LIMIT: u64 = 100_000;

fn terr(span: Span, msg: impl Into<String>) -> Error {
    Error::new(span, msg).kind("type error")
}

/// What an index that isn't settled yet is for: read at this expression, with this number if it is
/// written out, or assigned to.
#[derive(Clone, Copy)]
enum Place {
    Read(usize, Option<i64>),
    Assigned,
}

fn tuple_assign(span: Span) -> Error {
    terr(span, "a tuple can't be changed in place: build a new one, such as `p = (x, p[1])`")
}

pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

impl Checker {
    fn fresh(&mut self) -> Type {
        self.subst.push(None);
        Type::Var(self.subst.len() as u32 - 1)
    }

    fn resolve(&self, t: &Type) -> Type {
        match t {
            Type::Var(v) => match &self.subst[*v as usize] {
                Some(inner) => self.resolve(inner),
                None => t.clone(),
            },
            Type::Con(n, args) => Type::Con(n.clone(), Rc::new(args.iter().map(|a| self.resolve(a)).collect())),
        }
    }

    /// Whether `t`, written out in full, has more than TYPE_SIZE_LIMIT parts. Types share their
    /// parts, so one written out can be exponentially larger than the program (`let b = (a, a)`
    /// repeated); everything that resolves types would then take exponential time and memory.
    /// This walks each shared part once (sizes memoized by address and by variable), so it costs
    /// about as much as the type's stored form, which in real programs is a handful of parts.
    fn too_large(&self, t: &Type) -> bool {
        fn size(c: &Checker, t: &Type, parts: &mut HashMap<*const Vec<Type>, u64>, vars: &mut HashMap<u32, u64>) -> u64 {
            match t {
                Type::Var(v) => {
                    if let Some(n) = vars.get(v) {
                        return *n;
                    }
                    let n = match &c.subst[*v as usize] {
                        Some(inner) => size(c, inner, parts, vars),
                        None => 1,
                    };
                    vars.insert(*v, n);
                    n
                }
                Type::Con(_, args) => {
                    let key = Rc::as_ptr(args);
                    if let Some(n) = parts.get(&key) {
                        return *n;
                    }
                    let n = args.iter().fold(1u64, |acc, a| acc.saturating_add(size(c, a, parts, vars)));
                    parts.insert(key, n);
                    n
                }
            }
        }
        size(self, t, &mut HashMap::new(), &mut HashMap::new()) > TYPE_SIZE_LIMIT
    }

    /// Follow variable bindings at the top level only (O(chain), not O(size)).
    fn shallow(&self, t: &Type) -> Type {
        let mut cur = t.clone();
        while let Type::Var(v) = cur {
            match &self.subst[v as usize] {
                Some(inner) => cur = inner.clone(),
                None => break,
            }
        }
        cur
    }

    /// The type of one part of a tuple whose parts have the types `parts`, noted for `records::desugar`.
    fn tuple_part(&mut self, parts: &[Type], place: Place, span: Span) -> TResult<Type> {
        let n = parts.len();
        match place {
            Place::Assigned => Err(tuple_assign(span)),
            Place::Read(_, None) => Err(terr(span, "a tuple's part is chosen by a number written in the program, such as `p[0]`: its parts can have different types")),
            Place::Read(at, Some(k)) if k >= 0 && (k as usize) < n => {
                self.tuple_parts.push((at, (n, k as usize)));
                Ok(parts[k as usize].clone())
            }
            Place::Read(_, Some(k)) => Err(terr(span, format!("a tuple of {} parts has no part {}: they are numbered from 0", n, k))),
        }
    }

    /// Branches or arms of different types. When one gives nothing (Unit) and the other a value,
    /// the value was probably not wanted: point at it and say how to ignore it.
    fn branches_differ(&self, at: Span, first_at: Span, msg: String, this: &Type, other: &Type) -> Error {
        let unit = |t: &Type| matches!(self.shallow(t), Type::Con(n, _) if n == "Unit");
        match (unit(this), unit(other)) {
            (false, true) => terr(at, format!("{} (if this value isn't needed, write `let _ = ` before it)", msg)),
            (true, false) => terr(first_at, format!("{} (if the value here isn't needed, write `let _ = ` before it)", msg)),
            _ => terr(at, msg),
        }
    }

    fn occurs(&self, v: u32, t: &Type) -> bool {
        match self.shallow(t) {
            Type::Var(w) => v == w,
            Type::Con(_, args) => args.iter().any(|a| self.occurs(v, a)),
        }
    }

    fn unify(&mut self, a: &Type, b: &Type, span: Span) -> TResult<()> {
        let a = self.shallow(a);
        let b = self.shallow(b);
        match (&a, &b) {
            (Type::Var(x), Type::Var(y)) if x == y => Ok(()),
            (Type::Var(x), other) | (other, Type::Var(x)) => {
                if self.occurs(*x, other) {
                    return Err(terr(span, format!("infinite type: {} would contain itself", self.show(other))));
                }
                self.subst[*x as usize] = Some(other.clone());
                Ok(())
            }
            (Type::Con(n1, a1), Type::Con(n2, a2)) => {
                if n1 == "Fn" && n2 == "Fn" && a1.len() != a2.len() {
                    return Err(terr(span, format!("expected a function taking {} argument(s), found one taking {}", a2.len() - 1, a1.len() - 1)));
                }
                if n1 != n2 || a1.len() != a2.len() {
                    // (`fn second(p): p[1]` is taken to index a list, unless its type says otherwise)
                    let hint = if n2 == "List" && crate::parser::tuple_size(n1).is_some() {
                        format!(" (a function that indexes a tuple needs its type written, such as `p: {}`)", self.show(&a))
                    } else {
                        String::new()
                    };
                    return Err(terr(span, format!("expected {}, found {}{}", self.show(&b), self.show(&a), hint)));
                }
                if Rc::ptr_eq(a1, a2) {
                    return Ok(()); // same shared arguments: nothing to do
                }
                for (x, y) in a1.clone().iter().zip(a2.clone().iter()) {
                    self.unify(x, y, span).map_err(|_| terr(span, format!("expected {}, found {}", self.show(&b), self.show(&a))))?;
                }
                Ok(())
            }
        }
    }

    /// Pretty-print with variables renamed a, b, c ...
    /// `(Tree[a], a) -> Tree[a] where a: Ord`
    fn show_scheme(&self, s: &Scheme) -> String {
        let mut names = HashMap::new();
        let ty = self.show_with(&self.resolve(&s.ty), &mut names);
        if s.preds.is_empty() {
            return ty;
        }
        let mut ps: Vec<String> = s
            .preds
            .iter()
            .map(|(t, tr)| match self.resolve(t) {
                Type::Con(n, a) if n == "#Iter" => format!("{}: Iter[{}]", self.show_with(&self.resolve(&a[0]), &mut names), self.show_with(&self.resolve(&a[1]), &mut names)),
                t => format!("{}: {}", self.show_with(&t, &mut names), tr),
            })
            .collect();
        ps.sort();
        ps.dedup();
        // Num (Int | Float) implies Add (Int | Float | Str)
        let nums: Vec<String> = ps.iter().filter_map(|p| p.strip_suffix(": Num").map(|v| format!("{}: Add", v))).collect();
        ps.retain(|p| !nums.contains(p));
        format!("{} where {}", ty, ps.join(", "))
    }

    fn show(&self, t: &Type) -> String {
        let mut names = HashMap::new();
        self.show_with(&self.resolve(t), &mut names)
    }

    fn show_with(&self, t: &Type, names: &mut HashMap<u32, String>) -> String {
        match t {
            Type::Var(v) => {
                let n = names.len();
                names
                    .entry(*v)
                    .or_insert_with(|| {
                        let base = ((b'a' + (n % 26) as u8) as char).to_string();
                        if n >= 26 { format!("{}{}", base, n / 26) } else { base }
                    })
                    .clone()
            }
            Type::Con(n, args) if n == "Fn" => {
                let (ret, params) = args.split_last().unwrap();
                let ps: Vec<String> = params.iter().map(|p| self.show_with(p, names)).collect();
                format!("({}) -> {}", ps.join(", "), self.show_with(ret, names))
            }
            Type::Con(n, args) if n.starts_with("#T") => {
                let xs: Vec<String> = args.iter().map(|a| self.show_with(a, names)).collect();
                format!("({})", xs.join(", "))
            }
            Type::Con(n, args) if args.is_empty() => n.clone(),
            Type::Con(n, args) => {
                let xs: Vec<String> = args.iter().map(|a| self.show_with(a, names)).collect();
                format!("{}[{}]", n, xs.join(", "))
            }
        }
    }

    /// A constructor's type `T[fresh...]` and its field types under the same fresh parameters.
    fn instantiate_ctor(&mut self, c: &str) -> (Type, Vec<Type>) {
        let info = &self.ctors[c];
        let (adt, params, fields) = (info.adt.clone(), info.params.clone(), info.fields.clone());
        let args: Vec<Type> = params.iter().map(|_| self.fresh()).collect();
        let s = Scheme { preds: vec![], vars: params, ty: Type::Con("Fn".into(), Rc::new(fields.iter().cloned().chain(std::iter::once(Type::Con(adt.clone(), Rc::new(args.clone())))).collect())) };
        // map each parameter to its fresh argument
        let m: HashMap<u32, Type> = s.vars.iter().copied().zip(args.iter().cloned()).collect();
        fn go(t: &Type, m: &HashMap<u32, Type>) -> Type {
            match t {
                Type::Var(v) => m.get(v).cloned().unwrap_or(Type::Var(*v)),
                Type::Con(n, a) => Type::Con(n.clone(), Rc::new(a.iter().map(|x| go(x, m)).collect())),
            }
        }
        (Type::Con(adt, Rc::new(args)), fields.iter().map(|f| go(f, &m)).collect())
    }

    /// A scheme from another check, in this checker's variables: every variable in it is fresh
    fn renumber(&mut self, s: &Scheme) -> Scheme {
        let mut map: HashMap<u32, Type> = HashMap::new();
        fn go(c: &mut Checker, t: &Type, m: &mut HashMap<u32, Type>) -> Type {
            match t {
                Type::Var(v) => {
                    if let Some(x) = m.get(v) {
                        return x.clone();
                    }
                    let f = c.fresh();
                    m.insert(*v, f.clone());
                    f
                }
                Type::Con(n, args) => Type::Con(n.clone(), Rc::new(args.iter().map(|a| go(c, a, m)).collect())),
            }
        }
        let ty = go(self, &s.ty, &mut map);
        let preds = s.preds.iter().map(|(t, n)| (go(self, t, &mut map), n.clone())).collect();
        let vars = s.vars.iter().map(|v| match map.get(v) {
            Some(Type::Var(x)) => *x,
            _ => *v,
        }).collect();
        Scheme { vars, ty, preds }
    }

    fn instantiate(&mut self, s: &Scheme, sp: Span) -> Type {
        let map: HashMap<u32, Type> = s.vars.iter().map(|v| (*v, self.fresh())).collect();
        fn go(t: &Type, m: &HashMap<u32, Type>) -> Type {
            match t {
                Type::Var(v) => m.get(v).cloned().unwrap_or(Type::Var(*v)),
                Type::Con(n, args) => Type::Con(n.clone(), Rc::new(args.iter().map(|a| go(a, m)).collect())),
            }
        }
        for (t, tr) in &s.preds {
            match go(t, &map) {
                // an `Iter` requirement is a member constraint at the call: solved together with
                // indexing and `in`, so the element type is known before those are defaulted
                Type::Con(n, a) if n == "#Iter" => self.deferred_member.push((a[0].clone(), a[1].clone(), sp, "for", 0)),
                t => self.deferred.push((t, tr.clone(), sp)),
            }
        }
        go(&s.ty, &map)
    }

    fn free_vars(&self, t: &Type, out: &mut Vec<u32>) {
        match self.resolve(t) {
            Type::Var(v) => {
                if !out.contains(&v) {
                    out.push(v)
                }
            }
            Type::Con(_, args) => args.iter().for_each(|a| self.free_vars(a, out)),
        }
    }

    fn generalize(&self, t: &Type) -> Scheme {
        // Top-level only: the environment holds only closed schemes, so every free var generalizes.
        let ty = self.resolve(t);
        let mut vars = Vec::new();
        self.free_vars(&ty, &mut vars);
        Scheme { vars, ty, preds: vec![] }
    }

    fn builtin_scheme(&mut self, name: &str, sp: Span) -> Type {
        let a = self.fresh();
        match name {
            "print" => func(vec![a], con("Unit")),
            "#head" => func(vec![a], con("Str")),
            "len" => {
                self.deferred.push((a.clone(), "Sized".into(), sp));
                func(vec![a], con("Int"))
            }
            "get" => {
                let v = self.fresh();
                self.deferred.push((a.clone(), "Key".into(), sp));
                func(vec![map_t(a.clone(), v.clone()), a], Type::Con("Option".into(), Rc::new(vec![v])))
            }
            "keys" => {
                let v = self.fresh();
                func(vec![map_t(a.clone(), v)], list(a))
            }
            "values" => {
                let k = self.fresh();
                func(vec![map_t(k, a.clone())], list(a))
            }
            "#elements" => func(vec![set_t(a.clone())], list(a)),
            "add" => {
                self.deferred.push((a.clone(), "Key".into(), sp));
                func(vec![set_t(a.clone()), a.clone()], set_t(a))
            }
            "set" => {
                self.deferred.push((a.clone(), "Key".into(), sp));
                func(vec![list(a.clone())], set_t(a))
            }
            "union" | "intersection" | "difference" => func(vec![set_t(a.clone()), set_t(a.clone())], set_t(a)),
            "remove" => {
                // a Map's key or a Set's element: decided once the collection's type is known
                let x = self.fresh();
                self.deferred_member.push((a.clone(), x.clone(), sp, "remove", 0));
                func(vec![a.clone(), x], a)
            }
            // capability-gated I/O (sysio.rs): a Sys is only ever main's parameter
            "args" => func(vec![con("Sys")], list(con("Str"))),
            "env" => func(vec![con("Sys"), con("Str")], res_t(con("Str"))),
            "read_line" => func(vec![con("Sys")], Type::Con("Option".into(), Rc::new(vec![con("Str")]))),
            "read_all" => func(vec![con("Sys")], con("Str")),
            "dir" => func(vec![con("Sys"), con("Str")], res_t(con("Dir"))),
            "fake_sys_from" => func(vec![map_t(con("Str"), con("Str")), map_t(con("Str"), con("Str")), list(con("Str")), con("Str"), con("Float")], con("Sys")),
            "fake_dir_from" => func(vec![map_t(con("Str"), con("Str"))], con("Dir")),
            "read_file" => func(vec![con("Dir"), con("Str")], res_t(con("Str"))),
            "write_file" => func(vec![con("Dir"), con("Str"), con("Str")], res_t(con("Unit"))),
            "list_dir" => func(vec![con("Dir")], res_t(list(con("Str")))),
            "subdir" => func(vec![con("Dir"), con("Str")], res_t(con("Dir"))),
            "readonly" => func(vec![con("Dir")], con("Dir")),
            "python" => func(vec![con("Dir"), con("Str")], res_t(con("Py"))),
            // M2: files, processes, network
            "append_file" => func(vec![con("Dir"), con("Str"), con("Str")], res_t(con("Unit"))),
            "open_lines" => func(vec![con("Dir"), con("Str")], res_t(con("Lines"))),
            "next_line" => func(vec![con("Lines")], Type::Con("Option".into(), Rc::new(vec![con("Str")]))),
            "run" => func(vec![con("Sys"), list(con("Str"))], res_t(Type::Con("#T3".into(), Rc::new(vec![con("Int"), con("Str"), con("Str")])))),
            "run_input" => func(vec![con("Sys"), list(con("Str")), con("Str")], res_t(Type::Con("#T3".into(), Rc::new(vec![con("Int"), con("Str"), con("Str")])))),
            // M4: `net(sys)` is the network part of `sys` alone; http and tcp_connect take either
            "net" => func(vec![con("Sys")], con("Net")),
            "web_listen" => func(vec![con("Sys"), con("Int")], res_t(Type::Con("#T3".into(), Rc::new(vec![con("ListenHandle"), con("Bool"), con("Int")])))),
            "web_next" => func(vec![con("ListenHandle"), con("Int")], Type::Con("Option".into(), Rc::new(vec![Type::Con("#T3".into(), Rc::new(vec![con("Int"), con("Str"), con("Str")]))]))),
            "web_reply" => func(vec![con("ListenHandle"), con("Int"), con("Str"), con("Str")], con("Unit")),
            "web_file" => func(vec![con("ListenHandle"), con("Int"), con("Str"), con("Dir"), con("Str")], res_t(con("Unit"))),
            "db_open" => func(vec![con("Dir"), con("Str")], res_t(con("DbHandle"))),
            "db_run" => {
                let t3 = |a, b, c| Type::Con("#T3".into(), Rc::new(vec![a, b, c]));
                func(
                    vec![con("DbHandle"), con("Str"), list(con("Int")), list(con("Int")), list(con("Float")), list(con("Str"))],
                    res_t(Type::Con("#T2".into(), Rc::new(vec![t3(con("Int"), list(con("Str")), list(con("Int"))), t3(list(con("Int")), list(con("Float")), list(con("Str")))]))),
                )
            }
            "py_start" => func(vec![con("Sys")], res_t(con("Py"))),
            "tcp_connect" => {
                self.deferred.push((a.clone(), "Network".into(), sp));
                func(vec![a.clone(), con("Str"), con("Int")], res_t(con("Conn")))
            }
            "tcp_send" => func(vec![con("Conn"), con("Str")], res_t(con("Unit"))),
            "tcp_read_line" => func(vec![con("Conn")], res_t(Type::Con("Option".into(), Rc::new(vec![con("Str")])))),
            "tcp_read_all" => func(vec![con("Conn")], res_t(con("Str"))),
            "tcp_close" => func(vec![con("Conn")], con("Unit")),
            "http" => {
                self.deferred.push((a.clone(), "Network".into(), sp));
                func(
                vec![a.clone(), con("Str"), con("Str"), map_t(con("Str"), con("Str")), con("Str")],
                res_t(Type::Con("#T3".into(), Rc::new(vec![con("Int"), map_t(con("Str"), con("Str")), con("Str")]))),
            )
            }
            "eprint" => func(vec![a.clone()], con("Unit")),
            "exit" => func(vec![con("Int")], a),
            // scoped tasks (28b)
            "attempt_from" => func(vec![func(vec![], a.clone())], res_t(a)),
            "spawn" => func(vec![func(vec![], a.clone())], Type::Con("Task".into(), Rc::new(vec![a]))),
            "wait" => func(vec![Type::Con("Task".into(), Rc::new(vec![a.clone()]))], a),
            "py_call" => func(vec![con("Py"), con("Str"), con("Str")], res_t(con("Str"))),
            "push" => func(vec![list(a.clone()), a.clone()], list(a)),
            // #14: the list without its last element, and that element (in place when unique)
            "pop" => func(vec![list(a.clone())], Type::Con("#T2".into(), Rc::new(vec![list(a.clone()), Type::Con("Option".into(), Rc::new(vec![a]))]))),
            "truncate" => func(vec![list(a.clone()), con("Int")], list(a)),
            // #16: overflow (and division by zero) as None instead of an error
            "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem" => {
                func(vec![con("Int"), con("Int")], Type::Con("Option".into(), Rc::new(vec![con("Int")])))
            }
            "checked_neg" => func(vec![con("Int")], Type::Con("Option".into(), Rc::new(vec![con("Int")]))),
            // #19: swap(c, i, v): the element at i (a List's index or a Map's key) taken out, and
            // the collection with v there instead (in place when unique)
            "swap" => {
                let (k, v) = (self.fresh(), self.fresh());
                self.deferred_member.push((a.clone(), Type::Con("#T2".into(), Rc::new(vec![k.clone(), v.clone()])), sp, "swap", 0));
                func(vec![a.clone(), k, v.clone()], Type::Con("#T2".into(), Rc::new(vec![v, a])))
            }
            "range" => func(vec![con("Int")], list(con("Int"))),
            "str" => func(vec![a], con("Str")),
            "sqrt" => func(vec![con("Float")], con("Float")),
            // M1 math: to Int (round: halves to even, as Python), powers, the usual functions
            "floor" | "ceil" | "round" => func(vec![con("Float")], con("Int")),
            // f-string widths: `{x:>6}` (any value, a width, an alignment code)
            "#pad" => func(vec![a, con("Int"), con("Int")], con("Str")),
            "#fail" => func(vec![con("Str")], a),
            "pow" => {
                self.deferred.push((a.clone(), "Num".into(), sp));
                func(vec![a.clone(), a.clone()], a)
            }
            "exp" | "log" | "log2" | "log10" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" => func(vec![con("Float")], con("Float")),
            "atan2" | "hypot" => func(vec![con("Float"), con("Float")], con("Float")),
            "float" => func(vec![con("Int")], con("Float")),
            "int" => func(vec![con("Float")], con("Int")),
            "abs" => {
                self.deferred.push((a.clone(), "Num".into(), sp));
                func(vec![a.clone()], a)
            }
            "min" | "max" => {
                self.deferred.push((a.clone(), "Ord".into(), sp));
                func(vec![a.clone(), a.clone()], a)
            }
            "chars" => func(vec![con("Str")], list(con("Str"))),
            "join" => func(vec![list(con("Str")), con("Str")], con("Str")),
            "split" => func(vec![con("Str"), con("Str")], list(con("Str"))),
            // text basics (#46)
            "parse_int" => func(vec![con("Str")], Type::Con("Option".into(), Rc::new(vec![con("Int")]))),
            "parse_float" => func(vec![con("Str")], Type::Con("Option".into(), Rc::new(vec![con("Float")]))),
            "starts_with" | "ends_with" => func(vec![con("Str"), con("Str")], con("Bool")),
            "trim" => func(vec![con("Str")], con("Str")),
            // M1 strings: slices `x[a:b]` (a List or a Str), searching, replacing, ASCII case
            "#slice" => {
                self.deferred.push((a.clone(), "Seq".into(), sp));
                func(vec![a.clone(), con("Int"), con("Int")], a)
            }
            "#slice_from" => {
                self.deferred.push((a.clone(), "Seq".into(), sp));
                func(vec![a.clone(), con("Int")], a)
            }
            "find" => func(vec![con("Str"), con("Str")], Type::Con("Option".into(), Rc::new(vec![con("Int")]))),
            "replace" => func(vec![con("Str"), con("Str"), con("Str")], con("Str")),
            "lower" | "upper" => func(vec![con("Str")], con("Str")),
            // sorting (stable, ascending): by the elements, or by a key computed once per element
            "sort" => {
                self.deferred.push((a.clone(), "Ord".into(), sp));
                func(vec![list(a.clone())], list(a))
            }
            "sort_by" => {
                let k = self.fresh();
                self.deferred.push((k.clone(), "Ord".into(), sp));
                func(vec![list(a.clone()), func(vec![a.clone()], k)], list(a))
            }
            "reverse" => func(vec![list(a.clone())], list(a)),
            // a placeholder of any type: stops with "not implemented: ..." if reached
            "todo" => func(vec![con("Str")], a),
            // characters are one-character strings; these convert to and from code points
            "ord" => func(vec![con("Str")], con("Int")),
            // the clock and entropy need Sys (they make a program nondeterministic); the generator
            // itself is a pure function of its state, the same in every engine
            "now" => func(vec![con("Sys")], con("Float")),
            "seed" => func(vec![con("Sys")], con("Int")),
            "random" => func(vec![con("Int")], con("Int")),
            // map, run in parallel by native code when that can't be observed (28a)
            "par_map" => {
                let b = self.fresh();
                func(vec![func(vec![a.clone()], b.clone()), list(a)], list(b))
            }
            "random_below" => func(vec![con("Int"), con("Int")], con("Int")),
            "chr" => func(vec![con("Int")], con("Str")),
            "format_float" => func(vec![con("Float"), con("Int")], con("Str")),
            // grid(n, m, f): List[List[a]] with element (i, j) = f(i, j)
            "grid" => func(vec![con("Int"), con("Int"), func(vec![con("Int"), con("Int")], a.clone())], list(list(a))),
            // sum(k, init, f): init + f(0) + ... + f(k - 1), left to right
            "sum" => {
                self.deferred.push((a.clone(), "Num".into(), sp));
                func(vec![con("Int"), a.clone(), func(vec![con("Int")], a.clone())], a)
            }
            _ => unreachable!(),
        }
    }

    fn type_from_ann(&mut self, t: &TypeExpr, tvars: &mut HashMap<String, Type>, span: Span) -> TResult<Type> {
        Ok(match t {
            TypeExpr::Func(args, ret) => {
                let mut xs = Vec::new();
                for a in args {
                    xs.push(self.type_from_ann(a, tvars, span)?);
                }
                func(xs, self.type_from_ann(ret, tvars, span)?)
            }
            TypeExpr::Named(n, args) => {
                let arity = match n.as_str() {
                    "Int" | "Float" | "Bool" | "Str" | "Unit" | "Sys" | "Dir" | "Py" | "Lines" | "Conn" | "Net" => 0,
                    "DbHandle" | "ListenHandle" if !self.adts.contains_key(n) => 0,
                    "List" | "Set" | "Gen" | "Task" => 1,
                    "Map" => 2,
                    _ if args.is_empty() && tvars.contains_key(n) => return Ok(tvars[n].clone()), // `Self`, impl params
                    _ if self.adts.contains_key(n) => self.adt_params[n],
                    _ if n.chars().next().map_or(false, |c| c.is_lowercase()) && args.is_empty() => {
                        if !tvars.contains_key(n) {
                            let v = self.fresh();
                            tvars.insert(n.clone(), v);
                        }
                        return Ok(tvars[n].clone());
                    }
                    _ => {
                        // the same name in an imported file (`Order` for `tools.Order`), else a near miss
                        let tail = format!(".{}", n);
                        let builtin = ["Int", "Float", "Bool", "Str", "Unit", "List", "Map", "Set", "Sys", "Net", "Dir"];
                        let known = self.adts.keys().map(|k| k.as_str()).filter(|k| !k.contains(['#', '<'])).chain(builtin);
                        let mut near: Vec<(usize, &str)> = known.map(|k| (if k.ends_with(&tail) { 0 } else { edit_distance(n, k) }, k)).filter(|(d, _)| *d <= 2 && *d < n.len()).collect();
                        near.sort();
                        let hint = near.first().map_or(String::new(), |(_, k)| format!(" — did you mean `{}`?", k));
                        return Err(terr(span, format!("unknown type `{}`{}", n, hint)));
                    }
                };
                if args.len() != arity {
                    return Err(terr(span, format!("type `{}` takes {} type argument(s), got {}", n, arity, args.len())));
                }
                let mut xs = Vec::new();
                for a in args {
                    xs.push(self.type_from_ann(a, tvars, span)?);
                }
                Type::Con(n.clone(), Rc::new(xs))
            }
        })
    }

    fn lookup_local(&self, n: &str) -> Option<(usize, &Local)> {
        for (i, s) in self.scopes.iter().enumerate().rev() {
            if let Some(l) = s.get(n) {
                return Some((i, l));
            }
        }
        None
    }

    fn bind(&mut self, n: &str, ty: Type, mutable: bool) {
        self.scopes.last_mut().unwrap().insert(n.to_string(), Local { ty, mutable });
    }

    fn unknown_name(&self, n: &str, span: Span) -> Error {
        let mut candidates: Vec<String> = self.globals.keys().cloned().collect();
        candidates.extend(self.ctors.keys().cloned());
        candidates.extend(BUILTINS.iter().map(|s| s.to_string()));
        for s in &self.scopes {
            candidates.extend(s.keys().cloned());
        }
        let best = candidates
            .into_iter()
            .map(|c| (edit_distance(&c, n), c))
            .filter(|(d, c)| *d <= 2 && *d < c.len())
            .min();
        match best {
            Some((_, c)) => terr(span, format!("unknown name `{}` — did you mean `{}`?", n, c)),
            None => terr(span, format!("unknown name `{}`", n)),
        }
    }

    fn var_type(&mut self, n: &str, span: Span) -> TResult<Type> {
        if let Some((_, l)) = self.lookup_local(n) {
            return Ok(l.ty.clone());
        }
        if let Some(s) = self.globals.get(n).cloned() {
            return Ok(self.instantiate(&s, span));
        }
        if self.ctors.contains_key(n) {
            let (adt, fields) = self.instantiate_ctor(n);
            return Ok(if fields.is_empty() { adt } else { func(fields, adt) });
        }
        if is_builtin(n) {
            return Ok(self.builtin_scheme(n, span));
        }
        Err(self.unknown_name(n, span))
    }

    // ---------- blocks & statements ----------

    fn block(&mut self, b: &Block) -> TResult<Type> {
        self.scopes.push(HashMap::new());
        let mut ty = con("Unit");
        for (i, s) in b.iter().enumerate() {
            let t = self.stmt(s)?;
            if i == b.len() - 1 {
                ty = t;
            }
        }
        self.scopes.pop();
        Ok(ty)
    }

    fn stmt(&mut self, s: &Stmt) -> TResult<Type> {
        match s {
            Stmt::Let { name, mutable, ty, value, span } => {
                let vt = self.expr(value)?;
                self.rec_binds.push((addr(s), vt.clone()));
                self.local_tys.push((*span, name.clone(), vt.clone()));
                if let Some(ann) = ty {
                    let at = self.type_from_ann(ann, &mut HashMap::new(), *span)?;
                    self.unify(&vt, &at, value.span)?;
                }
                self.bind(name, vt, *mutable);
                Ok(con("Unit"))
            }
            Stmt::Assign { target, index, value, span } => {
                let (scope_idx, local_ty, mutable) = match self.lookup_local(target) {
                    Some((i, l)) => (i, l.ty.clone(), l.mutable),
                    None => {
                        if self.globals.contains_key(target) || self.ctors.contains_key(target) || is_builtin(target) {
                            return Err(terr(*span, format!("can't assign to `{}`: it is not a variable", target)));
                        }
                        return Err(self.unknown_name(target, *span));
                    }
                };
                if !mutable {
                    return Err(terr(*span, format!("`{}` is immutable — declare it with `var {} = ...` to change it", target, target)));
                }
                if let Some(&floor) = self.lambda_floor.last() {
                    if scope_idx < floor {
                        return Err(terr(*span, format!("can't assign to `{}` inside a lambda: closures capture values, not variables", target)));
                    }
                }
                let vt = self.expr(value)?;
                match index {
                    None => self.unify(&vt, &local_ty, value.span)?,
                    Some(ix) => {
                        let it = self.expr(ix)?;
                        self.rec_index.push((addr(s), local_ty.clone()));
                        match self.resolve(&local_ty) {
                            Type::Con(n, a) if n == "Map" => {
                                self.unify(&it, &a[0], ix.span)?;
                                self.unify(&vt, &a[1], value.span)?;
                                self.deferred.push((it, "Key".into(), *span));
                            }
                            // not known yet: decided with the other index constraints
                            Type::Con(n, _) if crate::parser::tuple_size(&n).is_some() => return Err(tuple_assign(ix.span)),
                            Type::Var(_) => self.deferred_index.push((local_ty.clone(), vt, ix.span, it, Place::Assigned)),
                            _ => {
                                self.unify(&it, &con("Int"), ix.span)?;
                                self.unify(&local_ty, &list(vt), value.span)?;
                            }
                        }
                    }
                }
                Ok(con("Unit"))
            }
            Stmt::While { cond, body, .. } => {
                let c = self.expr(cond)?;
                self.unify(&c, &con("Bool"), cond.span)?;
                *self.loop_depth.last_mut().unwrap() += 1;
                let r = self.block(body);
                *self.loop_depth.last_mut().unwrap() -= 1;
                r?;
                Ok(con("Unit"))
            }
            Stmt::For { var, iter, body, span } => {
                let it = self.expr(iter)?;
                let elem = self.fresh();
                self.rec_binds.push((addr(s), elem.clone()));
                self.local_tys.push((*span, var.clone(), elem.clone()));
                self.for_iters.push((addr(s), it.clone()));
                // a List's elements, a Map's keys, a Set's elements (decided when the type is known)
                if !self.solve_member(&it, &elem, iter.span, "for", addr(iter))? {
                    self.deferred_member.push((it, elem.clone(), iter.span, "for", addr(iter)));
                }
                self.scopes.push(HashMap::new());
                self.bind(var, elem, false);
                *self.loop_depth.last_mut().unwrap() += 1;
                let r = self.block(body);
                *self.loop_depth.last_mut().unwrap() -= 1;
                r?;
                self.scopes.pop();
                Ok(con("Unit"))
            }
            Stmt::Break { span } | Stmt::Continue { span } => {
                if self.loop_depth.last().copied().unwrap_or(0) == 0 {
                    let w = if matches!(s, Stmt::Break { .. }) { "break" } else { "continue" };
                    let why = if self.lambda_floor.is_empty() { "" } else { " (a lambda's body is a function of its own)" };
                    return Err(terr(*span, format!("`{}` outside a loop{}", w, why)));
                }
                // like `return`, it produces no value where it stands
                Ok(self.fresh())
            }
            Stmt::Return { value, span } => {
                let ret = match self.ret_stack.last() {
                    Some(r) => r.clone(),
                    None => return Err(terr(*span, "`return` outside of a function")),
                };
                if !self.lambda_floor.is_empty() {
                    return Err(terr(*span, "`return` can't be used inside a lambda"));
                }
                let vt = match value {
                    Some(v) => self.expr(v)?,
                    None => con("Unit"),
                };
                self.unify(&vt, &ret, value.as_ref().map_or(*span, |v| v.span))?;
                // `return` never produces a value where it stands: give it a fresh (bottom-like) type.
                Ok(self.fresh())
            }
            Stmt::Expr(e) => self.expr(e),
        }
    }

    // ---------- expressions ----------

    fn expr(&mut self, e: &Expr) -> TResult<Type> {
        let t = self.expr_inner(e)?;
        if self.too_large(&t) {
            return Err(terr(e.span, format!(
                "this expression's type is too large to check (over {} parts once written out): it doubles somewhere, as `let b = (a, a)` repeated does",
                TYPE_SIZE_LIMIT
            )));
        }
        self.rec_exprs.push((addr(e), t.clone()));
        if self.uses_spawn {
            self.task_exprs.push((e.span, t.clone()));
        }
        Ok(t)
    }

    fn repr(&self, t: &Type) -> Repr {
        match self.resolve(t) {
            Type::Con(n, _) if n == "Int" => Repr::Int,
            Type::Con(n, _) if n == "Float" => Repr::Float,
            Type::Con(n, _) if n == "Bool" => Repr::Bool,
            Type::Con(n, _) => match self.float_recs.iter().position(|(adt, _, _)| *adt == n) {
                Some(i) => Repr::Rec(i as u16),
                None => Repr::Any,
            },
            _ => Repr::Any,
        }
    }

    fn expr_inner(&mut self, e: &Expr) -> TResult<Type> {
        let sp = e.span;
        match &e.kind {
            ExprKind::Int(_) => Ok(con("Int")),
            ExprKind::Float(_) => Ok(con("Float")),
            ExprKind::Str(_) => Ok(con("Str")),
            ExprKind::Bool(_) => Ok(con("Bool")),
            ExprKind::Unit => Ok(con("Unit")),
            ExprKind::Var(n) => {
                let t = self.var_type(n, sp)?;
                if self.lookup_local(n).is_none() && (self.globals.contains_key(n) || self.methods.contains_key(n)) {
                    self.rec_inst.push((addr(e), t.clone(), n.clone()));
                }
                if self.methods.contains_key(n) && self.lookup_local(n).is_none() {
                    if let Type::Con(f, args) = self.resolve(&t) {
                        if f == "Fn" && args.len() >= 2 {
                            self.rec_devirt.push((addr(e), args[0].clone(), n.clone()));
                        }
                    }
                }
                Ok(t)
            }
            ExprKind::Map(pairs) => {
                let (k, v) = (self.fresh(), self.fresh());
                for (ke, ve) in pairs {
                    let kt = self.expr(ke)?;
                    self.unify(&kt, &k, ke.span)?;
                    let vt = self.expr(ve)?;
                    self.unify(&vt, &v, ve.span)?;
                }
                self.deferred.push((k.clone(), "Key".into(), sp));
                Ok(map_t(k, v))
            }
            ExprKind::List(items) => {
                let elem = self.fresh();
                for it in items {
                    let t = self.expr(it)?;
                    self.unify(&t, &elem, it.span)?;
                }
                Ok(list(elem))
            }
            ExprKind::Unary(op, x) => {
                let t = self.expr(x)?;
                match op {
                    UnOp::Neg => {
                        self.deferred.push((t.clone(), "Num".into(), sp));
                        Ok(t)
                    }
                    UnOp::Not => {
                        self.unify(&t, &con("Bool"), x.span)?;
                        Ok(con("Bool"))
                    }
                }
            }
            ExprKind::Binary(op, l, r) => {
                let lt = self.expr(l)?;
                let rt = self.expr(r)?;
                match op {
                    BinOp::In => {
                        self.deferred_member.push((rt, lt, sp, "in", 0));
                        Ok(con("Bool"))
                    }
                    BinOp::And | BinOp::Or => {
                        self.unify(&lt, &con("Bool"), l.span)?;
                        self.unify(&rt, &con("Bool"), r.span)?;
                        Ok(con("Bool"))
                    }
                    BinOp::Eq | BinOp::Ne => {
                        self.unify(&rt, &lt, r.span)?;
                        Ok(con("Bool"))
                    }
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        self.unify(&rt, &lt, r.span)?;
                        self.deferred.push((lt, "Ord".into(), sp));
                        Ok(con("Bool"))
                    }
                    BinOp::Add => {
                        self.unify(&rt, &lt, r.span)?;
                        self.deferred.push((lt.clone(), "Add".into(), sp));
                        Ok(lt)
                    }
                    // `"-" * 20`, `[0] * n`: repetition, when the left side is known to be a Str
                    // or a List (lowered to a loop by `records::desugar`)
                    BinOp::Mul if matches!(self.resolve(&lt), Type::Con(n, _) if n == "Str" || n == "List") => {
                        self.unify(&rt, &con("Int"), r.span)?;
                        self.repeats.push((addr(e), matches!(self.resolve(&lt), Type::Con(n, _) if n == "Str")));
                        Ok(lt)
                    }
                    // not known yet: decided once it is (a number, unless it turns out a Str/List)
                    BinOp::Mul if matches!(self.resolve(&lt), Type::Var(_)) => {
                        self.deferred_mul.push((lt.clone(), rt, sp, r.span, addr(e)));
                        Ok(lt)
                    }
                    BinOp::FloorDiv => {
                        for (t, at) in [(&lt, l.span), (&rt, r.span)] {
                            if matches!(self.resolve(t), Type::Con(n, _) if n == "Float") {
                                return Err(terr(sp, "`//` divides Ints: for Floats, write `floor(a / b)`"));
                            }
                            self.unify(t, &con("Int"), at)?;
                        }
                        self.floor_div = true;
                        Ok(con("Int"))
                    }
                    _ => {
                        self.unify(&rt, &lt, r.span)?;
                        self.deferred.push((lt.clone(), "Num".into(), sp));
                        Ok(lt)
                    }
                }
            }
            ExprKind::Call(f, args) => {
                // `range(a, b)` is the one arity overload in v0.
                if let ExprKind::Var(n) = &f.kind {
                    if n == "spawn" && args.len() == 1 && self.lookup_local(n).is_none() {
                        // a task's code: a lambda (its captures are checked for authority at the
                        // end) or a top-level function (it has no captures)
                        match &args[0].kind {
                            ExprKind::Lambda(params, body) => {
                                for v in crate::graph::lambda_free_names(params, body) {
                                    if let Some((_, l)) = self.lookup_local(&v) {
                                        self.spawn_caps.push((args[0].span, v.clone(), l.ty.clone()));
                                    }
                                }
                            }
                            ExprKind::Var(g) if self.lookup_local(g).is_none() && self.globals.contains_key(g) => {}
                            _ => return Err(terr(args[0].span, "`spawn` takes a lambda, `spawn(fn() => work(x))`, or the name of a function without parameters")),
                        }
                    }
                    if n == crate::contracts::REQUIRES || n == crate::contracts::ENSURES {
                        return self.contract(n == crate::contracts::ENSURES, &args[0], &args[1]);
                    }
                    if n == "#yield" {
                        let t = self.expr(&args[0])?;
                        return match self.yield_stack.last().cloned().flatten() {
                            Some(y) => {
                                self.unify(&t, &y, args[0].span)?;
                                Ok(con("Unit"))
                            }
                            None if self.lambda_floor.is_empty() => Err(terr(sp, format!("`yield` is only allowed in a generator: declare the function with `yields {}`", self.show(&t)))),
                            None => Err(terr(sp, "`yield` can't be used inside a lambda (a lambda isn't a generator)")),
                        };
                    }
                    if n == "#extern" {
                        // generated by `extern fn` (36a): the declaration's annotations type it
                        for a in args.iter().skip(1) {
                            self.expr(a)?;
                        }
                        return Ok(self.fresh());
                    }
                    if n == "range" && (args.len() == 2 || args.len() == 3) && self.lookup_local(n).is_none() && !self.globals.contains_key(n) {
                        for a in args {
                            let t = self.expr(a)?;
                            self.unify(&t, &con("Int"), a.span)?;
                        }
                        return Ok(list(con("Int")));
                    }
                }
                let ft = self.expr(f)?;
                let mut ats = Vec::new();
                for a in args {
                    ats.push(self.expr(a)?);
                }
                if let Type::Con(n, fargs) = self.resolve(&ft) {
                    if n == "Fn" {
                        if fargs.len() - 1 != args.len() {
                            return Err(terr(sp, format!("this call passes {} argument(s), but the function takes {}", args.len(), fargs.len() - 1)));
                        }
                        for (i, a) in args.iter().enumerate() {
                            self.unify(&ats[i], &fargs[i], a.span)?;
                        }
                        return Ok(fargs[fargs.len() - 1].clone());
                    } else {
                        return Err(terr(f.span, format!("this is a {}, not a function", self.show(&ft))));
                    }
                }
                let ret = self.fresh();
                self.unify(&ft, &func(ats, ret.clone()), sp)?;
                Ok(ret)
            }
            ExprKind::Index(b, i) => {
                let bt = self.expr(b)?;
                let it = self.expr(i)?;
                let place = Place::Read(addr(e), if let ExprKind::Int(k) = i.kind { Some(k) } else { None });
                self.rec_index.push((addr(e), bt.clone()));
                match self.resolve(&bt) {
                    Type::Con(n, _) if n == "Str" => {
                        self.unify(&it, &con("Int"), i.span)?;
                        Ok(con("Str"))
                    }
                    Type::Con(n, a) if n == "Map" => {
                        self.unify(&it, &a[0], i.span)?;
                        self.deferred.push((it, "Key".into(), sp));
                        Ok(a[1].clone())
                    }
                    Type::Con(n, a) if crate::parser::tuple_size(&n).is_some() => self.tuple_part(&a, place, i.span),
                    Type::Var(_) => {
                        // Not known yet: decide once the base type is known (List[a] -> a, Str -> Str,
                        // Map[k, v] -> v).
                        let r = self.fresh();
                        self.deferred_index.push((bt, r.clone(), i.span, it, place));
                        Ok(r)
                    }
                    _ => {
                        self.unify(&it, &con("Int"), i.span)?;
                        let elem = self.fresh();
                        self.unify(&bt, &list(elem.clone()), b.span)?;
                        Ok(elem)
                    }
                }
            }
            ExprKind::If(branches, els) => {
                let result = self.fresh();
                let mut first_at = sp;
                for (i, (c, b)) in branches.iter().enumerate() {
                    let ct = self.expr(c)?;
                    self.unify(&ct, &con("Bool"), c.span)?;
                    let bt = self.block(b)?;
                    if els.is_some() {
                        let at = b.last().map_or(sp, stmt_span);
                        self.unify(&bt, &result, at).map_err(|_| {
                            self.branches_differ(at, first_at, format!("`if` branches have different types: this one is {}, another is {}", self.show(&bt), self.show(&result)), &bt, &result)
                        })?;
                        if i == 0 {
                            first_at = at;
                        }
                    }
                }
                // `if false: [] else: e` is how the parser makes a list pattern's value a List (#15)
                let list_pattern = matches!(branches.as_slice(), [(Expr { kind: ExprKind::Bool(false), .. }, b)] if matches!(b.as_slice(), [Stmt::Expr(Expr { kind: ExprKind::List(xs), .. })] if xs.is_empty()));
                match els {
                    Some(b) => {
                        let bt = self.block(b)?;
                        let at = b.last().map_or(sp, stmt_span);
                        self.unify(&bt, &result, at).map_err(|_| {
                            if list_pattern {
                                return terr(sp, format!("a list pattern takes a List apart, found {}", self.show(&bt)));
                            }
                            self.branches_differ(at, first_at, format!("`if` branches have different types: `else` is {}, but the others are {}", self.show(&bt), self.show(&result)), &bt, &result)
                        })?;
                        Ok(result)
                    }
                    None => Ok(con("Unit")),
                }
            }
            ExprKind::Match(scrut, arms) => {
                let st = self.expr(scrut)?;
                let result = self.fresh();
                let mut first_at = None;
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    self.pattern(&arm.pattern, &st, arm.span)?;
                    let bt = self.block(&arm.body)?;
                    let at = arm.body.last().map_or(arm.span, stmt_span);
                    self.unify(&bt, &result, at).map_err(|_| {
                        self.branches_differ(at, first_at.unwrap_or(at), format!("match arms have different types: this one is {}, earlier ones are {}", self.show(&bt), self.show(&result)), &bt, &result)
                    })?;
                    first_at.get_or_insert(at);
                    self.scopes.pop();
                }
                self.check_exhaustive(&st, arms, sp)?;
                Ok(result)
            }
            ExprKind::Lambda(params, body) => {
                if self.uses_spawn {
                    for n in crate::graph::lambda_free_names(params, body) {
                        if let Some((_, l)) = self.lookup_local(&n) {
                            self.lam_caps.push((sp, n.clone(), l.ty.clone()));
                        }
                    }
                }
                self.scopes.push(HashMap::new());
                self.lambda_floor.push(self.scopes.len() - 1);
                let mut pts = Vec::new();
                let mut tvars = HashMap::new();
                for (i, p) in params.iter().enumerate() {
                    let t = match &p.ty {
                        Some(a) => self.type_from_ann(a, &mut tvars, sp)?,
                        None => self.fresh(),
                    };
                    let t = self.result_type.take().unwrap_or(t);
                    self.rec_lam.push(((addr(e), i), t.clone()));
                    self.bind(&p.name, t.clone(), false);
                    pts.push(t);
                }
                // `return` (and `?`) inside a lambda leave the lambda, not the enclosing function
                let ret = self.fresh();
                self.ret_stack.push(ret.clone());
                self.yield_stack.push(None);
                self.loop_depth.push(0);
                let bt = self.expr(body);
                self.loop_depth.pop();
                let bt = bt?;
                self.yield_stack.pop();
                self.ret_stack.pop();
                self.unify(&bt, &ret, body.span)?;
                self.lambda_floor.pop();
                self.scopes.pop();
                Ok(func(pts, bt))
            }
            ExprKind::Field(r, f) => {
                let tr = self.expr(r)?;
                let res = self.fresh();
                let fs = vec![(f.clone(), res.clone())];
                if !self.solve_field(&tr, &fs, sp, addr(e))? {
                    self.deferred_field.push((tr, fs, sp, addr(e)));
                }
                Ok(res)
            }
            ExprKind::With(r, ups) => {
                let tr = self.expr(r)?;
                let mut fs = Vec::new();
                for (f, u) in ups {
                    let tu = self.expr(u)?;
                    fs.push((f.clone(), tu));
                }
                if !self.solve_field(&tr, &fs, sp, addr(e))? {
                    self.deferred_field.push((tr.clone(), fs, sp, addr(e)));
                }
                Ok(tr)
            }
            ExprKind::CallNamed(..) => Err(terr(sp, "internal: named arguments were not resolved")),
            ExprKind::Try(_) if self.contract_floor == Some(self.lambda_floor.len()) => {
                Err(terr(sp, "`?` has nothing to return from in a contract: take the value apart with `match` in a function, and use that"))
            }
            ExprKind::Try(x) => {
                let tx = self.expr(x)?;
                let ret = self.ret_stack.last().cloned().ok_or_else(|| terr(sp, "`?` can only be used inside a function"))?;
                let res = self.fresh();
                if !self.solve_try(&tx, &ret, &res, sp, addr(e))? {
                    // neither the operand nor the return type is known yet: decide once they are
                    self.deferred_try.push((tx, ret, res.clone(), sp, addr(e)));
                }
                Ok(res)
            }
        }
    }

    fn pattern(&mut self, p: &Pattern, t: &Type, span: Span) -> TResult<()> {
        match p {
            Pattern::CtorNamed(..) => Err(terr(span, "internal: named pattern was not resolved")),
            Pattern::List(..) => Err(terr(span, "internal: list pattern was not rewritten")),
            Pattern::Wildcard => Ok(()),
            Pattern::Bind(n) => {
                self.rec_pats.push((addr(p), t.clone()));
                self.bind(n, t.clone(), false);
                Ok(())
            }
            Pattern::Int(_) => self.unify(t, &con("Int"), span),
            Pattern::Str(_) => self.unify(t, &con("Str"), span),
            Pattern::Bool(_) => self.unify(t, &con("Bool"), span),
            Pattern::Ctor(c, subs, cspan) => {
                if !self.ctors.contains_key(c) {
                    return Err(self.unknown_name(c, *cspan));
                }
                let (adt, fields) = self.instantiate_ctor(c);
                self.unify(t, &adt, *cspan)?;
                if subs.len() != fields.len() {
                    return Err(terr(*cspan, format!("`{}` has {} field(s), but the pattern lists {}", c, fields.len(), subs.len())));
                }
                for (sp, ft) in subs.iter().zip(fields.iter()) {
                    self.pattern(sp, ft, *cspan)?;
                }
                Ok(())
            }
        }
    }

    fn check_exhaustive(&self, st: &Type, arms: &[Arm], span: Span) -> TResult<()> {
        // a constructor of a single-constructor type with irrefutable parts also always matches
        let single: Vec<&str> = self.adts.values().filter(|cs| cs.len() == 1).map(|cs| cs[0].as_str()).collect();
        let irrefutable_ = |p: &Pattern| -> bool {
            fn go(p: &Pattern, single: &[&str]) -> bool {
                match p {
                    Pattern::Wildcard | Pattern::Bind(_) => true,
                    Pattern::Ctor(c, subs, _) => single.contains(&c.as_str()) && subs.iter().all(|q| go(q, single)),
                    _ => false,
                }
            }
            go(p, &single)
        };
        let irrefutable = &irrefutable_;
        if arms.iter().any(|a| irrefutable(&a.pattern)) {
            return Ok(());
        }
        match self.resolve(st) {
            Type::Con(n, _) if self.adts.contains_key(&n) => {
                let missing: Vec<String> = self.adts[&n]
                    .iter()
                    .filter(|c| {
                        !arms.iter().any(|a| match &a.pattern {
                            Pattern::Ctor(name, subs, _) => name == *c && subs.iter().all(irrefutable),
                            _ => false,
                        })
                    })
                    .cloned()
                    .collect();
                if missing.is_empty() {
                    Ok(())
                } else if n.starts_with("#T") {
                    Err(terr(span, format!("match on {} is not exhaustive: add a catch-all arm `_ => ...`", self.show(st))))
                } else {
                    Err(terr(span, format!("match on {} is not exhaustive: missing {} (add the case, or `_ => ...`)", n, missing.join(", "))))
                }
            }
            Type::Con(n, _) if n == "Bool" => {
                let has = |b: bool| arms.iter().any(|a| matches!(a.pattern, Pattern::Bool(x) if x == b));
                if has(true) && has(false) {
                    Ok(())
                } else {
                    Err(terr(span, "match on Bool is not exhaustive: cover both `true` and `false`, or add `_ => ...`"))
                }
            }
            other => Err(terr(span, format!("match on {} is not exhaustive: add a catch-all arm `_ => ...`", self.show(&other)))),
        }
    }

    /// Type `e?` given the operand type `tx` and the enclosing return type `ret`; `res` is the
    /// result. Returns false (and does nothing) if it can't yet tell Option from Result.
    fn solve_try(&mut self, tx: &Type, ret: &Type, res: &Type, sp: Span, at: usize) -> TResult<bool> {
        let kind = |t: Type| match t {
            Type::Con(n, _) if n == "Option" || n == "Result" => Some(Ok(n)),
            Type::Con(n, _) => Some(Err(n)),
            Type::Var(_) => None,
        };
        let k = match kind(self.resolve(tx)).or_else(|| kind(self.resolve(ret)).filter(|k| k.is_ok())) {
            None => return Ok(false),
            Some(Err(_)) => return Err(terr(sp, format!("`?` needs an Option or a Result, found {}", self.show(tx)))),
            Some(Ok(k)) => k,
        };
        let (ok_ctor, fail): (&'static str, &str) = if k == "Option" { ("Some", "None") } else { ("Ok", "Err") };
        let shape_ok = self.adts.get(&k).map_or(false, |cs| cs.len() == 2)
            && self.ctors.get(ok_ctor).map_or(false, |c| c.adt == k && c.fields.len() == 1)
            && self.ctors.get(fail).map_or(false, |c| c.adt == k);
        if !shape_ok {
            return Err(terr(sp, format!("`?` works with the standard {} type; this program defines its own `{}`", k, k)));
        }
        let (adt_t, fields) = self.instantiate_ctor(ok_ctor);
        self.unify(tx, &adt_t, sp).map_err(|_| terr(sp, format!("`?` needs an Option or a Result, found {}", self.show(tx))))?;
        // early return: None stays None; Err(e) keeps its error type, the success type may differ
        let early = match &adt_t {
            Type::Con(n, args) => {
                let mut a: Vec<Type> = args.iter().cloned().collect();
                a[0] = self.fresh();
                Type::Con(n.clone(), Rc::new(a))
            }
            _ => unreachable!(),
        };
        let what = if k == "Option" { "None".to_string() } else { format!("the error of {}", self.show(&adt_t)) };
        self.unify(ret, &early, sp).map_err(|_| terr(sp, format!("`?` may return {} early, but the enclosing function returns {}", what, self.show(ret))))?;
        self.unify(res, &fields[0], sp)?;
        self.tries.push((at, ok_ctor));
        Ok(true)
    }

    /// Type a record access: `fields` are (name, type of the value read or written). Returns false
    /// (doing nothing) while the record's type is unknown and the field names don't pin it down.
    fn solve_field(&mut self, tr: &Type, fields: &[(String, Type)], sp: Span, at: usize) -> TResult<bool> {
        let first = &fields[0].0;
        let has_all = |c: &Checker, adt: &str, f: &str| c.adts[adt].iter().all(|v| c.ctor_fields[v].iter().any(|n| n == f));
        let adt = match self.resolve(tr) {
            Type::Con(n, _) if self.adts.contains_key(&n) => n,
            Type::Con(_, _) => return Err(terr(sp, format!("{} has no fields (only data types with named fields do)", self.show(tr)))),
            Type::Var(_) => {
                let cands: Vec<String> = self.adts.keys().filter(|a| fields.iter().all(|(f, _)| has_all(self, a, f))).cloned().collect();
                match cands.len() {
                    1 => cands[0].clone(),
                    0 => {
                        let partial: Vec<String> = self.adts.keys().filter(|a| self.adts[*a].iter().any(|v| self.ctor_fields[v].contains(first))).cloned().collect();
                        return Err(terr(sp, if partial.is_empty() { format!("no type has a field `{}`", first) } else { format!("no type has all of these fields ({}); check the names", fields.iter().map(|(f, _)| format!("`{}`", f)).collect::<Vec<_>>().join(", ")) }));
                    }
                    _ => return Ok(false),
                }
            }
        };
        for (f, _) in fields {
            if !has_all(self, &adt, f) {
                let with: Vec<&String> = self.adts[&adt].iter().filter(|v| self.ctor_fields[*v].contains(f)).collect();
                let msg = if with.is_empty() {
                    let all: Vec<String> = self.adts[&adt].iter().flat_map(|v| self.ctor_fields[v].clone()).collect();
                    if all.is_empty() { format!("{} has no named fields", adt) } else { format!("{} has no field `{}` (fields: {})", adt, f, { let mut a = all; a.sort(); a.dedup(); a.join(", ") }) }
                } else {
                    let without: Vec<&String> = self.adts[&adt].iter().filter(|v| !self.ctor_fields[*v].contains(f)).collect();
                    format!("only some variants of {} have field `{}` ({} does, {} doesn't); use `match`", adt, f, with[0], without[0])
                };
                return Err(terr(sp, msg));
            }
        }
        // the record's type, and each field's type, via the first variant (field types agree)
        let v0 = self.adts[&adt][0].clone();
        let (rt, ftys) = self.instantiate_ctor(&v0);
        self.unify(tr, &rt, sp)?;
        for (f, t) in fields {
            let i = self.ctor_fields[&v0].iter().position(|n| n == f).unwrap();
            let want = ftys[i].clone();
            self.unify(t, &want, sp).map_err(|_| terr(sp, format!("field `{}` of {} is {}, found {}", f, adt, self.show(&want), self.show(t))))?;
        }
        self.records.push((at, adt));
        Ok(true)
    }

    /// `x in c` / `remove(c, x)` / `for x in c`: relate the element type `x` to the container `c`.
    /// False (nothing done) while `c` is unknown.
    fn solve_member(&mut self, c: &Type, x: &Type, span: Span, kind: &'static str, at: usize) -> TResult<bool> {
        if kind == "swap" {
            // `x` is (key, value): a List's index and element, or a Map's key and value
            return match self.resolve(c) {
                Type::Var(_) => Ok(false),
                Type::Con(n, a) if n == "Map" => {
                    self.unify(x, &Type::Con("#T2".into(), Rc::new(vec![a[0].clone(), a[1].clone()])), span)?;
                    Ok(true)
                }
                Type::Con(n, a) if n == "List" => {
                    self.unify(x, &Type::Con("#T2".into(), Rc::new(vec![con("Int"), a[0].clone()])), span)?;
                    Ok(true)
                }
                other => Err(terr(span, format!("`swap` takes a List or a Map, found {}", self.show(&other)))),
            };
        }
        match self.resolve(c) {
            Type::Var(_) => Ok(false),
            Type::Con(n, a) if n == "Map" => {
                self.unify(x, &a[0], span)?;
                if kind == "for" && at != 0 {
                    self.iters.push((at, "keys"));
                }
                Ok(true)
            }
            Type::Con(n, a) if n == "Set" => {
                self.unify(x, &a[0], span)?;
                if kind == "for" && at != 0 {
                    self.iters.push((at, "#elements"));
                }
                Ok(true)
            }
            Type::Con(n, a) if n == "Gen" && kind == "for" => {
                self.unify(x, &a[0], span)?;
                Ok(true)
            }
            // `for c in s`: the characters of a string
            Type::Con(n, _) if n == "Str" && kind == "for" && at != 0 => {
                self.unify(x, &con("Str"), span)?;
                self.iters.push((at, "chars"));
                Ok(true)
            }
            Type::Con(n, _) if n == "Str" && kind == "in" => {
                self.unify(x, &con("Str"), span)?;
                Ok(true)
            }
            _ if kind == "remove" => Err(terr(span, format!("`remove` takes a Map or a Set, found {}", self.show(c)))),
            _ => {
                self.unify(c, &list(x.clone()), span).map_err(|_| {
                    terr(span, format!("{} a List, Map, Set{}, found {}", if kind == "for" { "can loop over" } else { "`in` needs" }, if kind == "in" { " or Str" } else { " or generator" }, self.show(c)))
                })?;
                Ok(true)
            }
        }
    }

    /// A deferred `a * b`: repetition once `a` is a Str or List, else multiplication (also when
    /// `a` is still unknown at the end: `fallback`). False while undecided.
    fn solve_mul(&mut self, m: &(Type, Type, Span, Span, usize), fallback: bool) -> TResult<bool> {
        let (lt, rt, sp, rsp, at) = m;
        match self.resolve(lt) {
            Type::Con(n, _) if n == "Str" || n == "List" => {
                self.unify(rt, &con("Int"), *rsp)?;
                self.repeats.push((*at, n == "Str"));
                Ok(true)
            }
            Type::Var(_) if !fallback => Ok(false),
            _ => {
                self.unify(rt, lt, *rsp)?;
                self.deferred.push((lt.clone(), "Num".into(), *sp));
                Ok(true)
            }
        }
    }

    fn solve_deferred(&mut self) -> TResult<()> {
        loop {
            let (tries, fields) = (std::mem::take(&mut self.deferred_try), std::mem::take(&mut self.deferred_field));
            if tries.is_empty() && fields.is_empty() {
                break;
            }
            let before = tries.len() + fields.len();
            for (tx, ret, res, sp, at) in tries {
                if !self.solve_try(&tx, &ret, &res, sp, at)? {
                    self.deferred_try.push((tx, ret, res, sp, at));
                }
            }
            for (tr, fs, sp, at) in fields {
                if !self.solve_field(&tr, &fs, sp, at)? {
                    self.deferred_field.push((tr, fs, sp, at));
                }
            }
            if self.deferred_try.len() + self.deferred_field.len() == before {
                if let Some((_, fs, sp, _)) = self.deferred_field.first() {
                    return Err(terr(*sp, format!("several types have a field `{}`; annotate which one is meant here", fs[0].0)));
                }
                let (_, _, _, sp, _) = self.deferred_try[0];
                return Err(terr(sp, "can't tell whether `?` is applied to an Option or a Result here; add a type annotation"));
            }
        }
        // Index constraints first, to a fixpoint (one resolution can unlock another).
        loop {
            let pending = std::mem::take(&mut self.deferred_index);
            if pending.is_empty() && self.deferred_member.is_empty() && self.deferred_mul.is_empty() {
                break;
            }
            let muls = std::mem::take(&mut self.deferred_mul);
            let mul_before = muls.len();
            for m in muls {
                if !self.solve_mul(&m, false)? {
                    self.deferred_mul.push(m);
                }
            }
            let mul_progress = self.deferred_mul.len() < mul_before;
            let before = pending.len();
            let mut still = Vec::new();
            for (base, r, span, it, place) in pending {
                match self.resolve(&base) {
                    Type::Con(n, _) if n == "Str" => {
                        self.unify(&it, &con("Int"), span)?;
                        self.unify(&r, &con("Str"), span)?
                    }
                    Type::Con(n, a) if n == "Map" => {
                        self.unify(&it, &a[0], span)?;
                        self.unify(&r, &a[1], span)?;
                        self.deferred.push((it, "Key".into(), span));
                    }
                    // indexed by something that isn't an Int: it can only be a Map
                    Type::Var(_) if matches!(self.resolve(&it), Type::Con(n, _) if n != "Int") => {
                        self.unify(&base, &map_t(it.clone(), r), span)?;
                        self.deferred.push((it, "Key".into(), span));
                    }
                    Type::Con(n, a) if crate::parser::tuple_size(&n).is_some() => {
                        let t = self.tuple_part(&a, place, span)?;
                        self.unify(&r, &t, span)?
                    }
                    Type::Var(_) => still.push((base, r, span, it, place)),
                    _ => {
                        self.unify(&it, &con("Int"), span)?;
                        self.unify(&base, &list(r), span)?
                    }
                }
            }
            let members = std::mem::take(&mut self.deferred_member);
            let mstill_before = members.len();
            for (c, x, span, kind, at) in members {
                if !self.solve_member(&c, &x, span, kind, at)? {
                    self.deferred_member.push((c, x, span, kind, at));
                }
            }
            let progress = still.len() < before || self.deferred_member.len() < mstill_before || mul_progress;
            if !progress {
                for m in std::mem::take(&mut self.deferred_mul) {
                    self.solve_mul(&m, true)?;
                }
                // No progress: default the rest to lists.
                for (base, r, span, it, _) in still {
                    self.unify(&it, &con("Int"), span)?;
                    self.unify(&base, &list(r), span)?;
                }
                for (c, x, span, kind, at) in std::mem::take(&mut self.deferred_member) {
                    if kind == "remove" {
                        return Err(terr(span, "can't tell whether `remove` is given a Map or a Set here; add a type annotation"));
                    }
                    if kind == "swap" {
                        return Err(terr(span, "can't tell whether `swap` is given a List or a Map here; add a type annotation"));
                    }
                    if kind == "for" {
                        // a loop over something not yet known: anything iterable (List, Map,
                        // Set, Gen), decided per call (the `Iter` requirement)
                        self.deferred.push((iter_req(&c, &x), "Iter".into(), span));
                        continue;
                    }
                    self.unify(&c, &list(x), span)?;
                    let _ = at;
                }
                break;
            }
            self.deferred_index = still;
        }
        // Trait constraints: settle those on known types by impl lookup (which can require more
        // of the type arguments); those still on type variables stay for generalization.
        let mut work = std::mem::take(&mut self.deferred);
        work.reverse();
        let mut pending: Vec<(Type, String, Span)> = Vec::new();
        while let Some((t, tr, span)) = work.pop() {
            let r = self.resolve(&t);
            if tr == "Iter" {
                if let Type::Con(_, a) = &r {
                    match self.resolve(&a[0]) {
                        Type::Var(_) => {
                            if !pending.iter().any(|(p, pt, _)| p == &r && pt == &tr) {
                                pending.push((r, tr, span));
                            }
                        }
                        Type::Con(h, xs) => {
                            let elem = match h.as_str() {
                                "List" | "Set" | "Gen" | "Map" => xs[0].clone(),
                                _ => return Err(terr(span, format!("can loop over a List, Map, Set or generator, found {}", self.show(&a[0])))),
                            };
                            self.unify(&a[1], &elem, span)?;
                        }
                    }
                }
                continue;
            }
            match &r {
                Type::Var(_) => {
                    let given = self.givens.iter().any(|(g, gt)| gt == &tr && self.resolve(g) == r);
                    if !given && !pending.iter().any(|(p, pt, _)| p == &r && pt == &tr) {
                        pending.push((r, tr, span));
                    }
                }
                Type::Con(h, args) => self.satisfy(h, args, &tr, span, &mut work)?,
            }
        }
        self.deferred = pending;
        Ok(())
    }

    /// `Head[args]: tr` holds, or explain why not. Impl requirements on the arguments go to `work`.
    fn satisfy(&mut self, h: &str, args: &Rc<Vec<Type>>, tr: &str, span: Span, work: &mut Vec<(Type, String, Span)>) -> TResult<()> {
        let shown = self.show(&Type::Con(h.into(), args.clone()));
        if tr == "Key" {
            // map keys and set elements: hashable, with an equality that is an equivalence
            return match h {
                "Int" | "Bool" | "Str" | "Unit" => Ok(()),
                "List" => {
                    work.push((args[0].clone(), "Key".into(), span));
                    Ok(())
                }
                "Float" => Err(terr(span, "a Float can't be a map key or set element (NaN != NaN, and 0.1 + 0.2 != 0.3); use an Int or a Str")),
                "Map" | "Set" | "Fn" => Err(terr(span, format!("{} can't be a map key or set element", shown))),
                adt if self.adts.contains_key(adt) => {
                    if self.key_seen.insert(shown.clone()) {
                        for c in self.adts[adt].clone() {
                            let (t, fields) = self.instantiate_ctor(&c);
                            self.unify(&t, &Type::Con(h.into(), args.clone()), span)?;
                            for f in fields {
                                work.push((f, "Key".into(), span));
                            }
                        }
                    }
                    Ok(())
                }
                _ => Err(terr(span, format!("{} can't be a map key or set element", shown))),
            };
        }
        if tr == "Ord" && h.starts_with("#T") {
            // tuples compare element by element (lexicographically)
            for a in args.iter() {
                work.push((a.clone(), "Ord".into(), span));
            }
            return Ok(());
        }
        if let Some((heads, what)) = builtin_trait(tr) {
            if heads.contains(&h) {
                return Ok(());
            }
            return Err(terr(span, format!("expected {}, found {}", what, shown)));
        }
        match self.impls.get(&(tr.to_string(), h.to_string())).cloned() {
            Some(imp) => {
                for (p, ptr) in imp.preds.iter().rev() {
                    let i = imp.params.iter().position(|q| q == p).unwrap();
                    work.push((args[i].clone(), ptr.clone(), span));
                }
                Ok(())
            }
            None if h == "Fn" => Err(terr(span, format!("functions don't implement `{}`", tr))),
            None => Err(terr(span, format!("{} doesn't implement `{}` (add `impl {} for {}`)", shown, tr, tr, h))),
        }
    }

    /// A contract's hidden call (contracts.rs): `fn() => COND` and `fn() => MESSAGE`, taking the
    /// returned value in an `ensures`.
    fn contract(&mut self, ensures: bool, cond: &Expr, message: &Expr) -> TResult<Type> {
        let ret = self.ret_stack.last().cloned().expect("contracts are in a function's body");
        for (lam, want, what) in [(cond, "Bool", "condition"), (message, "Str", "message")] {
            let ExprKind::Lambda(params, body) = &lam.kind else { unreachable!("made by the parser") };
            for v in crate::graph::lambda_free_names(params, body) {
                if let Some((_, l)) = self.lookup_local(&v) {
                    self.contract_vals.push((lam.span, v.clone(), l.ty.clone()));
                }
            }
            if ensures {
                let result = &params[0].name;
                let names = crate::graph::free_names_expr(body);
                if names.contains(result) {
                    self.contract_vals.push((lam.span, result.clone(), ret.clone()));
                }
            }
            self.result_type = ensures.then(|| ret.clone());
            self.contract_floor = Some(self.lambda_floor.len() + 1);
            let t = self.expr(lam)?;
            self.contract_floor = None;
            let got = match self.resolve(&t) {
                Type::Con(_, parts) => parts.last().cloned().expect("a function type has a result"),
                Type::Var(_) => unreachable!("a lambda has a function type"),
            };
            self.unify(&got, &con(want), body.span).map_err(|_| terr(body.span, format!("a contract's {}: expected {}, found {}", what, want, self.show(&got))))?;
        }
        Ok(con("Unit"))
    }

    fn infer_fn(&mut self, f: &FnDef, self_ty: &Type) -> TResult<()> {
        let mut tvars = HashMap::new();
        let mut pts = Vec::new();
        self.scopes.push(HashMap::new());
        for (i, p) in f.params.iter().enumerate() {
            let t = match &p.ty {
                Some(a) => self.type_from_ann(a, &mut tvars, f.span)?,
                None => self.fresh(),
            };
            if f.name == "main" && f.origin == FnOrigin::User {
                // main's only possible parameter is the root capability
                self.unify(&t, &con("Sys"), f.span).map_err(|_| terr(f.span, "`main`'s parameter is the system capability, of type Sys"))?;
            }
            self.rec_params.push(((addr(f), i), t.clone()));
            self.bind(&p.name, t.clone(), false);
            pts.push(t);
        }
        let ret = match &f.ret {
            Some(a) => self.type_from_ann(a, &mut tvars, f.span)?,
            None => self.fresh(),
        };
        // a generator (20a): its body returns nothing, its values come from `yield`, and the
        // function's type is `(params) -> Gen[T]`
        let (ret, sig_ret, yt) = match &f.yields {
            Some(y) => {
                let yt = self.type_from_ann(y, &mut tvars, f.span)?;
                self.unify(&ret, &con("Unit"), f.span).map_err(|_| terr(f.span, format!("generator `{}` can't return a value: its values come from `yield` (drop the `-> ...`)", f.name)))?;
                (ret, Type::Con("Gen".into(), Rc::new(vec![yt.clone()])), Some(yt))
            }
            None => (ret.clone(), ret, None),
        };
        for (v, tr, sp) in &f.where_ {
            let Some(t) = tvars.get(v).cloned() else {
                return Err(terr(*sp, format!("`where` mentions `{}`, which doesn't appear in the signature of `{}`", v, f.name)));
            };
            if builtin_trait(tr).is_none() && !self.traits.contains_key(tr) {
                return Err(terr(*sp, format!("unknown trait `{}`", tr)));
            }
            self.deferred.push((t, tr.clone(), *sp));
        }
        self.unify(&func(pts, sig_ret), self_ty, f.span)?;
        self.ret_stack.push(ret.clone());
        self.yield_stack.push(yt);
        self.loop_depth.push(0);
        let bt = self.block(&f.body);
        self.loop_depth.pop();
        let bt = bt?;
        self.yield_stack.pop();
        let at = f.body.last().map_or(f.span, stmt_span);
        self.unify(&bt, &ret, at)
            .map_err(|_| terr(at, format!("`{}` should return {}, but its body produces {}", f.name, self.show(&ret), self.show(&bt))))?;
        self.ret_stack.pop();
        self.scopes.pop();
        Ok(())
    }
}

/// A fully known type as an annotation (None if any part is still a variable).
fn to_type_expr(t: &Type) -> Option<TypeExpr> {
    match t {
        Type::Var(_) => None,
        Type::Con(n, args) if n == "Fn" => {
            let mut xs: Vec<TypeExpr> = args.iter().map(to_type_expr).collect::<Option<_>>()?;
            let r = xs.pop()?;
            Some(TypeExpr::Func(xs, Box::new(r)))
        }
        Type::Con(n, args) => Some(TypeExpr::Named(n.clone(), args.iter().map(to_type_expr).collect::<Option<_>>()?)),
    }
}

fn subst(t: &Type, m: &HashMap<u32, Type>) -> Type {
    match t {
        Type::Var(v) => m.get(v).cloned().unwrap_or(Type::Var(*v)),
        Type::Con(n, a) => Type::Con(n.clone(), Rc::new(a.iter().map(|x| subst(x, m)).collect())),
    }
}

pub fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Let { span, .. } | Stmt::Assign { span, .. } | Stmt::While { span, .. } | Stmt::For { span, .. } | Stmt::Return { span, .. } | Stmt::Break { span } | Stmt::Continue { span } => *span,
        Stmt::Expr(e) => e.span,
    }
}

/// What a task can do with a captured value (29)
enum Reach {
    /// data, or a Net: any number of tasks may hold it at once
    Free,
    /// a Conn or a Lines (state that changes as it is used): it moves into the task
    Moved,
    /// authority a task may not hold (what it is)
    Forbidden(&'static str),
}

impl Checker {
    /// Something in a value of type `t` that a contract can't use: calling or reading it could have
    /// an effect.
    fn unknown_effect(&self, t: &Type, seen: &mut Vec<String>) -> Option<&'static str> {
        let Type::Con(n, args) = self.resolve(t) else { return None };
        match n.as_str() {
            "Fn" => return Some("a function"),
            "Task" => return Some("a task"),
            "Gen" => return Some("a generator"),
            "Sys" | "Dir" | "Net" | "Py" | "Conn" | "Lines" | "DbHandle" | "ListenHandle" => return Some("access to the outside world"),
            _ => {}
        }
        if let Some(w) = args.iter().find_map(|x| self.unknown_effect(x, seen)) {
            return Some(w);
        }
        let ctors = self.adts.get(&n)?;
        if seen.contains(&n) {
            return None;
        }
        seen.push(n.clone());
        ctors.iter().flat_map(|c| &self.ctors[c].fields).find_map(|f| self.unknown_effect(f, seen))
    }

    fn task_reach(&self, t: &Type, seen: &mut Vec<String>) -> Reach {
        let Type::Con(n, args) = self.resolve(t) else { return Reach::Free };
        let mut r = match n.as_str() {
            "Sys" => return Reach::Forbidden("the system capability"),
            "Dir" => return Reach::Forbidden("a directory (files could race)"),
            "Py" => return Reach::Forbidden("a Python process"),
            "DbHandle" => return Reach::Forbidden("a database (changes could race)"),
            "ListenHandle" => return Reach::Forbidden("a server"),
            "Fn" => return Reach::Forbidden("a function value"),
            "Task" => return Reach::Forbidden("a task"),
            "Conn" | "Lines" => Reach::Moved,
            _ => Reach::Free,
        };
        let mut parts: Vec<Type> = args.iter().cloned().collect();
        if let Some(cs) = self.adts.get(&n) {
            if !seen.contains(&n) {
                seen.push(n.clone());
                for cn in cs {
                    parts.extend(self.ctors[cn].fields.iter().cloned());
                }
            }
        }
        for x in &parts {
            match self.task_reach(x, seen) {
                Reach::Forbidden(w) => return Reach::Forbidden(w),
                Reach::Moved => r = Reach::Moved,
                Reach::Free => {}
            }
        }
        r
    }
}

/// How many times `check` ran in this process (for the compiler-throughput budget, P4).
pub static CHECKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

thread_local! {
    /// 32d: the types of the modules' functions from the last check, by the modules' fingerprint
    /// (`modules::modules_fingerprint`): while the modules are unchanged, their bodies aren't
    /// checked again (they can't see the main file, so their types can't change)
    static MODULE_TYPES: std::cell::RefCell<Option<(u64, HashMap<String, Scheme>)>> = std::cell::RefCell::new(None);
}

/// `check`, reusing the modules' function types when `key` (the modules' fingerprint) is the
/// one they were found under. For the language server: the module bodies' own errors were
/// reported when they were checked, and only the main file's are shown.
pub fn check_incremental(prog: &Program, key: u64) -> Result<Checked, Error> {
    let reuse = MODULE_TYPES.with(|m| m.borrow().as_ref().filter(|(k, _)| *k == key).map(|(_, s)| s.clone()));
    let fresh = reuse.is_none();
    let r = check_with(prog, reuse, false);
    if let Ok(c) = &r {
        if fresh {
            MODULE_TYPES.with(|m| *m.borrow_mut() = Some((key, c.module_schemes.clone())));
        }
    }
    r
}

pub fn check(prog: &Program) -> Result<Checked, Error> {
    check_with(prog, None, false)
}

/// The first error of a program with holes (every.rs). `key`: reuse the modules' types, as
/// `check_incremental` does, but never record any: a hole's type is no function's type.
pub fn check_holes(prog: &Program, key: Option<u64>) -> Option<Error> {
    let reuse = key.and_then(|key| MODULE_TYPES.with(|m| m.borrow().as_ref().filter(|(k, _)| *k == key).map(|(_, s)| s.clone())));
    check_with(prog, reuse, true).err()
}

/// a function whose type depends only on module code
fn reusable(f: &FnDef) -> bool {
    f.span.line >= crate::modules::LINE_BASE && matches!(f.origin, FnOrigin::User | FnOrigin::Impl { .. })
}

fn check_with(prog: &Program, reuse: Option<HashMap<String, Scheme>>, holes: bool) -> Result<Checked, Error> {
    CHECKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let uses_spawn = mentions(prog, "spawn");
    let mut c = Checker {
        subst: vec![],
        adts: BTreeMap::new(),
        adt_params: HashMap::new(),
        tries: vec![],
        repeats: vec![],
        tuple_parts: vec![],
        floor_div: false,
        deferred_mul: vec![],
        deferred_try: vec![],
        deferred_field: vec![],
        ctor_fields: HashMap::new(),
        records: vec![],
        ctors: HashMap::new(),
        globals: HashMap::new(),
        scopes: vec![],
        lambda_floor: vec![],
        deferred: vec![],
        traits: HashMap::new(),
        methods: HashMap::new(),
        impls: HashMap::new(),
        rec_devirt: vec![],
        givens: vec![],
        rec_inst: vec![],
        deferred_index: vec![],
        deferred_member: vec![],
        iters: vec![],
        for_iters: vec![],
        key_seen: Default::default(),
        rec_index: vec![],
        ret_stack: vec![],
        yield_stack: vec![],
        loop_depth: vec![0],
        rec_exprs: vec![],
        uses_spawn,
        task_exprs: vec![],
        lam_caps: vec![],
        spawn_caps: vec![],
        contract_vals: vec![],
        result_type: None,
        contract_floor: None,
        rec_binds: vec![],
        float_recs: vec![],
        local_tys: vec![],
        rec_params: vec![],
        rec_lam: vec![],
        rec_pats: vec![],
        rec_fns: vec![],
    };

    if holes {
        let t = c.fresh();
        let s = c.generalize(&t);
        c.globals.insert(crate::every::HOLE.into(), s);
    }

    // 1. type definitions: names first (so types can be recursive), then fields
    let mut fns: Vec<&FnDef> = Vec::new();
    for item in &prog.items {
        match item {
            Item::Type(td) => {
                if c.adts.contains_key(&td.name) || ["Int", "Float", "Bool", "Str", "Unit", "List"].contains(&td.name.as_str()) {
                    return Err(terr(td.span, format!("type `{}` is already defined", td.name)));
                }
                c.adts.insert(td.name.clone(), td.variants.iter().map(|v| v.name.clone()).collect());
                c.adt_params.insert(td.name.clone(), td.params.len());
            }
            Item::Fn(f) => {
                if !matches!(f.origin, FnOrigin::Dispatch { .. }) {
                    fns.push(f)
                }
            }
            Item::Trait(_) | Item::Impl(_) => {}
        }
    }
    for item in &prog.items {
        if let Item::Type(td) = item {
            let pvars: Vec<Type> = td.params.iter().map(|_| c.fresh()).collect();
            let pids: Vec<u32> = pvars.iter().map(|t| if let Type::Var(v) = t { *v } else { unreachable!() }).collect();
            for v in &td.variants {
                if c.ctors.contains_key(&v.name) {
                    return Err(terr(v.span, format!("constructor `{}` is already defined", v.name)));
                }
                // (tuples' hidden constructors are `#T2`, `#T3`, ...)
                if !v.name.starts_with("#T") && !v.name.rsplit('.').next().unwrap_or("").chars().next().map_or(false, |c| c.is_uppercase()) {
                    return Err(terr(v.span, format!("constructor `{}` must start with an uppercase letter", v.name)));
                }
                let mut fields = Vec::new();
                for fte in &v.fields {
                    let mut tv: HashMap<String, Type> = td.params.iter().cloned().zip(pvars.iter().cloned()).collect();
                    let t = c.type_from_ann(fte, &mut tv, v.span)?;
                    if let Some(extra) = tv.keys().find(|k| !td.params.contains(k)) {
                        let hint = if td.params.is_empty() { format!("type {}[{}] = ...", td.name, extra) } else { format!("type {}[{}, {}] = ...", td.name, td.params.join(", "), extra) };
                        return Err(terr(v.span, format!("unknown type variable `{}` in `{}`; declare it as a parameter: `{}`", extra, v.name, hint)));
                    }
                    fields.push(t);
                }
                // a field name shared by several variants must have one type
                for (i, n) in v.names.iter().enumerate() {
                    for w in &td.variants {
                        if let Some(j) = w.names.iter().position(|m| m == n) {
                            if w.fields[j] != v.fields[i] {
                                return Err(terr(v.span, format!("field `{}` has different types in `{}` and `{}`", n, w.name, v.name)));
                            }
                        }
                    }
                }
                c.ctor_fields.insert(v.name.clone(), v.names.clone());
                c.ctors.insert(v.name.clone(), CtorInfo { adt: td.name.clone(), params: pids.clone(), fields });
            }
        }
    }

    // records of two or more Floats are held unboxed in native code (45a)
    if std::env::var_os("TRINE_NO_STRUCTS").is_none() {
        let mut recs: Vec<(String, String, usize)> = c
            .adts
            .iter()
            .filter(|(_, vs)| vs.len() == 1)
            .filter_map(|(adt, vs)| {
                let ci = c.ctors.get(&vs[0])?;
                // (up to 8 fields: element reads and writes in flat lists copy field by field
                // and keep their slow paths out of line, so the C compiler loads only the fields
                // used; nbody's 7-field bodies run at ~1.2x C. Wider records stay cells: they
                // are passed and returned by value, which costs more as they grow.)
                let ok = ci.params.is_empty() && (2..=8).contains(&ci.fields.len()) && ci.fields.iter().all(|f| matches!(f, Type::Con(n, a) if n == "Float" && a.is_empty()));
                ok.then(|| (adt.clone(), vs[0].clone(), ci.fields.len()))
            })
            .collect();
        recs.sort();
        c.float_recs = recs;
    }

    // 2. traits: each method gets a scheme over `Self` (and its own type variables) requiring `Self: Trait`
    for item in &prog.items {
        let Item::Trait(t) = item else { continue };
        if builtin_trait(&t.name).is_some() || c.traits.contains_key(&t.name) {
            return Err(terr(t.span, format!("trait `{}` is already defined", t.name)));
        }
        let mut names = Vec::new();
        for m in &t.methods {
            if c.methods.contains_key(&m.name) || is_builtin(&m.name) || c.ctors.contains_key(&m.name) {
                return Err(terr(m.span, format!("method name `{}` is already in use", m.name)));
            }
            let self_t = c.fresh();
            let mut tv: HashMap<String, Type> = HashMap::new();
            tv.insert("Self".into(), self_t.clone());
            let mut pts = vec![self_t.clone()];
            for p in &m.params[1..] {
                let Some(a) = &p.ty else {
                    return Err(terr(m.span, format!("trait method `{}`: annotate parameter `{}` (a trait fixes its methods' types)", m.name, p.name)));
                };
                pts.push(c.type_from_ann(a, &mut tv, m.span)?);
            }
            let ret = match &m.ret {
                Some(a) => c.type_from_ann(a, &mut tv, m.span)?,
                None => con("Unit"),
            };
            let ty = func(pts, ret);
            let mut vars = Vec::new();
            c.free_vars(&ty, &mut vars);
            let scheme = Scheme { vars, ty, preds: vec![(self_t, t.name.clone())] };
            c.globals.insert(m.name.clone(), scheme.clone());
            c.methods.insert(m.name.clone(), (t.name.clone(), scheme));
            names.push(m.name.clone());
        }
        c.traits.insert(t.name.clone(), TraitInfo { methods: names });
    }
    // 3. impls: one per (trait, outer type), over distinct type parameters (dispatch is by the outer type)
    let mut impl_self: HashMap<(String, String), (Type, Vec<String>)> = HashMap::new();
    for item in &prog.items {
        let Item::Impl(imp) = item else { continue };
        let tr = &imp.trait_name;
        if builtin_trait(tr).is_some() {
            return Err(terr(imp.span, format!("`{}` is built in (only Int, Float and Str implement it, through the operators); user impls aren't supported yet", tr)));
        }
        let Some(info) = c.traits.get(tr) else {
            return Err(terr(imp.span, format!("unknown trait `{}`", tr)));
        };
        let expected = info.methods.clone();
        let TypeExpr::Named(head, targs) = &imp.ty else { unreachable!() };
        if matches!(head.as_str(), "Sys" | "Dir" | "Py" | "Lines" | "Conn" | "Net" | "DbHandle" | "ListenHandle") {
            return Err(terr(imp.span, format!("`{}` is a capability and can't implement traits: what it can do is fixed by the language", head)));
        }
        let mut pnames = Vec::new();
        for a in targs {
            match a {
                TypeExpr::Named(v, xs) if xs.is_empty() && v.chars().next().map_or(false, |ch| ch.is_lowercase()) && !pnames.contains(v) => pnames.push(v.clone()),
                _ => {
                    return Err(terr(imp.span, format!("impl for `{}`: write the type with distinct type variables, like `{}[a]` (impls are chosen by the outer type)", head, head)));
                }
            }
        }
        let mut tv = HashMap::new();
        let self_t = c.type_from_ann(&imp.ty, &mut tv, imp.span)?;
        let params: Vec<u32> = pnames.iter().map(|n| if let Type::Var(v) = tv[n] { v } else { unreachable!() }).collect();
        let mut preds = Vec::new();
        for (v, ptr, sp) in &imp.where_ {
            let Some(i) = pnames.iter().position(|n| n == v) else {
                return Err(terr(*sp, format!("`where` mentions `{}`, which isn't a parameter of `{}`", v, head)));
            };
            if builtin_trait(ptr).is_none() && !c.traits.contains_key(ptr) {
                return Err(terr(*sp, format!("unknown trait `{}`", ptr)));
            }
            preds.push((params[i], ptr.clone()));
        }
        let key = (tr.clone(), head.clone());
        if c.impls.contains_key(&key) {
            return Err(terr(imp.span, format!("`{}` is implemented for `{}` twice", tr, head)));
        }
        for (m, sp) in &imp.methods {
            if !expected.contains(m) {
                return Err(terr(*sp, format!("`{}` is not a method of `{}`", m, tr)));
            }
        }
        for m in &expected {
            if !imp.methods.iter().any(|(n, _)| n == m) {
                return Err(terr(imp.span, format!("impl {} for {} is missing method `{}`", tr, head, m)));
            }
        }
        c.impls.insert(key.clone(), ImplInfo { params, preds });
        impl_self.insert(key, (self_t, pnames));
    }

    // 4. functions, in SCC order of the call graph so callers see generalized callees. A use of a
    //    trait method depends on every impl of it.
    let mut index = HashMap::new();
    for (i, f) in fns.iter().enumerate() {
        if index.insert(f.name.clone(), i).is_some() {
            return Err(terr(f.span, format!("function `{}` is defined twice", f.name)));
        }
        if c.ctors.contains_key(&f.name) {
            return Err(terr(f.span, format!("`{}` is already a constructor name", f.name)));
        }
        if c.methods.contains_key(&f.name) {
            return Err(terr(f.span, format!("`{}` is already a trait method", f.name)));
        }
    }
    let edges: Vec<Vec<usize>> = fns
        .iter()
        .map(|f| {
            let mut out = Vec::new();
            for n in graph::free_names(f) {
                if let Some(&i) = index.get(&n) {
                    out.push(i);
                } else if c.methods.contains_key(&n) {
                    let prefix = format!("{}@", n);
                    out.extend(fns.iter().enumerate().filter(|(_, g)| g.name.starts_with(&prefix)).map(|(i, _)| i));
                }
            }
            out
        })
        .collect();
    for comp in graph::scc(fns.len(), &edges) {
        // 32d: module functions whose types are known: no need to look inside them again
        if let Some(known) = &reuse {
            if comp.iter().all(|&i| reusable(fns[i]) && known.contains_key(&fns[i].name)) {
                for &i in &comp {
                    let s = c.renumber(&known[&fns[i].name]);
                    c.globals.insert(fns[i].name.clone(), s);
                }
                continue;
            }
        }
        let tys: Vec<Type> = comp.iter().map(|_| c.fresh()).collect();
        for (k, &i) in comp.iter().enumerate() {
            c.globals.insert(fns[i].name.clone(), Scheme::mono(tys[k].clone()));
        }
        // impl methods: their type is the trait's, with `Self` = the impl's type; its parameters
        // (and the method's own type variables) must stay generic
        let mut rigid: Vec<(Type, String, Option<String>)> = Vec::new(); // (var, description, impl parameter)
        for (k, &i) in comp.iter().enumerate() {
            let FnOrigin::Impl { trait_name, head } = &fns[i].origin else { continue };
            let key = (trait_name.clone(), head.clone());
            let (self_t, pnames) = impl_self[&key].clone();
            let imp = c.impls[&key].clone();
            let mname = fns[i].name.split('@').next().unwrap().to_string();
            let mscheme = c.methods[&mname].1.clone();
            // fresh copies of the impl parameters
            let fresh_p: Vec<Type> = imp.params.iter().map(|_| c.fresh()).collect();
            let pmap: HashMap<u32, Type> = imp.params.iter().copied().zip(fresh_p.iter().cloned()).collect();
            let self_i = subst(&self_t, &pmap);
            // the method scheme with Self := self_i, own variables fresh
            let self_var = match &mscheme.preds[0].0 { Type::Var(v) => *v, _ => unreachable!() };
            let mut mmap: HashMap<u32, Type> = HashMap::new();
            mmap.insert(self_var, self_i);
            for v in &mscheme.vars {
                if *v != self_var {
                    let f = c.fresh();
                    rigid.push((f.clone(), format!("a type variable of `{}`", mname), None));
                    mmap.insert(*v, f);
                }
            }
            let want = subst(&mscheme.ty, &mmap);
            c.unify(&tys[k], &want, fns[i].span)?;
            let header = if pnames.is_empty() { format!("impl {} for {}", trait_name, head) } else { format!("impl {} for {}[{}]", trait_name, head, pnames.join(", ")) };
            for (j, p) in fresh_p.iter().enumerate() {
                rigid.push((p.clone(), format!("`{}` in `{}`", pnames[j], header), Some(format!("`{}`|{}", pnames[j], header))));
            }
            for (pv, ptr) in &imp.preds {
                c.givens.push((pmap[pv].clone(), ptr.clone()));
            }
            // a Map's keys and a Set's elements are always keys: no `where k: Key` needed
            if (head == "Map" || head == "Set") && !pnames.is_empty() {
                c.givens.push((fresh_p[0].clone(), "Key".into()));
            }
        }
        for (k, &i) in comp.iter().enumerate() {
            c.infer_fn(fns[i], &tys[k])?;
        }
        c.solve_deferred()?;
        // rigid variables must stay distinct variables
        let mut seen = Vec::new();
        for (v, what, _) in &rigid {
            let r = c.resolve(v);
            if !matches!(r, Type::Var(_)) || seen.contains(&r) {
                let f = comp.iter().map(|&i| fns[i]).find(|f| matches!(f.origin, FnOrigin::Impl { .. })).unwrap();
                return Err(terr(f.span, format!("this method only works when {} is {}; it must work for any type", what, c.show(&r))));
            }
            seen.push(r);
        }
        let pending = std::mem::take(&mut c.deferred);
        for (t, tr, sp) in &pending {
            if let Some((_, what, param)) = rigid.iter().find(|(v, _, _)| &c.resolve(v) == t) {
                return Err(terr(*sp, match param {
                    Some(ph) => {
                        let (pn, header) = ph.split_once('|').unwrap();
                        format!("this needs {} to implement `{}`: write `{} where {}: {}`", pn, tr, header, pn.trim_matches('`'), tr)
                    }
                    None => format!("this needs {} to implement `{}`, which the trait doesn't promise", what, tr),
                }));
            }
        }
        c.givens.clear();
        let mut used = vec![false; pending.len()];
        let mut schemes = Vec::new();
        for (k, _) in comp.iter().enumerate() {
            let mut s = c.generalize(&tys[k]);
            for (j, (t, tr, _)) in pending.iter().enumerate() {
                let head = match t {
                    Type::Con(n, a) if n == "#Iter" => c.resolve(&a[0]),
                    t => t.clone(),
                };
                if let Type::Var(v) = head {
                    if s.vars.contains(&v) {
                        s.preds.push((t.clone(), tr.clone()));
                        used[j] = true;
                    }
                }
            }
            schemes.push(s);
        }
        // requirements on variables that don't appear in any signature: nothing outside can choose
        // the type, so numeric ones default to Int (as in Haskell); others are ambiguous
        for (j, (t, tr, sp)) in pending.iter().enumerate() {
            if used[j] {
                continue;
            }
            match tr.as_str() {
                "Num" | "Add" | "Ord" => c.unify(t, &con("Int"), *sp)?,
                // nothing outside chooses the container: a List, as before `Iter` existed
                "Iter" => {
                    if let Type::Con(_, a) = t {
                        c.unify(&a[0], &list(a[1].clone()), *sp)?;
                    }
                }
                "Sized" | "Seq" | "Key" | "Network" => {} // checked when the value exists
                _ => return Err(terr(*sp, format!("can't tell which `{}` impl to use here; add a type annotation", tr))),
            }
        }
        for (k, &i) in comp.iter().enumerate() {
            c.rec_fns.push((fns[i].name.clone(), tys[k].clone()));
            c.globals.insert(fns[i].name.clone(), schemes[k].clone());
        }
    }

    let mut fn_types = Vec::new();
    let mut authority = Vec::new();
    for f in fns.iter().filter(|f| f.origin == FnOrigin::User) {
        let s = &c.globals[&f.name];
        fn_types.push((f.name.clone(), c.show_scheme(s)));
        let mut a = Authority::default();
        if let Type::Con(_, ps) = c.resolve(&s.ty) {
            for p in &ps[..ps.len().saturating_sub(1)] {
                c.authority_of(p, &mut a, &mut vec![]);
            }
        }
        authority.push((f.name.clone(), a));
    }
    if let Some(m) = fns.iter().find(|f| f.name == "main") {
        if m.params.len() > 1 {
            return Err(terr(m.span, "`main` takes at most one parameter: `fn main(sys)` receives the system capability"));
        }
    }
    // contracts (K1): checking one changes nothing. What a value holding a function or a
    // capability would do is unknown, so a contract can't use one; the rest is found by following
    // the functions it mentions
    for (sp, v, t) in &c.contract_vals {
        if let Some(what) = c.unknown_effect(t, &mut vec![]) {
            return Err(terr(*sp, format!("a contract can't use `{}`, which holds {}: checking a contract must not change anything", crate::hygiene::shown(v), what)));
        }
    }
    crate::contracts::check_effects(prog)?;
    // scoped tasks (28b): a task never outlives the function that spawned it, and can't reach
    // the outside world
    if c.uses_spawn {
        fn has_task(c: &Checker, t: &Type, nested: bool) -> bool {
            match c.resolve(t) {
                Type::Con(n, a) => (n == "Task" && nested) || a.iter().any(|x| has_task(c, x, true)),
                Type::Var(_) => false,
            }
        }
        for f in fns.iter().filter(|f| f.origin == FnOrigin::User) {
            if has_task(&c, &c.globals[&f.name].ty.clone(), true) {
                return Err(terr(f.span, format!("`{}` takes or returns a task: a task is waited for in the function that spawned it (pass the result instead)", f.name)));
            }
        }
        // a list of tasks is fine (M4: start several, then wait for each); a task inside
        // anything else is not
        let list_of_tasks = |t: &Type| matches!(c.resolve(t), Type::Con(n, a) if n == "List" && matches!(c.resolve(&a[0]), Type::Con(m, b) if m == "Task" && !b.iter().any(|x| has_task(&c, x, true))));
        for (sp, t) in &c.task_exprs {
            if has_task(&c, t, false) && !matches!(c.resolve(t), Type::Con(n, _) if n == "Fn") && !list_of_tasks(t) {
                return Err(terr(*sp, format!("a task can't be stored in another value (this is {}): wait for it in the function that spawned it", c.show(t))));
            }
        }
        for (sp, v, t) in &c.lam_caps {
            if has_task(&c, t, true) {
                return Err(terr(*sp, format!("a lambda can't capture the task `{}`: wait for it in the function that spawned it", v)));
            }
        }
        // the isolation rules (29): what a task may hold, so that tasks can't race
        let mut moved = Vec::new();
        for (sp, v, t) in &c.spawn_caps {
            match c.task_reach(t, &mut vec![]) {
                Reach::Forbidden(w) if v.starts_with("#x") => {
                    return Err(terr(*sp, format!("an argument of this async call holds {}: an async function runs as a task alongside the rest of the program, so its arguments can be data, a Net (`net(sys)`), or a connection or line reader it takes over, not other authority", w)));
                }
                Reach::Forbidden(w) => {
                    return Err(terr(*sp, format!("a task can't use `{}`, which holds {}: tasks run alongside the rest of the program, so they get data, a Net (`net(sys)`), or a connection or line reader of their own, not other authority", v, w)));
                }
                Reach::Moved => moved.push((*sp, v.clone())),
                Reach::Free => {}
            }
        }
        if !moved.is_empty() {
            let types: HashMap<usize, Type> = c.rec_exprs.iter().map(|(a, t)| (*a, t.clone())).collect();
            let movable = |e: &Expr| types.get(&addr(e)).map_or(false, |t| matches!(c.task_reach(t, &mut vec![]), Reach::Moved));
            crate::isolation::check_moves(prog, &moved, &movable)?;
        }
    }
    let ctors = c.ctors.iter().map(|(k, v)| (k.clone(), (v.adt.clone(), v.fields.len()))).collect();
    let mut info = TypeInfo::default();
    info.contracts = prog.items.iter().any(|i| matches!(i, Item::Fn(f) if !f.contracts.is_empty()));
    info.float_recs = c.float_recs.iter().map(|(_, k, n)| (k.clone(), *n)).collect();
    for (a, t) in &c.rec_exprs {
        info.exprs.insert(*a, c.repr(t));
        if let Type::Con(n, _) = c.resolve(t) {
            if n == "List" {
                info.list_exprs.insert(*a);
            }
            if matches!(n.as_str(), "Str" | "List" | "Map" | "Set" | "Sys" | "Dir" | "Py" | "Lines" | "Conn" | "Net" | "DbHandle" | "ListenHandle") || c.adts.contains_key(&n) {
                info.heap_exprs.insert(*a);
            }
        }
    }
    for (a, t) in &c.rec_binds {
        info.binds.insert(*a, c.repr(t));
    }
    for (a, t) in &c.rec_params {
        info.params.insert(*a, c.repr(t));
    }
    for (a, t) in &c.rec_lam {
        info.lam_params.insert(*a, c.repr(t));
    }
    for (a, k) in &c.iters {
        info.iters.insert(*a, k);
    }
    for (a, t) in &c.for_iters {
        match c.resolve(t) {
            Type::Con(n, _) if n == "Gen" => {
                info.gen_fors.insert(*a);
            }
            Type::Var(_) => {
                info.poly_fors.insert(*a);
            }
            _ => {}
        }
    }
    for (a, t) in &c.rec_index {
        if matches!(c.resolve(t), Type::Con(n, _) if n == "Map") {
            info.map_index.insert(*a);
        }
    }
    for (a, k) in &c.tries {
        info.tries.insert(*a, k);
    }
    info.repeats.extend(c.repeats.iter().copied());
    info.tuple_parts.extend(c.tuple_parts.iter().copied());
    info.floor_div = c.floor_div;
    for (a, adt) in &c.records {
        info.records.insert(*a, adt.clone());
    }
    for (a, t, m) in &c.rec_devirt {
        if let Type::Con(h, _) = c.resolve(t) {
            let tr = &c.methods[m].0;
            if c.impls.contains_key(&(tr.clone(), h.clone())) {
                info.devirt.insert(*a, format!("{}@{}", m, h));
            }
        }
    }
    // worth specializing: generic functions whose type variables carry trait requirements
    let mut worthy: HashSet<String> = HashSet::new();
    for f in fns.iter() {
        let sch = &c.globals[&f.name];
        let impl_preds = match &f.origin {
            FnOrigin::Impl { trait_name, head } => !c.impls[&(trait_name.clone(), head.clone())].preds.is_empty(),
            _ => false,
        };
        if !sch.vars.is_empty() && (!sch.preds.is_empty() || impl_preds) {
            worthy.insert(f.name.clone());
        }
    }
    for (a, t, n) in &c.rec_inst {
        let target = if c.methods.contains_key(n) {
            match info.devirt.get(a) {
                Some(d) => d.clone(),
                None => continue,
            }
        } else {
            n.clone()
        };
        if !worthy.contains(&target) {
            continue;
        }
        if let Type::Con(f, args) = c.resolve(t) {
            if f == "Fn" {
                let tes: Option<Vec<TypeExpr>> = args.iter().map(|x| to_type_expr(&c.resolve(x))).collect();
                if let Some(mut tes) = tes {
                    let ret = tes.pop().unwrap();
                    info.inst.insert(*a, (target, tes, ret));
                }
            }
        }
    }
    for (a, t) in &c.rec_pats {
        info.pats.insert(*a, c.repr(t));
    }
    for (n, t) in &c.rec_fns {
        let r = match c.resolve(t) {
            Type::Con(f, args) if f == "Fn" => c.repr(args.last().unwrap()),
            _ => Repr::Any,
        };
        info.fn_ret.insert(n.clone(), r);
    }
    let locals = c.local_tys.iter().map(|(sp, n, t)| (*sp, n.clone(), c.show(t))).collect();
    let module_schemes = fns
        .iter()
        .filter(|f| reusable(f))
        .filter_map(|f| c.globals.get(&f.name).map(|s| (f.name.clone(), Scheme { vars: s.vars.clone(), ty: c.resolve(&s.ty), preds: s.preds.iter().map(|(t, n)| (c.resolve(t), n.clone())).collect() })))
        .collect();
    Ok(Checked { fn_types, authority, ctors, info, locals, module_schemes })
}

/// The `Iter` requirement for `for x in c`: `c` is a List, Map, Set or Gen whose elements are `x`.
/// It relates two types, so it is carried as one: `#Iter[c, x]`.
fn iter_req(c: &Type, x: &Type) -> Type {
    Type::Con("#Iter".into(), Rc::new(vec![c.clone(), x.clone()]))
}

/// Does the program name `n` anywhere (cheap pre-check for features with extra rules)?
/// Every name a program's functions use (variables, called functions, constructors in patterns):
/// one walk, for the passes that ask about many names
pub fn names_used(prog: &Program) -> HashSet<String> {
    let mut out = HashSet::new();
    fn pat(p: &Pattern, out: &mut HashSet<String>) {
        match p {
            Pattern::Ctor(c, ps, _) => {
                out.insert(c.clone());
                ps.iter().for_each(|q| pat(q, out));
            }
            Pattern::CtorNamed(c, ps, _) => {
                out.insert(c.clone());
                ps.iter().for_each(|(_, q)| pat(q, out));
            }
            _ => {}
        }
    }
    for i in &prog.items {
        if let Item::Fn(f) = i {
            crate::isolation::visit_block(&f.body, &mut |e: &Expr| match &e.kind {
                ExprKind::Var(v) => {
                    out.insert(v.clone());
                }
                ExprKind::Match(_, arms) => arms.iter().for_each(|a| pat(&a.pattern, &mut out)),
                _ => {}
            });
        }
    }
    out
}

pub fn mentions(prog: &Program, n: &str) -> bool {
    fn e(x: &Expr, n: &str) -> bool {
        match &x.kind {
            ExprKind::Var(v) => v == n,
            ExprKind::List(xs) => xs.iter().any(|y| e(y, n)),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => e(a, n) || e(b, n),
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => e(a, n),
            ExprKind::Call(f, xs) => e(f, n) || xs.iter().any(|y| e(y, n)),
            ExprKind::If(br, els) => br.iter().any(|(c, b)| e(c, n) || bl(b, n)) || els.as_ref().map_or(false, |b| bl(b, n)),
            ExprKind::Match(s, arms) => e(s, n) || arms.iter().any(|a| pat(&a.pattern, n) || bl(&a.body, n)),
            ExprKind::Lambda(_, b) => e(b, n),
            ExprKind::Map(ps) => ps.iter().any(|(k, v)| e(k, n) || e(v, n)),
            ExprKind::With(a, fs) => e(a, n) || fs.iter().any(|(_, y)| e(y, n)),
            ExprKind::CallNamed(f, xs) => e(f, n) || xs.iter().any(|(_, y)| e(y, n)),
            _ => false,
        }
    }
    fn pat(p: &Pattern, n: &str) -> bool {
        match p {
            Pattern::Ctor(c, ps, _) => c == n || ps.iter().any(|q| pat(q, n)),
            Pattern::CtorNamed(c, ps, _) => c == n || ps.iter().any(|(_, q)| pat(q, n)),
            _ => false,
        }
    }
    fn bl(b: &Block, n: &str) -> bool {
        b.iter().any(|s| match s {
            Stmt::Let { value, .. } => e(value, n),
            Stmt::Assign { index, value, .. } => e(value, n) || index.as_ref().map_or(false, |i| e(i, n)),
            Stmt::While { cond, body, .. } => e(cond, n) || bl(body, n),
            Stmt::For { iter, body, .. } => e(iter, n) || bl(body, n),
            Stmt::Return { value, .. } => value.as_ref().map_or(false, |v| e(v, n)),
            Stmt::Break { .. } | Stmt::Continue { .. } => false,
            Stmt::Expr(x) => e(x, n),
        })
    }
    prog.items.iter().any(|i| matches!(i, Item::Fn(f) if bl(&f.body, n)))
}
