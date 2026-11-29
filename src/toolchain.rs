//! Finding a C compiler (M0 P2).
//!
//! Native builds need Clang or GCC (the generated C uses GNU extensions both share; MSVC's `cl`
//! can't compile it). The search, first match wins:
//!
//! 1. `$CC`, if set (used as given);
//! 2. on the `PATH`: `cc`, `clang`, `gcc` (Windows: `clang`, `gcc`);
//! 3. Windows only: the Clang that the Visual Studio installer puts under
//!    `VC\Tools\Llvm\<arch>\bin` (found with `vswhere`, then the usual install folders), and the
//!    LLVM installer's `C:\Program Files\LLVM\bin`.
//!
//! `trine toolchain` prints what was found, or how to install one.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct Toolchain {
    /// the compiler to run
    pub cc: PathBuf,
    /// how it was found (for `trine toolchain`)
    pub found_by: &'static str,
}

fn works(cc: &Path) -> bool {
    Command::new(cc).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

/// The C compiler for native builds (searched once per process).
pub fn find() -> Option<&'static Toolchain> {
    static T: std::sync::OnceLock<Option<Toolchain>> = std::sync::OnceLock::new();
    T.get_or_init(search).as_ref()
}

fn search() -> Option<Toolchain> {
    if let Some(cc) = std::env::var_os("CC").filter(|c| !c.is_empty()) {
        let cc = PathBuf::from(cc);
        return works(&cc).then_some(Toolchain { cc, found_by: "$CC" });
    }
    let names: &[&str] = if cfg!(windows) { &["clang", "gcc"] } else { &["cc", "clang", "gcc"] };
    for n in names {
        let cc = PathBuf::from(n);
        if works(&cc) {
            return Some(Toolchain { cc, found_by: "PATH" });
        }
    }
    #[cfg(windows)]
    for cc in windows_candidates() {
        if works(&cc) {
            return Some(Toolchain { cc, found_by: "Visual Studio / LLVM install" });
        }
    }
    None
}

#[cfg(windows)]
fn windows_candidates() -> Vec<PathBuf> {
    let arch = if cfg!(target_arch = "aarch64") { "ARM64" } else { "x64" };
    let mut roots: Vec<PathBuf> = Vec::new();
    let pf86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let vswhere = pf86.join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    if let Ok(o) = Command::new(&vswhere).args(["-all", "-products", "*", "-property", "installationPath"]).output() {
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            if !l.trim().is_empty() {
                roots.push(PathBuf::from(l.trim()));
            }
        }
    }
    for base in [&pf, &pf86] {
        for year in ["2022", "2019"] {
            for ed in ["BuildTools", "Community", "Professional", "Enterprise"] {
                roots.push(base.join("Microsoft Visual Studio").join(year).join(ed));
            }
        }
    }
    let mut v: Vec<PathBuf> = roots.iter().map(|r| r.join("VC").join("Tools").join("Llvm").join(arch).join("bin").join("clang.exe")).collect();
    v.push(pf.join(r"LLVM\bin\clang.exe"));
    v
}

/// The message when no compiler was found.
pub fn missing() -> String {
    if cfg!(windows) {
        "no C compiler found: native builds need Clang. Install it with\n  winget install LLVM.LLVM\nor add \"C++ Clang tools for Windows\" in the Visual Studio Installer (or set CC)".into()
    } else if cfg!(target_os = "macos") {
        "no C compiler found: native builds need Clang. Install it with\n  xcode-select --install\n(or set CC)".into()
    } else {
        "no C compiler found: native builds need Clang or GCC (for example `sudo apt install clang`, or set CC)".into()
    }
}

/// Link flags for the target (the C library's math and threads live in libc on Windows and macOS).
pub fn link_flags() -> &'static [&'static str] {
    if cfg!(windows) {
        &[]
    } else if cfg!(target_os = "macos") {
        &["-lm"]
    } else {
        &["-lm", "-lpthread"]
    }
}

/// `trine toolchain`: what native builds will use. Exit status 1 when there is nothing.
pub fn report() -> i32 {
    match find() {
        Some(t) => {
            let v = Command::new(&t.cc).arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string()).unwrap_or_default();
            println!("C compiler: {} (found by {})", t.cc.display(), t.found_by);
            println!("version:    {}", v);
            println!("target:     {}-{}", std::env::consts::ARCH, std::env::consts::OS);
            0
        }
        None => {
            eprintln!("{}", missing());
            1
        }
    }
}
