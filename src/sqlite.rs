//! The database (docs/DATABASE.md): the system's own SQLite, loaded when a program first opens a
//! database. `runtime/rt_sqlite.h` is the same for native code: the same calls, limits and messages.
//!
//! A database is a file in a `Dir`, and SQLite is kept to it: no second database can be attached
//! (which is also what `vacuum into` needs), and an authorizer refuses `attach`, `pragma`, loading
//! extensions and tables backed by anything but the database.

#[cfg(any(unix, windows))]
pub use real::*;

/// An answer: rows changed, column names, then every cell in order: its kind (0 null, 1 Int, 2 Float,
/// 3 Str), and the values of each kind
#[derive(Default)]
pub struct Answer {
    pub changed: i64,
    pub names: Vec<String>,
    pub kinds: Vec<i64>,
    pub ints: Vec<i64>,
    pub floats: Vec<f64>,
    pub strs: Vec<String>,
}

#[cfg(not(any(unix, windows)))]
pub struct Database;
#[cfg(not(any(unix, windows)))]
impl Database {
    pub fn open(_: &std::path::Path, _: &str, _: bool) -> Result<Database, String> {
        Err("databases aren't available in WebAssembly".into())
    }
    pub fn run(&self, _: &str, _: &[i64], _: &[i64], _: &[f64], _: &[String]) -> Result<Answer, String> {
        Err("databases aren't available in WebAssembly".into())
    }
}
#[cfg(not(any(unix, windows)))]
pub fn undo_unfinished() {}

#[cfg(any(unix, windows))]
mod real {
    use super::Answer;
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::path::Path;
    use std::sync::OnceLock;

    type P = *mut c_void;
    type Auth = extern "C" fn(P, c_int, *const c_char, *const c_char, *const c_char, *const c_char) -> c_int;

    macro_rules! api {
        ($($name:ident: fn($($a:ty),*) -> $r:ty;)*) => {
            struct Api { $($name: unsafe extern "C" fn($($a),*) -> $r,)* }
            impl Api {
                fn load(find: impl Fn(&str) -> Option<usize>) -> Option<Api> {
                    // SAFETY: each is the documented signature of sqlite3_<name>
                    Some(Api { $($name: unsafe { std::mem::transmute::<usize, unsafe extern "C" fn($($a),*) -> $r>(find(concat!("sqlite3_", stringify!($name)))?) },)* })
                }
            }
        };
    }
    api! {
        open_v2: fn(*const c_char, *mut P, c_int, *const c_char) -> c_int;
        close: fn(P) -> c_int;
        limit: fn(P, c_int, c_int) -> c_int;
        set_authorizer: fn(P, Option<Auth>, P) -> c_int;
        busy_timeout: fn(P, c_int) -> c_int;
        prepare_v2: fn(P, *const c_char, c_int, *mut P, *mut *const c_char) -> c_int;
        finalize: fn(P) -> c_int;
        step: fn(P) -> c_int;
        errmsg: fn(P) -> *const c_char;
        changes: fn(P) -> c_int;
        get_autocommit: fn(P) -> c_int;
        total_changes: fn(P) -> c_int;
        bind_parameter_count: fn(P) -> c_int;
        bind_null: fn(P, c_int) -> c_int;
        bind_int64: fn(P, c_int, i64) -> c_int;
        bind_double: fn(P, c_int, f64) -> c_int;
        bind_text: fn(P, c_int, *const c_char, c_int, isize) -> c_int;
        column_count: fn(P) -> c_int;
        column_name: fn(P, c_int) -> *const c_char;
        column_type: fn(P, c_int) -> c_int;
        column_int64: fn(P, c_int) -> i64;
        column_double: fn(P, c_int) -> f64;
        column_text: fn(P, c_int) -> *const c_char;
        column_bytes: fn(P, c_int) -> c_int;
    }

