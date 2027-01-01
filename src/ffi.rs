//! `extern fn` (36a): calling C functions on numbers.
//!
//! `extern fn hypot(x: Float, y: Float) -> Float` declares a C function by its symbol. Parameters
//! and the result must be Int (C `int64_t`/`long`), Float (C `double`) or Bool (C `int`, nonzero
//! = true); the result may also be Unit (C `void`). The parser turns the declaration into a
//! function whose body is `#extern("hypot:ff:f", x, y)`, so every later pass sees an ordinary
//! function; only the call itself is new:
//!
//! - native code declares the symbol under a private name (`__asm__("hypot")`) and calls it;
//! - the interpreter and VM look it up in the running process (libc and libm: `dlsym` on Unix,
//!   `GetProcAddress` over the C runtime DLLs on Windows) and call it through a pointer. On the
//!   System V and arm64 ABIs integer and floating-point arguments travel in separate register
//!   files, so one pointer type with 6 integer and 6 floating-point slots fits every signature: the
//!   callee reads the registers it expects and ignores the rest. The Windows x64 ABI assigns
//!   registers by position instead, so there each type pattern has its own call (`ffi_win.rs`).
//!
//! An extern function takes at most 6 parameters, on every platform.
//!
//! The symbol must exist at compile time; a function of a named library (`extern "z" fn`) is looked
//! up only with `--allow-c`, because loading a library runs its code. C code is outside Trine's safety guarantees, so
//! `trine caps` lists every extern function.

#[cfg(any(unix, windows))]
use std::ffi::{c_void, CString};
#[cfg(any(unix, windows))]
use std::os::raw::c_char;

#[cfg(unix)]
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlopen(file: *const c_char, mode: i32) -> *mut c_void;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(file: *const c_char) -> *mut c_void;
    fn LoadLibraryExA(file: *const c_char, reserved: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// libm, opened once (the Trine binary itself may not link it)
#[cfg(unix)]
fn libm() -> *mut c_void {
    static H: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *H.get_or_init(|| {
        for name in ["libm.so.6", "libm.so", "libm.dylib"] {
            let c = CString::new(name).unwrap();
            let h = unsafe { dlopen(c.as_ptr(), 1 /* RTLD_LAZY */) };
            if !h.is_null() {
                return h as usize;
            }
        }
        0
    }) as *mut c_void
}

/// C math functions that only compute (no state, no I/O): callable without `--allow-c`. Any other
/// symbol could reach the outside world (`kill`, `exit`, `sleep`...), so calling it needs the
/// `--allow-c` grant at run time, and `trine caps` lists it.
pub const PURE: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "exp", "exp2", "expm1", "log", "log2",
    "log10", "log1p", "pow", "sqrt", "cbrt", "hypot", "erf", "erfc", "tgamma", "lgamma", "floor", "ceil", "round", "trunc", "rint", "nearbyint", "fmod",
    "remainder", "fmin", "fmax", "fdim", "fabs", "copysign", "nextafter", "ldexp", "scalbn", "fma", "labs", "llabs", "lround", "llround", "lrint", "llrint", "j0", "j1",
    "jn", "y0", "y1", "yn",
];

/// Only as the C library's or libm's own: another library's `pow` is that library's code.
pub fn is_pure(symbol: &str, lib: Option<&str>) -> bool {
    lib.is_none() && PURE.contains(&symbol)
}

/// The most parameters an extern function may take (the same on every platform).
pub const MAX_ARGS: usize = 6;

/// The C runtime DLLs searched on Windows, in order (the Universal CRT, then the old one).
#[cfg(windows)]
fn crt_dlls() -> &'static [usize] {
    static H: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
    H.get_or_init(|| {
        ["ucrtbase.dll", "msvcrt.dll"]
            .iter()
            .filter_map(|n| {
                let c = CString::new(*n).unwrap();
                // (from the system's folder only, never the current one)
                let h = unsafe { LoadLibraryExA(c.as_ptr(), std::ptr::null_mut(), 0x800 /* LOAD_LIBRARY_SEARCH_SYSTEM32 */) };
                (!h.is_null()).then_some(h as usize)
            })
            .collect()
    })
}

