//! Memory for the interpreter and the VM (#10): every allocation of the process goes through
//! this allocator, which counts the bytes in use. With `--max-mem` (or `--untrusted`'s preset), a
//! program that grows past the limit stops with the same error native code gives; and a failed
//! allocation is reported as "out of memory" (exit 1, as native code does) instead of the
//! process aborting with Rust's own message.
//!
//! The limit counts what the program allocates after it starts: counting begins when the limit
//! is set, so the compiler's own data (parsed, checked and lowered program) isn't included, and
//! without a limit nothing is counted at all (one shared counter updated by every allocation of
//! every thread slowed the multi-threaded fuzzer almost threefold). Nothing here may allocate:
//! the messages are written out in advance, when the limit is set.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering::Relaxed};
use std::sync::OnceLock;

pub struct Cap;

/// bytes allocated (net) since the limit was set; frees of older memory can make it negative
static LIVE: AtomicIsize = AtomicIsize::new(0);
/// bytes the program may hold; negative: no limit (and no counting)
static LIMIT: AtomicIsize = AtomicIsize::new(-1);
/// set once a limit is hit, so the report can't recurse
static STOPPING: AtomicUsize = AtomicUsize::new(0);
/// what to say when the limit set by `compiling` is reached (while COMPILING is 1)
static COMPILE_MESSAGE: OnceLock<Vec<u8>> = OnceLock::new();
static COMPILING: AtomicUsize = AtomicUsize::new(0);
static MESSAGES: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();

#[global_allocator]
static GLOBAL: Cap = Cap;

fn stop(which: usize) -> ! {
    if STOPPING.swap(1, Relaxed) == 0 {
        use std::io::Write;
        let (limit, oom) = match MESSAGES.get() {
            Some((l, o)) => (l.as_slice(), o.as_slice()),
            None => (&b"runtime error: memory limit reached\n"[..], &b"out of memory\n"[..]),
        };
        let limit = match COMPILE_MESSAGE.get() {
            Some(m) if COMPILING.load(Relaxed) == 1 => m.as_slice(),
            _ => limit,
        };
        let _ = std::io::stderr().write_all(if which == 0 { limit } else { oom });
    }
    std::process::exit(1)
}

fn grow(by: usize) {
    let limit = LIMIT.load(Relaxed);
    if limit >= 0 && LIVE.fetch_add(by as isize, Relaxed) + by as isize > limit && STOPPING.load(Relaxed) == 0 {
        stop(0);
    }
}

fn shrink(by: usize) {
    if LIMIT.load(Relaxed) >= 0 {
        LIVE.fetch_sub(by as isize, Relaxed);
    }
}

unsafe impl GlobalAlloc for Cap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        grow(l.size());
        let p = unsafe { System.alloc(l) };
        if p.is_null() {
            stop(1);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        grow(l.size());
        let p = unsafe { System.alloc_zeroed(l) };
        if p.is_null() {
            stop(1);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        shrink(l.size());
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if new > l.size() {
            grow(new - l.size());
        } else {
            shrink(l.size() - new);
        }
        let q = unsafe { System.realloc(p, l, new) };
        if q.is_null() {
            stop(1);
        }
        q
    }
}

/// A collection too large to allocate at all (more bytes than memory can address): reported as
/// running out of memory, as native code does, instead of Rust's "capacity overflow" panic
pub fn out_of_memory() -> ! {
    stop(1)
}

/// Cap what the program run from `path` may allocate from now on at `bytes` (as native code's
/// `--max-mem`); messages name the file as native code's do.
pub fn limit(bytes: u64, path: &str) {
    let _ = MESSAGES.set((
        format!("{}: runtime error: memory limit reached (--max-mem={})\n", path, bytes).into_bytes(),
        format!("{}: runtime error: out of memory\n", path).into_bytes(),
    ));
    eprint!(""); // stderr ready before any report (nothing may allocate then)
    COMPILING.store(0, Relaxed);
    LIVE.store(0, Relaxed);
    LIMIT.store(bytes.min(isize::MAX as u64) as isize, Relaxed);
}

/// With a memory limit, what compiling the program may allocate is capped too (a small program can
/// need any amount): at the same limit, but at least COMPILE_MIN, which real programs stay well
/// under. `limit` takes over when the program starts.
pub const COMPILE_MIN: u64 = 512 << 20;

pub fn compiling(bytes: u64, path: &str) {
    let bytes = bytes.max(COMPILE_MIN);
    let _ = COMPILE_MESSAGE.set(format!("{}: error: compiling the program reached the memory limit ({} bytes)\n", path, bytes).into_bytes());
    eprint!("");
    COMPILING.store(1, Relaxed);
    LIVE.store(0, Relaxed);
    LIMIT.store(bytes.min(isize::MAX as u64) as isize, Relaxed);
}

/// Without a limit, a failed allocation still reports "out of memory" naming the file.
pub fn name(path: &str) {
    let _ = MESSAGES.set((
        format!("{}: runtime error: memory limit reached\n", path).into_bytes(),
        format!("{}: runtime error: out of memory\n", path).into_bytes(),
    ));
}