    /// The system's SQLite, from the system's own folders only: a library beside the program must
    /// never be loaded instead of it
    fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            #[cfg(windows)]
            let files = ["winsqlite3.dll".to_string()];
            #[cfg(target_os = "macos")]
            let files = ["/usr/lib/libsqlite3.dylib".to_string()];
            #[cfg(all(unix, not(target_os = "macos")))]
            let files: Vec<String> = ["/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/lib/x86_64-linux-gnu", "/lib/aarch64-linux-gnu", "/usr/lib64", "/lib64", "/usr/lib", "/lib", "/usr/local/lib"].iter().map(|d| format!("{}/libsqlite3.so.0", d)).collect();
            files.iter().find_map(|f| crate::ffi::system_library(f)).and_then(|h| Api::load(|n| crate::ffi::symbol(h, n)))
        })
        .as_ref()
    }

    extern "C" fn authorize(_: P, action: c_int, a: *const c_char, b: *const c_char, _: *const c_char, _: *const c_char) -> c_int {
        let is = |p: *const c_char, names: &[&str]| !p.is_null() && names.iter().any(|n| unsafe { CStr::from_ptr(p) }.to_bytes().eq_ignore_ascii_case(n.as_bytes()));
        let _ = a;
        match action {
            24 | 25 | 19 => 1,                                                   // attach, detach, pragma
            31 if is(b, &["load_extension", "readfile", "writefile", "edit"]) => 1, // functions
            29 if !is(b, &["fts4", "fts5", "rtree"]) => 1,                       // create virtual table
            _ => 0,
        }
    }

    thread_local! { static OPEN: std::cell::RefCell<Vec<P>> = const { std::cell::RefCell::new(Vec::new()) }; }

    const REFUSED: &str = "Trine's databases don't allow this: `attach`, `pragma`, `vacuum into`, extensions and tables outside the file are refused";

    pub struct Database(P);

    impl Drop for Database {
        fn drop(&mut self) {
            OPEN.with(|o| o.borrow_mut().retain(|p| *p != self.0));
            if let Some(a) = api() {
                unsafe { (a.close)(self.0) };
            }
        }
    }

    /// After a failure that didn't end the program: changes that were never finished are undone
    pub fn undo_unfinished() {
        let Some(all) = OPEN.with(|o| (!o.borrow().is_empty()).then(|| o.borrow().clone())) else { return };
        for p in all {
            let a = api().unwrap();
            if unsafe { (a.get_autocommit)(p) } == 0 {
                exec(a, p, "rollback");
            }
        }
    }

    fn exec(a: &Api, db: P, sql: &str) -> c_int {
        let mut st: P = std::ptr::null_mut();
        unsafe {
            let mut r = (a.prepare_v2)(db, sql.as_ptr() as *const c_char, sql.len() as c_int, &mut st, std::ptr::null_mut());
            if r == 0 {
                loop {
                    r = (a.step)(st);
                    if r != 100 {
                        break;
                    }
                }
                (a.finalize)(st);
            }
            r
        }
    }

    impl Database {
        /// `path`: checked and inside the Dir; `name`: as the program wrote it
        pub fn open(path: &Path, name: &str, write: bool) -> Result<Database, String> {
            let a = api().ok_or("SQLite isn't installed on this system (on Linux, install the package libsqlite3-0 or sqlite-libs)")?;
            let c = CString::new(path.to_str().ok_or_else(|| format!("can't open '{}'", name))?).map_err(|_| format!("can't open '{}'", name))?;
            let mut db: P = std::ptr::null_mut();
            // READWRITE | CREATE, or READONLY; NOFOLLOW
            let r = unsafe { (a.open_v2)(c.as_ptr(), &mut db, if write { 6 } else { 1 } | 0x0100_0000, std::ptr::null()) };
            if r != 0 {
                if !db.is_null() {
                    unsafe { (a.close)(db) };
                }
                return Err(format!("can't open '{}'", name));
            }
            let d = Database(db);
            unsafe {
                (a.busy_timeout)(db, 5000);
                (a.limit)(db, 7, 0); // attached databases
            }
            for q in ["pragma foreign_keys = on", "pragma temp_store = memory", "pragma trusted_schema = off"] {
                exec(a, db, q);
            }
            // reads the file's first page: says now if it isn't a database
            let r = exec(a, db, "select count(*) from sqlite_master");
            if r != 101 {
                return Err(if r == 26 { format!("'{}' isn't a database", name) } else { format!("can't open '{}': {}", name, d.message(a)) });
            }
            unsafe { (a.set_authorizer)(db, Some(authorize), std::ptr::null_mut()) };
            OPEN.with(|o| o.borrow_mut().push(db));
            Ok(d)
        }

        fn message(&self, a: &Api) -> String {
            let m = unsafe { CStr::from_ptr((a.errmsg)(self.0)) }.to_string_lossy().into_owned();
            if m.starts_with("not authorized") || m == "authorization denied" {
                return REFUSED.into();
            }
            m
        }

        pub fn run(&self, sql: &str, kinds: &[i64], ints: &[i64], floats: &[f64], strs: &[String]) -> Result<Answer, String> {
            struct St<'a>(&'a Api, P);
            impl Drop for St<'_> {
                fn drop(&mut self) {
                    unsafe { (self.0.finalize)(self.1) };
                }
            }
            let a = api().unwrap();
            let too_big = || "the SQL or a value is too long".to_string();
            let mut st: P = std::ptr::null_mut();
            let mut tail: *const c_char = std::ptr::null();
            let (start, n) = (sql.as_ptr() as *const c_char, c_int::try_from(sql.len()).map_err(|_| too_big())?);
            if unsafe { (a.prepare_v2)(self.0, start, n, &mut st, &mut tail) } != 0 {
                return Err(self.message(a));
            }
            if st.is_null() {
                return Err("there is no SQL statement here".into());
            }
            let st = St(a, st);
            let rest = sql.as_bytes().get(tail as usize - start as usize..).unwrap_or(b"");
            if rest.iter().any(|b| !b" \t\r\n\x0b\x0c".contains(b)) {
                return Err("one SQL statement at a time".into());
            }
            let want = unsafe { (a.bind_parameter_count)(st.1) } as usize;
            if want != kinds.len() {
                return Err(format!("the SQL has {} `?` and was given {} value{}", want, kinds.len(), if kinds.len() == 1 { "" } else { "s" }));
            }
            let (mut i, mut f, mut s) = (ints.iter(), floats.iter(), strs.iter());
            for (k, kind) in kinds.iter().enumerate() {
                let at = k as c_int + 1;
                let r = unsafe {
                    match kind {
                        1 => (a.bind_int64)(st.1, at, *i.next().unwrap()),
                        2 => (a.bind_double)(st.1, at, *f.next().unwrap()),
                        3 => {
                            let t = s.next().unwrap();
                            (a.bind_text)(st.1, at, t.as_ptr() as *const c_char, c_int::try_from(t.len()).map_err(|_| too_big())?, -1) // (copied)
                        }
                        _ => (a.bind_null)(st.1, at),
                    }
                };
                if r != 0 {
                    return Err(self.message(a));
                }
            }
            let before = unsafe { (a.total_changes)(self.0) };
            let mut out = Answer::default();
            let cols = unsafe { (a.column_count)(st.1) };
            for c in 0..cols {
                out.names.push(unsafe { CStr::from_ptr((a.column_name)(st.1, c)) }.to_string_lossy().into_owned());
            }
            loop {
                match unsafe { (a.step)(st.1) } {
                    101 => break,
                    100 => {}
                    _ => return Err(self.message(a)),
                }
                for c in 0..cols {
                    unsafe {
                        match (a.column_type)(st.1, c) {
                            1 => {
                                out.kinds.push(1);
                                out.ints.push((a.column_int64)(st.1, c));
                            }
                            2 => {
                                out.kinds.push(2);
                                out.floats.push((a.column_double)(st.1, c));
                            }
                            3 => {
                                out.kinds.push(3);
                                let p = (a.column_text)(st.1, c) as *const u8;
                                let n = (a.column_bytes)(st.1, c) as usize;
                                out.strs.push(if n == 0 { String::new() } else { String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).into_owned() });
                            }
                            4 => return Err(format!("the column '{}' holds binary data, which Trine can't read as text", out.names[c as usize])),
                            _ => out.kinds.push(0),
                        }
                    }
                }
            }
            if unsafe { (a.total_changes)(self.0) } != before {
                out.changed = unsafe { (a.changes)(self.0) } as i64;
            }
            Ok(out)
        }
    }
}