/// The address of a C function in the running process (libc, libm), if there is one.
#[cfg(windows)]
pub fn lookup(symbol: &str) -> Option<usize> {
    lookup_named(symbol).map(|(p, _)| p)
}

/// Windows: the address and the exported name. The Microsoft C runtime spells some POSIX
/// functions with a leading underscore (`_j0`, `_getpid`).
#[cfg(windows)]
fn lookup_named(symbol: &str) -> Option<(usize, String)> {
    for name in [symbol.to_string(), format!("_{}", symbol)] {
        let c = CString::new(name.clone()).ok()?;
        for &h in crt_dlls() {
            let p = unsafe { GetProcAddress(h as *mut c_void, c.as_ptr()) };
            if !p.is_null() {
                return Some((p as usize, name));
            }
        }
    }
    None
}

/// The name native code links against for `symbol`.
pub fn c_name(symbol: &str) -> String {
    #[cfg(windows)]
    if let Some((_, n)) = lookup_named(symbol) {
        return n;
    }
    symbol.to_string()
}

/// WebAssembly (the playground): only the allowlisted math functions, linked statically
/// (`ffi_wasm.rs`); an address is never used there.
#[cfg(not(any(unix, windows)))]
pub fn lookup(symbol: &str) -> Option<usize> {
    is_pure(symbol, None).then_some(1)
}

/// One file of the system's own (sqlite.rs): on Windows a name looked for in System32 only, else a
/// full path. Never the current folder or the program's.
#[cfg(any(unix, windows))]
pub fn system_library(file: &str) -> Option<usize> {
    let c = CString::new(file).ok()?;
    #[cfg(unix)]
    let p = unsafe { dlopen(c.as_ptr(), 1 /* RTLD_LAZY */) };
    #[cfg(windows)]
    let p = unsafe { LoadLibraryExA(c.as_ptr(), std::ptr::null_mut(), 0x800 /* LOAD_LIBRARY_SEARCH_SYSTEM32 */) };
    (!p.is_null()).then_some(p as usize)
}

/// A function of an open library
#[cfg(any(unix, windows))]
pub fn symbol(library: usize, name: &str) -> Option<usize> {
    let c = CString::new(name).ok()?;
    #[cfg(unix)]
    let p = unsafe { dlsym(library as *mut c_void, c.as_ptr()) };
    #[cfg(windows)]
    let p = unsafe { GetProcAddress(library as *mut c_void, c.as_ptr()) };
    (!p.is_null()).then_some(p as usize)
}

/// A library's handle (`z` -> libz), opened once per process
#[cfg(any(unix, windows))]
fn library(lib: &str) -> Option<usize> {
    static OPEN: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());
    let mut open = OPEN.lock().unwrap();
    if let Some((_, h)) = open.iter().find(|(l, _)| l == lib) {
        return (*h != 0).then_some(*h);
    }
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{}.dll", lib), format!("lib{}.dll", lib), format!("{}1.dll", lib)]
    } else if cfg!(target_os = "macos") {
        vec![format!("lib{}.dylib", lib)]
    } else {
        // the versioned name first: it is what a native build loads at run time (`-lz` records
        // `libz.so.1`), which may be a different file from the development link `libz.so`
        vec![format!("lib{}.so.1", lib), format!("lib{}.so", lib), format!("lib{}.so.0", lib), format!("lib{}.so.2", lib), format!("lib{}.so.3", lib)]
    };
    let mut h = 0usize;
    for n in names {
        let c = CString::new(n).ok()?;
        #[cfg(unix)]
        let p = unsafe { dlopen(c.as_ptr(), 1 /* RTLD_LAZY */) };
        #[cfg(windows)]
        let p = unsafe { LoadLibraryA(c.as_ptr()) };
        if !p.is_null() {
            h = p as usize;
            break;
        }
    }
    open.push((lib.to_string(), h));
    (h != 0).then_some(h)
}

