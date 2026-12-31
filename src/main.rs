// REPL hooks (eval_expr, parse_expr_only, output capture) are kept for the next milestone.
#![allow(dead_code)]

mod ast;
mod bounds;
mod cgen;
mod collections;
mod error;
mod every;
mod fuzz;
mod graph;
mod hash;
mod help;
mod hygiene;
mod interp;
mod lastuse;
mod memcap;
mod ir;
mod irvm;
mod perceus;
mod runcache;
mod reach;
mod records;
mod sched;
mod serve;
mod sqlite;
mod sqltext;
mod sysio;
mod text;
mod ffi;
#[cfg(target_family = "wasm")]
mod ffi_wasm;
mod toolchain;
#[cfg(windows)]
mod ffi_win;
mod fixes;
mod fmt;
mod lint;
mod lsp;
mod repl;
mod modules;
mod packages;
mod asyncs;
mod isolation;
mod hints;
mod stack;
mod testing;
mod externs;
mod editions;
mod migrate;
mod consts;
mod contracts;
mod dap;
mod debug;
mod debug_cli;
mod lexer;
mod mono;
mod parser;
mod types;

use std::collections::{HashMap, HashSet};
use std::process::ExitCode;

const USAGE: &str = "\
trine — easy by default, safe by proof, fast by schedule (docs/CLI.md)

programs:
  trine run <file.tr> [-- args]    run (a cached native build if there is one, else the interpreter)
      --interp | --vm | --native [--debug]   choose the engine;  --stats: the cost lens
  trine check <file.tr>            type-check: every error, or each function's inferred type
  trine build <file.tr> [-o exe]   compile to a native executable
      --debug | --release | --pgo | --target T | --emit-c out.c
  trine test [files or dirs]       run the `test \"name\":` blocks  (--filter T, --interp, --native)
  trine debug <file.tr> [-- args]  run it step by step: breakpoints, variables  (--input=FILE: its input)
  trine repl                       interactive: definitions show their types, expressions their values
code:
  trine fmt <file.tr> [--check]    format the file and its project's modules
  trine lint <file.tr> [--strict]  warnings: unused names, `var` never reassigned
  trine fix <file.tr> [--apply]    the fixes for the first error (or apply them)
  trine doc <file.tr>              a Markdown reference with inferred types
  trine caps <file.tr>             what each function can reach in the outside world
  trine hints <file.tr>            where native code borrows, shares, may copy, checks bounds
  trine lsp                        the language server, on stdio
  trine dap                        the debugger for editors, on stdio
meaning and history:
  trine hash <file.tr>             the content hash of every definition
  trine store <file.tr>            record definitions in .trine/ and show what changed
  trine semdiff <old.tr> <new.tr>  what changed in meaning: renames, code, dependencies only
  trine migrate [path] [--to E] [--check]   move a package to an edition, proving nothing else changes
packages:
  trine new <dir>                  a package at the latest edition
  trine update [names...]          re-resolve git dependencies and rewrite trine.lock
  trine version                    the compiler's version and the editions it knows
  trine help [command or code]     more about a command, or what an error code means
internals (output not stable):
  trine ir <file.tr>  trine rc <file.tr>  trine bounds <file.tr>  trine tokens <file.tr>
  trine fuzz [--cases N] [--seed S] [--native]  trine toolchain

any command: --json (diagnostics as JSON lines, with codes and fixes)  --locked  --edition E
permissions (run): --allow-read=DIR --allow-write=DIR --allow-env[=NAMES] --allow-run --allow-net[=HOSTS] --allow-listen=PORT
                   --allow-python --allow-c
limits (run): --max-steps=N --max-time=SECONDS --max-mem=SIZE --max-output=SIZE
              --untrusted (30 s, 16M of output, 1G of memory unless given; refuses --allow-c,
              --allow-python and --allow-run without names)
";

/// `trine new dir`: a package at the latest edition, with a main file
fn new_package(dir: &str) -> Result<(), String> {
    let d = std::path::Path::new(dir);
    if d.join("trine.toml").exists() {
        return Err(format!("{} already has a trine.toml", d.display()));
    }
    std::fs::create_dir_all(d).map_err(|e| format!("can't create {}: {}", d.display(), e))?;
    let name: String = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "app".into()).chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    std::fs::write(d.join("trine.toml"), format!("[package]\nname = \"{}\"\nedition = \"{}\"\n\n[dependencies]\n", name, editions::LATEST)).map_err(|e| e.to_string())?;
    if !d.join("main.tr").exists() {
        std::fs::write(d.join("main.tr"), "fn main():\n  print(\"hello from Trine\")\n\ntest \"it runs\":\n  assert(1 + 1 == 2)\n").map_err(|e| e.to_string())?;
    }
    if !d.join(".gitignore").exists() {
        std::fs::write(d.join(".gitignore"), ".trine/\n").map_err(|e| e.to_string())?;
    }
    println!("created {} (edition {}): `trine run {}` or `trine test {}`", d.display(), editions::LATEST, d.join("main.tr").display(), d.display());
    Ok(())
}

fn load(path: &str) -> Result<(String, ast::Program), String> {
    modules::load(path)
}

fn fuzz_main(args: &[String]) -> Result<(), String> {
    let get = |flag: &str, default: u64| -> u64 { args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default) };
    if let Some(i) = args.iter().position(|a| a == "--show") {
        let seed: u64 = args.get(i + 1).and_then(|v| v.parse().ok()).ok_or("--show needs a seed")?;
        print!("{}", fuzz::generate(seed));
        return Ok(());
    }
    let syntax = args.iter().any(|a| a == "--syntax");
    let native = args.iter().any(|a| a == "--native");
    let (cases, seed, threads) = (get("--cases", 10_000), get("--seed", 1), get("--threads", 2));
    let t = std::time::Instant::now();
    if args.iter().any(|a| a == "--release") {
        fuzz::NATIVE_RELEASE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if args.iter().any(|a| a == "--sanitize") {
        cgen::SANITIZE.store(true, std::sync::atomic::Ordering::Relaxed); // native cases build with ASan + UBSan
    }
    let mode = if native { fuzz::Mode::Native } else if syntax { fuzz::Mode::Syntax } else { fuzz::Mode::Program };
    let s = fuzz::run_mode(cases, seed, threads, mode);
    let secs = t.elapsed().as_secs_f64();
    println!(
        "{} mode: {} cases in {:.1}s ({:.0}/s), seeds {}..{}, slowest case {:?}",
        if native { "native" } else if syntax { "syntax" } else { "program" },
        s.cases,
        secs,
        s.cases as f64 / secs,
        seed,
        seed + cases,
        s.slowest
    );
    if !syntax {
        println!("generator rejections: {} ({:.3}%)", s.rejected, 100.0 * s.rejected as f64 / s.cases.max(1) as f64);
    }
    if s.failures.is_empty() {
        println!("no failures: no panics, hangs, disagreements, ownership bugs or verifier bugs");
        return Ok(());
    }
    std::fs::create_dir_all("fuzz-failures").ok();
    for (seed, why, src) in &s.failures {
        let path = format!("fuzz-failures/case-{}{}.tr", seed, if syntax { "-syntax" } else { "" });
        std::fs::write(&path, src).ok();
        println!("FAIL seed {}: {}\n  saved {}", seed, why.lines().next().unwrap_or(""), path);
        for l in why.lines().skip(1) {
            println!("  {}", l);
        }
    }
    Err(format!("{} failing case(s)", s.failures.len()))
}

