//! `trine test` (M7): runs the `test "name":` blocks of Trine files.
//!
//! ```text
//! test "parse reads numbers":
//!   assert_eq(parse("12"), Ok(12))
//!   assert(len(parse_all("1,2")) == 2, "two numbers")
//! ```
//!
//! `trine test` (the current directory, recursively), `trine test file.tr dir/ ...`. Each test
//! runs on its own; its output is shown only when it fails, with the error and its call stack.
//! The ownership VM runs them by default (`--interp`: the interpreter; `--native`: one debug
//! build per file, bounds re-checked, each test a run of it). `--filter TEXT` runs the tests
//! whose name contains TEXT. The exit status is 1 when a test fails.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Engine {
    Vm,
    Interp,
    Native,
}

fn collect(p: &Path, out: &mut Vec<PathBuf>) {
    if p.is_dir() {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        let mut es: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        es.sort();
        for e in es {
            let name = e.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') || name == "target" {
                continue;
            }
            if e.is_dir() {
                collect(&e, out);
            } else if name.ends_with(".tr") && std::fs::read_to_string(&e).map_or(false, |s| has_tests(&s)) {
                out.push(e);
            }
        }
    } else {
        out.push(p.to_path_buf());
    }
}

fn has_tests(src: &str) -> bool {
    src.lines().any(|l| l.starts_with("test \""))
}

struct Outcome {
    name: String,
    ok: bool,
    output: String,
    error: String,
}

pub fn run(args: &[String]) -> Result<(), String> {
    let engine = if args.iter().any(|a| a == "--native") {
        Engine::Native
    } else if args.iter().any(|a| a == "--interp") {
        Engine::Interp
    } else {
        Engine::Vm
    };
    let filter = args.iter().position(|a| a == "--filter").and_then(|i| args.get(i + 1)).cloned();
    let mut targets: Vec<PathBuf> = Vec::new();
    let mut skip_next = false;
    for a in args {
        if std::mem::replace(&mut skip_next, false) {
            continue;
        }
        if a == "--filter" {
            skip_next = true;
            continue;
        }
        if !a.starts_with("--") {
            targets.push(PathBuf::from(a));
        }
    }
    if targets.is_empty() {
        targets.push(PathBuf::from("."));
    }
    let mut files = Vec::new();
    for t in &targets {
        if !t.exists() {
            return Err(format!("no such file or directory: {}", t.display()));
        }
        collect(t, &mut files);
    }
    let started = std::time::Instant::now();
    let (mut passed, mut failed, mut broken) = (0, 0, 0);
    let mut failures: Vec<(String, Outcome)> = Vec::new();
    for f in &files {
        let path = f.to_string_lossy().replace('\\', "/");
        let path = path.strip_prefix("./").unwrap_or(&path).to_string();
        match run_file(&path, engine, filter.as_deref()) {
            Err(e) => {
                println!("{}: can't run its tests:\n{}", path, e);
                broken += 1;
            }
            Ok(outcomes) => {
                for o in outcomes {
                    println!("test {}: {} ... {}", path, o.name, if o.ok { "ok" } else { "FAILED" });
                    if o.ok {
                        passed += 1;
                    } else {
                        failed += 1;
                        failures.push((path.clone(), o));
                    }
                }
            }
        }
    }
    if !failures.is_empty() {
        println!("\nfailures:");
        for (p, o) in &failures {
            println!("\n---- {}: {} ----", p, o.name);
            if !o.output.is_empty() {
                print!("{}", o.output);
                if !o.output.ends_with('\n') {
                    println!();
                }
            }
            print!("{}", o.error);
            if !o.error.ends_with('\n') {
                println!();
            }
        }
    }
    let secs = started.elapsed().as_secs_f64();
    println!("\n{} passed, {} failed{} ({:.2} s)", passed, failed, if broken > 0 { format!(", {} file(s) didn't compile", broken) } else { String::new() }, secs);
    if passed + failed + broken == 0 {
        println!("(no tests found: a test is `test \"name\":` at the top level of a .tr file)");
    }
    if failed + broken > 0 {
        return Err(format!("{}{}", crate::interp::EXIT, 1));
    }
    Ok(())
}