/// The address of `symbol` in library `lib` (36b), or in the C library and libm
pub fn lookup_in(symbol: &str, lib: Option<&str>) -> Option<usize> {
    #[cfg(any(unix, windows))]
    if let Some(l) = lib {
        let h = library(l)?;
        let c = CString::new(symbol).ok()?;
        #[cfg(unix)]
        let p = unsafe { dlsym(h as *mut c_void, c.as_ptr()) };
        #[cfg(windows)]
        let p = unsafe { GetProcAddress(h as *mut c_void, c.as_ptr()) };
        return (!p.is_null()).then_some(p as usize);
    }
    #[cfg(not(any(unix, windows)))]
    if lib.is_some() {
        return None;
    }
    lookup(symbol)
}

/// `available`, for a function of a named library. Loading a library runs its code, so without
/// `--allow-c` it isn't looked at: true here, and a call says it needs the permission.
pub fn available_in(symbol: &str, params: &str, ret: u8, lib: Option<&str>) -> bool {
    match lib {
        None => available(symbol, params, ret),
        Some(_) if !crate::sysio::grants().allow_c => true,
        Some(_) => lookup_in(symbol, lib).is_some(),
    }
}

/// The letter of an extern parameter's type (36b): `i` Int, `f` Float, `b` Bool, `s` Str
/// (const char *), `y` List[Int] as bytes (const uint8_t *), `Y` var List[Int] (uint8_t *, the
/// C function writes the bytes), `P` var Int (int64_t *)
pub fn param_letter(t: &crate::ast::TypeExpr, var: bool) -> Option<u8> {
    use crate::ast::TypeExpr::Named;
    match (t, var) {
        (Named(n, a), false) if a.is_empty() => match n.as_str() {
            "Str" => Some(b's'),
            n => type_letter(n, false),
        },
        (Named(n, a), _) if n == "List" && a.len() == 1 && matches!(&a[0], Named(m, b) if m == "Int" && b.is_empty()) => Some(if var { b'Y' } else { b'y' }),
        (Named(n, a), true) if n == "Int" && a.is_empty() => Some(b'P'),
        _ => None,
    }
}

/// The letter of an extern result's type: also `s` Str (a C string, copied) and `o` Option[Str]
/// (NULL is None)
pub fn result_letter(t: &crate::ast::TypeExpr) -> Option<u8> {
    use crate::ast::TypeExpr::Named;
    match t {
        Named(n, a) if n == "Str" && a.is_empty() => Some(b's'),
        Named(n, a) if n == "Option" && a.len() == 1 && matches!(&a[0], Named(m, b) if m == "Str" && b.is_empty()) => Some(b'o'),
        Named(n, a) if a.is_empty() => type_letter(n, true),
        _ => None,
    }
}

/// Does this signature pass pointers (into Trine memory, or C strings)? Then a call needs an
/// `unsafe:` block (36c).
pub fn takes_pointers(params: &[u8], ret: u8) -> bool {
    params.iter().any(|l| matches!(l, b's' | b'y' | b'Y' | b'P')) || matches!(ret, b's' | b'o')
}

/// Can `symbol` be called with this signature (parameter letters, result letter)?
pub fn available(symbol: &str, params: &str, ret: u8) -> bool {
    #[cfg(not(any(unix, windows)))]
    return crate::ffi_wasm::has(symbol, params, ret);
    #[cfg(any(unix, windows))]
    {
        let _ = (params, ret);
        lookup(symbol).is_some()
    }
}

/// The address of a C function in the running process (libc, libm), if there is one.
#[cfg(unix)]
pub fn lookup(symbol: &str) -> Option<usize> {
    let c = CString::new(symbol).ok()?;
    // RTLD_DEFAULT: the null handle on glibc and musl, -2 on macOS and the BSDs
    let default = if cfg!(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly")) { -2isize as *mut c_void } else { std::ptr::null_mut() };
    let mut p = unsafe { dlsym(default, c.as_ptr()) };
    if p.is_null() && !libm().is_null() {
        p = unsafe { dlsym(libm(), c.as_ptr()) };
    }
    if p.is_null() {
        None
    } else {
        Some(p as usize)
    }
}

/// A signature string: `symbol:params:result`, one letter per type (`i` Int, `f` Float,
/// `b` Bool, `v` Unit result).
pub struct Sig<'a> {
    pub symbol: &'a str,
    pub params: &'a [u8],
    pub ret: u8,
    /// the library (`z`), when not the C library or libm
    pub lib: Option<&'a str>,
}