/// Every option a command takes (the grants and limits are read before: sysio.rs)
const OPTIONS: &[&str] = &[
    "--apply", "--check", "--debug", "--emit-c", "--filter", "--interp", "--naive", "--native", "--native-cpu", "--no-borrow", "--no-reuse", "--no-schedule", "--overflow", "--pgo", "--prove", "--release", "--reuse", "--schedule",
    "--smt", "--stats", "--stdin", "--stdout", "--strict", "--target", "--to", "--vm", "-o",
];

/// An option no command has is a mistake, not ignored: a mistyped `--untrusted` would run the
/// program with no limits.
fn unknown_option(args: &[String]) -> Result<(), String> {
    if matches!(args.first().map(|a| a.as_str()), None | Some("lsp" | "new" | "update" | "toolchain" | "version")) {
        return Ok(());
    }
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        if a.len() > 1 && a.starts_with('-') && !OPTIONS.contains(&a.as_str()) {
            let hint = if sysio::NEEDS_VALUE.contains(&a.as_str()) { format!(" (it needs a value: `{}=...`)", a) } else { " (the program's own options go after `--`)".to_string() };
            return Err(format!("unknown option `{}`{}", a, hint));
        }
        if matches!(a.as_str(), "--filter" | "--emit-c" | "--smt" | "--target" | "--to" | "-o") {
            it.next();
        }
    }
    Ok(())
}

/// `trine debug`'s own option is `--input=FILE`. It has one engine, so it takes none of `run`'s.
fn debug_options(args: &mut Vec<String>) -> Result<(), String> {
    let mut input = Vec::new();
    if let Some(i) = args.iter().position(|a| a.starts_with("--input=")) {
        let a = args.remove(i);
        let file = &a["--input=".len()..];
        input = std::fs::read(file).map_err(|e| format!("can't read {}: {}", file, e))?;
    }
    if let Some(o) = args[1..].iter().find(|a| a.starts_with('-')) {
        return Err(format!("`trine debug` has no option `{}` (the program's own options go after `--`)", o));
    }
    sysio::set_input(input);
    Ok(())
}

