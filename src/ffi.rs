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
//! The symbol must exist at compile time. C code is outside Trine's safety guarantees, so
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

pub fn is_pure(symbol: &str) -> bool {
    PURE.contains(&symbol)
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
                let h = unsafe { LoadLibraryA(c.as_ptr()) };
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
    is_pure(symbol).then_some(1)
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
}

pub fn parse_sig(s: &str) -> Option<Sig<'_>> {
    let mut it = s.split(':');
    let symbol = it.next()?;
    let params = it.next()?.as_bytes();
    let ret = *it.next()?.as_bytes().first()?;
    Some(Sig { symbol, params, ret })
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
        _ => "void",
    }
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
    let addr = lookup(s.symbol).ok_or_else(|| format!("C function `{}` not found", s.symbol))?;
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