pub fn parse_sig(s: &str) -> Option<Sig<'_>> {
    let mut it = s.split(':');
    let symbol = it.next()?;
    let params = it.next()?.as_bytes();
    let ret = *it.next()?.as_bytes().first()?;
    let lib = it.next();
    Some(Sig { symbol, params, ret, lib })
}

pub fn type_letter(t: &str, result: bool) -> Option<u8> {
    match t {
        "Int" => Some(b'i'),
        "Float" => Some(b'f'),
        "Bool" => Some(b'b'),
        "Unit" if result => Some(b'v'),
        _ => None,
    }
}

pub fn c_type(l: u8) -> &'static str {
    match l {
        b'i' => "int64_t",
        b'f' => "double",
        b'b' => "int",
        b's' => "const char *",
        b'o' => "const char *",
        b'y' => "const uint8_t *",
        b'Y' => "uint8_t *",
        b'P' => "int64_t *",
        _ => "void",
    }
}

/// An argument of an extern call (36b), as the interpreter and VM pass it
pub enum Arg {
    N(Num),
    /// a C string (copied, NUL-terminated)
    Str(std::ffi::CString),
    /// bytes the function reads
    Bytes(Vec<u8>),
    /// bytes the function writes (given back after the call)
    BytesMut(Vec<u8>),
    /// an Int the function writes (given back after the call)
    IntMut(i64),
}

/// The result of an extern call: the value, and the new contents of the `var` arguments
pub enum Out {
    N(Num),
    Str(Option<String>),
}

/// Guard bytes after every buffer handed to C: written over, they mean the function wrote past
/// the end of the buffer (a bug that would otherwise corrupt memory silently)
pub const GUARD: usize = 256;

#[cfg(any(unix, windows))]
pub fn call_args(sig: &str, args: &mut [Arg]) -> Result<Out, String> {
    let s = parse_sig(sig).ok_or("bad extern signature")?;
    if args.len() > MAX_ARGS {
        return Err("extern arguments are at most 6".into());
    }
    let addr = lookup_in(s.symbol, s.lib).ok_or_else(|| format!("C function `{}` not found", s.symbol))?;
    // buffers with guard bytes, then the words passed
    let mut bufs: Vec<Vec<u8>> = Vec::new();
    for a in args.iter() {
        if let Arg::Bytes(b) | Arg::BytesMut(b) = a {
            let mut v = b.clone();
            v.extend(std::iter::repeat_n(0xA5u8, GUARD));
            bufs.push(v);
        }
    }
    let mut nums = Vec::new();
    let mut bi = 0;
    for a in args.iter_mut() {
        nums.push(match a {
            Arg::N(n) => *n,
            Arg::Str(c) => Num::I(c.as_ptr() as i64),
            Arg::Bytes(_) | Arg::BytesMut(_) => {
                let p = bufs[bi].as_mut_ptr() as i64;
                bi += 1;
                Num::I(p)
            }
            Arg::IntMut(x) => Num::I(x as *mut i64 as i64),
        });
    }
    let float_ret = s.ret == b'f';
    let (v, f) = unsafe { raw_call(addr, &nums, float_ret) };
    // the buffers back, checked
    let mut bi = 0;
    for a in args.iter_mut() {
        if let Arg::Bytes(b) | Arg::BytesMut(b) = a {
            let buf = &bufs[bi];
            bi += 1;
            if buf[b.len()..].iter().any(|&g| g != 0xA5) {
                return Err(format!("the C function `{}` wrote past the end of a {}-byte buffer: memory may be corrupted", s.symbol, b.len()));
            }
            if let Arg::BytesMut(b) = a {
                let n = b.len();
                b.copy_from_slice(&buf[..n]);
            }
        }
    }
    Ok(match s.ret {
        b'f' => Out::N(Num::F(f)),
        b'i' => Out::N(Num::I(v)),
        b'b' => Out::N(Num::B(v as i32 != 0)),
        b's' | b'o' => {
            if v == 0 {
                Out::Str(None)
            } else {
                let c = unsafe { std::ffi::CStr::from_ptr(v as *const c_char) };
                Out::Str(Some(c.to_string_lossy().into_owned()))
            }
        }
        _ => Out::N(Num::Unit),
    })
}