fn real_main(args: Vec<String>) -> Result<(), String> {
    if let Some(topic) = help::asked(&args) {
        println!("{}", help::show(topic, USAGE)?);
        return Ok(());
    }
    if args.first().map(|a| a.as_str()) == Some("fuzz") {
        return fuzz_main(&args[1..]);
    }
    if args.first().map(|a| a.as_str()) == Some("dap") {
        return dap::serve(real_main);
    }
    // capability grants and program arguments (everything after `--`); see sysio.rs
    let (grants, mut args) = sysio::parse_cli(&args);
    if let Some(why) = &grants.bad {
        return Err(why.clone());
    }
    if let Some(flag) = sysio::untrusted_conflict(&grants) {
        return Err(flag);
    }
    if let Some(i) = args.iter().position(|a| a == "--json") {
        args.remove(i);
        error::JSON.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if grants.max_steps.is_some() {
        cgen::COUNT_STEPS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(i) = args.iter().position(|a| a == "--count-steps") {
        args.remove(i);
        cgen::COUNT_STEPS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(i) = args.iter().position(|a| a == "--locked") {
        args.remove(i);
        packages::LOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    sysio::set_grants(grants);
    interp::start_clock();
    // M9: editions, migrations, versions, new packages
    if let Some(i) = args.iter().position(|a| a == "--edition") {
        let e = args.get(i + 1).cloned().ok_or("--edition needs an edition, like `--edition 1.0`")?;
        editions::set_override(&e)?;
        args.drain(i..i + 2);
    }
    if args.first().map(|a| a.as_str()) == Some("debug") {
        debug_options(&mut args)?;
    }
    unknown_option(&args)?;
    match args.first().map(|a| a.as_str()) {
        Some("migrate") => return migrate::run(&args[1..]),
        Some("version") | Some("--version") => {
            println!("trine {} (language {}; editions {})", env!("CARGO_PKG_VERSION"), editions::LATEST, editions::EDITIONS.join(", "));
            return Ok(());
        }
        Some("new") => return new_package(args.get(1).ok_or("usage: trine new <directory>")?),
        _ => {}
    }
    if args.first().map(|a| a.as_str()) == Some("test") {
        return testing::run(&args[1..]);
    }
    if args.first().map(|a| a.as_str()) == Some("update") {
        // `trine update [file.tr or dir] [names...]`: re-resolve git dependencies, rewrite trine.lock
        let (target, names) = match args.get(1) {
            Some(a) if a.ends_with(".tr") || std::path::Path::new(a).is_dir() => (a.clone(), args[2..].to_vec()),
            _ => (".".to_string(), args[1..].to_vec()),
        };
        for l in packages::update(std::path::Path::new(&target), names)? {
            println!("{}", l);
        }
        return Ok(());
    }
    if args.first().map(|a| a.as_str()) == Some("toolchain") {
        std::process::exit(toolchain::report());
    }
    if args.first().map(|a| a.as_str()) == Some("lsp") {
        return lsp::serve();
    }
    if args.first().map(|a| a.as_str()) == Some("repl") {
        repl::main();
        return Ok(());
    }
    if args.len() < 2 {
        return Err(USAGE.trim_end().to_string());
    }
    let cmd = args[0].as_str();
    let path = args[1].as_str();
    // the limits hold from the start: compiling the program is capped as well, with room for any
    // real one (`prepare_run` sets the program's own limits)
    if let Some(m) = sysio::grants().max_mem {
        memcap::compiling(m, path);
    }
    if let Some(t) = sysio::grants().max_time {
        let t = t.max(sysio::UNTRUSTED_TIME);
        interp::deadline(t, format!("{}: error: compiling the program took more than {} s", path, t));
    }
    let root = std::path::Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new(".")).to_path_buf();
    // fast path: a cached native build of exactly this program runs before anything is parsed
    let cached_run = cmd == "run" && !args[2..].iter().any(|a| runcache::ENGINE_FLAGS.contains(&a.as_str())) && std::env::var_os("TRINE_NO_CACHE").is_none();
    let run_key = if cached_run { std::fs::read(path).ok().map(|s| runcache::key(path, &s)) } else { None };
    if let Some(k) = &run_key {
        if let Some(exe) = runcache::lookup(&root, k) {
            if std::env::var_os("TRINE_RUN_VERBOSE").is_some() {
                eprintln!("[run: cached native build]");
            }
            if let Some(code) = runcache::run_exe(&exe, path) {
                use std::io::Write;
                std::io::stdout().flush().ok();
                std::process::exit(code);
            }
        }
    }
    if cmd == "semdiff" {
        let new_path = args.get(2).ok_or("usage: trine semdiff <old.tr> <new.tr>")?;
        let (_, old) = load(path)?;
        let (_, new) = load(new_path)?;
        for l in hash::semdiff(&hash::hash_program(&old), &hash::hash_program(&new)) {
            println!("{}", l);
        }
        return Ok(());
    }
    if cmd == "tokens" {
        let src = std::fs::read_to_string(path).map_err(|e| format!("can't read {}: {}", path, e))?;
        print!("{}", lexer::dump(&src));
        return Ok(());
    }
    if cmd == "fmt" {
        // 18d: the file and the modules it imports from the same project (not packages)
        let dir = std::path::Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        let proj = packages::find_manifest(dir).map(|m| m.parent().unwrap().to_path_buf()).unwrap_or_else(|| dir.to_path_buf());
        let (proj, cache) = (modules::canonical(&proj), modules::canonical(&packages::cache_home()));
        let mut files = vec![std::path::PathBuf::from(path)];
        if !args.iter().any(|a| a == "--stdout") {
            for (f, _) in modules::import_closure(path) {
                let c = modules::canonical(&f);
                if c.starts_with(&proj) && !c.starts_with(&cache) {
                    files.push(f);
                }
            }
        }
        let mut unformatted = Vec::new();
        for f in &files {
            let fp = f.to_string_lossy().into_owned();
            let raw = std::fs::read_to_string(f).map_err(|e| format!("can't read {}: {}", fp, e))?;
            // a file with Windows line endings is formatted as LF and written back with CRLF
            let crlf = raw.contains("\r\n");
            let src = if crlf { raw.replace("\r\n", "\n") } else { raw.clone() };
            let out = fmt::format(&src).map_err(|e| if files.len() > 1 { format!("{}: {}", fp, e) } else { e })?;
            if args.iter().any(|a| a == "--check") {
                if out != src {
                    let first = src.lines().zip(out.lines()).position(|(a, b)| a != b).unwrap_or(src.lines().count().min(out.lines().count()));
                    unformatted.push(format!("{}: not formatted (first difference at line {}); run `trine fmt {}`", fp, first + 1, path));
                }
                continue;
            }
            let out = if crlf { out.replace('\n', "\r\n") } else { out };
            if args.iter().any(|a| a == "--stdout") {
                print!("{}", out);
            } else if out != raw {
                std::fs::write(f, &out).map_err(|e| format!("can't write {}: {}", fp, e))?;
            }
        }
        if !unformatted.is_empty() {
            return Err(unformatted.join("\n"));
        }
        return Ok(());
    }
    if cmd == "fix" {
        return fix_command(path, args.iter().any(|a| a == "--apply"));
    }
    let loaded = if args.iter().any(|a| a == "--stdin") {
        // (the language server: the buffer's text, resolved as if it were the file)
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).map_err(|e| e.to_string())?;
        modules::load_src(path, text)
    } else {
        load(path)
    };
    let (src, prog) = loaded.map_err(|msg| {
        // `geo.total` after `total` was renamed in geometry.tr: the store remembers
        match modules::MISSING.lock().unwrap().take() {
            Some((file, alias, name)) => match hash::module_rename_hint(&root, &file, &alias, &name) {
                Some(h) => msg.replacen(&format!("has no `{}`", name), &format!("has no `{}` — {}", name, h), 1),
                None => msg,
            },
            None => msg,
        }
    })?;
    let checked = types::check(&prog).map_err(|e| {
        let mut errors = every::all(&prog, e);
        // after a merge, a call may use a name the other branch renamed: the store remembers
        for e in &mut errors {
            if let Some(old) = e.msg.strip_prefix("unknown name `").and_then(|r| r.split('`').next()) {
                if let Some(h) = hash::rename_hint(&root, &hash::store_defs(&prog, &root, &HashMap::new()).0, old) {
                    e.msg = format!("unknown name `{}` — {}", old, h);
                }
            }
        }
        every::render(&errors, path, &src)
    })?;
    let mut run_key = run_key;
    if matches!(cmd, "check" | "run" | "debug") {
        for w in lint::does_nothing(&prog) {
            eprintln!("{}", w.render(path, &src));
            run_key = None; // (a cached program runs without being read, so it couldn't say this again)
        }
    }
    if matches!(cmd, "check" | "build") && std::env::var_os("TRINE_NO_STORE").is_none() {
        let types: HashMap<String, String> = checked.fn_types.iter().cloned().collect();
        let (defs, types) = hash::store_defs(&prog, &root, &types);
        hash::refresh(&root, &defs, &types);
    }
    // record field access/update become plain matches for every engine; hashes use the source.
    // `exec` describes the program the engines run: the same check unless records were lowered
    // (then that check is needed anyway: lowering must produce well-typed code).
    let source = prog;
    let lowered_records;
    let relowered;
    let (prog, exec): (&ast::Program, &types::Checked) = if !checked.info.needs_lowering() || matches!(cmd, "check" | "hash" | "store") {
        (&source, &checked)
    } else {
        lowered_records = records::desugar(&source, &checked.info);
        relowered = types::check(&lowered_records).map_err(|e| format!("internal error: record lowering produced ill-typed code:\n{}", e.render(path, &src)))?;
        (&lowered_records, &relowered)
    };

    match cmd {
        "check" if error::JSON.load(std::sync::atomic::Ordering::Relaxed) => {
            let fns: Vec<String> = checked.fn_types.iter().map(|(n, t)| format!("{{\"name\":{},\"type\":{}}}", fixes::json_str(n), fixes::json_str(t))).collect();
            println!("{{\"ok\":true,\"functions\":[{}]}}", fns.join(","));
        }
        "check" => {
            let fns: Vec<&(String, String)> = checked.fn_types.iter().filter(|(n, _)| parser::test_name(n).is_none()).collect();
            let tests = checked.fn_types.len() - fns.len();
            let width = fns.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
            for (n, t) in &fns {
                println!("{:<width$} : {}", n, t, width = width);
            }
            println!("ok: {} function(s) checked{}", fns.len(), if tests > 0 { format!(", {} test(s)", tests) } else { String::new() });
        }
        "caps" => print!("{}", caps_report(&source, &checked)),
        "doc" => print!("{}", doc_report(path, &src, &source, &checked)),
        "lint" => {
            let ws = lint::lint(&source);
            for w in &ws {
                eprintln!("{}", w.render(path, &src));
            }
            if !ws.is_empty() && args.iter().any(|a| a == "--strict") {
                return Err(format!("{} warning(s)", ws.len()));
            }
        }
        "build" => {
            // --target <triple>: cross-compile with zig cc (wasm32-wasi, x86_64-windows-gnu,
            // aarch64-macos, x86_64-linux-gnu...)
            if let Some(i) = args.iter().position(|a| a == "--target") {
                let t = args.get(i + 1).ok_or("--target needs a target triple, such as wasm32-wasi")?.clone();
                *toolchain::TARGET.lock().unwrap() = Some(t);
            }
            // `-o name` gets the target's suffix: `name.exe` on Windows (as cargo and go do),
            // `name.wasm` for WebAssembly
            let suffix = toolchain::exe_suffix();
            let exe_name = |p: std::path::PathBuf| if !suffix.is_empty() && p.extension().is_none() { p.with_extension(&suffix[1..]) } else { p };
            let out = args.iter().position(|a| a == "-o").and_then(|i| args.get(i + 1)).map(std::path::PathBuf::from).map(exe_name);
            let emit = args.iter().position(|a| a == "--emit-c").and_then(|i| args.get(i + 1)).map(std::path::PathBuf::from);
            let debug = args.iter().any(|a| a == "--debug");
            let default_out = exe_name(std::path::PathBuf::from(path.trim_end_matches(".tr")));
            let sched = load_schedule(path, &args)?;
            let native_cpu = args.iter().any(|a| a == "--native-cpu");
            let pgo = args.iter().any(|a| a == "--pgo");
            if pgo || args.iter().any(|a| a == "--release") {
                cgen::RELEASE.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if pgo {
                // 25a: build an instrumented executable, run it once (with the program arguments
                // and grants given after the build flags) to record a profile, then build with it
                let pdir = std::env::temp_dir().join(format!("trine-pgo-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&pdir);
                *cgen::PGO.lock().unwrap() = Some((true, pdir.clone()));
                let (train, _) = cgen::build_checked(prog, exec, path, None, false, None, sched.as_ref(), native_cpu)?;
                let status = std::process::Command::new(&train).args(sysio::to_cli(sysio::grants())).stdout(std::process::Stdio::null()).status().map_err(|e| format!("can't run the training build: {}", e))?;
                std::fs::remove_dir_all(train.parent().unwrap()).ok();
                if !status.success() {
                    eprintln!("note: the training run exited with an error; using the profile it recorded");
                }
                *cgen::PGO.lock().unwrap() = Some((false, pdir.clone()));
            }
            cgen::LINK_C.store(true, std::sync::atomic::Ordering::Relaxed);
            let built = cgen::build_checked(prog, exec, path, Some(out.as_deref().unwrap_or(&default_out)), debug, emit.as_deref(), sched.as_ref(), native_cpu);
            if let Some((_, pdir)) = cgen::PGO.lock().unwrap().take() {
                let _ = std::fs::remove_dir_all(pdir);
            }
            let (exe, report) = built?;
            for l in report {
                eprintln!("{}", l);
            }
            println!("built {}", exe.display());
        }
        "run" if args.iter().any(|a| a == "--native") => {
            let debug = args.iter().any(|a| a == "--debug");
            let sched = load_schedule(path, &args)?;
            let (exe, _) = cgen::build_checked(prog, exec, path, None, debug, None, sched.as_ref(), args.iter().any(|a| a == "--native-cpu"))?;
            let code = runcache::run_exe_skipping(&exe, 0, path).ok_or_else(|| format!("can't run {}", exe.display()))?;
            std::fs::remove_dir_all(exe.parent().unwrap()).ok();
            if code != 0 {
                // the program's own exit status (`exit(code)`, or 1 after an error it reported)
                return Err(format!("{}{}", interp::EXIT, code));
            }
        }
        "run" if args.iter().any(|a| a == "--vm") => {
            prepare_run(path)?;
            let strat = strategy(&args);
            let mut ir = perceus::prepare(&ir::lower_checked(prog, exec), strat);
            if args.iter().any(|a| a == "--prove") {
                bounds::verify(&mut ir, false);
            }
            irvm::Vm::new(&ir, strat == perceus::Strategy::Naive).run_main().map_err(|e| e.render(path, &src))?;
            if args.iter().any(|a| a == "--stats") {
                let s = interp::stats();
                eprintln!("dups {}  drops {}  copies {}  in-place {}", s.dups, s.drops, s.copies, s.in_place);
            }
        }
        "bounds" if std::env::var("TRINE_PROFILE").is_ok() => {
            let t = std::time::Instant::now();
            let _ = bounds_measure(prog, false);
            eprintln!("FM time {}ms", bounds::FM_MICROS.with(|c| c.get()) / 1000);
            bounds::PROFILE.with(|p| eprintln!("prove calls {}, relevance+dnf {}ms, dnf cases {}, max facts {}, total {}ms", p.borrow().0, p.borrow().1 / 1000, p.borrow().2, p.borrow().3, t.elapsed().as_millis()));
        }
        "bounds" => {
            let smt_path = args.iter().position(|a| a == "--smt").and_then(|i| args.get(i + 1)).cloned();
            print!("{}", bounds_report(prog, smt_path.as_deref()).map_err(|e| e.render(path, &src))?);
        }
        "hints" => {
            // 33b: ownership, copies and remaining checks
            let hs = hints::hints(prog, exec, &src, args.iter().any(|a| a == "--overflow"));
            if error::JSON.load(std::sync::atomic::Ordering::Relaxed) {
                for h in &hs {
                    println!("{{\"line\":{},\"col\":{},\"label\":{},\"tip\":{}}}", h.line, h.col, fixes::json_str(&h.label), fixes::json_str(&h.tip));
                }
            } else {
                print!("{}", hints::render(path, &hs));
            }
        }
        "ir" => {
            let mut ir = perceus::prepare(&ir::lower_checked(prog, exec), strategy(&args));
            if args.iter().any(|a| a == "--prove") {
                bounds::verify(&mut ir, false);
            }
            print!("{}", ir::print_program(&ir));
        }
        "rc" => {
            let table = rc_report(prog).map_err(|e| e.render(path, &src))?;
            print!("{}", table);
        }
        "__cache-build" => {
            let key = args.get(2).ok_or("usage: trine __cache-build <file.tr> <key>")?;
            let sched = load_schedule(path, &args).ok().flatten();
            runcache::background_main(path, key, prog, exec, sched.as_ref());
        }
        "run" if run_key.is_some() => {
            // a cache miss: native first only when this file's interpreter runs take longer than
            // its builds; otherwise interpret now and build in the background for next time
            let key = run_key.as_ref().unwrap();
            // --max-mem is enforced by native code only: compile first so the whole run is capped; a server
            // can't be moved to native code once it runs
            if cgen::have_cc() && (sysio::grants().max_mem.is_some() || !sysio::grants().listen.is_empty() || runcache::compile_first(&root, path)) {
                if std::env::var_os("TRINE_RUN_VERBOSE").is_some() {
                    eprintln!("[run: compiling first (this file's interpreter runs are slower than its builds)]");
                }
                let sched = load_schedule(path, &args)?;
                if let Ok(exe) = runcache::build_into_cache(prog, exec, path, key, sched.as_ref()) {
                    if let Some(code) = runcache::run_exe(&exe, path) {
                        use std::io::Write;
                        std::io::stdout().flush().ok();
                        std::process::exit(code);
                    }
                }
            }
            let verbose = std::env::var_os("TRINE_RUN_VERBOSE").is_some();
            if verbose {
                eprintln!("[run: VM; building natively in the background]");
            }
            runcache::spawn_background_build(path, key);
            prepare_run(path)?;
            let started = std::time::Instant::now();
            // tier up: once the background build lands, stop interpreting and continue natively
            // (replaying from the start and skipping the output already written)
            let (troot, tkey) = (root.clone(), key.clone());
            let mut last = std::time::Instant::now();
            interp::tier_up(Some(Box::new(move || {
                // a program that has read input or touched files can't be replayed natively
                if sysio::had_effects() || last.elapsed().as_millis() < 20 {
                    return false;
                }
                last = std::time::Instant::now();
                runcache::lookup(&troot, &tkey).is_some()
            })));
            // P2a: the ownership-IR VM runs this phase (1.1-2.2x faster than the tree walker on the
            // examples; same results, counted steps and tier-up points); `--interp` keeps the tree walker
            let strat = perceus::Strategy::Perceus { borrow: true, reuse: true };
            let ir = perceus::prepare(&ir::lower_checked(prog, exec), strat);
            let r = irvm::Vm::new(&ir, false).run_main();
            interp::tier_up(None);
            runcache::record_interp(&root, path, started);
            if let Err(e) = &r {
                if e.msg == interp::TIER_UP {
                    if verbose {
                        eprintln!("[run: native build ready after {} ms; continuing natively]", started.elapsed().as_millis());
                    }
                    if let Some(exe) = runcache::lookup(&root, key) {
                        use std::io::Write;
                        std::io::stdout().flush().ok();
                        if let Some(code) = runcache::run_exe_skipping(&exe, interp::emitted(), path) {
                            std::process::exit(code);
                        }
                    }
                    return Err("internal error: lost the native build while tiering up".into());
                }
            }
            r.map_err(|e| e.render(path, &src))?;
        }
        "run" => {
            let stats = args.iter().any(|a| a == "--stats");
            prepare_run(path)?;
            let mut it = interp::Interp::new(prog);
            it.run_main().map_err(|e| e.render(path, &src))?;
            if stats {
                let s = interp::stats();
                eprintln!("── cost lens ──────────────────────────");
                eprintln!("calls        {}", s.calls);
                eprintln!("allocations  {}", s.allocations);
                eprintln!("list updates {} in place, {} copied (copy-on-write)", s.in_place, s.copies);
            }
        }
        "debug" => {
            prepare_run(path)?;
            let walk = || std::env::var_os("TRINE_DEBUG_WALK").map(|_| Box::new(debug::Walk::default()) as Box<dyn debug::Front>);
            let editor = dap::front().or_else(walk);
            let terminal = editor.is_none();
            let mut it = interp::Interp::new(prog);
            it.debug(debug::Debug::new(&source, path, editor.unwrap_or_else(|| Box::new(debug_cli::Terminal::new()))));
            let r = it.run_main();
            if terminal && !matches!(&r, Err(e) if e.msg.starts_with(interp::EXIT)) {
                eprintln!("{}", if r.is_ok() { "the program ended" } else { "the program ended with an error:" });
            }
            r.map_err(|e| e.render(path, &src))?;
        }
        "hash" => {
            let types: HashMap<String, String> = checked.fn_types.iter().cloned().collect();
            let defs = hash::hash_program(&source);
            let width = defs.iter().map(|d| d.name.len()).max().unwrap_or(0);
            for d in &defs {
                let t = types.get(&d.name).map(|t| format!("  : {}", t)).unwrap_or_default();
                println!("#{}  {:<4} {:<width$}{}", &d.hash[..12], d.kind, d.name, t, width = width);
            }
        }
        "store" => {
            let types: HashMap<String, String> = checked.fn_types.iter().cloned().collect();
            let (defs, types) = hash::store_defs(&source, &root, &types);
            let report = hash::store(&root, &defs, &types).map_err(|e| format!("store failed: {}", e))?;
            for l in report.lines {
                println!("{}", l);
            }
        }
        other => return Err(format!("unknown command `{}`\n\n{}", other, USAGE.trim_end())),
    }
    Ok(())
}

/// `trine doc`: Markdown reference for a file: each type, trait and function in source order,
/// with the comment block written above it and every function's inferred type.
fn doc_report(path: &str, src: &str, prog: &ast::Program, checked: &types::Checked) -> String {
    // 18d: the main file, then each module of the project (its public definitions)
    let mut out = String::new();
    for (k, file) in modules::project_files(std::path::Path::new(path)) {
        let text = if k == 0 { src.to_string() } else { std::fs::read_to_string(&file).unwrap_or_default() };
        let in_file = |line: u32| line > 0 && line / modules::LINE_BASE == k;
        let items: Vec<&ast::Item> = prog.items.iter().filter(|it| match it {
            ast::Item::Type(t) => in_file(t.span.line),
            ast::Item::Trait(t) => in_file(t.span.line),
            ast::Item::Impl(i) => in_file(i.span.line),
            ast::Item::Fn(f) => in_file(f.span.line),
        }).collect();
        let public = modules::PUBLIC.lock().unwrap().clone();
        let shown = |name: &str| k == 0 || public.iter().any(|p| p == name);
        if k > 0 {
            out += "\n";
        }
        out += &doc_file(&file, k, &text, &items, checked, &shown);
    }
    out
}

fn doc_file(path: &std::path::Path, k: u32, src: &str, items: &[&ast::Item], checked: &types::Checked, shown: &dyn Fn(&str) -> bool) -> String {
    let base = k * modules::LINE_BASE;
    let lines: Vec<&str> = src.lines().collect();
    let types: HashMap<&str, &str> = checked.fn_types.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    // the `#` lines directly above line `l` (1-based)
    let comments = |l: u32| -> String {
        let mut i = l as usize - 1;
        let mut out = Vec::new();
        while i > 0 && lines[i - 1].trim_start().starts_with('#') {
            i -= 1;
            out.push(lines[i].trim_start().trim_start_matches('#').trim());
        }
        out.reverse();
        out.join("\n")
    };
    // the definition's own text: its line plus the lines indented under it
    let block = |l: u32| -> String {
        let i = l as usize - 1;
        let mut out = vec![lines[i]];
        for x in &lines[i + 1..] {
            if x.trim().is_empty() || !x.starts_with(' ') {
                break;
            }
            out.push(x);
        }
        out.join("\n")
    };
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut s = if k == 0 { format!("# {}\n", name) } else { format!("# module `{}` ({})\n", name, path.display().to_string().replace('\\', "/")) };
    // the file's opening comment block describes the file
    let head_len = lines.iter().take_while(|l| l.trim_start().starts_with('#')).count();
    let head = lines[..head_len].iter().map(|l| l.trim_start().trim_start_matches('#').trim()).collect::<Vec<_>>().join("\n");
    if !head.is_empty() {
        s += &format!("\n{}\n", head);
    }
    for it in items {
        let (title, line, body) = match it {
            ast::Item::Type(t) if shown(&t.name) => (format!("type `{}`", t.name), t.span.line - base, format!("```\n{}\n```\n", block(t.span.line - base))),
            ast::Item::Trait(t) if shown(&t.name) => (format!("trait `{}`", t.name), t.span.line - base, format!("```\n{}\n```\n", block(t.span.line - base))),
            ast::Item::Impl(i) => {
                let head = lines[(i.span.line - base) as usize - 1].trim().trim_end_matches(':').to_string();
                (format!("`{}`", head), i.span.line - base, String::new())
            }
            ast::Item::Fn(f) if f.origin == ast::FnOrigin::User && shown(&f.name) && parser::test_name(&f.name).is_none() => {
                let ty = types.get(f.name.as_str()).copied().unwrap_or("?");
                let mut contracts: String = f.contracts.iter().map(|c| format!("- {} `{}`\n", c.word(), c.text)).collect();
                if !contracts.is_empty() {
                    contracts.insert(0, '\n');
                }
                (format!("fn `{}`", f.name), f.span.line - base, format!("`{} : {}`\n{}", f.name, ty, contracts))
            }
            _ => continue,
        };
        s += &format!("\n## {}\n", title);
        let c = comments(line);
        // the file's opening comment belongs to the file, not to its first definition
        let starts_file = c.lines().count() >= head_len && line as usize == head_len + 1;
        if !c.is_empty() && !starts_file {
            s += &format!("\n{}\n", c);
        }
        if !body.is_empty() {
            s += &format!("\n{}", body);
        }
    }
    s
}

/// The first error of a program and the files it imports: the one `trine check` lists first. `Err`: one found while putting the files
/// together (a missing file, a private name), already rendered.
fn first_error(path: &str, src: &str) -> Result<Option<error::Error>, String> {
    let toks = match lexer::lex(src) {
        Ok(t) => t,
        Err(e) => return Ok(Some(e)),
    };
    if let Err(e) = parser::parse(toks, src) {
        return Ok(Some(e));
    }
    modules::reset();
    let (_, prog) = modules::load_src(path, src.to_string())?;
    Ok(types::check(&prog).err().map(|e| every::all(&prog, e).remove(0)))
}

/// `trine fix file.tr [--apply]`: show the fixes for the program's errors; with `--apply`, apply
/// the most confident fix and repeat until the program checks or no fix is left.
fn fix_command(path: &str, apply: bool) -> Result<(), String> {
    let mut src = std::fs::read_to_string(path).map_err(|e| format!("can't read {}: {}", path, e))?;
    let rank = |c: &str| match c {
        "certain" => 0,
        "likely" => 1,
        _ => 2,
    };
    for _ in 0..20 {
        // errors first; once the program checks, the lint warnings that have fixes
        let e = match first_error(path, &src)? {
            Some(e) => e,
            None => {
                let prog = parser::parse(lexer::lex(&src).map_err(|e| e.render(path, &src))?, &src).map_err(|e| e.render(path, &src))?;
                match lint::lint(&prog).into_iter().find(|w| !fixes::suggest(w, &src).is_empty()) {
                    Some(w) => w,
                    None => {
                        println!("ok: {} checks", path);
                        return Ok(());
                    }
                }
            }
        };
        let mut fs = fixes::suggest(&e, &src);
        if !apply || fs.is_empty() {
            let shown = e.render(path, &src);
            if error::JSON.load(std::sync::atomic::Ordering::Relaxed) {
                println!("{}", shown);
            } else {
                println!("{}", shown);
                if fs.is_empty() {
                    println!("  no automatic fix: this needs a decision about what the program should do");
                }
                for (i, f) in fs.iter().enumerate() {
                    println!("  fix {} ({}): {}", i + 1, f.confidence, f.title);
                }
            }
            return Err(String::new());
        }
        fs.sort_by_key(|f| rank(f.confidence));
        let f = &fs[0];
        src = fixes::apply(&src, &f.edits);
        std::fs::write(path, &src).map_err(|e| format!("can't write {}: {}", path, e))?;
        println!("applied ({}): {}", f.confidence, f.title);
    }
    Err("stopped after 20 fixes".into())
}

/// `trine caps`: what each function can reach, read off its type (roadmap #21). Authority only
/// arrives through parameters, so a function whose parameters can't hold a Sys, a Dir or a
/// function can compute and print, and nothing else.
fn caps_report(prog: &ast::Program, checked: &types::Checked) -> String {
    const OPS: &[&str] = &[
        "args", "env", "read_line", "read_all", "dir", "read_file", "write_file", "list_dir", "subdir", "readonly", "now", "seed", "append_file", "open_lines", "next_line",
        "run", "run_input", "tcp_connect", "tcp_send", "tcp_read_line", "tcp_read_all", "tcp_close", "http", "net", "py_start", "read_lines", "each_line", "stdin_lines", "http_get", "http_post",
    ];
    let types: HashMap<&str, &str> = checked.fn_types.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    // (the library's own functions, line 0, aren't listed: `[uses ...]` names the ones called)
    let library: HashSet<&str> = prog.items.iter().filter_map(|it| match it {
        ast::Item::Fn(f) if f.span.line == 0 || parser::test_name(&f.name).is_some() => Some(f.name.as_str()),
        _ => None,
    }).collect();
    let width = checked.authority.iter().filter(|(n, _)| !library.contains(n.as_str())).map(|(n, _)| n.len()).max().unwrap_or(0);
    // C functions each function reaches, directly or through others (36): outside every check
    let unchecked_c: HashSet<String> = prog.items.iter().filter_map(|it| match it {
        ast::Item::Fn(f) => match &f.origin { ast::FnOrigin::Extern { symbol, lib } if !ffi::is_pure(symbol, lib.as_deref()) => Some(f.name.clone()), _ => None },
        _ => None,
    }).collect();
    let calls: HashMap<String, Vec<String>> = prog.items.iter().filter_map(|it| match it {
        ast::Item::Fn(f) => Some((f.name.clone(), graph::free_names(f).into_iter().collect())),
        _ => None,
    }).collect();
    let mut reach_c: HashMap<String, std::collections::BTreeSet<String>> = HashMap::new();
    loop {
        let mut changed = false;
        for (f, ns) in &calls {
            let mut s = reach_c.get(f).cloned().unwrap_or_default();
            let before = s.len();
            for n in ns {
                if unchecked_c.contains(n) {
                    s.insert(n.clone());
                }
                if let Some(t) = reach_c.get(n) {
                    s.extend(t.iter().cloned());
                }
            }
            if s.len() != before {
                reach_c.insert(f.clone(), s);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let unsafe_fns = externs::unsafe_functions();
    let mut out = String::new();
    let (mut pure, mut total) = (0, 0);
    for (name, a) in &checked.authority {
        if library.contains(name.as_str()) {
            continue;
        }
        total += 1;
        let mut what = Vec::new();
        if a.sys {
            what.push("system (arguments, environment, input, granted directories, programs and hosts)");
        }
        if a.dir {
            what.push("files in directories it is given");
        }
        if a.py {
            what.push("a running Python script (outside Trine's checks)");
        }
        if a.net {
            what.push("the network (a Net or connections it is given)");
        }
        if a.callbacks {
            what.push("whatever the functions it is given can do");
        }
        let c_note;
        if let Some(cs) = reach_c.get(name).filter(|c| !c.is_empty()) {
            let marks = if unsafe_fns.contains(name) { ", in an `unsafe:` block here" } else { "" };
            c_note = format!("UNCHECKED C code (calls {}{})", cs.iter().cloned().collect::<Vec<_>>().join(", "), marks);
            what.push(c_note.as_str());
        }
        let used: Vec<&str> = prog
            .items
            .iter()
            .filter_map(|it| match it {
                ast::Item::Fn(f) if &f.name == name => Some(graph::free_names(f)),
                _ => None,
            })
            .flatten()
            .filter(|n| OPS.contains(&n.as_str()))
            .map(|n| OPS[OPS.iter().position(|o| *o == n).unwrap()])
            .collect();
        let line = if what.is_empty() {
            pure += 1;
            "none: computes and prints only".to_string()
        } else {
            let mut l = what.join("; ");
            if !used.is_empty() {
                l += &format!("  [uses {}]", used.join(", "));
            }
            l
        };
        out += &format!("{:<width$} : {}\n{:<width$}   {}\n", name, types.get(name.as_str()).unwrap_or(&"?"), "", line, width = width);
    }
    out += &format!("{} of {} function(s) can't reach the outside world (no Sys, Dir or function parameters)\n", pure, total);
    // `extern fn` (36a): C code is outside Trine's checks
    let externs: Vec<(&str, bool)> = prog.items.iter().filter_map(|it| match it {
        ast::Item::Fn(f) => match &f.origin { ast::FnOrigin::Extern { symbol, lib } => Some((symbol.as_str(), ffi::is_pure(symbol, lib.as_deref()))), _ => None },
        _ => None,
    }).collect();
    if !externs.is_empty() {
        let of = |pure: bool| externs.iter().filter(|(_, p)| *p == pure).map(|(s, _)| *s).collect::<Vec<&str>>();
        let (math, other) = (of(true), of(false));
        out += "\nC functions (extern fn):\n";
        if !math.is_empty() {
            out += &format!("  pure math, always allowed: {}\n", math.join(", "));
        }
        if !other.is_empty() {
            out += &format!("  UNCHECKED, need --allow-c to run: {} (C code can do anything: the functions marked UNCHECKED above rely on it)\n", other.join(", "));
        }
    }
    // per module (#47a): a module has no authority of its own; it can only use what its
    // importer passes to these functions
    let mut mods: Vec<(String, Vec<(&str, &types::Authority)>)> = Vec::new();
    for (name, a) in &checked.authority {
        let Some((m, _)) = name.split_once('.') else { continue };
        match mods.iter_mut().find(|(n, _)| n == m) {
            Some((_, v)) => v.push((name, a)),
            None => mods.push((m.to_string(), vec![(name, a)])),
        }
    }
    if !mods.is_empty() {
        out += "\nmodules (a module can only use the authority passed to it, through these parameters):\n";
        for (m, fs) in &mods {
            let list = |pick: &dyn Fn(&types::Authority) -> bool| fs.iter().filter(|(_, a)| pick(a)).map(|(n, _)| n.split_once('.').map_or(*n, |x| x.1)).collect::<Vec<_>>();
            let (sys, dir, cb) = (list(&|a| a.sys), list(&|a| a.dir), list(&|a| a.callbacks));
            if sys.is_empty() && dir.is_empty() && cb.is_empty() {
                out += &format!("  {}: can't reach the outside world ({} function(s))\n", m, fs.len());
            } else {
                let mut parts = Vec::new();
                if !sys.is_empty() {
                    parts.push(format!("given Sys: {}", sys.join(", ")));
                }
                if !dir.is_empty() {
                    parts.push(format!("given a Dir: {}", dir.join(", ")));
                }
                if !cb.is_empty() {
                    parts.push(format!("through function arguments: {}", cb.join(", ")));
                }
                out += &format!("  {}: {}\n", m, parts.join("; "));
            }
        }
    }
    out
}

/// `--schedule file`, else a sibling `<program>.sched`, unless `--no-schedule`.
fn load_schedule(path: &str, args: &[String]) -> Result<Option<sched::Schedule>, String> {
    if args.iter().any(|a| a == "--no-schedule") {
        return Ok(None);
    }
    let p = match args.iter().position(|a| a == "--schedule").and_then(|i| args.get(i + 1)) {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let sib = std::path::PathBuf::from(format!("{}.sched", path.trim_end_matches(".tr")));
            if !sib.exists() {
                return Ok(None);
            }
            sib
        }
    };
    let src = std::fs::read_to_string(&p).map_err(|e| format!("can't read {}: {}", p.display(), e))?;
    sched::parse(&src).map(Some).map_err(|e| format!("{}: {}", p.display(), e))
}

/// Set when the stack for a deep `--max-depth` couldn't be reserved (the process runs on the
/// normal one): the interpreter and the VM refuse to run then; native code has its own stack
static SHORT_STACK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Before the interpreter or the VM runs a program: `--max-mem` (or `--untrusted`'s preset) caps
/// what it allocates from here on, and running out of memory is a Trine error, not an abort
/// (#10); a `--max-depth` its stack can't hold is refused (#17)
fn prepare_run(path: &str) -> Result<(), String> {
    if let Some(m) = SHORT_STACK.lock().unwrap().clone() {
        return Err(m);
    }
    match sysio::grants().max_mem {
        Some(m) => memcap::limit(m, path),
        None => memcap::name(path),
    }
    if let Some(t) = sysio::grants().max_time {
        // (a moment later than `tick`, whose error says where the program was)
        interp::deadline(t + 0.5, format!("{}:0:0: runtime error: time limit reached (--max-time={})", path, t));
    }
    Ok(())
}

fn strategy(args: &[String]) -> perceus::Strategy {
    if args.iter().any(|a| a == "--naive") {
        perceus::Strategy::Naive
    } else {
        // reuse (takes and drop-reuse) is on by default, as in native code, so the VM updates
        // the same things in place (#8); `--no-reuse` turns it off (`--reuse` is still accepted)
        perceus::Strategy::Perceus { borrow: !args.iter().any(|a| a == "--no-borrow"), reuse: !args.iter().any(|a| a == "--no-reuse") }
    }
}

pub struct RcRow {
    pub name: &'static str,
    pub stats: interp::Stats,
}

/// Run the program under each strategy, check outputs are identical, and return the counts.
pub fn rc_measure(prog: &ast::Program) -> Result<Vec<RcRow>, error::Error> {
    // reference output from the tree-walking interpreter
    interp::capture_output(true);
    interp::Interp::new(prog).run_main()?;
    let reference = interp::take_output();
    let lowered = ir::lower(prog);
    let mut rows = Vec::new();
    for (name, strat) in [
        ("naive", perceus::Strategy::Naive),
        ("perceus", perceus::Strategy::Perceus { borrow: false, reuse: false }),
        ("perceus+borrow", perceus::Strategy::Perceus { borrow: true, reuse: false }),
        ("perceus+reuse", perceus::Strategy::Perceus { borrow: true, reuse: true }),
    ] {
        let ir = perceus::prepare(&lowered, strat);
        interp::reset_stats();
        interp::capture_output(true);
        let r = irvm::Vm::new(&ir, strat == perceus::Strategy::Naive).run_main();
        let out = interp::take_output();
        interp::capture_output(false);
        r?;
        if out != reference {
            return Err(error::Error::new(ast::Span::default(), format!("{} output differs from the reference interpreter", name)));
        }
        rows.push(RcRow { name, stats: interp::stats() });
    }
    Ok(rows)
}

fn rc_report(prog: &ast::Program) -> Result<String, error::Error> {
    let rows = rc_measure(prog)?;
    let base = (rows[0].stats.dups + rows[0].stats.drops).max(1) as f64;
    let base_over = (rows[0].stats.dups + rows[0].stats.drops - rows[0].stats.frees).max(1) as f64;
    let mut s = String::from("strategy          dups   drops (frees)   rc ops  removed   overhead  removed   copies  in-place   allocs  reuses\n");
    for r in &rows {
        let ops = r.stats.dups + r.stats.drops;
        let over = ops - r.stats.frees;
        s.push_str(&format!(
            "{:<16} {:>5} {:>7} {:>7} {:>8} {:>7.1}% {:>10} {:>7.1}% {:>8} {:>9} {:>8} {:>7}\n",
            r.name,
            r.stats.dups,
            r.stats.drops,
            format!("({})", r.stats.frees),
            ops,
            100.0 * (1.0 - ops as f64 / base),
            over,
            100.0 * (1.0 - over as f64 / base_over),
            r.stats.copies,
            r.stats.in_place,
            r.stats.allocations,
            r.stats.reuses
        ));
    }
    s.push_str("overhead = rc ops that are not the final free of an object\n");
    s.push_str("outputs identical across all strategies; no leaks, double drops or use-after-move\n");
    Ok(s)
}

pub struct BoundsResult {
    pub report: bounds::Report,
    pub checked: u64,
    pub elided: u64,
}

/// Verify, then run the program with proven checks erased (still validated by the VM).
pub fn bounds_measure(prog: &ast::Program, smt: bool) -> Result<BoundsResult, error::Error> {
    interp::capture_output(true);
    interp::Interp::new(prog).run_main()?;
    let reference = interp::take_output();
    let mut ir = perceus::prepare(&ir::lower(prog), perceus::Strategy::Perceus { borrow: true, reuse: true });
    let report = bounds::verify(&mut ir, smt);
    interp::reset_stats();
    let r = irvm::Vm::new(&ir, false).run_main();
    let out = interp::take_output();
    interp::capture_output(false);
    r?;
    if out != reference {
        return Err(error::Error::new(ast::Span::default(), "output with erased checks differs from the reference"));
    }
    let s = interp::stats();
    Ok(BoundsResult { report, checked: s.bounds_checked, elided: s.bounds_elided })
}

fn bounds_report(prog: &ast::Program, smt_path: Option<&str>) -> Result<String, error::Error> {
    let r = bounds_measure(prog, smt_path.is_some())?;
    let ir = ir::lower(prog);
    let name = |i: usize| ir.fns[i].name.clone();
    let mut s = String::new();
    let refs = &r.report.refinements;
    let mut lines: Vec<String> = Vec::new();
    let not_int = bounds::non_int_params(&ir);
    for (f, i) in &refs.param_nonneg {
        if !not_int.contains(&(*f, *i)) {
            lines.push(format!("  {}: param `{}` >= 0", name(*f), ir.fns[*f].slot_names[*i]));
        }
    }
    for (f, i) in &refs.ret_len_param {
        lines.push(format!("  {}: len(result) == `{}`", name(*f), ir.fns[*f].slot_names[*i]));
    }
    for (f, i) in &refs.ret_len_of {
        lines.push(format!("  {}: len(result) == len(`{}`)", name(*f), ir.fns[*f].slot_names[*i]));
    }
    for f in &refs.ret_nonneg {
        lines.push(format!("  {}: result >= 0", name(*f)));
    }
    for (c, i) in &refs.field_nonneg {
        lines.push(format!("  {} field {} >= 0", c, i));
    }
    s.push_str(&format!("inferred refinements ({} fixpoint iterations):\n", r.report.iterations));
    if lines.is_empty() {
        s.push_str("  (none)\n");
    }
    for l in lines {
        s.push_str(&l);
        s.push('\n');
    }
    s.push_str("\nfunction             index sites  proven   time\n");
    let (mut sites, mut proven) = (0, 0);
    let mut max_us = 0;
    for f in &r.report.fns {
        if f.sites > 0 {
            s.push_str(&format!("{:<20} {:>11} {:>7} {:>6.2}ms{}\n", f.name, f.sites, f.proven, f.micros as f64 / 1000.0, if f.budget_hit { "  (budget hit: some checks kept)" } else { "" }));
        }
        sites += f.sites;
        proven += f.proven;
        max_us = max_us.max(f.micros);
    }
    let total = r.checked + r.elided;
    s.push_str(&format!(
        "\nstatic:  {}/{} index sites proven in bounds\ndynamic: {}/{} bounds checks erased at run time ({:.1}%)\nslowest function: {:.2}ms\n",
        proven,
        sites,
        r.elided,
        total,
        if total == 0 { 100.0 } else { 100.0 * r.elided as f64 / total as f64 },
        max_us as f64 / 1000.0
    ));
    s.push_str(&format!("arithmetic: {} Int + - * proven unable to overflow (checks removed)\n", r.report.fns.iter().map(|f| f.arith_proven).sum::<usize>()));
    s.push_str("output identical with checks erased; every erased access was re-validated by the VM\n");
    if let Some(p) = smt_path {
        let body = r.report.smt.join(";; ---\n");
        std::fs::write(p, body).map_err(|e| error::Error::new(ast::Span::default(), format!("can't write {}: {}", p, e)))?;
        s.push_str(&format!("wrote {} proof obligations (each should be unsat) to {}\n", r.report.smt.len(), p));
    }
    Ok(s)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Run on a thread with a large stack: the tree-walking interpreter recurses deeply.
    let t0 = std::time::Instant::now();
    let run = move || {
        let r = real_main(args);
        if std::env::var_os("TRINE_REPORT_STEPS").is_some() && sysio::grants().max_steps.is_some() {
            eprintln!("steps: {}", interp::steps());
        }
        r
    };
    // WebAssembly (the playground) has no threads: its stack is set at link time instead
    #[cfg(target_family = "wasm")]
    let r: std::thread::Result<Result<(), String>> = Ok(run());
    #[cfg(not(target_family = "wasm"))]
    let r = {
        // 512 MiB for the default 20,000 levels; for a deeper `--max-depth`, 16 KiB a level (a
        // simple recursive function uses about 6 here)
        // (#17); reserved, not used, until the recursion gets there
        let depth = sysio::depth_arg(&std::env::args().collect::<Vec<_>>()).unwrap_or(sysio::DEFAULT_DEPTH) as usize;
        let stack = (512usize << 20).max(depth.saturating_mul(16 << 10));
        match std::thread::Builder::new().stack_size(stack).spawn(run.clone()) {
            Ok(t) => t.join(),
            // native code reserves its own: only the interpreter and the VM need this one, and
            // they refuse the deep limit if they're used (`prepare_run`)
            Err(e) => {
                *SHORT_STACK.lock().unwrap() = Some(format!("can't reserve a {} MiB stack for --max-depth={} ({}): run it natively, or with a smaller limit", stack >> 20, depth, e));
                std::thread::Builder::new().stack_size(512 << 20).spawn(run).expect("spawn").join()
            }
        }
    };
    if std::env::var_os("TRINE_PROFILE_COMPILE").is_some() {
        eprintln!("compile profile: {} type check(s), {:.1} ms total", types::CHECKS.load(std::sync::atomic::Ordering::Relaxed), t0.elapsed().as_secs_f64() * 1e3);
    }
    let handle = r;
    match handle {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(msg)) => {
            // `exit(code)` in the program (M2)
            if let Some(code) = msg.strip_prefix(interp::EXIT) {
                return ExitCode::from(code.parse::<u8>().unwrap_or(1));
            }
            if !msg.is_empty() {
                eprintln!("{}", msg);
            }
            ExitCode::FAILURE
        }
        Err(_) => ExitCode::FAILURE,
    }
}