fn run_file(path: &str, engine: Engine, filter: Option<&str>) -> Result<Vec<Outcome>, String> {
    crate::modules::reset();
    let (src, prog) = crate::modules::load(path)?;
    let checked = crate::types::check(&prog).map_err(|e| crate::every::report(&prog, e, path, &src))?;
    let lowered;
    let relowered;
    let (prog, exec) = if checked.info.needs_lowering() {
        lowered = crate::records::desugar(&prog, &checked.info);
        relowered = crate::types::check(&lowered).map_err(|e| e.render(path, &src))?;
        (&lowered, &relowered)
    } else {
        (&prog, &checked)
    };
    // the file's own tests, in order (an imported module's run when that file is tested)
    let mut tests: Vec<(u32, String, String)> = prog
        .items
        .iter()
        .filter_map(|it| match it {
            crate::ast::Item::Fn(f) if f.span.line < crate::modules::LINE_BASE => crate::parser::test_name(&f.name).map(|n| (f.span.line, f.name.clone(), n.to_string())),
            _ => None,
        })
        .filter(|(_, _, n)| filter.map_or(true, |t| n.contains(t)))
        .collect();
    tests.sort();
    let mut out = Vec::new();
    // the tests' pretend files (`fake_sys`, `fake_dir`), a folder each, gone when they are done
    let root = crate::sysio::temp_folder("test")?;
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _remove = Remove(root.clone());
    match engine {
        Engine::Native => {
            *crate::cgen::TEST_ENTRY.lock().unwrap() = Some(tests.iter().map(|(_, f, _)| f.clone()).collect());
            let built = crate::cgen::build_checked(prog, exec, path, None, true, None, None, false);
            *crate::cgen::TEST_ENTRY.lock().unwrap() = None;
            let (exe, _) = built?;
            for (k, (_, _, name)) in tests.iter().enumerate() {
                std::fs::create_dir(root.join(k.to_string())).map_err(|e| e.to_string())?;
                let o = std::process::Command::new(&exe).env("TRINE_TEST", k.to_string()).env("TRINE_LEAKCHECK", "1").env("TRINE_FAKE_ROOT", root.join(k.to_string())).args(crate::sysio::to_cli(crate::sysio::grants())).output().map_err(|e| format!("can't run {}: {}", exe.display(), e))?;
                let err = String::from_utf8_lossy(&o.stderr).into_owned();
                out.push(Outcome {
                    name: name.clone(),
                    ok: o.status.success(),
                    output: String::from_utf8_lossy(&o.stdout).into_owned(),
                    error: crate::runcache::render_native_stderr(&err, path),
                });
            }
            let _ = std::fs::remove_dir_all(exe.parent().unwrap());
        }
        Engine::Vm | Engine::Interp => {
            let ir = (engine == Engine::Vm).then(|| crate::perceus::prepare(&crate::ir::lower_checked(prog, exec), crate::perceus::Strategy::Perceus { borrow: true, reuse: false }));
            for (_, fname, name) in &tests {
                crate::sysio::fake_root(Some(root.join(out.len().to_string())));
                std::fs::create_dir(root.join(out.len().to_string())).map_err(|e| e.to_string())?;
                crate::interp::capture_output(true);
                crate::interp::start_clock();
                let r = match &ir {
                    Some(ir) => crate::irvm::Vm::new(ir, false).run_fn(fname),
                    None => crate::interp::Interp::new(prog).run_fn(fname),
                };
                let output = crate::interp::take_output();
                crate::interp::capture_output(false);
                crate::sysio::fake_root(None);
                out.push(Outcome { name: name.clone(), ok: r.is_ok(), output, error: r.err().map(|e| e.render(path, &src)).unwrap_or_default() });
            }
        }
    }
    Ok(out)
}