#[cfg(not(any(unix, windows)))]
pub fn call_args(_sig: &str, _args: &mut [Arg]) -> Result<Out, String> {
    Err("C strings and buffers aren't available in WebAssembly".into())
}

#[derive(Clone, Copy, Debug)]
pub enum Num {
    I(i64),
    F(f64),
    B(bool),
    Unit,
}

#[cfg(unix)]
type IntFn = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, f64, f64, f64, f64, f64, f64) -> i64;
#[cfg(unix)]
type FloatFn = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, f64, f64, f64, f64, f64, f64) -> f64;

/// Call the C function described by `sig` (already checked by the parser) with `args`.
pub fn call(sig: &str, args: &[Num]) -> Result<Num, String> {
    let s = parse_sig(sig).ok_or("bad extern signature")?;
    if args.len() > MAX_ARGS || args.iter().any(|a| matches!(a, Num::Unit)) {
        return Err("extern arguments are at most 6 numbers".into());
    }
    dispatch(&s, args)
}

/// WebAssembly: the typed table.
#[cfg(not(any(unix, windows)))]
fn dispatch(s: &Sig<'_>, args: &[Num]) -> Result<Num, String> {
    let params = std::str::from_utf8(s.params).unwrap_or("");
    let r = crate::ffi_wasm::call(s.symbol, params, s.ret, args, false).ok_or_else(|| format!("C function `{}` not found", s.symbol))?;
    Ok(match (s.ret, r) {
        (b'b', Num::I(v)) => Num::B(v as i32 != 0),
        (b'v', _) => Num::Unit,
        (_, r) => r,
    })
}

/// Unix and Windows: through a function pointer.
#[cfg(any(unix, windows))]
fn dispatch(s: &Sig<'_>, args: &[Num]) -> Result<Num, String> {
    let addr = lookup_in(s.symbol, s.lib).ok_or_else(|| format!("C function `{}` not found", s.symbol))?;
    let (v, f) = unsafe { raw_call(addr, args, s.ret == b'f') };
    Ok(match s.ret {
        b'f' => Num::F(f),
        b'i' => Num::I(v),
        b'b' => Num::B(v as i32 != 0),
        _ => Num::Unit,
    })
}

/// The integer and floating-point results of calling `addr` (only the one the signature names
/// is meaningful).
#[cfg(unix)]
unsafe fn raw_call(addr: usize, args: &[Num], float_ret: bool) -> (i64, f64) {
    let (mut is, mut fs) = ([0i64; MAX_ARGS], [0f64; MAX_ARGS]);
    let (mut ni, mut nf) = (0, 0);
    for a in args {
        match *a {
            Num::I(x) => {
                is[ni] = x;
                ni += 1
            }
            Num::B(b) => {
                is[ni] = b as i64;
                ni += 1
            }
            Num::F(x) => {
                fs[nf] = x;
                nf += 1
            }
            Num::Unit => {}
        }
    }
    unsafe {
        if float_ret {
            let f: FloatFn = std::mem::transmute(addr);
            (0, f(is[0], is[1], is[2], is[3], is[4], is[5], fs[0], fs[1], fs[2], fs[3], fs[4], fs[5]))
        } else {
            let f: IntFn = std::mem::transmute(addr);
            (f(is[0], is[1], is[2], is[3], is[4], is[5], fs[0], fs[1], fs[2], fs[3], fs[4], fs[5]), 0.0)
        }
    }
}

#[cfg(windows)]
unsafe fn raw_call(addr: usize, args: &[Num], float_ret: bool) -> (i64, f64) {
    let words: Vec<crate::ffi_win::Word> = args
        .iter()
        .map(|a| match *a {
            Num::F(x) => crate::ffi_win::Word::F(x),
            Num::I(x) => crate::ffi_win::Word::I(x),
            Num::B(b) => crate::ffi_win::Word::I(b as i64),
            Num::Unit => crate::ffi_win::Word::I(0),
        })
        .collect();
    unsafe { crate::ffi_win::call(addr, &words, float_ret) }
}

pub fn supported_arch() -> bool {
    cfg!(any(target_arch = "x86_64", target_arch = "aarch64", target_family = "wasm"))
}
