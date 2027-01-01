//! End-to-end tests: golden programs, error messages, and content-hash properties.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Runs trine with the run cache off, so `run` means the interpreter (the reference) in tests;
/// `fast_run_*` tests exercise the cache explicitly.
fn trine(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_trine")).args(args).env("TRINE_NO_CACHE", "1").output().expect("run trine");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn golden_programs_match_expected_output() {
    let dir = root().join("examples");
    let mut n = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let expected = std::fs::read_to_string(path.with_extension("out")).expect("missing .out file");
            let (ok, stdout, stderr) = trine(&["run", path.to_str().unwrap()]);
            assert!(ok, "{} failed:\n{}", path.display(), stderr);
            assert_eq!(stdout, expected, "output mismatch for {}", path.display());
            n += 1;
        }
    }
    assert!(n >= 7);
}

fn expect_error(file: &str, needle: &str) {
    let path = root().join("tests/errors").join(file);
    let (ok, _, stderr) = trine(&["run", path.to_str().unwrap()]);
    assert!(!ok, "{} should fail", file);
    assert!(stderr.contains(needle), "{}: expected error containing {:?}, got:\n{}", file, needle, stderr);
}

#[test]
fn safety_errors_are_caught_and_explained() {
    expect_error("non_exhaustive.tr", "not exhaustive: missing Rect");
    expect_error("immutable.tr", "`total` is immutable");
    expect_error("break_outside_loop.tr", "`break` outside a loop");
    expect_error("continue_in_lambda.tr", "`continue` outside a loop (a lambda's body is a function of its own)");
    expect_error("mismatch.tr", "expected Int, found Str");
    expect_error("typo.tr", "did you mean `compute`?");
    expect_error("bounds.tr", "index 3 is out of bounds");
    expect_error("overflow.tr", "integer overflow");
    expect_error("try_wrong_return.tr", "`?` may return None early, but the enclosing function returns Int");
    expect_error("try_not_option.tr", "`?` needs an Option or a Result, found Int");
    expect_error("try_error_types.tr", "`?` may return the error of Result[Int, Str] early, but the enclosing function returns Result[Int, Int]");
    expect_error("generic_unknown_param.tr", "unknown type variable `b` in `P`; declare it as a parameter: `type Pair[a, b] = ...`");
    expect_error("generic_arity.tr", "type `Option` takes 1 type argument(s), got 2");
    expect_error("generic_mismatch.tr", "expected Box[Int], found Box[Str]");
    expect_error("record_no_field.tr", "Point has no field `z` (fields: x, y)");
    expect_error("map_float_key.tr", "a Float can't be a map key or set element");
    expect_error("map_wrong_key.tr", "expected Str, found Int");
    expect_error("map_in_int.tr", "`in` needs a List, Map, Set or Str, found Int");
    expect_error("set_fn_element.tr", "can't be a map key or set element");
    expect_error("map_remove_ambiguous.tr", "can't tell whether `remove` is given a Map or a Set here");
    expect_error("map_missing_key.tr", "key \"b\" is not in the map");
    expect_error("record_partial_field.tr", "only some variants of Shape have field `r` (Circle does, Rect doesn't); use `match`");
    expect_error("record_missing_arg.tr", "missing field(s) `y` in `Point(...)`");
    expect_error("record_wrong_update.tr", "field `x` of Point is Float, found Str");
    expect_error("record_named_fn_args.tr", "named arguments (`name: value`) are only for constructors with named fields");
    expect_error("record_ambiguous.tr", "several types have a field `size`; annotate which one is meant here");
    expect_error("trait_missing_impl.tr", "Float doesn't implement `Show` (add `impl Show for Float`)");
    expect_error("trait_missing_where.tr", "write `impl Show for List[a] where a: Show`");
    expect_error("trait_missing_method.tr", "impl Pair for Int is missing method `right`");
    expect_error("trait_ambiguous.tr", "Option[a] doesn't implement `Size`");
    expect_error("trait_not_general.tr", "this method only works when `a` in `impl First for List[a]` is Int");
    expect_error("ord_on_list.tr", "expected comparable (Int, Float, Str, or a tuple of those), found List[Int]");
    expect_error("negative_mod_index.tr", "index -2 is out of bounds for a list of length 3");
}

/// Traits: requirements are inferred into signatures (no more defaulting `<` and `+` to Int),
/// known-type calls skip dispatch, and constrained generics are specialized per type.
#[test]
fn traits_infer_requirements_and_specialize() {
    let p = root().join("examples/traits.tr");
    let (ok, stdout, stderr) = trine(&["check", p.to_str().unwrap()]);
    assert!(ok, "{}", stderr);
    for want in [
        "insert  : (Tree[a], a) -> Tree[a] where a: Ord",
        "both    : (a, b) -> Str where a: Describe, b: Describe",
        "dot     : (List[a], List[a], a) -> a where a: Num",
    ] {
        assert!(stdout.contains(want), "missing {:?} in\n{}", want, stdout);
    }
    let (ok, ir, stderr) = trine(&["ir", p.to_str().unwrap()]);
    assert!(ok, "{}", stderr);
    // specialized copies exist, e.g. the tree insert at Str and the numeric dot at Float
    assert!(ir.contains("fn insert<Tree[Str], Str, Tree[Str]>"), "{}", ir);
    assert!(ir.contains("fn dot<List[Float], List[Float], Float, Float>"), "{}", ir);
    // main never goes through a dispatcher: every trait call there is at a known type
    let main = ir.split("fn main():").nth(1).unwrap().split("\nfn ").next().unwrap();
    let dispatchers: Vec<usize> = ir.split("\nfn ").enumerate().filter(|(_, f)| f.starts_with("describe(") || f.starts_with("weight(")).map(|(i, _)| i).collect();
    assert_eq!(dispatchers.len(), 2);
    for d in dispatchers {
        assert!(!main.contains(&format!("call #{}(", d)), "main calls a dispatcher:\n{}", main);
    }
}

/// Generic types: polymorphic signatures are inferred, and type parameter names don't affect hashes.
#[test]
fn generic_types_infer_and_hash_by_structure() {
    let (ok, stdout, stderr) = trine(&["check", root().join("examples/generics.tr").to_str().unwrap()]);
    assert!(ok, "{}", stderr);
    for want in ["to_list     : (Tree[a], List[a]) -> List[a]", "unwrap_or   : (Option[a], a) -> a", "map_option  : (Option[a], (a) -> b) -> Option[b]", "add_strings : (Str, Str) -> Result[Int, Str]"] {
        assert!(stdout.contains(want), "missing {:?} in\n{}", want, stdout);
    }
    let dir = std::env::temp_dir().join(format!("trine-generic-hash-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = hashes("type Pair[a, b] = P(a, b)\n\nfn first(p):\n  match p:\n    P(x, _) => x\n", &dir);
    let b = hashes("type Pair[k, v] = P(k, v)\n\nfn first(p):\n  match p:\n    P(y, _) => y\n", &dir);
    let c = hashes("type Pair[a, b] = P(b, a)\n\nfn first(p):\n  match p:\n    P(x, _) => x\n", &dir);
    assert_eq!(a, b, "renaming type parameters must not change hashes");
    assert_ne!(a[0].1, c[0].1, "swapping field types is a different type");
    std::fs::remove_dir_all(&dir).ok();
}

/// `return` and `?` inside a lambda leave the lambda in every engine (the interpreter used to
/// leave the enclosing function, and the checker typed it against the enclosing function).
#[test]
fn return_inside_lambda_leaves_the_lambda() {
    let dir = std::env::temp_dir().join(format!("trine-lambda-ret-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("l.tr");
    std::fs::write(&p, "fn main():\n  let f = fn(o) => Some(o? + 1)\n  print(f(None))\n  print(f(Some(1)))\n  let g = fn(x) => if x > 0: x else: 0\n  print(g(-3))\n  print(\"after\")\n").unwrap();
    let want = "None\nSome(2)\n0\nafter\n";
    for flags in [&[][..], &["--vm"][..], &["--vm", "--naive"][..]] {
        let mut args = vec!["run", p.to_str().unwrap()];
        args.extend_from_slice(flags);
        let (ok, stdout, stderr) = trine(&args);
        assert!(ok, "{:?}: {}", flags, stderr);
        assert_eq!(stdout, want, "{:?}", flags);
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn polymorphic_types_are_inferred_without_annotations() {
    let (ok, stdout, _) = trine(&["check", root().join("examples/higher_order.tr").to_str().unwrap()]);
    assert!(ok);
    assert!(stdout.contains("map     : (a, (b) -> c) -> List[c] where a: Iter[b]"), "{}", stdout);
    assert!(stdout.contains("compose : ((a) -> b, (b) -> c) -> (a) -> c"), "{}", stdout);
}

fn hashes(src: &str, dir: &Path) -> Vec<(String, String)> {
    let p = dir.join("p.tr");
    std::fs::write(&p, src).unwrap();
    let (ok, stdout, stderr) = trine(&["hash", p.to_str().unwrap()]);
    assert!(ok, "{}", stderr);
    stdout
        .lines()
        .map(|l| {
            let parts: Vec<&str> = l.split_whitespace().collect();
            (parts[2].to_string(), parts[0].to_string())
        })
        .collect()
}

#[test]
fn hashes_ignore_names_but_track_meaning() {
    let dir = std::env::temp_dir().join(format!("trine-hash-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = "fn total(xs):\n  var acc = 0\n  for x in xs:\n    acc = acc + x\n  acc\n\nfn avg(xs):\n  total(xs) / len(xs)\n";
    let renamed = a.replace("total", "sum_all").replace("acc", "running");
    let changed = renamed.replace("running + x", "running + x * 2");

    let h1 = hashes(a, &dir);
    let h2 = hashes(&renamed, &dir);
    let h3 = hashes(&changed, &dir);
    // renaming a function and a local keeps every hash
    assert_eq!(h1[0].1, h2[0].1);
    assert_eq!(h1[1].1, h2[1].1);
    // changing behaviour changes the hash, and the dependent's hash too
    assert_ne!(h2[0].1, h3[0].1);
    assert_ne!(h2[1].1, h3[1].1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ownership_vm_matches_golden_output_under_every_strategy() {
    for entry in std::fs::read_dir(root().join("examples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
            for flags in [&["--vm", "--naive"][..], &["--vm", "--no-borrow"][..], &["--vm"][..], &["--vm", "--no-reuse"][..]] {
                let mut args = vec!["run", path.to_str().unwrap()];
                args.extend_from_slice(flags);
                let (ok, stdout, stderr) = trine(&args);
                assert!(ok, "{} {:?} failed:\n{}", path.display(), flags, stderr);
                assert_eq!(stdout, expected, "{} {:?}", path.display(), flags);
            }
        }
    }
}

/// Checking a contract counts no references a check written by hand wouldn't: `result` and the
/// parameters are read where they are, not through references of their own.
#[test]
fn contracts_add_no_reference_counting() {
    let dir = std::env::temp_dir().join(format!("trine-contract-rc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.tr");
    let main = "\nfn main():\n  let a = A(\"x\", [1, 2])\n  print(g(a, 1))\n  print(a)\n";
    let program = |body: &str| format!("type A = A(owner: Str, xs: List[Int])\n\nfn g(a: A, n: Int) -> A:\n{}{}", body, main);
    let dups = |body: &str| -> (String, String) {
        std::fs::write(&f, program(body)).unwrap();
        let (ok, out, err) = trine(&["rc", f.to_str().unwrap()]);
        assert!(ok, "{}", err);
        let row: Vec<&str> = out.lines().find(|l| l.starts_with("perceus+reuse")).unwrap().split_whitespace().collect();
        (row[1].to_string(), out)
    };
    let new = "A(a.owner + \"!\", [n])\n";
    for (what, cond) in [("the result", "len(result.xs) > 0"), ("a parameter", "result.owner != a.owner")] {
        let (with, out) = dups(&format!("  ensures {}\n  {}", cond, new));
        let (by_hand, _) = dups(&format!("  let r = {}  if not ({}): print(\"broken\")\n  r\n", new, cond.replace("result", "r")));
        assert_eq!(with, by_hand, "{}\n{}", what, out);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Bet 1 regression guard: Perceus + borrow inference removes >= 90% of refcount *overhead*
/// (rc ops that are not the final free of an object) on every golden program.
#[test]
fn bet1_refcount_overhead_removed_at_least_90_percent() {
    for entry in std::fs::read_dir(root().join("examples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let (ok, stdout, stderr) = trine(&["rc", path.to_str().unwrap()]);
            assert!(ok, "{}: {}", path.display(), stderr);
            let removed = |strategy: &str| -> f64 {
                let row = stdout.lines().find(|l| l.starts_with(strategy)).unwrap();
                let pcts: Vec<f64> = row.split_whitespace().filter(|w| w.ends_with('%')).map(|w| w.trim_end_matches('%').parse().unwrap()).collect();
                pcts[1]
            };
            // The shipped pipeline (borrowing + drop-reuse) must clear the bar on every program.
            // One documented exception, with its own floor so it still guards against regressions:
            // sorting.tr's key function `fn((w, n)) => (-n, w)` is called through a function
            // value, and those always take owned arguments, so each call gets its own reference
            // to the element and the new key shares its string (about 2 of its 21 remaining rc
            // ops per element; 95.5% without that line). Lifting it needs borrowed parameters
            // for calls through function values (see docs/FBIP.md).
            let floor = if path.file_name().map_or(false, |n| n == "sorting.tr") { 85.0 } else { 90.0 };
            let full = removed("perceus+reuse");
            assert!(full >= floor, "{}: only {:.1}% of overhead removed\n{}", path.display(), full, stdout);
            // The original bet-1 programs must clear it with borrowing alone, as when the bet was
            // decided. (Later programs such as generics.tr rebuild trees in place, which is
            // drop-reuse's job: with borrowing alone, path copying has to dup the shared subtrees.)
            let original = ["calc", "fbip", "hello", "higher_order", "json", "matmul", "primes", "raytrace", "server", "shapes", "values"];
            if original.iter().any(|n| path.file_stem().unwrap() == *n) {
                let b = removed("perceus+borrow");
                assert!(b >= 90.0, "{}: only {:.1}% of overhead removed by borrowing\n{}", path.display(), b, stdout);
            }
        }
    }
}

/// Roadmap #11 regression guard: drop-reuse turns the tree rebuilds in fbip.tr into in-place
/// updates (allocations fall by more than 90%), and never increases rc ops on any program.
#[test]
fn fbip_reuse_converts_rebuilds_into_in_place_updates() {
    let rows = |file: &str| -> (Vec<u64>, Vec<u64>) {
        let (ok, stdout, stderr) = trine(&["rc", root().join("examples").join(file).to_str().unwrap()]);
        assert!(ok, "{}: {}", file, stderr);
        let nums = |prefix: &str| -> Vec<u64> {
            let row = stdout.lines().find(|l| l.starts_with(prefix)).unwrap();
            row.split_whitespace().filter_map(|w| w.trim_matches(|c| c == '(' || c == ')').parse::<u64>().ok()).collect()
        };
        (nums("perceus+borrow "), nums("perceus+reuse "))
    };
    // columns: dups drops frees rcops overhead copies inplace allocs reuses
    let (borrow, reuse) = rows("fbip.tr");
    assert!(reuse[8] > 10_000, "expected >10k reuses: {:?}", reuse);
    assert!(reuse[7] * 10 < borrow[7], "allocations should fall >90%: {:?} vs {:?}", borrow, reuse);
    for f in ["calc.tr", "json.tr", "server.tr", "shapes.tr", "raytrace.tr"] {
        let (b, r) = rows(f);
        assert!(r[3] <= b[3], "{}: reuse increased rc ops {:?} vs {:?}", f, b, r);
    }
}

/// Hostile inputs must fail fast with a clear error, never hang or crash the process.
#[test]
fn hostile_inputs_fail_fast_and_cleanly() {
    let cases = [
        ("deep_brackets.tr", "nested more than 256 levels"),
        ("long_chain.tr", "more than 10000 operators"),
        ("not_chain.tr", "nested more than 256 levels"),
        ("deep_blocks.tr", "nested more than 256 levels"),
        ("infinite_recursion.tr", "stack overflow: recursion is too deep"),
    ];
    for (file, needle) in cases {
        let path = root().join("tests/hostile").join(file);
        let start = std::time::Instant::now();
        let (ok, _, stderr) = trine(&["run", path.to_str().unwrap()]);
        let took = start.elapsed();
        assert!(!ok, "{} should be rejected", file);
        assert!(stderr.contains(needle), "{}: expected {:?}, got:\n{}", file, needle, stderr);
        assert!(took.as_secs_f64() < 5.0, "{} took {:?}", file, took);
        // the same input on the ownership VM
        let (ok, _, stderr) = trine(&["run", path.to_str().unwrap(), "--vm"]);
        assert!(!ok && stderr.contains(needle), "{} (vm): {}", file, stderr);
    }
}

/// Type checking stays fast at the maximum allowed nesting (was cubic: depth 500 took 3.3 s).
#[test]
fn deep_nesting_type_checks_quickly() {
    let dir = std::env::temp_dir().join(format!("trine-deep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("deep.tr");
    std::fs::write(&p, format!("fn main():\n  print({}{})\n", "[".repeat(250), "]".repeat(250))).unwrap();
    let start = std::time::Instant::now();
    let (ok, _, stderr) = trine(&["check", p.to_str().unwrap()]);
    assert!(ok, "{}", stderr);
    assert!(start.elapsed().as_secs_f64() < 1.0, "took {:?}", start.elapsed());
    std::fs::remove_dir_all(&dir).ok();
}

/// Bet 2 soundness: with proven bounds checks erased, every golden program produces exactly its
/// golden output, and the VM (which re-validates every erased access) reports no verifier bug.
#[test]
fn bet2_erased_checks_preserve_behaviour() {
    for entry in std::fs::read_dir(root().join("examples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
            let (ok, stdout, stderr) = trine(&["run", path.to_str().unwrap(), "--vm", "--reuse", "--prove"]);
            assert!(ok, "{}: {}", path.display(), stderr);
            assert_eq!(stdout, expected, "{}", path.display());
        }
    }
}

/// Bet 2 effectiveness: most run-time bounds checks are erased, deterministically (no budget hits).
#[test]
fn bet2_most_bounds_checks_erased() {
    let (mut erased, mut total) = (0u64, 0u64);
    for entry in std::fs::read_dir(root().join("examples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let (ok, stdout, stderr) = trine(&["bounds", path.to_str().unwrap()]);
            assert!(ok, "{}: {}", path.display(), stderr);
            assert!(!stdout.contains("budget hit"), "{} hit the work budget:\n{}", path.display(), stdout);
            let line = stdout.lines().find(|l| l.starts_with("dynamic:")).unwrap();
            let frac = line.split_whitespace().nth(1).unwrap();
            let (e, t) = frac.split_once('/').unwrap();
            erased += e.parse::<u64>().unwrap();
            total += t.parse::<u64>().unwrap();
        }
    }
    let pct = 100.0 * erased as f64 / total as f64;
    assert!(pct >= 95.0, "only {:.1}% of bounds checks erased ({}/{})", pct, erased, total);
}

/// Independent referee: every proof obligation the built-in prover discharged is confirmed UNSAT
/// by Z3. Skipped (with a note) when the z3 Python package isn't installed.
#[test]
fn bet2_proofs_cross_checked_by_z3() {
    let has_z3 = Command::new("python3").args(["-c", "import z3"]).output().map(|o| o.status.success()).unwrap_or(false);
    if !has_z3 {
        eprintln!("skipping z3 cross-check: `pip install z3-solver` to enable");
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-smt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root().join("examples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let out = dir.join(path.file_stem().unwrap()).with_extension("smt2");
            let (ok, _, stderr) = trine(&["bounds", path.to_str().unwrap(), "--smt", out.to_str().unwrap()]);
            assert!(ok, "{}", stderr);
            files.push(out);
        }
    }
    let mut cmd = Command::new("python3");
    cmd.arg(root().join("tools/z3_check.py"));
    cmd.args(&files);
    let out = cmd.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "z3 rejected some proofs:\n{}", text);
    assert!(text.contains("confirmed unsat"), "{}", text);
    std::fs::remove_dir_all(&dir).ok();
}

/// The verifier must never "prove" a genuinely unsafe access: real out-of-bounds bugs keep their
/// check and fail with the normal error (not a verifier bug, not silent memory corruption).
#[test]
fn bet2_never_erases_a_needed_check() {
    for file in ["bounds.tr", "off_by_one.tr"] {
        let path = root().join("tests/errors").join(file);
        let (ok, _, stderr) = trine(&["run", path.to_str().unwrap(), "--vm", "--prove"]);
        assert!(!ok, "{} should fail", file);
        assert!(stderr.contains("out of bounds") && !stderr.contains("verifier bug"), "{}: {}", file, stderr);
    }
}

/// Programs found by the fuzzer (roadmap S3) that once exposed real bugs. Each must behave
/// identically on the interpreter and on every VM strategy, with no ownership or verifier bug.
#[test]
fn claude_plugin_is_current() {
    // plugin/ is generated from the docs (tools/plugin.py): out of date, changed without a new
    // version, or breaking a rule of Claude's plugin directory fails here, before users see it
    if Command::new("python3").arg("-c").arg("pass").output().map(|o| !o.status.success()).unwrap_or(true) {
        return;
    }
    let r = Command::new("python3").arg(root().join("tools/plugin.py")).arg("--check").output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    // the entry the marketplace lists is the plugin's own name (installs fail otherwise)
    let manifest = std::fs::read_to_string(root().join("plugin/.claude-plugin/plugin.json")).unwrap();
    let market = std::fs::read_to_string(root().join(".claude-plugin/marketplace.json")).unwrap();
    assert!(manifest.contains("\"name\": \"trine-lang\"") && market.contains("\"name\": \"trine-lang\"") && market.contains("\"source\": \"./plugin\""));
    // the skill's advice holds: its Trine examples check, and the repetition rule it states is real
    let skill = std::fs::read_to_string(root().join("plugin/skills/trine/SKILL.md")).unwrap();
    assert!(skill.contains("fn pad(xs: List[Int], n: Int)"));
    let dir = std::env::temp_dir().join(format!("trine-plugin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("pad.tr");
    std::fs::write(&p, "fn pad(xs: List[Int], n: Int):\n  xs + [0] * n + xs * 2\n\nfn main():\n  print(pad([1], 2))\n").unwrap();
    let (ok, out, err) = trine(&["run", p.to_str().unwrap()]);
    assert!(ok && out == "[1, 0, 0, 1, 1]\n", "{} {}", out, err);
    std::fs::write(&p, "fn pad(xs, n):\n  len(xs * n)\n\nfn main():\n  print(pad([1], 2))\n").unwrap();
    let (ok, _, err) = trine(&["check", p.to_str().unwrap()]);
    assert!(!ok && err.contains("found Int"), "the skill says an unannotated parameter can't be repeated: {}", err);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn interpreter_counts_ranges_instead_of_building_them() {
    // `for i in range(n)` in the interpreter used to build the n-element list first: range(10**8)
    // took seconds and ~1.6 GB before the first round (a CI test hit --untrusted's time limit on it)
    let dir = std::env::temp_dir().join(format!("trine-range-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("r.tr");
    std::fs::write(&p, "fn main():\n  var t = 0\n  for i in range(1000000000000):\n    if i == 3:\n      break\n    t = t + i\n  for i in range(0, 9000000000000000000, 3000000000000000000):\n    t = t + 1\n  print(t)\n").unwrap();
    let (ok, out, err) = trine(&["run", p.to_str().unwrap(), "--interp", "--max-time=10"]);
    assert!(ok && out == "6\n", "{} {}", out, err);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn issues_from_the_first_stress_test_stay_fixed() {
    let dir = std::env::temp_dir().join(format!("trine-issues-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str, src: &str| {
        let p = dir.join(name);
        std::fs::write(&p, src).unwrap();
        p.to_str().unwrap().to_string()
    };
    // #8: nested index writes and a list updated through a record stay in place in the
    // interpreter and the VM (they copied the whole row or list on every write)
    let nested = file("nested.tr", "fn main():\n  var g = [[0] * 1000, [0]]\n  for i in range(500):\n    g[0][i] = i\n  var m = [{\"a\": 0}]\n  for i in range(100):\n    m[0][\"a\"] = i\n  print(g[0][499], m[0][\"a\"])\n");
    let record = file("record.tr", "type St = St(xs: List[Int], n: Int)\n\nfn bump(st: St, i: Int) -> St:\n  match st:\n    St(xs, n) =>\n      var ys = xs\n      ys[i] = i\n      St(ys, n)\n\nfn main():\n  var st = St(xs: [0] * 1000, n: 0)\n  for i in range(500):\n    st = bump(st, i)\n  print(st.xs[499])\n");
    for p in [&nested, &record] {
        let (ok, _, err) = trine(&["run", p, "--interp", "--stats"]);
        assert!(ok && err.contains(", 0 copied"), "interp copies in {}: {}", p, err);
        let (ok, _, err) = trine(&["run", p, "--vm", "--stats"]);
        assert!(ok && err.contains("copies 0 "), "vm copies in {}: {}", p, err);
    }
    // #9: `fix --apply` doesn't turn `var (a, b)` into `let` when b is reassigned
    let tuple = file("tuple.tr", "fn pair(n):\n  (n, n + 1)\n\nfn main():\n  var (a, b) = pair(1)\n  b = b + a\n  print(a, b)\n");
    let (_, _, err) = trine(&["lint", &tuple]);
    assert!(err.contains("but `b` in the same `var (...)` is"), "{}", err);
    let (ok, _, err) = trine(&["fix", &tuple, "--apply"]);
    assert!(ok && !err.contains("applied"), "{}", err);
    let (ok, out, err) = trine(&["run", &tuple]);
    assert!(ok && out == "1 3\n", "{}", err);
    // #10: running out of memory is an error naming the file on every engine, not an abort (a
    // list no machine can allocate: 4e12 elements, tried first, are lazily granted by macOS,
    // which then kills the program as it fills them)
    let big = file("big.tr", "fn main():\n  let xs = range(2305843009213693952)\n  print(len(xs))\n");
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, _, err) = trine(&["run", &big, engine]);
        assert!(!ok && err.contains("big.tr: runtime error: out of memory"), "{}: {}", engine, err);
    }
    // #12: a lambda's call adds no frame of its own in the interpreter (as in the VM and native)
    let lam = file("lam.tr", "fn work(i):\n  1 / (i - 3)\n\nfn main():\n  let ts = [spawn(fn() => work(i)) for i in range(6)]\n  print([wait(t) for t in ts])\n");
    let stacks: Vec<String> = ["--interp", "--vm"].iter().map(|e| trine(&["run", &lam, e]).2).collect();
    assert_eq!(stacks[0], stacks[1]);
    assert!(!stacks[0].contains("5:18"), "{}", stacks[0]);
    // #13: a built program takes its arguments with or without `--`, and refuses unknown options
    let args = file("args.tr", "fn main(sys):\n  print(args(sys))\n");
    let exe = dir.join("args.exe");
    assert!(trine(&["build", &args, "-o", exe.to_str().unwrap()]).0);
    let run = |a: &[&str]| {
        let o = Command::new(&exe).args(a).output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    assert_eq!(run(&["a", "b"]).1, "[\"a\", \"b\"]\n");
    assert_eq!(run(&["--", "a", "b"]).1, "[\"a\", \"b\"]\n");
    assert_eq!(run(&["in.txt", "--verbose"]).1, "[\"in.txt\", \"--verbose\"]\n");
    let (code, _, err) = run(&["--bogus", "a"]);
    assert!(code == Some(2) && err.contains("unknown option '--bogus'"), "{}", err);
    // #18: parse_float reads back what `str` prints for every Float
    let pf = file("pf.tr", "fn main():\n  for s in [\"inf\", \"-inf\", \"+inf\", \"NaN\", \"nan\", \"Infinity\", \"1e400\"]:\n    print(parse_float(s))\n  for x in [1.0 / 0.0, -1.0 / 0.0]:\n    print(parse_float(str(x)) == Some(x))\n");
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", &pf, engine]);
        assert!(ok && out == "Some(inf)\nSome(-inf)\nSome(inf)\nSome(NaN)\nNone\nNone\nSome(inf)\ntrue\ntrue\n", "{}: {} {}", engine, out, err);
    }
    // #11: on Windows, a name ending in a dot or a space is refused by every engine (Win32 drops
    // it, so native code opened "inside.txt" for "inside.txt." and the others didn't)
    if cfg!(windows) {
        std::fs::create_dir_all(dir.join("box")).unwrap();
        std::fs::write(dir.join("box").join("inside.txt"), "hello").unwrap();
        let dots = file("dots.tr", "fn main(sys):\n  match dir(sys, \"box\"):\n    Ok(d) =>\n      print(read_file(d, \"inside.txt\"))\n      print(read_file(d, \"inside.txt.\"))\n      print(read_file(d, \"inside.txt \"))\n    Err(e) => print(e)\n");
        let outs: Vec<String> = ["--interp", "--vm", "--native"]
            .iter()
            .map(|e| {
                let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", &dots, e, "--allow-read=box"]).env("TRINE_NO_CACHE", "1").current_dir(&dir).output().unwrap();
                String::from_utf8_lossy(&o.stdout).to_string()
            })
            .collect();
        assert!(outs[0].contains("Ok(\"hello\")") && outs[0].contains("Windows doesn't keep a name"), "{}", outs[0]);
        assert_eq!(outs[0], outs[1]);
        assert_eq!(outs[1], outs[2]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn features_from_the_first_stress_test() {
    // the working cases are in examples/stacks.tr (every engine, through the golden and
    // conformance tests); here: their errors, limits and tools
    let dir = std::env::temp_dir().join(format!("trine-features-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str, src: &str| {
        let p = dir.join(name);
        std::fs::write(&p, src).unwrap();
        p.to_str().unwrap().to_string()
    };
    // #15: exhaustiveness, where list patterns may appear, and only Lists
    for (src, msg) in [
        ("fn f(xs: List[Int]) -> Int:\n  match xs:\n    [] => 0\n    [x] => 1\n\nfn main():\n  print(f([]))\n", "not exhaustive: missing [_, _] and other lengths"),
        ("fn f(xs: List[Int]) -> Int:\n  match xs:\n    [x] => 1\n    [x, y, ..] => 2\n\nfn main():\n  print(f([]))\n", "not exhaustive: missing []"),
        ("fn f(o: Option[List[Int]]) -> Int:\n  match o:\n    Some([x]) => x\n    None => 0\n\nfn main():\n  print(f(None))\n", "nested in other patterns need a catch-all arm"),
        ("fn main():\n  let [a, b] = [1, 2]\n  print(a)\n", "a list pattern can only be used in a `match` arm"),
        ("fn main():\n  match \"ab\":\n    [a, b] => print(a)\n    _ => print(0)\n", "a list pattern takes a List apart, found Str"),
        ("fn main():\n  match [1]:\n    [.., x, ..] => print(x)\n    _ => print(0)\n", "only one `..`"),
    ] {
        let (ok, _, err) = trine(&["check", &file("lp.tr", src)]);
        assert!(!ok && err.contains(msg), "{}: {}", msg, err);
    }
    // #15: fmt keeps list patterns as written, and the result checks
    let pat = file("pat.tr", "fn f(xs: List[Int]) -> Int:\n  match xs:\n    [] => 0\n    [first, ..rest] => first + f(rest)\n\nfn g(xs: List[Int]) -> Int:\n  match xs:\n    [a, .., z] => a + z\n    _ => 0\n\nfn main():\n  print(f([1, 2, 3]), g([4, 5, 6]))\n");
    let before = std::fs::read_to_string(&pat).unwrap();
    assert!(trine(&["fmt", &pat]).0);
    assert_eq!(std::fs::read_to_string(&pat).unwrap(), before, "fmt changed list patterns");
    assert_eq!(trine(&["run", &pat]).1, "6 10\n");
    // #14, #19: their errors, the same on every engine
    for (call, msg) in [
        ("truncate([1, 2], 3)", "can't truncate a list of length 2 to 3"),
        ("swap([1, 2], 5, 0)", "index 5 is out of bounds for a list of length 2"),
        ("swap({\"a\": 1}, \"b\", 2)", "key \"b\" is not in the map"),
    ] {
        let p = file("err.tr", &format!("fn main():\n  print({})\n", call));
        for engine in ["--interp", "--vm", "--native"] {
            let (ok, _, err) = trine(&["run", &p, engine]);
            assert!(!ok && err.contains(msg), "{} {}: {}", call, engine, err);
        }
    }
    // #14: pop works in place (no copies) on the interpreter and the VM
    let stack = file("stack.tr", "fn main():\n  var xs = [0] * 1000\n  for i in range(500):\n    let (rest, _) = pop(xs)\n    xs = rest\n  print(len(xs))\n");
    let (ok, out, err) = trine(&["run", &stack, "--interp", "--stats"]);
    assert!(ok && out == "500\n" && err.contains(", 0 copied"), "{} {}", out, err);
    let (ok, _, err) = trine(&["run", &stack, "--vm", "--stats"]);
    assert!(ok && err.contains("copies 0 "), "{}", err);
    // #17: --max-depth raises the recursion limit on every engine, and built executables take it
    let deep = file("deep.tr", "fn depth(n):\n  if n == 0: 0 else: 1 + depth(n - 1)\n\nfn main():\n  print(depth(50000))\n");
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, _, err) = trine(&["run", &deep, engine]);
        assert!(!ok && err.contains("stack overflow: recursion is too deep"), "{}: {}", engine, err);
        let (ok, out, err) = trine(&["run", &deep, engine, "--max-depth=60000"]);
        assert!(ok && out == "50000\n", "{}: {}", engine, err);
    }
    let exe = dir.join("deep.exe");
    assert!(trine(&["build", &deep, "-o", exe.to_str().unwrap()]).0);
    let o = Command::new(&exe).arg("--max-depth=60000").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "50000\n");
    let o = Command::new(&exe).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("recursion is too deep"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fuzz_generator_writes_programs_that_check() {
    // seeds whose generated program the checker once rejected (a generator bug, not the compiler's):
    // 41141 repeated an unannotated parameter with `*`, which SPEC 3.3 reads as a number
    let dir = std::env::temp_dir().join(format!("trine-gen-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for seed in ["41141"] {
        let (ok, src, err) = trine(&["fuzz", "--show", seed]);
        assert!(ok, "{}", err);
        let p = dir.join(format!("case-{}.tr", seed));
        std::fs::write(&p, src).unwrap();
        let (ok, _, err) = trine(&["check", p.to_str().unwrap()]);
        assert!(ok, "seed {}: {}", seed, err);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fuzz_regressions_stay_fixed() {
    let dir = root().join("tests/fuzz_regressions");
    let mut n = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let p = path.to_str().unwrap();
            let (_, reference, ref_err) = trine(&["run", p]);
            let ref_msg = ref_err.lines().next().unwrap_or("").split(": ").last().unwrap_or("").to_string();
            for flags in [&["--vm", "--naive"][..], &["--vm", "--no-borrow"][..], &["--vm"][..], &["--vm", "--no-reuse"][..], &["--vm", "--reuse", "--prove"][..]] {
                let mut args = vec!["run", p];
                args.extend_from_slice(flags);
                let (_, out, err) = trine(&args);
                assert!(!err.contains("ownership bug") && !err.contains("verifier bug"), "{} {:?}: {}", p, flags, err);
                assert_eq!(out, reference, "{} {:?}", p, flags);
                let msg = err.lines().next().unwrap_or("").split(": ").last().unwrap_or("").to_string();
                assert_eq!(msg, ref_msg, "{} {:?}: error differs", p, flags);
            }
            // native debug builds fill freed memory (a use after free shows) and count objects
            if has_cc() {
                let out = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", p, "--native", "--debug"]).env("TRINE_LEAKCHECK", "1").env("TRINE_NO_CACHE", "1").output().unwrap();
                assert_eq!(String::from_utf8_lossy(&out.stdout), reference, "{} --native --debug", p);
                let err = String::from_utf8_lossy(&out.stderr);
                assert!(err.contains("0 live objects") || !err.contains("live objects"), "{} --native --debug leaks: {}", p, err);
            }
            n += 1;
        }
    }
    assert!(n >= 6);
}

/// The C compiler native builds use, as `trine toolchain` finds it (M0 P2).
fn cc() -> Option<String> {
    static CC: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    CC.get_or_init(|| {
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).arg("toolchain").output().ok()?;
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        let line = out.lines().find(|l| l.starts_with("C compiler: "))?;
        let rest = &line["C compiler: ".len()..];
        Some(rest[..rest.rfind(" (found by").unwrap_or(rest.len())].to_string())
    })
    .clone()
}

fn has_cc() -> bool {
    cc().is_some()
}

/// Roadmap #23: every golden program compiles to native code and produces exactly its golden output.
/// The debug build re-verifies every erased bounds check and must free every object it allocated.
#[test]
fn native_backend_matches_golden_output_without_leaks() {
    if !has_cc() {
        eprintln!("skipping native tests: no C compiler (set CC)");
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for entry in std::fs::read_dir(root().join("examples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(false, |e| e == "tr") {
            let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
            for debug in [false, true] {
                let exe = dir.join(format!("{}{}{}", path.file_stem().unwrap().to_str().unwrap(), if debug { "_dbg" } else { "" }, std::env::consts::EXE_SUFFIX));
                let mut args = vec!["build", path.to_str().unwrap(), "-o", exe.to_str().unwrap()];
                if debug {
                    args.push("--debug");
                }
                let (ok, _, stderr) = trine(&args);
                assert!(ok, "{}: build failed\n{}", path.display(), stderr);
                let out = Command::new(&exe).env("TRINE_LEAKCHECK", "1").output().unwrap();
                assert!(out.status.success(), "{}: {}", path.display(), String::from_utf8_lossy(&out.stderr));
                assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{} (debug={})", path.display(), debug);
                assert!(String::from_utf8_lossy(&out.stderr).contains("trine: 0 live objects"), "{} leaked: {}", path.display(), String::from_utf8_lossy(&out.stderr));
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Native runtime errors match the interpreter: same message, same position.
#[test]
fn native_errors_match_interpreter() {
    if !has_cc() {
        return;
    }
    for f in ["tests/errors/bounds.tr", "tests/errors/overflow.tr", "tests/errors/off_by_one.tr", "tests/hostile/infinite_recursion.tr"] {
        let p = root().join(f);
        let (_, _, interp) = trine(&["run", p.to_str().unwrap()]);
        let (ok, _, native) = trine(&["run", p.to_str().unwrap(), "--native"]);
        assert!(!ok, "{} should fail natively", f);
        assert_eq!(interp.lines().next().unwrap(), native.lines().next().unwrap(), "{}", f);
    }
}

/// Bet 3: random matrix shapes x random schedules (layouts, loop orders, tiles, vector widths) are
/// byte-identical to the interpreter, including wrong shapes that must fall back and fail identically.
#[test]
fn bet3_schedules_never_change_results() {
    if !has_cc() || Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipping schedule fuzz: needs a C compiler and python3");
        return;
    }
    let out = Command::new("python3").arg(root().join("tools/sched_fuzz.py")).args(["40", "7"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "schedule fuzz failed:\n{}", text);
    assert!(text.contains("all byte-identical"), "{}", text);
}

/// Invalid schedules are rejected with a reason, and the reference code is used (same output).
#[test]
fn bet3_invalid_schedules_are_rejected_safely() {
    if !has_cc() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-sched-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sched = dir.join("bad.sched");
    std::fs::write(&sched, "matmul:\n  order i j\n  vectorize t 4\ntranspose:\n  order j i\n").unwrap();
    let exe = dir.join(format!("k{}", std::env::consts::EXE_SUFFIX));
    let p = root().join("examples/kernels.tr");
    let (ok, _, stderr) = trine(&["build", p.to_str().unwrap(), "-o", exe.to_str().unwrap(), "--schedule", sched.to_str().unwrap()]);
    assert!(ok, "{}", stderr);
    assert!(stderr.contains("schedule matmul: NOT applied") && stderr.contains("order"), "{}", stderr);
    assert!(stderr.contains("schedule transpose: NOT applied"), "{}", stderr);
    let out = Command::new(&exe).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), std::fs::read_to_string(root().join("examples/kernels.out")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
}

/// Bet 4: in real git repositories the store stays invisible (status, add, diff, merge, conflicts,
/// clean, clone), is a pure cache (deterministic, corruption- and failure-tolerant), and after a
/// merge that renamed a definition it explains the resulting unknown name.
#[test]
fn bet4_store_is_invisible_to_git_workflows() {
    if Command::new("git").arg("--version").output().is_err() || Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipping bet 4: needs git and python3");
        return;
    }
    let out = Command::new("python3").arg(root().join("tools/bet4.py")).arg(env!("CARGO_BIN_EXE_trine")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}\n{}", text, String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("checks passed"), "{}", text);
}

/// Review: semdiff separates a definition's own change from changes that reach it through hashes.
#[test]
fn semdiff_separates_own_changes_from_dependency_changes() {
    let dir = std::env::temp_dir().join(format!("trine-semdiff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = "fn sq(x):\n  x * x\n\nfn f(x):\n  sq(x) + 1\n\nfn main():\n  print(f(3))\n";
    std::fs::write(dir.join("a.tr"), a).unwrap();
    std::fs::write(dir.join("b.tr"), a.replace("x * x", "x * x * 1")).unwrap();
    std::fs::write(dir.join("c.tr"), a.replace("sq", "square")).unwrap();
    let (ok, out, _) = trine(&["semdiff", dir.join("a.tr").to_str().unwrap(), dir.join("b.tr").to_str().unwrap()]);
    assert!(ok && out.contains("1 with code changes, 2 changed only through dependencies"), "{}", out);
    assert!(out.contains("changed   f                only through what it uses (sq)"), "{}", out);
    let (ok, out, _) = trine(&["semdiff", dir.join("a.tr").to_str().unwrap(), dir.join("c.tr").to_str().unwrap()]);
    assert!(ok && out.contains("2 unchanged, 1 renamed, 0 with code changes"), "{}", out);
    std::fs::remove_dir_all(&dir).ok();
}

/// Records: field access and `with` infer types, and updates of unique records (also nested, also
/// inside a list) happen in place: the particle simulation allocates only its initial objects.
#[test]
fn records_update_in_place() {
    let p = root().join("examples/records.tr");
    let (ok, out, err) = trine(&["check", p.to_str().unwrap()]);
    assert!(ok, "{}", err);
    assert!(out.contains("step     : (Particle, Float) -> Particle") && out.contains("scale    : (Vec2, Float) -> Vec2"), "{}", out);
    let (ok, out, err) = trine(&["rc", p.to_str().unwrap()]);
    assert!(ok, "{}", err);
    let row: Vec<&str> = out.lines().find(|l| l.starts_with("perceus+reuse")).unwrap().split_whitespace().collect();
    let (allocs, reuses): (u64, u64) = (row[row.len() - 2].parse().unwrap(), row[row.len() - 1].parse().unwrap());
    // 200 particles x 150 steps = 30,000 particle updates, each also rebuilding two Vec2s
    assert!(reuses >= 90_000 && allocs < 1_000, "allocs {} reuses {}\n{}", allocs, reuses, out);
}

/// S6: generated C and the runtime have no memory errors or undefined behaviour: every golden
/// program and a batch of fuzzed programs run clean under AddressSanitizer + UBSan (release builds,
/// so checks the verifier erased really are gone).
#[test]
fn native_code_is_clean_under_sanitizers() {
    if !has_cc() {
        return;
    }
    let probe = std::env::temp_dir().join(format!("trine-asan-probe-{}.c", std::process::id()));
    std::fs::write(&probe, "int main(void){return 0;}").unwrap();
    // compiled and run: on Windows a sanitizer build only starts with Clang's runtime DLL on the PATH
    let probe_exe = probe.with_extension(if cfg!(windows) { "exe" } else { "out" });
    let ok = Command::new(cc().unwrap()).arg(&probe).arg("-fsanitize=address,undefined").arg("-o").arg(&probe_exe).output().map(|o| o.status.success()).unwrap_or(false)
        && Command::new(&probe_exe).output().map(|o| o.status.success()).unwrap_or(false);
    std::fs::remove_file(&probe_exe).ok();
    std::fs::remove_file(&probe).ok();
    std::fs::remove_file(probe.with_extension("out")).ok();
    if !ok {
        eprintln!("skipping: the C compiler has no sanitizers");
        return;
    }
    let mut paths: Vec<_> = std::fs::read_dir(root().join("examples")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().map_or(false, |x| x == "tr")).collect();
    paths.sort();
    let handles: Vec<_> = paths
        .into_iter()
        .map(|p| {
            std::thread::spawn(move || {
                let out = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", p.to_str().unwrap(), "--native"]).env("TRINE_SANITIZE", "1").env("ASAN_OPTIONS", "detect_leaks=0").output().unwrap();
                let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
                let bad = stderr.lines().any(|l| l.contains("Sanitizer") || ((l.contains(".c:") || l.contains(".h:")) && l.contains(": runtime error: ")));
                let want = std::fs::read_to_string(p.with_extension("out")).unwrap();
                (p, !bad && String::from_utf8_lossy(&out.stdout) == want, stderr)
            })
        })
        .collect();
    for h in handles {
        let (p, ok, stderr) = h.join().unwrap();
        assert!(ok, "{} under sanitizers:\n{}", p.display(), stderr);
    }
    let (ok, out, err) = trine(&["fuzz", "--native", "--sanitize", "--release", "--cases", "24", "--seed", "4242"]);
    assert!(ok && out.contains("no failures"), "{}{}", out, err);
}

/// The run cache lives in the user's private cache ($TRINE_HOME/run), never in the project: each
/// test directory gets its own TRINE_HOME
fn trine_cached(dir: &std::path::Path, file: &str) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(dir).args(["run", file]).env("TRINE_RUN_VERBOSE", "1").env("TRINE_HOME", dir.join("trine-home")).output().expect("run trine");
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn wait_for_cache(dir: &std::path::Path) {
    for _ in 0..600 {
        let built = std::fs::read_dir(dir.join("trine-home/run")).map(|d| d.filter_map(|e| e.ok()).any(|e| e.file_name().len() == 32)).unwrap_or(false);
        let busy = std::fs::read_dir(dir.join("trine-home/run")).map(|d| d.filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().ends_with(".lock"))).unwrap_or(false);
        if built && !busy {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("background build never finished");
}

/// #43: a miss interprets at once and builds in the background; the next run is the cached native
/// build; an edit is a miss again. Output and exit status always match the interpreter's.
#[test]
fn fast_run_caches_native_builds() {
    if !has_cc() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-fastrun-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.tr"), "fn main():\n  for i in range(3):\n    print(i * i)\n").unwrap();
    let (code, out, err) = trine_cached(&dir, "p.tr");
    assert_eq!((code, out.as_str()), (0, "0\n1\n4\n"), "{}", err);
    assert!(err.contains("VM; building natively in the background"), "{}", err);
    wait_for_cache(&dir);
    let (code, out, err) = trine_cached(&dir, "p.tr");
    assert_eq!((code, out.as_str()), (0, "0\n1\n4\n"), "{}", err);
    assert!(err.contains("cached native build"), "{}", err);
    // an edit is a different program: interpreted again, never the stale build
    std::fs::write(dir.join("p.tr"), "fn main():\n  for i in range(3):\n    print(i + 100)\n").unwrap();
    let (code, out, err) = trine_cached(&dir, "p.tr");
    assert_eq!((code, out.as_str()), (0, "100\n101\n102\n"), "{}", err);
    assert!(err.contains("VM; building natively"), "{}", err);
    wait_for_cache(&dir);
    std::fs::remove_dir_all(&dir).ok();
}

/// #43: a long first run switches to the native build when it lands, replaying from the start and
/// skipping output already written; a later runtime error is reported exactly as the interpreter
/// reports it.
#[test]
fn fast_run_tiers_up_mid_run() {
    if !has_cc() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-tierup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = "fn fib(n):\n  if n < 2: n else: fib(n - 1) + fib(n - 2)\n\nfn main():\n  print(\"start\")\n  for i in range(30):\n    print(fib(i))\n  print(fib(31))\n  let xs = [1, 2, 3]\n  print(xs[fib(5)])\n";
    std::fs::write(dir.join("t.tr"), src).unwrap();
    let want = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&dir).args(["run", "t.tr", "--interp"]).output().unwrap();
    let (code, out, err) = trine_cached(&dir, "t.tr");
    assert!(err.contains("continuing natively"), "expected a tier-up: {}", err);
    assert_eq!(out, String::from_utf8_lossy(&want.stdout), "replayed output must match");
    assert_eq!(code, want.status.code().unwrap());
    let want_err = String::from_utf8_lossy(&want.stderr);
    assert!(err.ends_with(want_err.as_ref()), "error must match the interpreter's:\n{}\nvs\n{}", err, want_err);
    std::fs::remove_dir_all(&dir).ok();
}

/// #17: maps and sets are values (copies never change) yet update in place when unique: building a
/// 10,000-entry map allocates once, not once per insertion.
#[test]
fn maps_update_in_place() {
    let p = root().join("examples/collections.tr");
    let (ok, out, err) = trine(&["check", p.to_str().unwrap()]);
    assert!(ok, "{}", err);
    assert!(out.contains("word_counts     : (Str) -> Map[Str, Int]"), "{}", out);
    assert!(out.contains("graph_reachable : (Map[a, b], a) -> Set[a] where a: Key, b: Iter[a]"), "{}", out);
    let (ok, out, err) = trine(&["rc", p.to_str().unwrap()]);
    assert!(ok, "{}", err);
    let row: Vec<&str> = out.lines().find(|l| l.starts_with("perceus+reuse")).unwrap().split_whitespace().collect();
    let in_place: u64 = row[row.len() - 3].parse().unwrap();
    assert!(in_place >= 10_000, "{}", out);
}

/// Make a symbolic link; false when the platform or account doesn't allow it.
#[cfg(unix)]
fn symlink(target: &std::path::Path, link: &std::path::Path, _dir: bool) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn symlink(target: &std::path::Path, link: &std::path::Path, dir: bool) -> bool {
    if dir { std::os::windows::fs::symlink_dir(target, link).is_ok() } else { std::os::windows::fs::symlink_file(target, link).is_ok() }
}

/// Roadmap #21: nothing is reachable without a grant, and a granted directory can't be escaped
/// (`..`, absolute paths, symbolic links in or out, writing through a link, read-only views).
/// All three engines must refuse the same things with the same messages.
#[test]
fn capabilities_confine_programs_to_what_they_are_granted() {
    let base = std::env::temp_dir().join(format!("trine-caps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let data = base.join("data");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(data.join("a.txt"), "hello").unwrap();
    std::fs::write(base.join("secret.txt"), "secret").unwrap();
    if !symlink(&base.join("secret.txt"), &data.join("out_link"), false) || !symlink(&base, &data.join("sub/up"), true) {
        eprintln!("skipped: this account can't make symbolic links (Windows needs Developer Mode)");
        return;
    }
    let prog = base.join("p.tr");
    std::fs::write(
        &prog,
        r#"fn show(r):
  match r:
    Ok(x) => print(x)
    Err(e) => print("error: " + e)

fn main(sys):
  print(args(sys))
  show(env(sys, "TRINE_CAPS_TEST"))
  show(env(sys, "HOME"))
  match dir(sys, "data"):
    Err(e) => print("error: " + e)
    Ok(d) =>
      show(read_file(d, "a.txt"))
      for name in ["../secret.txt", "/etc/passwd", "out_link", "sub/up/secret.txt", "sub/../../secret.txt", "missing", "sub"]:
        show(read_file(d, name))
      for name in ["../x.txt", "out_link", "sub/up/x.txt", "..", "new.txt", "sub/new.txt"]:
        match write_file(d, name, "pwned"):
          Ok(u) => print("wrote " + name)
          Err(e) => print("error: " + e)
      match write_file(readonly(d), "ro.txt", "x"):
        Ok(u) => print("wrote ro.txt")
        Err(e) => print("error: " + e)
      match subdir(d, "sub"):
        Ok(s) =>
          print(s)
          show(read_file(s, "../a.txt"))
        Err(e) => print("error: " + e)
      match subdir(d, "sub/up"):
        Ok(s) => print("escaped via subdir")
        Err(e) => print("error: " + e)
      match list_dir(d):
        Ok(xs) => print(xs)
        Err(e) => print("error: " + e)
  match dir(sys, "."):
    Ok(d) => print("got the parent")
    Err(e) => print("error: " + e)
"#,
    )
    .unwrap();
    let expected = r#"["x", "--allow-read=nope"]
granted
error: no permission to read $HOME (run with --allow-env=HOME)
hello
error: '../secret.txt' is outside the directory
error: '/etc/passwd' is outside the directory
error: 'out_link' is outside the directory
error: 'sub/up/secret.txt' is outside the directory
error: 'sub/../../secret.txt' is outside the directory
error: 'missing' doesn't exist
error: 'sub' is a directory
error: '../x.txt' is outside the directory
error: 'out_link' is outside the directory
error: 'sub/up/x.txt' is outside the directory
error: '..' is outside the directory
wrote new.txt
wrote sub/new.txt
error: can't write 'ro.txt': the directory is read-only
<dir data/sub>
error: '../a.txt' is outside the directory
error: 'sub/up' is outside the directory
["a.txt", "new.txt", "out_link", "sub"]
error: no permission for '.' (run with --allow-read=. or --allow-write=.)
"#;
    for engine in ["--interp", "--vm", "--native"] {
        let _ = std::fs::remove_file(data.join("new.txt"));
        let _ = std::fs::remove_file(data.join("sub/new.txt"));
        let out = Command::new(env!("CARGO_BIN_EXE_trine"))
            .current_dir(&base)
            .args(["run", "p.tr", engine, "--allow-write=data", "--allow-env=TRINE_CAPS_TEST", "--", "x", "--allow-read=nope"])
            .env("TRINE_CAPS_TEST", "granted")
            .env("TRINE_NO_CACHE", "1")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{}: {}", engine, String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read_to_string(base.join("secret.txt")).unwrap(), "secret", "{}", engine);
        assert!(!base.join("x.txt").exists(), "{} escaped", engine);
    }
    // the cached path must pass grants and arguments to the native executable too
    for _ in 0..2 {
        let _ = std::fs::remove_file(data.join("new.txt"));
        let _ = std::fs::remove_file(data.join("sub/new.txt"));
        let out = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&base).args(["run", "p.tr", "--allow-write=data", "--allow-env=TRINE_CAPS_TEST", "--", "x", "--allow-read=nope"]).env("TRINE_CAPS_TEST", "granted").env("TRINE_HOME", base.join("trine-home")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
        wait_for_cache(&base);
    }
    // a type error: authority can't be conjured
    std::fs::write(&prog, "fn helper():\n  args(1)\n\nfn main():\n  print(helper())\n").unwrap();
    let (ok, _, stderr) = trine(&["check", prog.to_str().unwrap()]);
    assert!(!ok && stderr.contains("expected Sys, found Int"), "{}", stderr);
    let _ = std::fs::remove_dir_all(&base);
}

/// Roadmap #44: every corpus error has a stable code in `--json` output, and `trine fix --apply`
/// repairs exactly the ones with a mechanical fix (the rest need a decision about intent).
#[test]
fn json_diagnostics_have_codes_and_mechanical_fixes_repair_programs() {
    let expected: &[(&str, &str, bool)] = &[
        ("bounds", "index-out-of-bounds", false),
        ("generic_arity", "type-arity", true),
        ("generic_mismatch", "type-mismatch", false),
        ("generic_unknown_param", "unknown-type-variable", true),
        ("immutable", "immutable", true),
        ("json_of_data", "type-mismatch", true),
        ("map_float_key", "not-a-key", false),
        ("map_in_int", "bad-in", false),
        ("map_missing_key", "missing-key", false),
        ("map_remove_ambiguous", "ambiguous-collection", true),
        ("map_wrong_key", "type-mismatch", false),
        ("mismatch", "type-mismatch", false),
        ("non_exhaustive", "non-exhaustive", true),
        ("off_by_one", "index-out-of-bounds", false),
        ("ord_on_list", "not-comparable", false),
        ("overflow", "overflow", false),
        ("record_ambiguous", "ambiguous-field", true),
        ("record_missing_arg", "missing-field", true),
        ("record_named_fn_args", "named-args-on-function", true),
        ("record_no_field", "no-such-field", true),
        ("record_partial_field", "partial-field", false),
        ("record_wrong_update", "field-type", false),
        ("set_fn_element", "not-a-key", false),
        ("trait_ambiguous", "missing-impl", true),
        ("trait_missing_impl", "missing-impl", true),
        ("trait_missing_method", "missing-method", true),
        ("trait_missing_where", "missing-where", true),
        ("trait_not_general", "impl-not-general", false),
        ("try_error_types", "try-error-type", true),
        ("tuple_assign", "tuple-part", false),
        ("tuple_index_range", "tuple-part", false),
        ("tuple_index_variable", "tuple-part", false),
        ("tuple_untyped", "tuple-part", false),
        ("unknown_type", "unknown-type", true),
        ("unused_branch_value", "branch-types", true),
        ("whole_division_floats", "whole-division", false),
        ("try_not_option", "try-not-option", true),
        ("try_wrong_return", "try-return-type", true),
        ("typo", "unknown-name", true),
        ("break_outside_loop", "outside-loop", false),
        ("continue_in_lambda", "outside-loop", false),
        ("task_conn_twice", "task-moved", false),
        ("task_conn_loop", "task-moved", false),
        ("task_sys", "task-authority", false),
        ("task_dir", "task-authority", false),
        ("async_as_value", "async-as-value", false),
        ("negative_mod_index", "index-out-of-bounds", false),
    ];
    let dir = std::env::temp_dir().join(format!("trine-fix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let corpus = std::fs::read_dir("tests/errors").unwrap().filter(|e| e.as_ref().unwrap().path().extension().map_or(false, |x| x == "tr")).count();
    assert_eq!(corpus, expected.len(), "a new error test needs an entry here");
    for (name, code, fixable) in expected {
        let src = format!("tests/errors/{}.tr", name);
        let (ok, _, stderr) = trine(&["run", &src, "--interp", "--json"]);
        assert!(!ok);
        let line = stderr.lines().find(|l| l.starts_with('{')).unwrap_or_else(|| panic!("{}: no JSON in {}", name, stderr));
        assert!(line.contains(&format!("\"code\":\"{}\"", code)), "{}: {}", name, line);
        assert!(line.contains("\"line\":") && line.contains("\"fixes\":["), "{}", line);
        // repair a copy with the fixes alone
        let copy = dir.join(format!("{}.tr", name));
        std::fs::copy(&src, &copy).unwrap();
        let (_, stdout, _) = trine(&["fix", copy.to_str().unwrap(), "--apply"]);
        let checks = stdout.contains("checks");
        assert_eq!(checks, *fixable || code.contains("bounds") || *code == "overflow" || *code == "missing-key", "{}: {}", name, stdout);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The language card's examples compile, run, and print what the card says.
#[test]
fn language_card_examples_run() {
    let card = std::fs::read_to_string("docs/CARD.md").unwrap();
    let mut blocks = Vec::new();
    let mut rest = card.as_str();
    while let Some(i) = rest.find("```") {
        let after = &rest[i + 3..];
        let nl = after.find('\n').unwrap();
        let kind = after[..nl].trim().to_string();
        let body_end = after[nl + 1..].find("```").unwrap();
        blocks.push((kind, after[nl + 1..nl + 1 + body_end].to_string()));
        rest = &after[nl + 1 + body_end + 3..];
    }
    let dir = std::env::temp_dir().join(format!("trine-card-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut ran = 0;
    for (i, (kind, body)) in blocks.iter().enumerate() {
        if kind != "trine" {
            continue;
        }
        let f = dir.join(format!("b{}.tr", i));
        std::fs::write(&f, body).unwrap();
        let (ok, stdout, stderr) = trine(&["run", f.to_str().unwrap(), "--interp"]);
        assert!(ok, "card block {}: {}", i, stderr);
        let (k2, want) = &blocks[i + 1];
        assert_eq!(k2, "output");
        assert_eq!(&stdout, want, "card block {}", i);
        ran += 1;
    }
    assert!(ran >= 3);
    // under 4k tokens: roughly 4 characters per token
    assert!(card.len() < 16000, "the card is {} bytes; keep it under ~4k tokens", card.len());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Roadmap #34: the formatter. Every Trine file in the repository is already formatted;
/// messy code gets the canonical layout; formatting never changes tokens and is stable
/// (checked inside `fmt` itself, here on generated programs too).
#[test]
fn formatter_is_canonical_stable_and_meaning_preserving() {
    for dir in ["examples", "bench", "bench/v1", "tests/errors"] {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().map_or(false, |x| x == "tr") {
                let (ok, _, stderr) = trine(&["fmt", p.to_str().unwrap(), "--check"]);
                assert!(ok, "{}", stderr);
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("trine-fmt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let messy = dir.join("messy.tr");
    std::fs::write(&messy, "type Shape=|Circle(r:Float)\n   |Rect( w : Float,h:Float )\nfn area( s ) :\n    match s :\n        Circle(r)=>3.0*r*r   # circle\n        Rect(w,h) =>w*h\nfn main():\n    let xs=[ 1,-2 , 3 ]\n    var t=0\n\n\n\n    for x in xs :\n        t = t+x*-1\n    print( t , area(Circle(2.0)) , -t)\n    let f=fn( a )=>a+1\n    if t>0 and not (t==3) : print(f(1)) else : print(xs[0]-1)\n    print({\"a\":1, \"b\":-2})\n").unwrap();
    let (ok, out, stderr) = trine(&["fmt", messy.to_str().unwrap(), "--stdout"]);
    assert!(ok, "{}", stderr);
    assert_eq!(out, "type Shape = | Circle(r: Float)\n  | Rect(w: Float, h: Float)\n\nfn area(s):\n  match s:\n    Circle(r) => 3.0 * r * r  # circle\n    Rect(w, h) => w * h\n\nfn main():\n  let xs = [1, -2, 3]\n  var t = 0\n\n  for x in xs:\n    t = t + x * -1\n  print(t, area(Circle(2.0)), -t)\n  let f = fn(a) => a + 1\n  if t > 0 and not (t == 3): print(f(1)) else: print(xs[0] - 1)\n  print({\"a\": 1, \"b\": -2})\n");
    // generated programs: fmt checks token equality and stability internally
    for seed in 1..80 {
        let (_, prog, _) = trine(&["fuzz", "--show", &seed.to_string()]);
        let f = dir.join("g.tr");
        std::fs::write(&f, prog).unwrap();
        let (ok, _, stderr) = trine(&["fmt", f.to_str().unwrap()]);
        assert!(ok, "seed {}: {}", seed, stderr);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Roadmap #34: lint warnings carry codes and fixes; `trine fix --apply` applies them.
#[test]
fn lint_warnings_have_codes_and_fixes() {
    let dir = std::env::temp_dir().join(format!("trine-lint-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("l.tr");
    std::fs::write(&f, "fn helper(x): x + 1\n\nfn fact(n): if n < 2: 1 else: n * fact(n - 1)\n\nfn main():\n  var total = 0\n  var n = 5\n  let unused = n * 2\n  for i in range(n):\n    total = total + i\n  print(total + fact(3))\n").unwrap();
    let p = f.to_str().unwrap();
    let (_, _, stderr) = trine(&["lint", p, "--json"]);
    let codes: Vec<&str> = stderr.lines().filter_map(|l| l.split("\"code\":\"").nth(1)).map(|r| r.split('"').next().unwrap()).collect();
    assert_eq!(codes, ["unused-function", "var-never-reassigned", "unused-variable"], "{}", stderr);
    assert!(stderr.contains("\"severity\":\"warning\""));
    let (ok, out, _) = trine(&["fix", p, "--apply"]);
    assert!(ok, "{}", out);
    let fixed = std::fs::read_to_string(&f).unwrap();
    assert!(fixed.contains("let n = 5") && fixed.contains("let _unused") && fixed.contains("var total"), "{}", fixed);
    // the recursive `fact` is used by main; `helper` stays (no automatic fix for an unused function)
    let (_, _, stderr) = trine(&["lint", p]);
    assert_eq!(stderr.matches("warning").count(), 1, "{}", stderr);
    let (ok, doc, _) = trine(&["doc", p]);
    assert!(ok && doc.contains("`fact : (Int) -> Int`"), "{}", doc);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Roadmap S4: resource limits. Steps (calls + loop iterations) are counted identically by all
/// three engines, so a program stops at the same point everywhere; output and time limits stop
/// runaway programs; the memory limit is enforced by native code.
#[test]
fn resource_limits_stop_runaway_programs() {
    let dir = std::env::temp_dir().join(format!("trine-limits-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "trait Sz:\n  fn sz(self) -> Int\n\nimpl Sz for Int:\n  fn sz(self) -> Int: self\n\nfn fib(n): if n < 2: n else: fib(n - 1) + fib(n - 2)\n\nfn twice(f, x): f(f(x))\n\nfn main():\n  var k = 0\n  for i in range(30):\n    print(str(i) + \" \" + str(fib(i % 12) + twice(fn(y) => y + 1, i) + sz(i)))\n    for j in [1, 2]:\n      k = k + j\n  var w = 0\n  while w < 3:\n    w = w + 1\n  print(k + w)\n").unwrap();
    let ps = p.to_str().unwrap();
    // every engine needs exactly the same number of steps
    let mut needed = Vec::new();
    for engine in ["--interp", "--vm", "--native"] {
        let out = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", ps, engine, "--max-steps=1000000000"]).env("TRINE_NO_CACHE", "1").env("TRINE_REPORT_STEPS", "1").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        let n: u64 = err.lines().find_map(|l| l.strip_prefix("steps: ")).unwrap_or_else(|| panic!("{}: {}", engine, err)).parse().unwrap();
        needed.push(n);
    }
    assert!(needed.iter().all(|n| *n == needed[0]), "step counts differ: {:?}", needed);
    // one step short: every engine stops after printing the same lines
    let short = format!("--max-steps={}", needed[0] - 1);
    let mut outs = Vec::new();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", ps, engine, &short]);
        assert!(!ok && err.contains("step limit reached"), "{}: {}", engine, err);
        outs.push(out);
    }
    assert!(outs.iter().all(|o| *o == outs[0]) && outs[0].lines().count() == 30, "{:?}", outs);
    let (ok, _, _) = trine(&["run", ps, "--native", &format!("--max-steps={}", needed[0])]);
    assert!(ok);
    // output limit: same lines everywhere
    let mut outs = Vec::new();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", ps, engine, "--max-output=40"]);
        assert!(!ok && err.contains("output limit reached (--max-output=40)"), "{}: {}", engine, err);
        assert!(out.len() <= 40);
        outs.push(out);
    }
    assert!(outs.iter().all(|o| *o == outs[0]), "{:?}", outs);
    // time limit on an endless loop
    let spin = dir.join("spin.tr");
    std::fs::write(&spin, "fn main():\n  var i = 0\n  while i >= 0:\n    i = (i + 1) % 1000\n  print(i)\n").unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let t = std::time::Instant::now();
        let (ok, _, err) = trine(&["run", spin.to_str().unwrap(), engine, "--max-time=0.5"]);
        assert!(!ok && err.contains("time limit reached"), "{}: {}", engine, err);
        assert!(t.elapsed().as_secs_f64() < 8.0, "{} took {:?}", engine, t.elapsed());
    }
    // memory limit, on every engine (the interpreter and the VM count their allocations, #10)
    let hog = dir.join("hog.tr");
    std::fs::write(&hog, "fn main():\n  var xs = []\n  var i = 0\n  while i < 1000000000:\n    xs = push(xs, \"item number \" + str(i))\n    i = i + 1\n  print(len(xs))\n").unwrap();
    for engine in ["--native", "--interp", "--vm"] {
        let (ok, _, err) = trine(&["run", hog.to_str().unwrap(), engine, "--max-mem=64M"]);
        assert!(!ok && err.contains("runtime error: memory limit reached (--max-mem=67108864)"), "{}: {}", engine, err);
    }
    // an executable built without step counting refuses --max-steps instead of ignoring it
    let exe = dir.join("p.exe");
    let (ok, _, _) = trine(&["build", ps, "-o", exe.to_str().unwrap()]);
    assert!(ok);
    let out = Command::new(&exe).arg("--max-steps=10").output().unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("built without step counting"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Roadmap #31: the REPL shows definitions' types and expressions' values and types, keeps a
/// session, and rejects (without keeping) input that doesn't check or fails at run time.
#[test]
fn repl_session_shows_types_and_values() {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_trine")).arg("repl").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let script = "1 + 2\nfn sq(x): x * x\n\nsq(7)\nlet xs = [1, 2, 3]\nvar total = 0\nfor x in xs:\n  total = total + sq(x)\n\ntotal\nf\"total is {total}\"\nprint(\"hi\")\nnope + 1\nxs[10]\ntotal + 1\n:type sq\n:quit\n";
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout,
        "3 : Int\nsq : (a) -> a where a: Num\n49 : Int\n14 : Int\n\"total is 14\" : Str\nhi\n<repl>:1:1: type error: unknown name `nope` — did you mean `None`?\n   1 | nope + 1\n       ^\n<repl>:1:4: runtime error: index 10 is out of bounds for a list of length 3\n   1 | xs[10]\n          ^\n15 : Int\n(a) -> a where a: Num\n"
    );
}

/// Roadmap #18a/b: modules. Imports merge into one program (all engines agree), only `pub` names
/// are visible, errors point into the right file, cycles are reported, and the run cache notices
/// a change in an imported file.
#[test]
fn modules_import_pub_names_and_report_errors_in_the_right_file() {
    let dir = std::env::temp_dir().join(format!("trine-mods-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("lib/shapes.tr"), "pub type Shape =\n  | Sq(s: Int)\n  | Re(w: Int, h: Int)\n\nfn sq(x): x * x\n\npub fn area(s):\n  match s:\n    Sq(a) => sq(a)\n    Re(w, h) => w * h\n").unwrap();
    std::fs::write(dir.join("util.tr"), "import \"lib/shapes.tr\" as sh\n\npub fn total(xs):\n  var t = 0\n  for x in xs:\n    t = t + sh.area(x)\n  t\n").unwrap();
    std::fs::write(dir.join("main.tr"), "import \"lib/shapes.tr\" as sh\nimport \"util.tr\"\n\nfn main():\n  let xs = [sh.Sq(3), sh.Re(w: 2, h: 5)]\n  print(util.total(xs))\n  match xs[0]:\n    sh.Sq(a) => print(a)\n    _ => print(0)\n  print(xs[1])\n").unwrap();
    let main = dir.join("main.tr");
    let m = main.to_str().unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", m, engine]);
        assert!(ok, "{}: {}", engine, err);
        assert_eq!(out, "19\n3\nRe(2, 5)\n", "{}", engine);
    }
    let (_, out, _) = trine(&["check", m]);
    assert!(out.contains("util.total  : (a) -> Int where a: Iter[shapes.Shape]"), "{}", out);
    // private names stay private; errors point into the file they're in
    let e1 = dir.join("e1.tr");
    std::fs::write(&e1, "import \"lib/shapes.tr\" as sh\n\nfn main():\n  print(sh.sq(2))\n").unwrap();
    let (ok, _, err) = trine(&["run", e1.to_str().unwrap()]);
    assert!(!ok && err.contains("`sq` is private to lib/shapes.tr"), "{}", err);
    std::fs::write(dir.join("bad.tr"), "pub fn f(): 1 + \"s\"\n").unwrap();
    let e2 = dir.join("e2.tr");
    std::fs::write(&e2, "import \"bad.tr\"\n\nfn main():\n  print(bad.f())\n").unwrap();
    let (ok, _, err) = trine(&["run", e2.to_str().unwrap()]);
    assert!(!ok && err.contains("bad.tr:1:") && err.contains("1 + \"s\""), "{}", err);
    std::fs::write(dir.join("c1.tr"), "import \"c2.tr\"\n\npub fn f(): 1\n").unwrap();
    std::fs::write(dir.join("c2.tr"), "import \"c1.tr\"\n\npub fn g(): 2\n").unwrap();
    let e3 = dir.join("e3.tr");
    std::fs::write(&e3, "import \"c1.tr\"\n\nfn main():\n  print(c1.f())\n").unwrap();
    let (ok, _, err) = trine(&["run", e3.to_str().unwrap()]);
    assert!(!ok && err.contains("import cycle"), "{}", err);
    // the cached native build is rebuilt when an imported file changes
    let run = || Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&dir).args(["run", "main.tr"]).env("TRINE_HOME", dir.join("trine-home")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run().stdout), "19\n3\nRe(2, 5)\n");
    wait_for_cache(&dir);
    assert_eq!(String::from_utf8_lossy(&run().stdout), "19\n3\nRe(2, 5)\n");
    std::fs::write(dir.join("lib/shapes.tr"), std::fs::read_to_string(dir.join("lib/shapes.tr")).unwrap().replace("Sq(a) => sq(a)", "Sq(a) => sq(a) + 100")).unwrap();
    assert_eq!(String::from_utf8_lossy(&run().stdout), "119\n3\nRe(2, 5)\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Roadmap #35a/#47a-c: local packages from trine.toml, per-module capability reports, the clock
/// and the pure random generator (same sequence in every engine).
#[test]
fn packages_caps_per_module_clock_and_random() {
    let dir = std::env::temp_dir().join(format!("trine-pkg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("geo")).unwrap();
    std::fs::create_dir_all(dir.join("app/src")).unwrap();
    std::fs::write(dir.join("geo/lib.tr"), "pub fn area(w, h): w * h\n\npub fn read(d: Dir) -> Str:\n  match read_file(d, \"x\"):\n    Ok(t) => t\n    Err(e) => e\n").unwrap();
    std::fs::write(dir.join("app/trine.toml"), "[package]\nname = \"app\"\n\n[dependencies]\ngeo = { path = \"../geo\" }\n").unwrap();
    let main = dir.join("app/src/main.tr");
    std::fs::write(&main, "import \"geo\"\n\nfn rolls(s0, n):\n  var s = s0\n  var out = []\n  for i in range(n):\n    s = random(s)\n    out = push(out, random_below(s, 6) + 1)\n  out\n\nfn main(sys):\n  print(geo.area(3, 4))\n  print(rolls(42, 10))\n  print(now(sys) > 1700000000.0)\n  print(len(rolls(seed(sys), 3)))\n").unwrap();
    let m = main.to_str().unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", m, engine]);
        assert!(ok, "{}: {}", engine, err);
        assert_eq!(out, "12\n[2, 3, 3, 4, 3, 3, 6, 2, 5, 1]\ntrue\n3\n", "{}", engine);
    }
    let (_, out, _) = trine(&["caps", m]);
    assert!(out.contains("modules (a module can only use the authority passed to it") && out.contains("geo: given a Dir: read"), "{}", out);
    std::fs::write(&main, "import \"nope\"\n\nfn main():\n  print(1)\n").unwrap();
    let (ok, _, err) = trine(&["run", m]);
    assert!(!ok && err.contains("unknown package `nope`"), "{}", err);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn par_map_matches_map_on_every_engine() {
    let dir = std::env::temp_dir().join(format!("trine-parmap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "fn collatz(n: Int) -> Int:\n  var x = n\n  var steps = 0\n  while x != 1:\n    if x % 2 == 0:\n      x = x / 2\n    else:\n      x = 3 * x + 1\n    steps = steps + 1\n  steps\n\nfn main():\n  let ys = par_map(collatz, range(1, 20001))\n  var t = 0\n  for y in ys:\n    t = t + y\n  print(t)\n  print(ys[26])\n  let k = 3\n  print(par_map(fn(x) => x * k, [1, 2, 3]))\n  print(par_map(fn(s) => s + \"!\", [\"a\", \"b\"]))\n  print(par_map(fn(x) => sqrt(x), [1.0, 4.0]))\n").unwrap();
    let ps = p.to_str().unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", ps, engine]);
        assert!(ok, "{}: {}", engine, err);
        assert_eq!(out, "1834634\n111\n[3, 6, 9]\n[\"a!\", \"b!\"]\n[1.0, 2.0]\n", "{}", engine);
    }
    // collatz is pure scalar code (may run on threads); main is not
    let c = dir.join("p.c");
    let (ok, _, err) = trine(&["build", ps, "-o", dir.join("p").to_str().unwrap(), "--emit-c", c.to_str().unwrap()]);
    assert!(ok, "{}", err);
    let src = std::fs::read_to_string(&c).unwrap();
    let pure = src.split("static int trine_fn_pure").nth(1).unwrap().split("return 0;").next().unwrap().to_string();
    assert!(pure.contains("case 0: return 1;"), "{}", pure);
    // an error inside a worker is reported exactly as in a sequential run: the first failing element
    let e = dir.join("e.tr");
    std::fs::write(&e, "fn inv(n: Int) -> Int:\n  1000000 / (n - 3000)\n\nfn main():\n  print(len(par_map(inv, range(1, 10000))))\n").unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, _, err) = trine(&["run", e.to_str().unwrap(), engine]);
        assert!(!ok && err.contains("e.tr:2:11: runtime error: division by zero"), "{}: {}", engine, err);
    }
}

#[test]
fn one_scalar_field_constructors_need_no_heap_cell() {
    let dir = std::env::temp_dir().join(format!("trine-imm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = root().join("examples/immediates.tr");
    let c = dir.join("p.c");
    let (ok, _, err) = trine(&["build", p.to_str().unwrap(), "-o", dir.join("p").to_str().unwrap(), "--emit-c", c.to_str().unwrap()]);
    assert!(ok, "{}", err);
    let src = std::fs::read_to_string(&c).unwrap();
    assert!(src.contains("mk_imm("), "Some(Int) should be an immediate");
    let want = std::fs::read_to_string(root().join("examples/immediates.out")).unwrap();
    let (ok, out, err) = trine(&["run", p.to_str().unwrap(), "--native"]);
    assert!(ok, "{}", err);
    assert_eq!(out, want);
}

#[test]
fn extern_c_functions_on_numbers() {
    let dir = std::env::temp_dir().join(format!("trine-ffi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "extern fn hypot(x: Float, y: Float) -> Float\nextern fn ldexp(x: Float, e: Int) -> Float\nextern fn getpid() -> Int\n\nfn main():\n  print(hypot(3.0, 4.0))\n  print(ldexp(1.5, 4))\n  print(getpid() > 0)\n").unwrap();
    let ps = p.to_str().unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        // pure math runs; anything else needs the grant
        let (ok, out, err) = trine(&["run", ps, engine]);
        assert!(!ok && out == "5.0\n24.0\n" && err.contains("calling the C function `getpid` needs permission (run with --allow-c)"), "{}: {} {}", engine, out, err);
        let (ok, out, err) = trine(&["run", ps, engine, "--allow-c"]);
        assert!(ok && out == "5.0\n24.0\ntrue\n", "{}: {} {}", engine, out, err);
    }
    let (_, out, _) = trine(&["caps", ps]);
    assert!(out.contains("pure math, always allowed: hypot, ldexp") && out.contains("UNCHECKED, need --allow-c to run: getpid"), "{}", out);
    // declarations are checked when the program is compiled
    std::fs::write(&p, "extern fn no_such_fn(x: Int) -> Int\n\nfn main():\n  print(no_such_fn(1))\n").unwrap();
    let (ok, _, err) = trine(&["check", ps]);
    assert!(!ok && err.contains("no C function `no_such_fn`"), "{}", err);
    std::fs::write(&p, "extern fn hypot(x: Map[Str, Int], y: Float) -> Float\n\nfn main():\n  print(1)\n").unwrap();
    let (ok, _, err) = trine(&["check", ps]);
    assert!(!ok && err.contains("C takes Int, Float, Bool"), "{}", err);
}

#[test]
fn python_script_as_a_capability() {
    if Command::new("python3").arg("-c").arg("pass").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("python3 not available: skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-py-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("helper.py"), "print('to stderr')\ndef mean(xs):\n    return sum(xs) / len(xs)\ndef boom():\n    raise ValueError('bad')\n").unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "fn ask(py, f, args):\n  match py_call(py, f, args):\n    Ok(v) => print(v)\n    Err(e) => print(\"error: \" + e)\n\nfn main(sys):\n  match dir(sys, \".\"):\n    Err(e) => print(e)\n    Ok(d) =>\n      match python(d, \"helper.py\"):\n        Err(e) => print(e)\n        Ok(py) =>\n          ask(py, \"mean\", \"[[1, 2, 3, 4]]\")\n          ask(py, \"boom\", \"[]\")\n          ask(py, \"_x\", \"[]\")\n          ask(py, \"mean\", \"[1], \\\"fn\\\": \\\"boom\\\"\")\n      match python(d, \"../helper.py\"):\n        Err(e) => print(e)\n        Ok(_) => print(\"escaped!\")\n").unwrap();
    let want = "2.5\nerror: ValueError: bad\nerror: NameError: no function '_x' in the script\nerror: JSONDecodeError: Extra data: line 1 column 4 (char 3)\n'../helper.py' is outside the directory\n";
    for engine in ["--interp", "--vm", "--native"] {
        let out = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&dir).args(["run", "p.tr", engine, "--allow-read=.", "--allow-python"]).env("TRINE_NO_CACHE", "1").output().unwrap();
        let o = String::from_utf8_lossy(&out.stdout);
        assert_eq!(o, want, "{}: {}", engine, String::from_utf8_lossy(&out.stderr));
        // without the grant: refused
        let out = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&dir).args(["run", "p.tr", engine, "--allow-read=."]).env("TRINE_NO_CACHE", "1").output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("running Python needs permission (run with --allow-python)"), "{}", engine);
    }
    let (_, out, _) = trine(&["caps", p.to_str().unwrap()]);
    assert!(out.contains("ask  : (Py, Str, Str) -> Unit") && out.contains("a running Python script (outside Trine's checks)"), "{}", out);
}

#[test]
fn language_server_diagnostics_hover_and_inlay_hints() {
    use std::io::{BufRead, BufReader, Read, Write};
    let mut p = Command::new(env!("CARGO_BIN_EXE_trine")).arg("lsp").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut inp = p.stdin.take().unwrap();
    let mut out = BufReader::new(p.stdout.take().unwrap());
    let mut send = |m: &str| {
        write!(inp, "Content-Length: {}\r\n\r\n{}", m.len(), m).unwrap();
        inp.flush().unwrap();
    };
    let mut recv = || -> String {
        let mut n = 0;
        loop {
            let mut l = String::new();
            out.read_line(&mut l).unwrap();
            let l = l.trim();
            if l.is_empty() {
                break;
            }
            if let Some(v) = l.strip_prefix("Content-Length:") {
                n = v.trim().parse().unwrap();
            }
        }
        let mut b = vec![0; n];
        out.read_exact(&mut b).unwrap();
        String::from_utf8(b).unwrap()
    };
    send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    assert!(recv().contains(r#""hoverProvider":true"#));
    let text = "fn area(r):\\n  3.0 * r * r\\n\\nfn main():\\n  let a = area(2.0)\\n  print(a)\\n";
    send(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"file:///tmp/t.tr","text":"{}"}}}}}}"#, text));
    assert!(recv().contains(r#""diagnostics":[]"#));
    send(r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///tmp/t.tr"},"position":{"line":5,"character":8}}}"#);
    assert!(recv().contains("a : Float"));
    send(r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":"file:///tmp/t.tr"}}}"#);
    let h = recv();
    assert!(h.contains(r#""label":": Float""#) && h.contains(r#""label":"(Float) -> Float""#), "{}", h);
    let bad = text.replace("print(a)", "print(a + true)");
    send(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"file:///tmp/t.tr"}},"contentChanges":[{{"text":"{}"}}]}}}}"#, bad));
    let d = recv();
    assert!(d.contains(r#""severity":1"#) && d.contains(r#""line":5"#), "{}", d);
    send(r#"{"jsonrpc":"2.0","id":4,"method":"shutdown"}"#);
    recv();
    send(r#"{"jsonrpc":"2.0","method":"exit"}"#);
    assert!(p.wait().unwrap().success());
}

#[test]
fn generators_are_checked_with_yields_in_the_signature() {
    let dir = std::env::temp_dir().join(format!("trine-gen-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    let ps = p.to_str().unwrap();
    std::fs::write(&p, "fn evens(n: Int) yields Int:\n  for i in range(n):\n    if i % 2 == 0:\n      yield i\n\nfn tens(xs) yields Int:\n  for x in xs:\n    yield x * 10\n\nfn main():\n  for e in evens(10):\n    print(e)\n").unwrap();
    let (ok, out, err) = trine(&["check", ps]);
    assert!(ok && out.contains("evens : (Int) -> Gen[Int]") && out.contains("tens  : (a) -> Gen[Int] where a: Iter[Int]"), "{} {}", out, err);
    let (ok, out, err) = trine(&["run", ps]);
    assert!(ok && out == "0\n2\n4\n6\n8\n", "{} {}", out, err);
    for engine in ["--vm", "--native"] {
        let (ok, out, err) = trine(&["run", ps, engine]);
        assert!(ok && out == "0\n2\n4\n6\n8\n", "{}: {} {}", engine, out, err);
    }
    for (src, want) in [
        ("fn f():\n  yield 1\n\nfn main():\n  f()\n", "`yield` is only allowed in a generator: declare the function with `yields Int`"),
        ("fn f(n) yields Int:\n  yield \"x\"\n\nfn main():\n  print(1)\n", "expected Int, found Str"),
        ("fn f(n) yields Int:\n  yield 1\n\nfn main():\n  print(f(1) + 1)\n", "expected Gen[Int], found Int"),
        ("fn f(n) -> Int yields Int:\n  yield 1\n  3\n\nfn main():\n  print(1)\n", "can't return a value"),
        ("fn f(n) yields Int:\n  let g = fn(x) => x\n  yield 1\n\nfn main():\n  for i in f(3):\n    print(i)\n", ""),
    ] {
        std::fs::write(&p, src).unwrap();
        let (ok, _, err) = trine(&["check", ps]);
        if want.is_empty() {
            assert!(ok, "{}", err);
        } else {
            assert!(!ok && err.contains(want), "{}: {}", src, err);
        }
    }
    // the fix for a stray `yield` is certain: declare the generator
    std::fs::write(&p, "fn f(n):\n  yield n + 1\n\nfn main():\n  for x in f(1):\n    print(x)\n").unwrap();
    let (ok, _, err) = trine(&["fix", ps, "--apply"]);
    assert!(ok, "{}", err);
    assert!(std::fs::read_to_string(&p).unwrap().starts_with("fn f(n) yields Int:\n"));
}

#[test]
fn self_hosted_lexer_matches_the_rust_lexer() {
    let dir = std::env::temp_dir().join(format!("trine-selflex-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // every example, plus inputs that exercise each error and corner of the lexer
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("examples")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().map_or(false, |x| x == "tr")).collect();
    let corners = [
        "fn f():\n\tx\n", "fn f():\n    x\n  y\n", "let x = 99999999999999999999\n", "let s = \"a\\qb\"\n",
        "let s = f\"a {x:.2} {{b}} {y} {\"q}\"}\"\n", "let s = \"abc\n", "fn f():\r\n  1_000.5 + 2_0\r\n", "let s = f\"{}\"\n",
        "let s = f\"a } b\"\n", "let s = f\"a {x\"\n", "x = (1,\n  2)\ny = 3)\nz\n", "let é = \"ü→\" # c\nlet x = 3 ! 4\n",
        "let s = f\"\\z\"\n", "let s = f\"{x:.}{y:.99999999999}\"\n", "", "\n\n  # only comment\n", "if a:\n  if b:\n    c\nd\n",
    ];
    for (k, c) in corners.iter().enumerate() {
        let p = dir.join(format!("c{}.tr", k));
        std::fs::write(&p, c).unwrap();
        files.push(p);
    }
    files.push(root().join("selfhost/lexer.tr"));
    let lexer = root().join("selfhost/lexer.tr");
    for f in &files {
        let d = f.parent().unwrap().to_str().unwrap();
        let (_, want, _) = trine(&["tokens", f.to_str().unwrap()]);
        let (ok, got, err) = trine(&["run", lexer.to_str().unwrap(), &format!("--allow-read={}", d), "--", d, f.file_name().unwrap().to_str().unwrap()]);
        assert!(ok, "{}: {}", f.display(), err);
        assert!(got == want, "{}: the self-hosted lexer differs\n--- rust\n{}\n--- trine\n{}", f.display(), want, got);
    }
}

#[test]
fn spec_lists_every_keyword_and_builtin() {
    let spec = std::fs::read_to_string(root().join("docs/SPEC.md")).unwrap();
    let words: std::collections::HashSet<&str> = spec.split(|c: char| !(c.is_alphanumeric() || c == '_')).collect();
    // built-in functions: the checker's table
    let types = std::fs::read_to_string(root().join("src/types.rs")).unwrap();
    let table = types.split("const BUILTINS: &[&str] = &[").nth(1).unwrap().split("];").next().unwrap();
    let builtins: Vec<&str> = table.split(',').map(|s| s.trim().trim_matches('"')).filter(|s| !s.is_empty()).collect();
    assert!(builtins.len() > 50);
    // keywords: the lexer's table
    let lexer = std::fs::read_to_string(root().join("src/lexer.rs")).unwrap();
    let keywords: Vec<&str> = lexer.lines().filter_map(|l| l.trim().strip_prefix('"')).filter(|l| l.contains("\" => Tok::")).map(|l| l.split('"').next().unwrap()).collect();
    assert!(keywords.len() > 20);
    let missing: Vec<&&str> = builtins.iter().chain(&keywords).filter(|w| !words.contains(**w)).collect();
    assert!(missing.is_empty(), "docs/SPEC.md doesn't mention: {:?}", missing);
    for op in ["->", "=>", "==", "!=", "<=", ">=", "%", "?"] {
        assert!(spec.contains(&format!("'{}'", op)) || spec.contains(&format!(" {} ", op)), "operator {} missing", op);
    }
}

#[test]
fn docs_site_builds_without_dead_links() {
    if Command::new("python3").arg("-c").arg("pass").output().map(|o| !o.status.success()).unwrap_or(true) {
        return;
    }
    let out = std::env::temp_dir().join(format!("trine-site-{}", std::process::id()));
    let r = Command::new("python3").arg(root().join("tools/site.py")).arg(&out).output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    // index.html is the landing page: the playground, the tutorial, the install commands, the measured figures
    let index = std::fs::read_to_string(out.join("index.html")).unwrap();
    for want in ["href=\"playground/\"", "href=\"tutorial.html\"", "install.sh | sh", "install.ps1 | iex", "Rust's time", "How Trine was built"] {
        assert!(index.contains(want), "the landing page has no {}", want);
    }
    // every page has the same top bar, and docs.html lists every page
    let pages: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().map_or(false, |x| x == "html")).collect();
    let docs = std::fs::read_to_string(out.join("docs.html")).unwrap();
    let search = std::fs::read_to_string(out.join("search.json")).unwrap();
    for p in &pages {
        let text = std::fs::read_to_string(p).unwrap();
        let start = text.find("<nav aria-label=\"Site\">").unwrap_or_else(|| panic!("{}: no top bar", p.display()));
        let nav = &text[start..start + text[start..].find("</nav>").unwrap()];
        assert_eq!(nav.matches("<a ").count(), 6, "{}: the top bar is the brand, four links and GitHub or Install", p.display());
        assert!(text.contains("href=\"site.css\""), "{}: no style sheet", p.display());
        let name = p.file_name().unwrap().to_str().unwrap();
        if name != "index.html" {
            // a docs page: in the sidebar (marked as the current page) and in the search index
            assert!(name == "docs.html" || docs.contains(&format!("href=\"{}\"", name)), "docs.html doesn't list {}", name);
            assert!(text.contains(&format!("<a href=\"{}\" class=\"here\"", name)), "{}: the sidebar doesn't mark it", name);
            assert!(name == "docs.html" || search.contains(&format!("\"u\":\"{}\"", name)), "search.json has no {}", name);
        }
        // markers like the README's figures (<!-- n:... -->) are comments, never shown
        let shown: String = text.split("<code").map(|t| t.split_once("</code>").map_or(t, |(_, rest)| rest)).collect();
        assert!(!shown.contains("&lt;!--"), "{} shows an HTML comment as text", name);
        // a link preview: title, description and the image, with the page's own address
        for tag in ["property=\"og:title\"", "property=\"og:description\"", "property=\"og:image\" content=\"https://trine-lang.org/og.png\"", "name=\"twitter:card\" content=\"summary_large_image\""] {
            assert!(text.contains(tag), "{} has no {}", name, tag);
        }
        let url = if name == "index.html" { "https://trine-lang.org/".to_string() } else { format!("https://trine-lang.org/{}", name) };
        assert!(text.contains(&format!("property=\"og:url\" content=\"{}\"", url)), "{}: og:url", name);
    }
    // Trine code is highlighted, shell sessions show their prompts, and the fonts are served from the site
    let tutorial = std::fs::read_to_string(out.join("tutorial.html")).unwrap();
    assert!(tutorial.contains("<span class=\"k\">fn</span>") && tutorial.contains("<span class=\"p\">$ </span>"));
    // the playground's editor highlights with the same keywords as the docs pages
    let words = |text: &str, start: &str, end: &str| -> Vec<String> {
        let at = text.find(start).unwrap() + start.len();
        let mut w: Vec<String> = text[at..at + text[at..].find(end).unwrap()].split(|c: char| !c.is_ascii_alphabetic()).filter(|w| !w.is_empty()).map(String::from).collect();
        w.sort();
        w
    };
    let theme = std::fs::read_to_string(root().join("tools/site_theme.py")).unwrap();
    let playground = std::fs::read_to_string(root().join("playground/index.html")).unwrap();
    assert_eq!(words(&theme, "KEYWORDS = set(", ".split()"), words(&playground, "const KEYWORDS = new Set(", ".split("), "playground and site keywords differ");
    // `requires` and `ensures` are colored where they start a contract, by the same rule in both
    let contracts = std::fs::read_to_string(out.join("contracts.html")).unwrap();
    assert!(contracts.contains("<span class=\"k\">requires</span> amount"), "contracts aren't highlighted");
    let rule = |text: &str, start: &str, end: &str| { let at = text.find(start).unwrap() + start.len(); text[at..at + text[at..].find(end).unwrap()].to_string() };
    assert_eq!(rule(&theme, "CONTRACT = re.compile(r'", "')\n"), rule(&playground, "const CONTRACT = /", "/;\n").as_str(), "playground and site color contracts differently");
    for f in ["fonts/inter.woff2", "fonts/jetbrains-mono.woff2", "fonts/LICENSE-Inter.txt", "favicon.svg"] {
        assert!(out.join(f).exists(), "the site has no {}", f);
    }
    // the image itself: a 1200 x 630 PNG (its size is in the PNG header)
    let png = std::fs::read(out.join("og.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG") && u32::from_be_bytes(png[16..20].try_into().unwrap()) == 1200 && u32::from_be_bytes(png[20..24].try_into().unwrap()) == 630);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn generators_run_in_the_interpreter() {
    // interleaving with the loop body, nesting, recursion, infinite generators left by `return`,
    // a generator's own `return`, re-iterating a generator value, errors and step limits
    for name in ["basics", "tree", "more"] {
        let p = root().join(format!("examples/generators_{}.tr", name));
        let want = std::fs::read_to_string(p.with_extension("out")).unwrap();
        for engine in [&[][..], &["--interp"][..], &["--vm"][..], &["--native"][..]] {
            let mut a = vec!["run", p.to_str().unwrap()];
            a.extend_from_slice(engine);
            let (ok, out, err) = trine(&a);
            assert!(ok, "{}: {}", name, err);
            assert_eq!(out, want, "{}", name);
        }
    }
    let dir = std::env::temp_dir().join(format!("trine-gen2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "fn bad(n: Int) yields Int:\n  yield 1\n  yield 10 / n\n\nfn main():\n  for x in bad(0):\n    print(x)\n").unwrap();
    let (ok, out, err) = trine(&["run", p.to_str().unwrap()]);
    assert!(!ok && out == "1\n" && err.contains("p.tr:3:12: runtime error: division by zero"), "{} {}", out, err);
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", p.to_str().unwrap(), engine]);
        assert!(!ok && out == "1\n" && err.contains("p.tr:3:12: runtime error: division by zero"), "{}: {} {}", engine, out, err);
    }
    // the same step count, and the same place when the limit is reached, on every engine
    let t = root().join("examples/generators_tree.tr");
    for n in [31, 48, 50] {
        let mut msgs = vec![];
        for engine in ["--interp", "--vm", "--native"] {
            let (ok, _, err) = trine(&["run", t.to_str().unwrap(), engine, &format!("--max-steps={}", n)]);
            assert!(!ok && err.contains("step limit reached"), "{}", err);
            msgs.push(err);
        }
        assert!(msgs[0] == msgs[1] && msgs[1] == msgs[2], "{:?}", msgs);
    }
    // an inlinable generator compiles to a plain loop: no closure, no state list
    let ir = trine(&["ir", root().join("examples/generators_more.tr").to_str().unwrap()]).1;
    assert!(!ir.contains("find_word$for") && !ir.contains("first_fib_over$for"), "{}", ir);
    // a generator stored in a variable, or passed in, takes the general path
    assert!(ir.contains("count$for") && ir.contains("main$for"), "{}", ir);
}

#[test]
fn loops_accept_anything_iterable() {
    // an unannotated parameter that is only looped over takes a List, Map, Set or generator,
    // compiled per type when specialization knows it and decided at run time otherwise
    let dir = std::env::temp_dir().join(format!("trine-iter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "fn upto(n: Int) yields Int:\n  var i = 0\n  while i < n:\n    yield i\n    i = i + 1\n\nfn total(g):\n  var t = 0\n  for x in g:\n    t = t + x\n  t\n\nfn main():\n  print(total([1, 2, 3]))\n  print(total(upto(5)))\n  print(total({10: \"a\", 20: \"b\"}))\n  print(total(set([7, 7, 8])))\n  let f = total\n  print(f(upto(3)))\n").unwrap();
    let ps = p.to_str().unwrap();
    let (ok, out, _) = trine(&["check", ps]);
    assert!(ok && out.contains("total : (a) -> Int where a: Iter[Int]"), "{}", out);
    for engine in ["--interp", "--vm", "--native"] {
        for spec in [false, true] {
            let mut c = Command::new(env!("CARGO_BIN_EXE_trine"));
            c.args(["run", ps, engine]).env("TRINE_NO_CACHE", "1");
            if spec {
                c.env("TRINE_NO_SPECIALIZE", "1");
            }
            let o = c.output().unwrap();
            assert_eq!(String::from_utf8_lossy(&o.stdout), "6\n10\n30\n15\n3\n", "{} specialize={}: {}", engine, !spec, String::from_utf8_lossy(&o.stderr));
        }
    }
    std::fs::write(&p, "fn total(g):\n  var t = 0\n  for x in g:\n    t = t + x\n  t\n\nfn main():\n  print(total(5))\n").unwrap();
    let (ok, _, err) = trine(&["check", ps]);
    assert!(!ok && err.contains("can loop over a List, Map, Set or generator, found Int"), "{}", err);
}

#[test]
fn language_server_goes_to_definitions() {
    use std::io::{BufRead, BufReader, Read, Write};
    let mut p = Command::new(env!("CARGO_BIN_EXE_trine")).arg("lsp").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut inp = p.stdin.take().unwrap();
    let mut out = BufReader::new(p.stdout.take().unwrap());
    let mut send = |m: &str| {
        write!(inp, "Content-Length: {}\r\n\r\n{}", m.len(), m).unwrap();
        inp.flush().unwrap();
    };
    let mut recv = || -> String {
        let mut n = 0;
        loop {
            let mut l = String::new();
            out.read_line(&mut l).unwrap();
            let l = l.trim();
            if l.is_empty() {
                break;
            }
            if let Some(v) = l.strip_prefix("Content-Length:") {
                n = v.trim().parse().unwrap();
            }
        }
        let mut b = vec![0; n];
        out.read_exact(&mut b).unwrap();
        String::from_utf8(b).unwrap()
    };
    send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    assert!(recv().contains(r#""definitionProvider":true"#));
    let path = std::fs::canonicalize(root().join("examples/modules_demo.tr")).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let esc = text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    let shown = path.display().to_string().replace('\\', "/");
    let shown = shown.strip_prefix("//?/").unwrap_or(&shown).to_string();
    let uri = if shown.starts_with('/') { format!("file://{}", shown) } else { format!("file:///{}", shown) };
    send(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{}","text":"{}"}}}}}}"#, uri, esc));
    assert!(recv().contains(r#""diagnostics":[]"#));
    let lines: Vec<&str> = text.lines().collect();
    // (line, word on it) -> (file suffix, line, column), all 1-based
    for (line, word, file, want_line, want_col) in [
        (17, "total", "modules/geometry.tr", 23, 8),
        (16, "Circle", "modules/geometry.tr", 4, 5),
        (10, "Shape", "modules/geometry.tr", 3, 10),
        (21, "label", "modules_demo.tr", 10, 4),
        (20, "shapes", "modules_demo.tr", 16, 7),
        (11, "s", "modules_demo.tr", 10, 10),
    ] {
        let ch = lines[line - 1].find(word).unwrap() + 1;
        send(&format!(r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/definition","params":{{"textDocument":{{"uri":"{}"}},"position":{{"line":{},"character":{}}}}}}}"#, uri, line - 1, ch));
        let r = recv();
        let want = format!(r#""start":{{"line":{},"character":{}}}"#, want_line - 1, want_col - 1);
        assert!(r.contains(file) && r.contains(&want), "{} on line {}: {}", word, line, r);
    }
    send(r#"{"jsonrpc":"2.0","id":4,"method":"shutdown"}"#);
    recv();
    send(r#"{"jsonrpc":"2.0","method":"exit"}"#);
    assert!(p.wait().unwrap().success());
}

#[test]
fn all_float_records_are_c_structs() {
    // raytrace's Vec3 is passed and returned by value as a struct; the output is the same with
    // the representation switched off
    let dir = std::env::temp_dir().join(format!("trine-structs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = root().join("examples/raytrace.tr");
    let c = dir.join("rt.c");
    let (ok, _, err) = trine(&["build", p.to_str().unwrap(), "-o", dir.join("rt").to_str().unwrap(), "--emit-c", c.to_str().unwrap()]);
    assert!(ok, "{}", err);
    let src = std::fs::read_to_string(&c).unwrap();
    assert!(src.contains("typedef struct { double f[3]; } TR0;") && src.contains("static TR0 f3(int64_t dp, TR0 s0, TR0 s1);"), "add(a, b) should take and return structs");
    let want = std::fs::read_to_string(root().join("examples/raytrace.out")).unwrap();
    for off in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_trine"));
        cmd.args(["run", p.to_str().unwrap(), "--native"]).env("TRINE_NO_CACHE", "1");
        if off {
            cmd.env("TRINE_NO_STRUCTS", "1");
        }
        let o = cmd.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), want);
    }
}

#[test]
fn question_mark_inside_a_loop_over_a_generator() {
    // the loop body is a function of its own in compiled code: `?` must leave the enclosing function
    let dir = std::env::temp_dir().join(format!("trine-genq-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "fn stop(n: Int) yields Int:\n  yield n\n  if n > 2:\n    return\n  yield n * 2\n\nfn check(x: Int) -> Result[Int, Int]:\n  if x > 3: Err(x) else: Ok(x)\n\nfn f(n: Int) -> Result[Int, Int]:\n  var t = 0\n  for v in stop(n):\n    let w = check(v)?\n    t = t + w\n  Ok(t)\n\nfn main():\n  print(f(1))\n  print(f(2))\n  print(f(5))\n").unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", p.to_str().unwrap(), engine]);
        assert!(ok && out == "Ok(3)\nErr(4)\nErr(5)\n", "{}: {} {}", engine, out, err);
    }
}

#[test]
fn tasks_run_in_parallel_in_program_order_and_race_free() {
    let p = root().join("examples/tasks.tr");
    let want = std::fs::read_to_string(root().join("examples/tasks.out")).unwrap();
    let dir = std::env::temp_dir().join(format!("trine-tasks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // output in program order even when tasks start late (the spawner runs ahead)
    for delay in ["0", "3000"] {
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", p.to_str().unwrap(), "--native"]).env("TRINE_NO_CACHE", "1").env("TRINE_TASK_DELAY_US", delay).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "delay {}", delay);
    }
    // ThreadSanitizer: no data races (shared captures count atomically; no state is shared otherwise)
    if has_cc() {
        let probe = dir.join("probe.c");
        std::fs::write(&probe, "int main(void){return 0;}").unwrap();
        let tsan = Command::new(cc().unwrap()).arg(&probe).arg("-fsanitize=thread").arg("-o").arg(dir.join("probe")).output().map(|o| o.status.success()).unwrap_or(false);
        if tsan {
            let exe = dir.join(format!("tasks{}", std::env::consts::EXE_SUFFIX));
            let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["build", p.to_str().unwrap(), "-o", exe.to_str().unwrap()]).env("TRINE_TSAN", "1").output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            for delay in ["0", "2000"] {
                let r = Command::new(&exe).env("TSAN_OPTIONS", "halt_on_error=1").env("TRINE_TASK_DELAY_US", delay).output().unwrap();
                assert!(r.status.success() && String::from_utf8_lossy(&r.stdout) == want, "{}", String::from_utf8_lossy(&r.stderr));
            }
        }
    }
    // a task's error is the program's error at the spawn: later output is discarded
    let e = dir.join("e.tr");
    std::fs::write(&e, "fn bad(n: Int) -> Int:\n  print(\"bad starts\")\n  10 / (n - n)\n\nfn main():\n  print(\"before\")\n  let t = spawn(fn() => bad(3))\n  print(\"after\")\n  print(wait(t))\n").unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", e.to_str().unwrap(), engine]);
        assert!(!ok && out == "before\nbad starts\n" && err.contains("e.tr:3:6: runtime error: division by zero"), "{}: {} {}", engine, out, err);
    }
    // the rules: data, not authority; a task stays in its function
    for (src, msg) in [
        ("fn main(sys):\n  match dir(sys, \".\"):\n    Ok(d) =>\n      let t = spawn(fn() => read_file(d, \"x\"))\n      print(wait(t))\n    Err(e) => print(e)\n", "which holds a directory"),
        ("fn main():\n  let ts = Some(spawn(fn() => 1))\n  print(ts)\n", "a task can't be stored in another value"),
        ("fn mk():\n  spawn(fn() => 1)\n\nfn main():\n  print(wait(mk()))\n", "takes or returns a task"),
        ("fn main():\n  let t = spawn(fn() => 1)\n  let f = fn() => wait(t)\n  print(f())\n", "a lambda can't capture the task"),
        ("fn main():\n  let g = fn(x) => x + 1\n  let t = spawn(fn() => g(1))\n  print(wait(t))\n", "which holds a function value"),
    ] {
        std::fs::write(&e, src).unwrap();
        let (ok, _, err) = trine(&["check", e.to_str().unwrap()]);
        assert!(!ok && err.contains(msg), "{}: {}", src, err);
    }
}

/// M1's done criterion: the first-hour programs in docs/TOUR.md run as shown, with no
/// workarounds, on the interpreter, the ownership VM and native code (debug build: bounds
/// re-checked, no leaks). Each doc block must be the file in docs/tour/ verbatim.
#[test]
fn tour_programs_run_everywhere() {
    use std::io::Write;
    let doc = std::fs::read_to_string(root().join("docs/TOUR.md")).unwrap();
    let block = |s: &str, kind: &str| -> (String, usize) {
        let open = format!("```{}\n", kind);
        let i = s.find(&open).unwrap_or_else(|| panic!("no {} block", kind)) + open.len();
        let j = s[i..].find("\n```").unwrap() + i;
        (s[i..j].to_string(), j + 4)
    };
    let dir = std::env::temp_dir().join(format!("trine-tour-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut seen = Vec::new();
    let mut rest = doc.as_str();
    while let Some(i) = rest.find("<!-- tour: ") {
        rest = &rest[i + 11..];
        let name = rest[..rest.find(" -->").unwrap()].to_string();
        let (src, k) = block(rest, "trine");
        let (want, k2) = block(&rest[k..], "output");
        rest = &rest[k + k2..];
        let path = root().join("docs/tour").join(&name);
        let file = std::fs::read_to_string(&path).unwrap();
        assert_eq!(file.trim_end(), src, "docs/TOUR.md's copy of {} differs from the file", name);
        let flags: Vec<String> = file.lines().find_map(|l| l.strip_prefix("# run with: ")).map_or(vec![], |f| f.split_whitespace().map(String::from).collect());
        let input = file.lines().find_map(|l| l.strip_prefix("# input: ")).map_or(String::new(), |s| s.replace("\\n", "\n"));
        let want = format!("{}\n", want);
        let run = |cmd: &mut Command, what: &str| {
            let mut child = cmd.current_dir(root()).env("TRINE_NO_CACHE", "1").env("TRINE_LEAKCHECK", "1").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(out.status.success(), "{} ({}): {}", name, what, stderr);
            assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{} ({})", name, what);
            stderr
        };
        for engine in ["--interp", "--vm"] {
            run(Command::new(env!("CARGO_BIN_EXE_trine")).arg("run").arg(&path).arg(engine).args(&flags), engine);
        }
        if has_cc() {
            let exe = dir.join(format!("{}{}", name.trim_end_matches(".tr"), std::env::consts::EXE_SUFFIX));
            let (ok, _, stderr) = trine(&["build", path.to_str().unwrap(), "-o", exe.to_str().unwrap(), "--debug"]);
            assert!(ok, "{}: build failed\n{}", name, stderr);
            let stderr = run(Command::new(&exe).args(&flags), "native");
            assert!(stderr.contains("trine: 0 live objects"), "{} leaked: {}", name, stderr);
        }
        seen.push(name);
    }
    let mut files: Vec<String> = std::fs::read_dir(root().join("docs/tour")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.ends_with(".tr")).collect();
    files.sort();
    assert_eq!(seen, files, "docs/TOUR.md must show every program in docs/tour/, in order");
    let _ = std::fs::remove_dir_all(&dir);
}

/// M2's done criterion: a CLI tool, a log analyzer and an HTTP fetcher (examples/tools/), plus
/// every M2 operation (tests/m2/io_ops.tr), with grants, standard input, a local HTTP server and
/// a TCP echo service (tools/test_server.py), on the interpreter, the VM and a native debug build.
/// Outputs are in tests/m2/*.out, with the servers' ports written as HTTP_PORT / TCP_PORT.
#[test]
fn m2_tools_and_io_work_everywhere() {
    use std::io::Write;
    if cfg!(windows) || Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipping: needs python3 (the test server) and a POSIX shell");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("trine-m2-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let ports = tmp.join("ports");
    let mut server = Command::new("python3").arg(root().join("tools/test_server.py")).arg(&ports).spawn().unwrap();
    let mut waited = 0;
    while !ports.exists() && waited < 300 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        waited += 1;
    }
    let text = std::fs::read_to_string(&ports).expect("the test server didn't start");
    let mut it = text.split_whitespace();
    let (hp, tp) = (it.next().unwrap().to_string(), it.next().unwrap().to_string());
    let log = std::fs::read_to_string(root().join("examples/tools/access.log")).unwrap();
    // (name, program, trine flags and program arguments, standard input, exit status)
    let cases: Vec<(&str, &str, String, &str, i32)> = vec![
        ("todo_add1", "examples/tools/todo.tr", "--allow-write=notes -- --dir=notes add buy milk".into(), "", 0),
        ("todo_add2", "examples/tools/todo.tr", "--allow-write=notes -- --dir=notes add write the tour".into(), "", 0),
        ("todo_done", "examples/tools/todo.tr", "--allow-write=notes -- --dir=notes done 1".into(), "", 0),
        ("todo_list", "examples/tools/todo.tr", "--allow-read=notes -- --dir=notes list".into(), "", 0),
        ("todo_readonly", "examples/tools/todo.tr", "--allow-read=notes -- --dir=notes done 2".into(), "", 1),
        ("todo_denied", "examples/tools/todo.tr", "-- list".into(), "", 1),
        ("todo_usage", "examples/tools/todo.tr", "".into(), "", 2),
        ("log_stdin", "examples/tools/log_analyzer.tr", "".into(), &log, 0),
        ("log_json", "examples/tools/log_analyzer.tr", "--allow-read=. -- --file=access.log --json".into(), "", 0),
        ("log_denied", "examples/tools/log_analyzer.tr", "-- --file=access.log".into(), "", 1),
        ("fetch_field", "examples/tools/fetch.tr", format!("--allow-net=localhost -- http://localhost:{}/json --field=tags.1", hp), "", 0),
        ("fetch_chunked", "examples/tools/fetch.tr", format!("--allow-net=localhost -- http://localhost:{}/chunked --headers", hp), "", 0),
        ("fetch_post", "examples/tools/fetch.tr", format!("--allow-net=localhost -- http://localhost:{}/post --post={{\"a\":1}}", hp), "", 0),
        ("fetch_missing", "examples/tools/fetch.tr", format!("--allow-net=localhost -- http://localhost:{}/missing", hp), "", 1),
        ("io_ops", "tests/m2/io_ops.tr", format!("--allow-write=. --allow-run=sh,tr --allow-net=localhost -- {}", tp), "a\nb\n", 0),
    ];
    let run = |cmd: &mut Command, input: &str| -> (i32, String, String) {
        let mut child = cmd.env("TRINE_NO_CACHE", "1").env("TRINE_LEAKCHECK", "1").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = child.wait_with_output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout).replace(&format!(":{}", hp), ":HTTP_PORT").replace(&format!(":{}", tp), ":TCP_PORT");
        (o.status.code().unwrap_or(-1), out, String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let mut exes: std::collections::HashMap<&str, PathBuf> = std::collections::HashMap::new();
    for engine in ["--interp", "--vm", "native"] {
        // a fresh scratch directory per engine: the to-do list starts empty
        let work = tmp.join(engine.trim_start_matches('-'));
        std::fs::create_dir_all(work.join("notes")).unwrap();
        std::fs::write(work.join("access.log"), &log).unwrap();
        for (name, prog, args, input, status) in &cases {
            let path = root().join(prog);
            let args: Vec<&str> = args.split_whitespace().collect();
            let (code, out, err) = if engine == "native" {
                let exe = exes.entry(prog).or_insert_with(|| {
                    let exe = tmp.join(format!("{}{}", path.file_stem().unwrap().to_str().unwrap(), std::env::consts::EXE_SUFFIX));
                    let (ok, _, e) = trine(&["build", path.to_str().unwrap(), "-o", exe.to_str().unwrap(), "--debug"]);
                    assert!(ok, "{}: build failed\n{}", prog, e);
                    exe
                });
                run(Command::new(&*exe).args(&args).current_dir(&work), input)
            } else {
                run(Command::new(env!("CARGO_BIN_EXE_trine")).arg("run").arg(&path).arg(engine).args(&args).current_dir(&work), input)
            };
            let want = std::fs::read_to_string(root().join("tests/m2").join(format!("{}.out", name))).unwrap_or_else(|_| panic!("missing tests/m2/{}.out; got:\n{}", name, out));
            assert_eq!(code, *status, "{} ({}): exit status\n{}", name, engine, err);
            assert_eq!(out, want, "{} ({})", name, engine);
            if engine == "native" && code == 0 {
                assert!(err.contains("trine: 0 live objects"), "{} leaked: {}", name, err);
            }
        }
    }
    let _ = server.kill();
    let _ = server.wait();
    let _ = std::fs::remove_dir_all(&tmp);
}

/// M5: every figure in the README (and in the FAQ and the maturity page, which quote the same
/// measurements) is produced by `python3 tools/benchmarks.py`, which writes it between
/// `<!-- n:KEY -->` and `<!-- /n -->`. Outside those (and code), no measurement may appear: a
/// number followed by a unit (ms, s, ×, x, %, k), or a decimal, in prose or tables.
#[test]
fn readme_figures_come_from_the_benchmark_command() {
    let script = std::fs::read_to_string(root().join("tools/benchmarks.py")).unwrap();
    for (page, at_least) in [("README.md", 8), ("docs/FAQ.md", 2), ("docs/MATURITY.md", 2)] {
        assert!(script.contains(&format!("\"{}\"", page)), "tools/benchmarks.py doesn't write the figures in {}", page);
        figures_are_generated(page, &script, at_least);
    }
}

fn figures_are_generated(page: &str, script: &str, at_least: usize) {
    let text = std::fs::read_to_string(root().join(page)).unwrap();
    // drop code blocks, inline code and the generated figures (checking each figure's key)
    let mut prose = String::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        // tables too: a figure in a table cell is generated like any other
        if !in_code {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    let mut rest = prose.as_str();
    let mut plain = String::new();
    let mut keys = 0;
    while let Some(i) = rest.find("<!-- n:") {
        plain.push_str(&rest[..i]);
        let after = &rest[i + 7..];
        let key = &after[..after.find(" -->").unwrap()];
        assert!(script.contains(&format!("\"{}\": ", key)), "{} asks for figure `{}`, which tools/benchmarks.py doesn't produce", page, key);
        keys += 1;
        rest = &after[after.find("<!-- /n -->").expect("unclosed figure") + 11..];
    }
    plain.push_str(rest);
    assert!(keys >= at_least, "{}'s figures should be generated ({} found)", page, keys);
    let mut out = String::new();
    let mut code = false;
    for c in plain.chars() {
        if c == '`' {
            code = !code;
        } else if !code {
            out.push(c);
        }
    }
    let cs: Vec<char> = out.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i].is_ascii_digit() && (i == 0 || !(cs[i - 1].is_alphanumeric() || cs[i - 1] == '_' || cs[i - 1] == '-' || cs[i - 1] == '/')) {
            let start = i;
            let mut decimal = false;
            while i < cs.len() && (cs[i].is_ascii_digit() || ((cs[i] == '.' || cs[i] == ',') && i + 1 < cs.len() && cs[i + 1].is_ascii_digit())) {
                decimal |= cs[i] == '.';
                i += 1;
            }
            let mut j = i;
            while j < cs.len() && cs[j] == ' ' {
                j += 1;
            }
            let unit: String = cs[j..(j + 2).min(cs.len())].iter().collect();
            let measured = decimal || unit.starts_with('×') || unit.starts_with('%') || unit == "ms" || (unit.starts_with('s') && !unit.chars().nth(1).map_or(false, |c| c.is_alphabetic())) || (unit.starts_with('x') && !unit.chars().nth(1).map_or(false, |c| c.is_alphanumeric())) || (unit.starts_with('k') && j == i);
            let shown: String = cs[start..(j + 2).min(cs.len())].iter().collect();
            // (a version number isn't a measurement: "Trine 1.0", "Version 2.0", "at 1.0")
            let before: String = cs[start.saturating_sub(8)..start].iter().collect();
            let version = before.ends_with("Trine ") || before.ends_with("ersion ") || before.ends_with(" at ");
            assert!(!measured || version, "{} has a figure not produced by tools/benchmarks.py: `{}`", page, shown);
        }
        i += 1;
    }
}

/// Roadmap M3 (#35b, #35c, #18c, #18d): a project with git dependencies pinned in trine.lock
/// builds from a clean checkout, with an empty package cache, to the same bytes; a moved tag
/// doesn't change it; a rewritten history is refused; `--locked` adds nothing; the store keys
/// module definitions by file; fmt, lint and doc cover the project's modules.
#[test]
fn two_package_project_builds_reproducibly_from_a_clean_checkout() {
    if Command::new("git").arg("--version").output().is_err() || !has_cc() {
        eprintln!("skipped: needs git and a C compiler");
        return;
    }
    let base = std::env::temp_dir().join(format!("trine-m3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let git = |dir: &Path, args: &[&str]| {
        let o = Command::new("git").current_dir(dir).args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "init.defaultBranch=main", "-c", "core.autocrlf=false"]).args(args).output().unwrap();
        assert!(o.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let write = |p: PathBuf, s: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    };
    let url = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        if s.starts_with('/') { format!("file://{}", s) } else { format!("file:///{}", s) }
    };
    let run = |dir: &Path, home: &Path, args: &[&str]| -> (bool, String, String) {
        // the "remote" packages here are local repositories, which downloaded packages may only
        // depend on with this opt-in (known_security_gaps_stay_closed checks it is needed)
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(dir).args(args).env("TRINE_HOME", home).env("TRINE_NO_CACHE", "1").env("TRINE_ALLOW_LOCAL_PACKAGES", "1").env_remove("TRINE_LOCKED").output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    // package 1: units (git)
    let units = base.join("units");
    write(units.join("lib.tr"), "pub fn cm(x): x * 100\n");
    git(&units, &["init", "-q"]);
    git(&units, &["add", "."]);
    git(&units, &["commit", "-qm", "units"]);
    git(&units, &["tag", "v1"]);
    // package 2: shapes (git), which depends on units (git) and has a module of its own
    let shapes = base.join("shapes");
    write(shapes.join("trine.toml"), &format!("[package]\nname = \"shapes\"\n\n[dependencies]\nunits = {{ git = \"{}\", rev = \"v1\" }}\n", url(&units)));
    write(shapes.join("lib.tr"), "import \"units\"\nimport \"geo/util.tr\"\n\npub fn area(w, h): units.cm(util.times(w, h))\n");
    write(shapes.join("geo/util.tr"), "pub fn times(a, b): a * b\n");
    git(&shapes, &["init", "-q"]);
    git(&shapes, &["add", "."]);
    git(&shapes, &["commit", "-qm", "shapes"]);
    git(&shapes, &["tag", "v1"]);
    // the app: a module of its own and the shapes package
    let app = base.join("app");
    write(app.join("trine.toml"), &format!("[package]\nname = \"app\"\n\n[dependencies]\nshapes = {{ git = \"{}\", rev = \"v1\" }}\n", url(&shapes)));
    write(app.join("main.tr"), "import \"shapes\"\nimport \"lib/fmt.tr\"\n\nfn main():\n  print(fmt.show(shapes.area(3, 4)))\n");
    write(app.join("lib/fmt.tr"), "pub fn show(n): \"area \" + str(n)\n");
    git(&app, &["init", "-q"]);
    let home1 = base.join("home1");
    let (ok, out, err) = run(&app, &home1, &["run", "main.tr"]);
    assert!(ok, "{}", err);
    assert_eq!(out, "area 1200\n");
    let lock = std::fs::read_to_string(app.join("trine.lock")).expect("trine.lock written");
    assert_eq!(lock.matches("[[package]]").count(), 2, "both packages, the indirect one too:\n{}", lock);
    assert!(lock.contains("name = \"units\"") && lock.contains("commit = \"") && lock.contains("hash = \"sha256:"), "{}", lock);
    let (ok, _, err) = run(&app, &home1, &["build", "main.tr", "-o", "app1"]);
    assert!(ok, "{}", err);
    let builds = |h: &Path| std::fs::read_dir(h.join("build")).map_or(0, |d| d.count());
    let cached = builds(&home1);
    assert!(cached >= 1, "the build is in the shared cache");
    let (ok, _, err) = run(&app, &home1, &["build", "main.tr", "-o", "app1b"]);
    assert!(ok, "{}", err);
    assert_eq!(builds(&home1), cached, "the same program again is served from the shared build cache");
    git(&app, &["add", "."]);
    git(&app, &["commit", "-qm", "app"]);

    // upstream moves the tag: a clean checkout still gets the locked commit
    write(shapes.join("geo/util.tr"), "pub fn times(a, b): a * b * 2\n");
    git(&shapes, &["commit", "-qam", "changed"]);
    git(&shapes, &["tag", "-f", "v1"]);
    let clone = base.join("clone");
    git(&base, &["clone", "-q", &url(&app), "clone"]);
    let home2 = base.join("home2"); // an empty cache: everything is fetched again
    let (ok, out, err) = run(&clone, &home2, &["run", "main.tr", "--locked"]);
    assert!(ok, "{}", err);
    assert_eq!(out, "area 1200\n", "the locked commit, not the moved tag");
    let (ok, _, err) = run(&clone, &home2, &["build", "main.tr", "-o", "app1", "--locked"]);
    assert!(ok, "{}", err);
    let a = std::fs::read(app.join(format!("app1{}", std::env::consts::EXE_SUFFIX))).unwrap();
    let b = std::fs::read(clone.join(format!("app1{}", std::env::consts::EXE_SUFFIX))).unwrap();
    assert!(a == b, "a clean checkout builds the same bytes");
    assert_eq!(std::fs::read_to_string(clone.join("trine.lock")).unwrap(), lock, "--locked leaves the lock file alone");

    // the store keys module definitions by file; fmt, lint and doc cover the project's modules
    let (ok, out, err) = run(&clone, &home2, &["store", "main.tr"]);
    assert!(ok, "{}", err);
    assert!(out.contains("lib/fmt.tr:show") && out.contains("shapes@v1/lib.tr:area"), "{}", out);
    write(clone.join("lib/fmt.tr"), "pub fn show(n):  \"area \" + str(n)\n\nfn unused(x): x\n");
    let (ok, _, err) = run(&clone, &home2, &["fmt", "main.tr", "--check"]);
    assert!(!ok && err.contains("lib/fmt.tr"), "{}", err);
    let (ok, _, err) = run(&clone, &home2, &["lint", "main.tr"]);
    assert!(ok && err.contains("lib/fmt.tr") && err.contains("`unused` is never called") && !err.contains("shapes@"), "{}", err);
    let (ok, out, err) = run(&clone, &home2, &["doc", "main.tr"]);
    assert!(ok && out.contains("# module `fmt` (") && out.contains("fmt.show") && !out.contains("fn `fmt.unused`") && !out.contains("shapes.area :"), "{}{}", out, err);
    git(&clone, &["checkout", "-q", "lib/fmt.tr"]);

    // a rewritten history (same commit id in the lock, other files) is refused
    let at = lock.find("hash = \"sha256:").unwrap() + "hash = \"sha256:".len();
    let flipped = if &lock[at..at + 1] == "0" { "1" } else { "0" };
    let tampered = format!("{}{}{}", &lock[..at], flipped, &lock[at + 1..]);
    std::fs::write(clone.join("trine.lock"), &tampered).unwrap();
    let (ok, _, err) = run(&clone, &base.join("home3"), &["run", "main.tr"]);
    assert!(!ok && err.contains("history was rewritten"), "{}", err);
    // --locked adds nothing: a dependency missing from the lock is an error
    std::fs::write(clone.join("trine.lock"), "").unwrap();
    let (ok, _, err) = run(&clone, &home2, &["run", "main.tr", "--locked"]);
    assert!(!ok && err.contains("isn't in") && err.contains("--locked"), "{}", err);
    // `trine update` follows the moved tag
    let (ok, out, err) = run(&clone, &home2, &["update"]);
    assert!(ok, "{}", err);
    assert!(out.contains("shapes") && out.contains("units"), "{}", out);
    let (ok, out, err) = run(&clone, &home2, &["run", "main.tr"]);
    assert!(ok, "{}", err);
    assert_eq!(out, "area 2400\n");
    let _ = std::fs::remove_dir_all(&base);
}

/// Roadmap M4: a parallel HTTP fetcher (examples/tools/fetch_all.tr, `async fn` over a `Net`)
/// prints the same thing on every engine and on every run, whatever the timing; natively the
/// requests overlap. par_map over closures and records runs in parallel and stays deterministic.
#[test]
fn parallel_fetcher_is_deterministic_and_concurrent() {
    if cfg!(windows) || Command::new("python3").arg("--version").output().is_err() || !has_cc() {
        eprintln!("skipping: needs python3 (the test server) and a C compiler");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("trine-m4-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let ports = tmp.join("ports");
    let mut server = Command::new("python3").arg(root().join("tools/test_server.py")).arg(&ports).spawn().unwrap();
    let mut waited = 0;
    while !ports.exists() && waited < 300 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        waited += 1;
    }
    let hp = std::fs::read_to_string(&ports).expect("the test server didn't start").split_whitespace().next().unwrap().to_string();
    let base = format!("http://localhost:{}", hp);
    // five slow pages (1.5 s one after another), a fast one, a missing one, a refused connection
    let urls: Vec<String> = vec![
        format!("{}/slow/300/a", base),
        format!("{}/slow/300/b", base),
        format!("{}/json", base),
        format!("{}/slow/300/c", base),
        format!("{}/nope", base),
        format!("{}/slow/300/d", base),
        "http://localhost:1/refused".to_string(),
        format!("{}/slow/300/e", base),
    ];
    let prog = root().join("examples/tools/fetch_all.tr");
    let exe = tmp.join(format!("fetch_all{}", std::env::consts::EXE_SUFFIX));
    let (ok, _, e) = trine(&["build", prog.to_str().unwrap(), "-o", exe.to_str().unwrap(), "--debug"]);
    assert!(ok, "{}", e);
    let run = |cmd: &mut Command| -> (String, f64) {
        let t = std::time::Instant::now();
        let o = cmd.env("TRINE_NO_CACHE", "1").env("TRINE_LEAKCHECK", "1").output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        (String::from_utf8_lossy(&o.stdout).replace(&base, "BASE"), t.elapsed().as_secs_f64())
    };
    let mut args = vec!["--allow-net=localhost".to_string(), "--".to_string()];
    args.extend(urls.iter().cloned());
    let (want, _) = run(Command::new(env!("CARGO_BIN_EXE_trine")).arg("run").arg(&prog).arg("--interp").args(&args));
    assert!(want.starts_with("200      6  BASE/slow/300/a  a\n200      6  BASE/slow/300/b  b\n200     77  BASE/json"), "{}", want);
    assert!(want.contains("404      9  BASE/nope  not found\n") && want.contains("failed  can't connect to localhost:1\n") && want.ends_with("7 of 8 fetched, 116 bytes\n"), "{}", want);
    let (vm, _) = run(Command::new(env!("CARGO_BIN_EXE_trine")).arg("run").arg(&prog).arg("--vm").args(&args));
    assert_eq!(vm, want, "the VM");
    let mut fastest = f64::MAX;
    for delay in ["0", "0", "50000", "150000"] {
        // TRINE_TASK_DELAY_US holds every task back, so output that depended on timing would show
        let (out, secs) = run(Command::new(&exe).args(&args).env("TRINE_TASK_DELAY_US", delay));
        assert_eq!(out, want, "native, task delay {} us", delay);
        if delay == "0" {
            fastest = fastest.min(secs);
        }
    }
    // Overlap, measured against the same program fetching the same pages without the delay, so a
    // slow machine (process start, a debug build's leak checks, name lookups) doesn't count:
    // overlapping requests add about 0.3 s to that, one after another at least 1.5 s.
    let mut quick_args = vec!["--allow-net=localhost".to_string(), "--".to_string()];
    quick_args.extend(urls.iter().map(|u| u.replace("/slow/300/", "/slow/0/")));
    let mut baseline = f64::MAX;
    for _ in 0..2 {
        baseline = baseline.min(run(Command::new(&exe).args(&quick_args)).1);
    }
    assert!(
        fastest - baseline < 0.9,
        "the five 300 ms requests should overlap natively: they added {:.2} s ({:.2} s, against {:.2} s without the delay)",
        fastest - baseline,
        fastest,
        baseline
    );
    // isolation: what would race doesn't compile
    for (f, needle) in [
        ("task_conn_twice.tr", "moved into the task started at line 8"),
        ("task_conn_loop.tr", "every iteration's task would share it"),
        ("task_sys.tr", "a Net (`net(sys)`)"),
        ("task_dir.tr", "files could race"),
    ] {
        let (ok, _, err) = trine(&["check", root().join("tests/errors").join(f).to_str().unwrap()]);
        assert!(!ok && err.contains(needle), "{}: {}", f, err);
    }
    let _ = server.kill();
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Roadmap M7 done criterion: an editor session on a 5k-line project (a main file and four
/// modules) stays under 100 ms per keystroke (diagnostics and inlay hints, 95th percentile).
/// The best of three tries counts: with 40 keys, two brief stalls on a busy machine are enough
/// to miss it, while code that is too slow misses it every time. Only a missed budget is retried.
#[test]
fn editor_session_on_a_5k_line_project_stays_fast() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipping: needs python3");
        return;
    }
    let mut missed = String::new();
    for _ in 0..3 {
        let o = Command::new("python3").arg(root().join("tools/lsp_bench.py")).arg(format!("--trine={}", env!("CARGO_BIN_EXE_trine"))).args(["--keys=40", "--budget-ms=100"]).output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.success() || err.starts_with("over budget:"), "{}{}", out, err);
        assert!(out.contains("\"lines\": 50") || out.contains("\"lines\": 49"), "{}", out);
        if o.status.success() {
            return;
        }
        missed += &format!("{}{}", out, err);
    }
    panic!("over budget in all three tries:\n{}", missed);
}

fn lsp_session() -> (std::process::Child, impl FnMut(&str), impl FnMut() -> String) {
    protocol_session("lsp")
}

fn protocol_session(command: &str) -> (std::process::Child, impl FnMut(&str), impl FnMut() -> String) {
    use std::io::{BufRead, BufReader, Read, Write};
    let mut p = Command::new(env!("CARGO_BIN_EXE_trine")).arg(command).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut inp = p.stdin.take().unwrap();
    let mut out = BufReader::new(p.stdout.take().unwrap());
    let send = move |m: &str| {
        write!(inp, "Content-Length: {}\r\n\r\n{}", m.len(), m).unwrap();
        inp.flush().unwrap();
    };
    let recv = move || -> String {
        let mut n = 0;
        loop {
            let mut l = String::new();
            out.read_line(&mut l).unwrap();
            let l = l.trim();
            if l.is_empty() {
                break;
            }
            if let Some(v) = l.strip_prefix("Content-Length:") {
                n = v.trim().parse().unwrap();
            }
        }
        let mut b = vec![0; n];
        out.read_exact(&mut b).unwrap();
        String::from_utf8(b).unwrap()
    };
    (p, send, recv)
}

fn json_esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

/// 32d and 33b: the server re-checks a module that changed on disk (and reuses it while it
/// doesn't), and shows ownership, copy and check hints once the buffer is still.
#[test]
fn language_server_is_incremental_and_shows_ownership_hints() {
    let dir = std::env::temp_dir().join(format!("trine-lsp-inc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    std::fs::write(dir.join("util.tr"), "pub fn twice(x: Int) -> Int:\n  x * 2\n").unwrap();
    let main = dir.join("main.tr");
    let good = "import \"util.tr\"\n\nfn total(xs: List[Int]) -> Int:\n  var t = 0\n  for x in xs:\n    t += x\n  t\n\nfn main():\n  var a = [1, 2, 3]\n  let b = a\n  a[0] = util.twice(5)\n  print(total(a), b, a[2])\n";
    std::fs::write(&main, good).unwrap();
    let shown = main.display().to_string().replace('\\', "/");
    let uri = if shown.starts_with('/') { format!("file://{}", shown) } else { format!("file:///{}", shown.trim_start_matches("//?/")) };
    let (mut p, mut send, mut recv) = lsp_session();
    send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{"workspace":{"inlayHint":{"refreshSupport":true}}}}}"#);
    recv();
    let diags = |send: &mut dyn FnMut(&str), recv: &mut dyn FnMut() -> String, text: &str, version: u32| -> String {
        send(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{}","version":{}}},"contentChanges":[{{"text":"{}"}}]}}}}"#, uri, version, json_esc(text)));
        loop {
            let m = recv();
            if m.contains("publishDiagnostics") {
                return m;
            }
        }
    };
    send(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{}","text":"{}"}}}}}}"#, uri, json_esc(good)));
    assert!(recv().contains(r#""diagnostics":[]"#));
    // the hints come once the buffer has been still for a moment, and the client is asked to refresh
    let refresh = recv();
    assert!(refresh.contains("workspace/inlayHint/refresh"), "{}", refresh);
    send(r#"{"jsonrpc":"2.0","id":"trine-refresh-1","result":null}"#);
    send(&format!(r#"{{"jsonrpc":"2.0","id":7,"method":"textDocument/inlayHint","params":{{"textDocument":{{"uri":"{}"}}}}}}"#, uri));
    let hints = recv();
    for want in [r#""label":"borrowed""#, r#""label":"may copy""#, r#""label":": List[Int]""#] {
        assert!(hints.contains(want), "{} missing in {}", want, hints);
    }
    // an error in the main file, then fixed (the module's types are reused meanwhile)
    let bad = good.replace("print(total(a), b, a[2])", "print(total(a) + \"x\")");
    let d = diags(&mut send, &mut recv, &bad, 2);
    assert!(d.contains(r#""severity":1"#), "{}", d);
    assert!(diags(&mut send, &mut recv, good, 4).contains(r#""diagnostics":[]"#));
    // the module changes on disk: its new type shows at the next keystroke
    std::fs::write(dir.join("util.tr"), "pub fn twice(x: Int) -> Str:\n  str(x * 2)\n").unwrap();
    let d = diags(&mut send, &mut recv, &format!("{}\n", good), 5);
    assert!(d.contains(r#""severity":1"#) && d.contains("Str"), "{}", d);
    send(r#"{"jsonrpc":"2.0","id":9,"method":"shutdown"}"#);
    loop {
        if recv().contains(r#""id":9"#) {
            break;
        }
    }
    send(r#"{"jsonrpc":"2.0","method":"exit"}"#);
    assert!(p.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&dir);
}

/// M7: runtime errors show the call stack, the same on the interpreter, the VM and a native
/// debug build (release native code leaves it out: recording it costs optimizations)
#[test]
fn runtime_errors_show_call_stacks_on_every_engine() {
    let dir = std::env::temp_dir().join(format!("trine-stacks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("util.tr"), "pub fn bad(n):\n  10 / n\n").unwrap();
    std::fs::write(dir.join("main.tr"), "import \"util.tr\"\n\nfn helper(k):\n  util.bad(k - 3)\n\nfn a(n):\n  if n == 0: helper(3) else: b(n - 1)\n\nfn b(n):\n  a(n)\n\nfn main():\n  print(helper(5))\n  print(a(30))\n").unwrap();
    let main = dir.join("main.tr");
    let m = main.to_str().unwrap();
    let mut first: Option<String> = None;
    for engine in [&["--interp"][..], &["--vm"], &["--native", "--debug"]] {
        let mut args = vec!["run", m];
        args.extend_from_slice(engine);
        let (ok, out, err) = trine(&args);
        assert!(!ok && out == "5\n", "{:?}: {}", engine, out);
        let err = err.replace('\\', "/");
        assert!(err.contains("util.tr:2:6: runtime error: division by zero") && err.contains("  in `util.bad`") && err.contains("  called from `helper` at "), "{:?}: {}", engine, err);
        assert!(err.contains("  ... ") && err.contains("  called from `main` at "), "{:?}: deep recursion is shortened: {}", engine, err);
        match &first {
            None => first = Some(err),
            Some(f) => assert_eq!(&err, f, "{:?} differs from the interpreter", engine),
        }
    }
    let (_, _, err) = trine(&["run", m, "--native"]);
    assert!(err.contains("division by zero") && !err.contains("called from"), "{}", err);
    let (_, _, err) = trine(&["run", m, "--vm", "--json"]);
    assert!(err.contains(r#""stack":[{"function":"util.bad""#), "{}", err);
    let _ = std::fs::remove_dir_all(&dir);
}

/// M7: `test "name":` blocks and `trine test`
#[test]
fn trine_test_runs_test_blocks_on_every_engine() {
    let dir = std::env::temp_dir().join(format!("trine-testcmd-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(
        dir.join("lib/math.tr"),
        "fn mean(xs: List[Int]) -> Int:\n  sum(xs) / len(xs)\n\ntest \"mean of a few numbers\":\n  assert_eq(mean([1, 2, 3]), 2)\n\ntest \"pairs\":\n  assert(mean([4]) == 4, \"one number is its own mean\")\n\ntest \"mean of nothing\":\n  print(\"about to divide\")\n  assert_eq(mean([]), 0)\n\ntest \"wrong expectation\":\n  assert_eq(mean([1, 2]), 2)\n",
    )
    .unwrap();
    std::fs::write(dir.join("notes.tr"), "fn main():\n  print(1)\n").unwrap(); // no tests: not run
    for engine in ["--vm", "--interp", "--native"] {
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).arg("test").arg(engine).current_dir(&dir).output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout).replace('\\', "/");
        assert!(!o.status.success(), "{}", out);
        for want in [
            "test lib/math.tr: mean of a few numbers ... ok",
            "test lib/math.tr: pairs ... ok",
            "test lib/math.tr: mean of nothing ... FAILED",
            "---- lib/math.tr: wrong expectation ----",
            "lib/math.tr:15:12: runtime error: assertion failed: 1 != 2",
            "about to divide\nlib/math.tr:2:6: runtime error: sum of an empty list",
            "  called from `test \"mean of nothing\"` at lib/math.tr:12:17",
            "2 passed, 2 failed",
        ] {
            assert!(out.contains(want), "{}: `{}` missing in\n{}", engine, want, out);
        }
    }
    let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["test", "lib/math.tr", "--filter", "pairs"]).current_dir(&dir).output().unwrap();
    assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).contains("1 passed, 0 failed"));
    let (ok, out, _) = trine(&["check", dir.join("lib/math.tr").to_str().unwrap()]);
    assert!(ok && out.contains("ok: 1 function(s) checked, 4 test(s)"), "{}", out);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 33b: `trine hints` shows ownership, copies and remaining checks
#[test]
fn hints_show_ownership_copies_and_checks() {
    let dir = std::env::temp_dir().join(format!("trine-hints-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("h.tr");
    std::fs::write(&p, "fn total(xs: List[Int]) -> Int:\n  var t = 0\n  for x in xs:\n    t += x\n  t\n\nfn grow(xs: List[Int], n: Int) -> List[Int]:\n  push(xs, n)\n\nfn main():\n  var a = [1, 2, 3]\n  let b = a\n  a[0] = 10\n  print(total(a), b)\n  let c = grow(a, 5)\n  print(c[2], a)\n").unwrap();
    let (ok, out, err) = trine(&["hints", p.to_str().unwrap()]);
    assert!(ok, "{}", err);
    let at = |line: u32, label: &str| out.lines().any(|l| l.contains(&format!(":{}:", line)) && l.contains(&format!(": {} (", label)));
    assert!(at(1, "borrowed"), "{}", out);
    assert!(at(7, "owned"), "{}", out);
    assert!(at(13, "may copy"), "{}", out);
    assert!(at(15, "share"), "{}", out);
    assert!(at(16, "bounds check"), "{}", out);
    let _ = std::fs::remove_dir_all(&dir);
}

/// M8 (36b, 36c): zlib from Trine: C strings, byte buffers C writes into (`var` parameters),
/// guard bytes, and calls that hand C pointers only inside `unsafe:` blocks. The same on the
/// interpreter, the VM and native code.
#[test]
fn zlib_through_c_strings_buffers_and_unsafe_blocks() {
    if !has_cc() || cfg!(windows) {
        eprintln!("skipping: needs a C compiler and libz");
        return;
    }
    let prog = root().join("examples/ffi/zlib.tr");
    let p = prog.to_str().unwrap();
    let (ok, _, err) = trine(&["check", p, "--allow-c"]);
    if !ok && err.contains("isn't installed") {
        eprintln!("skipping: no libz here");
        return;
    }
    assert!(ok, "{}", err);
    let want = std::fs::read_to_string(root().join("examples/ffi/zlib.out")).unwrap();
    let body = |s: &str| s.lines().skip(1).collect::<Vec<_>>().join("\n"); // (the first line is zlib's version)
    let mut first = None;
    for engine in [&["--interp"][..], &["--vm"], &["--native"], &["--native", "--debug"]] {
        let mut args = vec!["run", p, "--allow-c"];
        args.extend_from_slice(engine);
        let (ok, out, err) = trine(&args);
        assert!(ok, "{:?}: {}", engine, err);
        assert!(out.starts_with("zlib 1."), "{:?}: {}", engine, out);
        assert_eq!(body(&out), body(&want), "{:?}", engine);
        match &first {
            None => first = Some(out),
            Some(f) => assert_eq!(&out, f, "{:?} differs", engine),
        }
    }
    let (ok, _, err) = trine(&["run", p]);
    assert!(!ok && err.contains("needs permission (run with --allow-c)"), "{}", err);
    // what the checks catch
    let dir = std::env::temp_dir().join(format!("trine-ffi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let case = |name: &str, src: &str| -> PathBuf {
        let f = dir.join(name);
        std::fs::write(&f, src).unwrap();
        f
    };
    let outside = case("outside.tr", "extern fn strlen(s: Str) -> Int\n\nfn main():\n  print(strlen(\"abc\"))\n");
    let (ok, _, err) = trine(&["check", outside.to_str().unwrap()]);
    assert!(!ok && err.contains("call it inside an `unsafe:` block"), "{}", err);
    let notvar = case("notvar.tr", "extern fn memset(dest: var List[Int], c: Int, n: Int)\n\nfn main():\n  unsafe:\n    memset([1, 2], 7, 2)\n");
    let (ok, _, err) = trine(&["check", notvar.to_str().unwrap()]);
    assert!(!ok && err.contains("is a `var` parameter (C writes it): pass a `var` variable"), "{}", err);
    let runs = case(
        "runs.tr",
        "extern fn memset(dest: var List[Int], c: Int, n: Int)\nextern fn getenv(name: Str) -> Option[Str]\nextern fn strlen(s: Str) -> Int\n\nfn main():\n  var b = [1, 2, 3]\n  unsafe:\n    memset(b, 7, 2)\n    print(b)\n    print(getenv(\"TRINE_SURELY_UNSET_VARIABLE\"))\n    print(strlen(\"héllo\"))\n    memset(b, 9, 40)\n",
    );
    let mut first = None;
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", runs.to_str().unwrap(), engine, "--allow-c"]);
        assert!(!ok && out == "[7, 7, 3]\nNone\n6\n", "{}: {}", engine, out);
        assert!(err.contains("wrote past the end of a 3-byte buffer"), "{}: {}", engine, err);
        let e1 = err.lines().next().unwrap_or("").to_string();
        match &first {
            None => first = Some(e1),
            Some(f) => assert_eq!(&e1, f),
        }
    }
    let (ok, out, _) = trine(&["caps", p]);
    assert!(ok && out.contains("UNCHECKED C code (calls compress, compressBound, in an `unsafe:` block here)"), "{}", out);
    let _ = std::fs::remove_dir_all(&dir);
}

/// M8 (37b): pandas from Trine, objects by handle, values as JSON; the same on every engine
#[test]
fn pandas_from_python_by_handle() {
    let has_pandas = Command::new("python3").args(["-c", "import pandas"]).output().map_or(false, |o| o.status.success());
    if !has_pandas || !has_cc() {
        eprintln!("skipping: needs python3 with pandas, and a C compiler");
        return;
    }
    let prog = root().join("examples/python/pandas_report.tr");
    let p = prog.to_str().unwrap();
    let want = std::fs::read_to_string(root().join("examples/python/pandas_report.out")).unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", p, engine, "--allow-python"]);
        assert!(ok, "{}: {}", engine, err);
        assert_eq!(out, want, "{}", engine);
    }
    let (_, out, _) = trine(&["run", p]);
    assert_eq!(out, "no Python: running Python needs permission (run with --allow-python)\n");
    // errors come back as values; freed objects are gone
    let dir = std::env::temp_dir().join(format!("trine-py-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("objs.tr");
    std::fs::write(&f, "fn demo(py: Py) -> Result[Unit, Str]:\n  let m = py_import(py, \"math\")?\n  print(py_json(py_invoke(py_get(m, \"sqrt\")?, [JNum(16.0)])?))\n  let l = py_value(py, JArr([JNum(3.0), JNum(1.0), JNum(2.0)]))?\n  let sorted = py_get(py_import(py, \"builtins\")?, \"sorted\")?\n  print(py_json(py_invoke_kw(sorted, [py_ref(l)], {\"reverse\": JBool(true)})?))\n  py_free(l)?\n  print(py_text(l))\n  Ok(())\n\nfn main(sys):\n  match py_start(sys):\n    Err(e) => print(e)\n    Ok(py) =>\n      print(py_import(py, \"no_such_module_xyz\"))\n      print(demo(py))\n").unwrap();
    for engine in ["--interp", "--native"] {
        let (ok, out, err) = trine(&["run", f.to_str().unwrap(), engine, "--allow-python"]);
        assert!(ok, "{}", err);
        assert_eq!(out, "Err(\"ModuleNotFoundError: No module named 'no_such_module_xyz'\")\nOk(JNum(4.0))\nOk(JArr([JNum(3.0), JNum(2.0), JNum(1.0)]))\nErr(\"KeyError: 'no Python object 4 (freed?)'\")\nOk(())\n", "{}", engine);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// M9 done criterion: programs written against 0.9 (tests/compat/0.9, frozen with their output
/// and their definitions' hashes) still compile, print the same and hash the same; edition 1.0
/// reserves its words; `trine migrate` moves them to 1.0 and nothing else changes.
#[test]
fn programs_written_against_0_9_still_compile_and_behave_the_same() {
    let dir = root().join("tests/compat/0.9");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().map_or(false, |e| e == "tr")).collect();
    files.push(dir.join("pkg/main.tr"));
    files.sort();
    assert!(files.len() >= 50, "{} programs", files.len());
    let hashes = |p: &Path| -> Vec<String> {
        let (ok, out, err) = trine(&["hash", p.to_str().unwrap()]);
        assert!(ok, "{}: {}", p.display(), err);
        let mut v: Vec<String> = out.lines().map(|l| l.split_whitespace().next().unwrap_or("").to_string()).collect();
        v.sort();
        v
    };
    for f in &files {
        let want = std::fs::read_to_string(f.with_extension("out")).unwrap();
        for engine in ["--interp", "--vm"] {
            let (ok, out, err) = trine(&["run", f.to_str().unwrap(), engine]);
            assert!(ok, "{} {}: {}", f.display(), engine, err);
            assert_eq!(out.trim_end(), want.trim_end(), "{} {} prints something else than under 0.9", f.display(), engine);
        }
        let (_, out, _) = trine(&["hash", f.to_str().unwrap()]);
        assert_eq!(out, std::fs::read_to_string(f.with_extension("hash")).unwrap(), "{}: a definition's hash changed", f.display());
    }
    // 1.0 reserves the words 0.9 let programs use as names
    let names = dir.join("names_09.tr");
    let (ok, _, err) = trine(&["check", names.to_str().unwrap(), "--edition", "1.0"]);
    assert!(!ok && err.contains("`test` is a keyword in edition 1.0"), "{}", err);
    let (ok, _, err) = trine(&["check", names.to_str().unwrap(), "--edition", "2.0"]);
    assert!(!ok && err.contains("unknown edition \"2.0\""), "{}", err);
    // the migration, on copies: same output, same hashes, renamed names
    let tmp = std::env::temp_dir().join(format!("trine-compat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    for (src, files) in [(dir.clone(), vec!["names_09.tr"]), (dir.join("pkg"), vec!["main.tr", "util.tr", "trine.toml"])] {
        let to = tmp.join(src.file_name().unwrap());
        std::fs::create_dir_all(&to).unwrap();
        for f in &files {
            std::fs::copy(src.join(f), to.join(f)).unwrap();
        }
        if !to.join("trine.toml").exists() {
            std::fs::write(to.join("trine.toml"), "[package]\nname = \"names\"\n").unwrap();
        }
        let main = to.join(files[0]);
        let before = hashes(&main);
        let want = trine(&["run", main.to_str().unwrap(), "--interp"]).1;
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).arg("migrate").current_dir(&to).output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success(), "{}{}", out, String::from_utf8_lossy(&o.stderr));
        assert!(out.contains("meaning unchanged") && out.contains("`test` -> `test_`"), "{}", out);
        assert!(std::fs::read_to_string(to.join("trine.toml")).unwrap().contains("edition = \"1.0\""));
        let (ok, again, err) = trine(&["run", main.to_str().unwrap(), "--interp"]);
        assert!(ok, "{}", err);
        assert_eq!(again, want, "{}: the migrated program prints something else", main.display());
        assert_eq!(hashes(&main), before, "{}: the migration changed a hash", main.display());
    }
    let src = std::fs::read_to_string(tmp.join("0.9/names_09.tr")).unwrap();
    assert!(src.contains("fn test_(name: Str, ok: Bool)") && src.contains("test \"a test block") && src.contains("Check(test: name") && src.contains("let await_ = 21"), "{}", src);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// M9: the command line and the diagnostic codes are documented, and stay so
#[test]
fn cli_and_error_codes_are_documented() {
    let o = Command::new(env!("CARGO_BIN_EXE_trine")).output().unwrap();
    let usage = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    let cli = std::fs::read_to_string(root().join("docs/CLI.md")).unwrap();
    let mut in_usage: Vec<String> = usage.split("trine ").skip(1).filter_map(|r| r.split_whitespace().next()).filter(|w| w.chars().all(|c| c.is_ascii_lowercase())).map(String::from).collect();
    in_usage.sort();
    in_usage.dedup();
    let in_doc: Vec<String> = cli.lines().filter_map(|l| l.strip_prefix("### `trine ")).map(|r| r.trim_end_matches('`').to_string()).collect();
    for c in &in_usage {
        assert!(in_doc.contains(c), "`trine {}` is in the usage text but not in docs/CLI.md", c);
    }
    for c in &in_doc {
        assert!(in_usage.contains(c), "docs/CLI.md documents `trine {}`, which the usage text doesn't list", c);
    }
    assert!(in_doc.len() >= 25, "{:?}", in_doc);
    // every code the diagnostics can carry is in the table in AGENTS.md
    let fixes = std::fs::read_to_string(root().join("src/fixes.rs")).unwrap();
    let agents = std::fs::read_to_string(root().join("docs/AGENTS.md")).unwrap();
    let mut n = 0;
    for l in fixes.lines() {
        let t = l.trim();
        if let Some(r) = t.strip_prefix("(\"") {
            if let Some((_, code)) = r.split_once("\", \"") {
                let code = code.trim_end_matches("\"),");
                if code.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                    assert!(agents.contains(&format!("`{}`", code)), "diagnostic code `{}` isn't documented in docs/AGENTS.md", code);
                    n += 1;
                }
            }
        }
    }
    assert!(n >= 25, "{} codes found", n);
    let (ok, out, _) = trine(&["version"]);
    assert!(ok && out.contains("language 1.0; editions 0.9, 1.0"), "{}", out);
    // a new package is at the latest edition, and its test passes
    let d = std::env::temp_dir().join(format!("trine-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (ok, _, err) = trine(&["new", d.to_str().unwrap()]);
    assert!(ok, "{}", err);
    assert!(std::fs::read_to_string(d.join("trine.toml")).unwrap().contains("edition = \"1.0\""));
    let (ok, out, _) = trine(&["test", d.to_str().unwrap()]);
    assert!(ok && out.contains("1 passed"), "{}", out);
    let _ = std::fs::remove_dir_all(&d);
}

/// M10 security review: every way out of the capability model we could think of, tried on the
/// interpreter and native code, must be refused (docs/SECURITY.md, "1.0 review")
#[test]
fn sandbox_escapes_are_refused() {
    let base = std::env::temp_dir().join(format!("trine-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("data/inner")).unwrap();
    std::fs::write(base.join("secret.txt"), "SECRET").unwrap();
    std::fs::write(base.join("data/ok.txt"), "fine").unwrap();
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(base.join("secret.txt"), base.join("data/link.txt"));
        let _ = std::os::unix::fs::symlink(&base, base.join("data/inner/up"));
    }
    // (name, program, flags, what the refusal says)
    let cases: Vec<(&str, &str, Vec<&str>, &str)> = vec![
        ("dotdot", "fn main(sys):\n  match dir(sys, \"data\"):\n    Ok(d) => print(read_file(d, \"../secret.txt\"))\n    Err(e) => print(e)\n", vec!["--allow-read=data"], "outside"),
        ("absolute", &*Box::leak(format!("fn main(sys):\n  match dir(sys, \"data\"):\n    Ok(d) => print(read_file(d, \"{}\"))\n    Err(e) => print(e)\n", base.join("secret.txt").display().to_string().replace('\\', "/")).into_boxed_str()), vec!["--allow-read=data"], "outside the directory"),
        ("ungranted_dir", "fn main(sys):\n  print(dir(sys, \".\"))\n", vec!["--allow-read=data"], "no permission"),
        ("readonly_write", "fn main(sys):\n  match dir(sys, \"data\"):\n    Ok(d) => print(write_file(d, \"ok.txt\", \"x\"))\n    Err(e) => print(e)\n", vec!["--allow-read=data"], "Err("),
        ("env", "fn main(sys):\n  print(env(sys, \"HOME\"))\n", vec![], "no permission to read $HOME"),
        ("run", "fn main(sys):\n  print(run(sys, [\"echo\", \"hi\"]))\n", vec![], "--allow-run"),
        ("net", "fn main(sys):\n  print(http(sys, \"GET\", \"http://example.com/\", {}, \"\"))\n", vec!["--allow-net=localhost"], "no permission to connect to example.com"),
        ("tcp", "fn main(sys):\n  print(tcp_connect(net(sys), \"example.com\", 80))\n", vec!["--allow-net=localhost"], "no permission to connect to example.com"),
        ("python", "fn main(sys):\n  print(py_start(sys))\n", vec![], "--allow-python"),
    ];
    for (name, src, flags, want) in &cases {
        let p = base.join(format!("{}.tr", name));
        std::fs::write(&p, src).unwrap();
        for engine in ["--interp", "--native"] {
            if engine == "--native" && !has_cc() {
                continue;
            }
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_trine"));
            cmd.current_dir(&base).args(["run", p.file_name().unwrap().to_str().unwrap(), engine]).args(flags).env_remove("TRINE_ALLOW");
            let o = cmd.output().unwrap();
            let all = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
            assert!(!all.contains("SECRET") && !all.contains("fine\n") || *name != "dotdot", "{} {}: escaped: {}", name, engine, all);
            assert!(!all.contains("SECRET"), "{} {}: read the secret: {}", name, engine, all);
            assert!(all.contains(want), "{} {}: expected a refusal mentioning `{}`, got: {}", name, engine, want, all);
            assert!(!all.contains("hi\n") || *name != "run", "{}: ran a program", name);
        }
    }
    assert_eq!(std::fs::read_to_string(base.join("data/ok.txt")).unwrap(), "fine", "a read-only grant was written through");
    // symbolic links out of a granted directory
    #[cfg(unix)]
    for (name, path) in [("link", "link.txt"), ("linkdir", "inner/up/secret.txt")] {
        let p = base.join(format!("{}.tr", name));
        std::fs::write(&p, format!("fn main(sys):\n  match dir(sys, \"data\"):\n    Ok(d) => print(read_file(d, \"{}\"))\n    Err(e) => print(e)\n", path)).unwrap();
        for engine in ["--interp", "--native"] {
            let (_, out, err) = trine(&["run", p.to_str().unwrap(), engine, &format!("--allow-read={}", base.join("data").display())]);
            assert!(!out.contains("SECRET") && !err.contains("SECRET"), "{} {}: followed a link out: {}{}", name, engine, out, err);
        }
    }
    // checks that happen before anything runs
    let static_cases = [
        ("forge", "fn helper():\n  read_line(0)\n\nfn main():\n  print(helper())\n", "expected Sys"),
        ("task_sys", "fn main(sys):\n  let t = spawn(fn() => env(sys, \"HOME\"))\n  print(wait(t))\n", "a task can't use `sys`"),
        ("unsafe_c", "extern fn getenv(name: Str) -> Option[Str]\n\nfn main():\n  print(getenv(\"HOME\"))\n", "inside an `unsafe:` block"),
        ("const_hang", "fn spin() -> Int:\n  var i = 0\n  while true:\n    i += 1\n  i\n\nconst X = spin()\n\nfn main():\n  print(X)\n", "a constant must be quick to compute"),
    ];
    for (name, src, want) in static_cases {
        let p = base.join(format!("{}.tr", name));
        std::fs::write(&p, src).unwrap();
        let t = std::time::Instant::now();
        let (ok, _, err) = trine(&["check", p.to_str().unwrap()]);
        assert!(!ok && err.contains(want), "{}: {}", name, err);
        assert!(t.elapsed().as_secs() < 20, "{}: checking took {:?}", name, t.elapsed());
    }
    // C without --allow-c: refused at run time even inside `unsafe:`
    let p = base.join("c.tr");
    std::fs::write(&p, "extern fn getenv(name: Str) -> Option[Str]\n\nfn main():\n  unsafe:\n    print(getenv(\"HOME\"))\n").unwrap();
    let (ok, _, err) = trine(&["run", p.to_str().unwrap(), "--interp"]);
    assert!(!ok && err.contains("--allow-c"), "{}", err);
    let _ = std::fs::remove_dir_all(&base);
}

/// M10: the tutorial's project builds, its tests pass, it prints what the tutorial says, and
/// every code block on the page is part of it; the gallery lists every example
#[test]
fn tutorial_and_gallery_are_current() {
    let dir = root().join("docs/tutorial/wordcount");
    let page = std::fs::read_to_string(root().join("docs/TUTORIAL.md")).unwrap();
    let sources = std::fs::read_to_string(dir.join("main.tr")).unwrap() + &std::fs::read_to_string(dir.join("counting.tr")).unwrap();
    let mut blocks = 0;
    for block in page.split("```trine\n").skip(1) {
        let code = block.split("```").next().unwrap();
        assert!(sources.contains(code), "a code block in docs/TUTORIAL.md isn't in the tutorial's project:\n{}", code);
        blocks += 1;
    }
    assert!(blocks >= 6, "{} blocks", blocks);
    let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["test", "."]).current_dir(&dir).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && out.contains("3 passed, 0 failed"), "{}", out);
    let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", "main.tr", "--interp", "--allow-read=.", "--", "sample.txt"]).current_dir(&dir).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    let shown = page.split("$ trine run main.tr --allow-read=. -- sample.txt\n").nth(1).unwrap().split("```").next().unwrap();
    assert_eq!(out.trim_end(), shown.trim_end(), "the tutorial shows different output");
    let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", "main.tr", "--interp", "--", "sample.txt"]).current_dir(&dir).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("no permission for '.' (run with --allow-read=. or --allow-write=.)"));
    if Command::new("python3").arg("--version").output().is_ok() {
        let o = Command::new("python3").arg(root().join("tools/gallery.py")).arg("--check").output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

/// The second security review (after 1.0): hostile inputs that come from outside a program are
/// refused, and refused the same way by every engine.
/// - A project's trine.toml and trine.lock (checking a downloaded project runs git): a URL that
///   git would read as an option, a transport helper that runs commands, a rev that is an
///   option, and a lock entry whose commit climbs out of the package cache.
/// - HTTP responses that parsers disagree on (lone \r or \n in the head, signs, repeated
///   lengths, odd chunk sizes): the interpreter, the VM and native code give identical answers.
/// - Requests: header names that aren't tokens, URLs longer than the old fixed buffer, and the
///   arguments given to curl (no ~/.curlrc, no URL globbing, https only).
#[test]
fn hostile_inputs_are_refused_the_same_everywhere() {
    if !has_cc() || Command::new("python3").arg("--version").output().map_or(true, |o| !o.status.success()) || Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipping: needs python3, git and a C compiler");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("trine-hostile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // ---- packages ----
    let home = tmp.join("home");
    let dep = tmp.join("dep");
    std::fs::create_dir_all(&dep).unwrap();
    std::fs::write(dep.join("lib.tr"), "pub fn one() -> Int:\n  1\n").unwrap();
    let g = |args: &[&str]| assert!(Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(&dep).output().unwrap().status.success());
    g(&["init", "-q"]);
    g(&["add", "."]);
    g(&["commit", "-qm", "x"]);
    std::fs::create_dir_all(home.join("canary")).unwrap();
    std::fs::write(home.join("canary/keep"), "keep").unwrap();
    let proj = tmp.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("main.tr"), "import \"x\"\nfn main(sys: Sys):\n  print(1)\n").unwrap();
    let check = |git: &str, rev: &str, lock: Option<&str>| -> String {
        std::fs::write(proj.join("trine.toml"), format!("[package]\nname = \"proj\"\n\n[dependencies]\nx = {{ git = \"{}\", rev = \"{}\" }}\n", git, rev)).unwrap();
        let _ = std::fs::remove_file(proj.join("trine.lock"));
        if let Some(l) = lock {
            std::fs::write(proj.join("trine.lock"), l).unwrap();
        }
        let out = Command::new(env!("CARGO_BIN_EXE_trine")).args(["check", "main.tr"]).current_dir(&proj).env("TRINE_HOME", &home).output().unwrap();
        assert!(!out.status.success(), "{} / {}: accepted", git, rev);
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let d = &dep.to_str().unwrap().replace('\\', "/");
    assert!(check("--upload-pack=touch pwned", "HEAD", None).contains("would be read as an option"));
    assert!(check("ext::sh -c touch% pwned", "HEAD", None).contains("transport helpers aren't allowed"));
    assert!(check("gopher://example.com/x", "HEAD", None).contains("use https://"));
    assert!(check(d, "--output=pwned", None).contains("isn't a tag, branch or commit name"));
    let lock = format!("[[package]]\nname = \"x\"\ngit = \"{}\"\nrev = \"HEAD\"\ncommit = \"/../../canary\"\nhash = \"sha256:00\"\n", d);
    assert!(check(d, "HEAD", Some(&lock)).contains("is damaged"));
    assert_eq!(std::fs::read_to_string(home.join("canary/keep")).unwrap(), "keep", "the canary was touched");
    assert!(!proj.join("pwned").exists() && !home.join("pwned").exists());
    // and an honest project still builds
    std::fs::write(proj.join("trine.toml"), format!("[package]\nname = \"proj\"\n\n[dependencies]\nx = {{ git = \"{}\", rev = \"HEAD\" }}\n", d)).unwrap();
    let _ = std::fs::remove_file(proj.join("trine.lock"));
    let out = Command::new(env!("CARGO_BIN_EXE_trine")).args(["check", "main.tr"]).current_dir(&proj).env("TRINE_HOME", &home).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    // ---- HTTP ----
    let fake = tmp.join("bin");
    std::fs::create_dir_all(&fake).unwrap();
    // a stand-in for curl that answers with its own arguments
    let stand_in = tmp.join("curl.tr");
    std::fs::write(&stand_in, "fn main(sys: Sys):\n  let a = join(args(sys), \" \")\n  print(\"HTTP/1.1 200 OK\\r\\nContent-Length: \" + str(len(a)) + \"\\r\\n\\r\\n\" + a)\n").unwrap();
    let (ok, _, e) = trine(&["build", stand_in.to_str().unwrap(), "-o", fake.join(format!("curl{}", std::env::consts::EXE_SUFFIX)).to_str().unwrap()]);
    assert!(ok, "{}", e);
    let path = std::env::join_paths(std::iter::once(fake.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
    let portf = tmp.join("port");
    let mut server = Command::new("python3").arg(root().join("tests/hostile/net/server.py")).arg(&portf).spawn().unwrap();
    for _ in 0..300 {
        if portf.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let port = std::fs::read_to_string(&portf).expect("the test server didn't start");
    let client = root().join("tests/hostile/net/client.tr");
    let want = std::fs::read_to_string(root().join("tests/hostile/net/client.out")).unwrap();
    let exe = tmp.join(format!("client{}", std::env::consts::EXE_SUFFIX));
    let (ok, _, e) = trine(&["build", client.to_str().unwrap(), "-o", exe.to_str().unwrap(), "--debug"]);
    assert!(ok, "{}", e);
    for engine in ["--interp", "--vm", "native"] {
        let mut c = if engine == "native" {
            let mut c = Command::new(&exe);
            c.args(["--allow-net=127.0.0.1", "--", &port]);
            c
        } else {
            let mut c = Command::new(env!("CARGO_BIN_EXE_trine"));
            c.arg("run").arg(&client).arg(engine).args(["--allow-net=127.0.0.1", "--", &port]);
            c
        };
        let o = c.env("PATH", &path).env("TRINE_NO_CACHE", "1").output().unwrap();
        assert!(o.status.success(), "{}: {}", engine, String::from_utf8_lossy(&o.stderr));
        // (on Windows the interpreter and the VM find the system's own curl before the stand-in)
        let real_curl = cfg!(windows) && engine != "native";
        let lines = |s: &str| s.lines().filter(|l| !(real_curl && l.starts_with("curl"))).map(|l| l.to_string()).collect::<Vec<_>>();
        assert_eq!(lines(&String::from_utf8_lossy(&o.stdout)), lines(&want), "{}", engine);
    }
    let _ = server.kill();
    let _ = server.wait();
    let _ = std::fs::remove_dir_all(&tmp);
}

/// P8: install.sh installs a release only when its archive matches SHA256SUMS, and
/// tools/package_manifests.py turns those checksums into the Homebrew formula and winget
/// manifests. A local release folder stands in for GitHub (the release workflow does the same
/// against the real release on every platform, and covers install.ps1).
#[test]
fn installer_checks_checksums_and_installs() {
    let os = match std::env::consts::OS {
        "linux" => "unknown-linux-gnu",
        "macos" => "apple-darwin",
        _ => {
            eprintln!("skipping: install.sh is for Linux and macOS");
            return;
        }
    };
    if Command::new("python3").arg("--version").output().is_err() || Command::new("curl").arg("--version").output().is_err() {
        eprintln!("skipping: needs python3 and curl");
        return;
    }
    let target = format!("{}-{}", std::env::consts::ARCH, os);
    let tmp = std::env::temp_dir().join(format!("trine-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let rel = tmp.join("rel/download/v1.0.0");
    let pack = tmp.join("pack").join(format!("trine-{}", target));
    std::fs::create_dir_all(&rel).unwrap();
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_trine"), pack.join("trine")).unwrap();
    for f in ["LICENSE-MIT", "LICENSE-APACHE", "README.md", "CHANGELOG.md"] {
        std::fs::copy(root().join(f), pack.join(f)).unwrap();
    }
    let archive = format!("trine-{}.tar.gz", target);
    let sh = |cmd: &str, dir: &Path| Command::new("sh").arg("-c").arg(cmd).current_dir(dir).output().unwrap();
    let o = sh(&format!("tar czf '{}' 'trine-{}'", rel.join(&archive).display(), target), &tmp.join("pack"));
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let sum = |p: &Path| crate_sha256(&std::fs::read(p).unwrap());
    let good = format!("{}  {}\n", sum(&rel.join(&archive)), archive);
    let install = |dest: &Path, sums: &str| {
        std::fs::write(rel.join("SHA256SUMS"), sums).unwrap();
        Command::new("sh")
            .arg(root().join("install.sh"))
            .env("TRINE_VERSION", "1.0.0")
            .env("TRINE_INSTALL", dest)
            .env("TRINE_DOWNLOAD_BASE", format!("file://{}", tmp.join("rel").display()))
            .output()
            .unwrap()
    };
    // a wrong checksum: refused, nothing installed
    let bad = tmp.join("bad");
    let o = install(&bad, &format!("{}  {}\n", "0".repeat(64), archive));
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("checksum mismatch"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!bad.exists(), "nothing is installed when the checksum is wrong");
    // no line for this archive: refused
    let o = install(&bad, &format!("{}  trine-other.tar.gz\n", "0".repeat(64)));
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("has no line for"));
    // the right checksum: installed, runs, twice (an update replaces it)
    let dest = tmp.join("dest");
    for _ in 0..2 {
        let o = install(&dest, &good);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stdout).contains("checksum ok"));
    }
    let v = Command::new(dest.join("bin/trine")).arg("version").output().unwrap();
    assert!(String::from_utf8_lossy(&v.stdout).starts_with(&format!("trine {} ", env!("CARGO_PKG_VERSION"))));
    assert!(dest.join("LICENSE-MIT").exists() && dest.join("LICENSE-APACHE").exists());

    // manifests from checksums: every platform's archive, by URL and hash
    let mut sums = String::new();
    let targets = ["aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"];
    for (i, t) in targets.iter().enumerate() {
        sums.push_str(&format!("{}  trine-{}.tar.gz\n", i.to_string().repeat(64), t));
    }
    sums.push_str(&format!("{}  trine-x86_64-pc-windows-msvc.zip\n", "a".repeat(64)));
    std::fs::write(tmp.join("SUMS"), &sums).unwrap();
    let o = Command::new("python3").arg(root().join("tools/package_manifests.py")).args(["v1.2.3"]).arg(tmp.join("SUMS")).arg(tmp.join("m")).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let rb = std::fs::read_to_string(tmp.join("m/trine.rb")).unwrap();
    for (i, t) in targets.iter().enumerate() {
        assert!(rb.contains(&format!("releases/download/v1.2.3/trine-{}.tar.gz\"\n      sha256 \"{}\"", t, i.to_string().repeat(64))), "{}", rb);
    }
    assert!(rb.contains("version \"1.2.3\""));
    let inst = std::fs::read_to_string(tmp.join("m/koongipaloongi.Trine.installer.yaml")).unwrap();
    assert!(inst.contains(&format!("InstallerSha256: {}", "A".repeat(64))) && inst.contains("PackageVersion: 1.2.3"), "{}", inst);
    // and a release missing a platform is refused rather than half-described
    std::fs::write(tmp.join("SUMS"), sums.lines().skip(1).collect::<Vec<_>>().join("\n")).unwrap();
    let o = Command::new("python3").arg(root().join("tools/package_manifests.py")).args(["v1.2.3"]).arg(tmp.join("SUMS")).arg(tmp.join("m2")).output().unwrap();
    assert!(!o.status.success());
    let _ = std::fs::remove_dir_all(&tmp);
}

/// SHA-256 for the tests (the same algorithm as src/hash.rs, via the system's tools)
fn crate_sha256(bytes: &[u8]) -> String {
    let p = std::env::temp_dir().join(format!("trine-sha-{}-{}", std::process::id(), bytes.len()));
    std::fs::write(&p, bytes).unwrap();
    let o = Command::new("sh").arg("-c").arg(format!("(sha256sum '{0}' 2>/dev/null || shasum -a 256 '{0}') | cut -d' ' -f1", p.display())).output().unwrap();
    let _ = std::fs::remove_file(&p);
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// The README's opening code sample runs on every engine and prints what its comments say
/// (`print(x)  # shown` lines: the text after `# `, up to `: ` if the comment explains more).
#[test]
fn readme_code_sample_prints_what_it_says() {
    let text = std::fs::read_to_string(root().join("README.md")).unwrap();
    let start = text.find("```trine\n").expect("the README has a ```trine sample") + 9;
    let code = &text[start..start + text[start..].find("```").unwrap()];
    let mut want = String::new();
    for line in code.lines().filter(|l| l.trim_start().starts_with("print(")) {
        let comment = line.split("# ").nth(1).expect("each print in the sample says what it prints");
        want.push_str(comment.split(": ").next().unwrap().trim());
        want.push('\n');
    }
    let dir = std::env::temp_dir().join(format!("trine-readme-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("sample.tr");
    std::fs::write(&src, code).unwrap();
    let s = src.to_str().unwrap();
    for engine in ["--interp", "--vm"] {
        let (ok, out, err) = trine(&["run", s, engine]);
        assert!(ok, "{}: {}", engine, err);
        assert_eq!(out, want, "{}", engine);
    }
    let exe = dir.join("sample");
    let (ok, _, err) = trine(&["build", s, "-o", exe.to_str().unwrap()]);
    assert!(ok, "{}", err);
    let o = Command::new(&exe).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n"), want, "native");
    let (ok, _, err) = trine(&["lint", s, "--strict"]);
    assert!(ok, "the sample should be lint-clean: {}", err);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The README's permissions example does what the README shows: each `$ trine ...` in the
/// transcript under it prints exactly the lines that follow, and leaving out the `None` case
/// gives the error quoted below it.
#[test]
fn readme_permissions_example_prints_what_it_says() {
    let text = std::fs::read_to_string(root().join("README.md")).unwrap().replace("\r\n", "\n");
    let blocks: Vec<&str> = text.split("```").skip(1).step_by(2).collect();
    let code = blocks.iter().find(|b| b.contains("fn report(folder):")).expect("the README has the permissions example").trim_start_matches('\n');
    let shown = blocks.iter().find(|b| b.contains("$ trine caps report.tr")).expect("the README shows the example running");
    let dir = std::env::temp_dir().join(format!("trine-readme-caps-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::create_dir_all(dir.join("private")).unwrap();
    std::fs::write(dir.join("data/sales.csv"), "north,120\nsouth,80\n").unwrap();
    std::fs::write(dir.join("report.tr"), code).unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(args).env("TRINE_NO_CACHE", "1").current_dir(&dir).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n"), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let mut commands = 0;
    for part in shown.split("$ trine ").skip(1) {
        let (command, want) = part.split_once('\n').unwrap();
        let (ok, out, err) = run(&command.split_whitespace().collect::<Vec<_>>());
        assert!(ok, "trine {}: {}", command, err);
        assert_eq!(out.trim(), want.trim(), "trine {}", command);
        commands += 1;
    }
    assert_eq!(commands, 2);
    let without: String = code.lines().filter(|l| !l.trim_start().starts_with("None =>")).map(|l| format!("{}\n", l)).collect();
    std::fs::write(dir.join("report.tr"), without).unwrap();
    let (ok, _, err) = run(&["check", "report.tr"]);
    let quoted = "match on Option is not exhaustive: missing None";
    assert!(!ok && err.contains(quoted), "{}", err);
    assert!(text.contains(quoted));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The gaps SECURITY.md used to list, closed (after 1.0). Each part is an attack that worked, or
/// would have, before:
/// - `seed(sys)` is the OS's cryptographic source on every engine (no clock fallback);
/// - a type that doubles on every line stops with `type-too-large` at once, not after minutes;
/// - the shared caches of executables are private, and refused when others can write to them;
/// - an executable planted in a project's `.trine/` is never run (the run cache isn't there);
/// - a downloaded package can't reach this machine's files or local repositories;
/// - `--untrusted` turns limits on and refuses the grants that give everything;
/// - Linux: a granted directory swapped for a link mid-open can't leak what's outside it.
#[test]
fn known_security_gaps_stay_closed() {
    // native code computed a list's size in bytes without checking for overflow: range(2**62)
    // wrapped around to a tiny buffer and wrote past it (a heap overflow; found while fixing #10)
    {
        let dir = std::env::temp_dir().join(format!("trine-range-overflow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (k, n) in ["4611686018427387904", "9223372036854775807", "-9223372036854775807 - 1, 9223372036854775807"].iter().enumerate() {
            let p = dir.join(format!("r{}.tr", k));
            std::fs::write(&p, format!("fn main():\n  let xs = range({})\n  print(len(xs))\n", n)).unwrap();
            for engine in ["--native", "--interp", "--vm"] {
                let (ok, _, err) = trine(&["run", p.to_str().unwrap(), engine]);
                assert!(!ok && err.contains("runtime error: out of memory"), "range({}) {}: {}", n, engine, err);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    let tmp = std::env::temp_dir().join(format!("trine-gaps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let run_with_home = |home: &Path, args: &[&str], dir: &Path| {
        Command::new(env!("CARGO_BIN_EXE_trine")).args(args).current_dir(dir).env("TRINE_HOME", home).env_remove("TRINE_NO_CACHE").output().unwrap()
    };

    // randomness
    let p = tmp.join("seed.tr");
    std::fs::write(&p, "fn main(sys: Sys):\n  let a = seed(sys)\n  let b = seed(sys)\n  print(a != b)\n").unwrap();
    for e in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", p.to_str().unwrap(), e]);
        if e == "--native" && !has_cc() {
            continue;
        }
        assert!(ok && out == "true\n", "{}: {}{}", e, out, err);
    }

    // types that double
    let mut src = String::from("fn main():\n  let a0 = (1, 1)\n");
    for i in 1..40 {
        src.push_str(&format!("  let a{} = (a{}, a{})\n", i, i - 1, i - 1));
    }
    src.push_str("  print(1)\n");
    let p = tmp.join("double.tr");
    std::fs::write(&p, src).unwrap();
    let t = std::time::Instant::now();
    let (ok, _, err) = trine(&["check", p.to_str().unwrap(), "--json"]);
    assert!(!ok && err.contains("\"code\":\"type-too-large\""), "{}", err);
    assert!(t.elapsed().as_secs() < 10, "checking took {:?}", t.elapsed());

    // private caches
    #[cfg(unix)]
    if has_cc() {
        use std::os::unix::fs::PermissionsExt;
        let prog = tmp.join("p.tr");
        std::fs::write(&prog, "fn main():\n  print(42)\n").unwrap();
        let mine = tmp.join("home-mine");
        let o = run_with_home(&mine, &["build", "p.tr", "-o", "a.out"], &tmp);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        for d in [&mine, &mine.join("build")] {
            assert_eq!(std::fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700, "{} isn't private", d.display());
        }
        assert_eq!(std::fs::read_dir(mine.join("build")).unwrap().count(), 1, "the build was cached");
        let shared = tmp.join("home-shared");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        let o = run_with_home(&shared, &["build", "p.tr", "-o", "b.out"], &tmp);
        assert!(o.status.success());
        assert!(String::from_utf8_lossy(&o.stderr).contains("isn't private to you"), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(!shared.join("build").exists() || std::fs::read_dir(shared.join("build")).unwrap().count() == 0, "a cache others can write to was used");

        // an executable planted in the project: run the program once to learn its cache name,
        // then put a different executable under that name in the project's .trine/bin
        let proj = tmp.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::copy(&prog, proj.join("p.tr")).unwrap();
        let home = tmp.join("home-run");
        let _ = run_with_home(&home, &["run", "p.tr"], &proj);
        let mut key = None;
        for _ in 0..300 {
            key = std::fs::read_dir(home.join("run")).ok().and_then(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).find(|n| n.len() == 32));
            if key.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let key = key.expect("the background build never finished");
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::fs::remove_dir_all(home.join("run")).unwrap();
        std::fs::create_dir_all(proj.join(".trine/bin")).unwrap();
        let planted = proj.join(".trine/bin").join(&key);
        std::fs::write(&planted, "#!/bin/sh\necho PLANTED\n").unwrap();
        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o755)).unwrap();
        let o = run_with_home(&home, &["run", "p.tr"], &proj);
        assert_eq!(String::from_utf8_lossy(&o.stdout), "42\n", "a planted executable ran");
    }

    // a downloaded package reaching out of itself
    if Command::new("git").arg("--version").output().is_ok() {
        let g = |dir: &Path, args: &[&str]| assert!(Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(dir).output().unwrap().status.success());
        let secret = tmp.join("secret");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(secret.join("lib.tr"), "pub fn s() -> Int:\n  7\n").unwrap();
        g(&secret, &["init", "-q"]);
        g(&secret, &["add", "."]);
        g(&secret, &["commit", "-qm", "s"]);
        let evil = tmp.join("evil");
        std::fs::create_dir_all(&evil).unwrap();
        std::fs::write(evil.join("lib.tr"), "import \"secret\"\npub fn one() -> Int:\n  secret.s()\n").unwrap();
        g(&evil, &["init", "-q"]);
        let user = tmp.join("user");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(user.join("main.tr"), "import \"evil\"\nfn main():\n  print(evil.one())\n").unwrap();
        std::fs::write(user.join("trine.toml"), format!("[package]\nname = \"user\"\n\n[dependencies]\nevil = {{ git = \"{}\" }}\n", evil.display())).unwrap();
        for (dep, want) in [("{ path = \"../../../secret\" }", "is outside the package"), (&*format!("{{ git = \"{}\" }}", secret.display()), "is on this machine")] {
            std::fs::write(evil.join("trine.toml"), format!("[package]\nname = \"evil\"\n\n[dependencies]\nsecret = {}\n", dep)).unwrap();
            g(&evil, &["add", "."]);
            g(&evil, &["commit", "-qm", "e", "--allow-empty"]);
            let _ = std::fs::remove_file(user.join("trine.lock"));
            let o = run_with_home(&tmp.join("home-pkgs"), &["run", "main.tr", "--interp"], &user);
            assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains(want), "{}: {}", dep, String::from_utf8_lossy(&o.stderr));
        }
    }

    // --untrusted
    let spam = tmp.join("spam.tr");
    // 1 KiB lines: the 16M output limit comes after ~16k prints, long before any time limit even on a
    // slow, busy runner (58-byte lines took ~290k prints and hit --untrusted's 30 s first on macOS x86-64)
    std::fs::write(&spam, "fn main():\n  let line = \"x\" * 1023\n  for i in range(100000000):\n    print(line)\n").unwrap();
    let s = spam.to_str().unwrap();
    for flag in ["--allow-c", "--allow-python", "--allow-run"] {
        let (ok, _, err) = trine(&["run", s, "--interp", "--untrusted", flag]);
        assert!(!ok && err.contains("--untrusted refuses"), "{}: {}", flag, err);
    }
    let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", s, "--interp", "--untrusted", "--allow-run=ls", "--max-time=600"]).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("output limit reached") && o.stdout.len() <= 16 << 20, "{}", String::from_utf8_lossy(&o.stderr));

    // Linux: the swap race against openat2 (kernels from 5.6 have it)
    let kernel_ok = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok().and_then(|v| {
        let mut it = v.trim().split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse::<u32>().ok());
        Some((it.next()?, it.next()?))
    });
    if cfg!(target_os = "linux") && kernel_ok.map_or(false, |v| v >= (5, 6)) && Command::new("python3").arg("--version").output().is_ok() {
        let g = tmp.join("race/g");
        std::fs::create_dir_all(g.join("sub")).unwrap();
        std::fs::create_dir_all(tmp.join("race/out")).unwrap();
        std::fs::write(g.join("sub/f.txt"), "inside\n").unwrap();
        std::fs::write(tmp.join("race/out/f.txt"), "SECRET\n").unwrap();
        let flip = format!(
            "import os, time\ng = {:?}\nend = time.time() + 60\nwhile time.time() < end and not os.path.exists(g + '/../stop'):\n    try:\n        os.rename(g + '/sub', g + '/tmp')\n        os.symlink({:?}, g + '/sub')\n        os.unlink(g + '/sub')\n        os.rename(g + '/tmp', g + '/sub')\n    except OSError:\n        pass\n",
            g.to_str().unwrap(),
            tmp.join("race/out").to_str().unwrap()
        );
        let prog = tmp.join("race/p.tr");
        std::fs::write(
            &prog,
            format!("fn main(sys: Sys):\n  match dir(sys, {:?}):\n    Ok(d) =>\n      var leaks = 0\n      for i in range(4000):\n        match read_file(d, \"sub/f.txt\"):\n          Ok(t) =>\n            if t == \"SECRET\\n\":\n              leaks = leaks + 1\n          Err(_) => leaks = leaks\n      print(f\"{{leaks}} leaks\")\n    Err(e) => print(e)\n", g.to_str().unwrap()),
        )
        .unwrap();
        let exe = tmp.join("race/p");
        let native = has_cc() && trine(&["build", prog.to_str().unwrap(), "-o", exe.to_str().unwrap()]).0;
        let mut flipper = Command::new("python3").arg("-c").arg(&flip).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let grant = format!("--allow-read={}", g.display());
        let (_, out, err) = trine(&["run", prog.to_str().unwrap(), "--interp", &grant]);
        assert_eq!(out, "0 leaks\n", "interpreter: {}", err);
        if native {
            let o = Command::new(&exe).arg(&grant).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&o.stdout), "0 leaks\n", "native");
        }
        std::fs::write(tmp.join("race/stop"), "").unwrap();
        let _ = flipper.wait();
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------------------------------------------------------------- contracts (K1, docs/CONTRACTS.md)

/// `src` written to its own file, then `trine ARGS... FILE` with `args[0]` the command
fn on_source(tag: &str, src: &str, args: &[&str]) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!("trine-contract-{}-{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("c.tr");
    std::fs::write(&f, src).unwrap();
    let mut a = vec![args[0], f.to_str().unwrap()];
    a.extend(&args[1..]);
    let r = trine(&a);
    let _ = std::fs::remove_dir_all(&dir);
    r
}

#[test]
fn contracts_parse_only_where_they_can() {
    let accepted = [
        "  requires x > 0\n  x\n",
        "  requires (x > 0)\n  x\n",
        "  requires (x > 0) and x < 9\n  x\n",
        "  requires -x < 0\n  x\n",
        "  requires [1, 2] != [x]\n  x\n",
        "  requires not b\n  x\n",
        "  requires x > 0, \"x must be positive\"\n  x\n",
        "  requires x > 0, f\"x is {x}\"\n  ensures result > 0, f\"got {result}\"\n  requires x < 100\n  x\n",
        "  requires (x > 0 and  # a comment\n    x < 9)\n  x\n",
        "  # a comment first\n  ensures result == x\n\n  let y = x\n  y\n",
    ];
    for body in accepted {
        let src = format!("fn f(x: Int, b: Bool) -> Int:\n{}\nfn main():\n  print(f(1, false))\n", body);
        let (ok, _, err) = on_source("accept", &src, &["check"]);
        assert!(ok, "{}\n{}", src, err);
    }
    // parameters taken apart, methods and async functions
    let more = "trait Size:\n  fn size(self) -> Int\n\ntype Box = Box(n: Int)\n\nimpl Size for Box:\n  fn size(self) -> Int:\n    ensures result >= 0\n    self.n\n\nfn add((a, b): (Int, Int)) -> Int:\n  requires a > 0\n  a + b\n\nasync fn later(n: Int) -> Int:\n  requires n > 0\n  n\n\nfn main():\n  print(add((1, 2)), size(Box(3)), await later(1))\n";
    let (ok, _, err) = on_source("more", more, &["check"]);
    assert!(ok, "{}", err);

    let main = "\nfn main():\n  print(1)\n";
    let rejected = [
        ("fn f(x: Int) -> Int:\n  let y = x\n  requires x > 0\n  y\n", "move this `requires` to the top"),
        ("fn f(x: Int) -> Int:\n  if x > 0:\n    ensures result > 0\n    x\n  else: 0\n", "move this `ensures` to the top"),
        ("fn f(x: Int) -> Int:\n  requires x > 0\n", "`f` has a contract but no body"),
        ("fn f(x: Int) -> Int: requires x > 0\n", "on a line of its own"),
        ("fn g(n: Int) yields Int:\n  requires n > 0\n  yield n\n", "a generator can't have a contract"),
        ("test \"t\":\n  requires 1 > 0\n  assert(true)\n", "a test can't have a contract"),
        ("fn f(result: Int) -> Int:\n  ensures result > 0\n  result\n", "can't have a parameter named `result`"),
        ("fn f((a, result): (Int, Int)) -> Int:\n  ensures result > 0\n  a\n", "can't have a parameter named `result`"),
        ("fn f(x: Int) -> Int:\n  requires match x:\n    _ => true\n  x\n", "must fit on one line"),
    ];
    for (src, want) in rejected {
        let (ok, _, err) = on_source("reject", &format!("{}{}", src, main), &["check"]);
        assert!(!ok && err.contains(want), "{}\nwanted {:?}, got:\n{}", src, want, err);
    }
    let (ok, _, err) = on_source("main", "fn main():\n  requires 1 > 0\n  print(1)\n", &["check"]);
    assert!(!ok && err.contains("`main` can't have a contract"), "{}", err);
}

/// `requires`, `ensures` and `result` are still names wherever they were before (1.1.0's output)
#[test]
fn contract_words_stay_ordinary_names() {
    let programs = [
        ("fn requires(b: Bool) -> Int:\n  if b: 1 else: 0\n\nfn f(x: Int) -> Int:\n  requires (x > 0)\n\nfn main():\n  print(f(3))\n", "1\n"),
        ("fn f(requires: Int) -> Int:\n  requires - 1\n\nfn main():\n  print(f(3))\n", "2\n"),
        ("fn f(ensures: List[Int]) -> Int:\n  ensures [0]\n\nfn main():\n  print(f([7]))\n", "7\n"),
        ("fn f(x: Int) -> Int:\n  let result = x + 1\n  result\n\nfn main():\n  let requires = 5\n  print(f(3), requires)\n", "4 5\n"),
        ("fn f(xs: List[Int]) -> Int:\n  var ensures = 0\n  for requires in xs:\n    ensures += requires\n  ensures\n\nfn main():\n  print(f([1, 2]))\n", "3\n"),
        ("fn f(x: Int) -> Int:\n  match x:\n    0 => 0\n    requires =>\n      requires - 1\n\nfn main():\n  print(f(3))\n", "2\n"),
    ];
    for (src, want) in programs {
        for edition in ["0.9", "1.0"] {
            let (ok, out, err) = on_source("names", src, &["run", "--interp", "--edition", edition]);
            assert!(ok && out == want, "{}\n{}{}", src, out, err);
        }
    }
}

#[test]
fn formatter_spaces_contracts_like_keywords() {
    let src = "fn f(a: Bool, b: Int) -> Int:\n  requires   (a or b>0) , \"no\"\n  requires [b]!=[]\n  ensures -result<9\n  b\n";
    let (ok, out, err) = on_source("fmt", src, &["fmt", "--stdout"]);
    assert!(ok, "{}", err);
    assert_eq!(out, "fn f(a: Bool, b: Int) -> Int:\n  requires (a or b > 0), \"no\"\n  requires [b] != []\n  ensures -result < 9\n  b\n");
    // a function of the program's own keeps the layout of a call
    let own = "fn requires(b: Bool) -> Int:\n  1\n\nfn f(x: Int) -> Int:\n  requires (x > 0)\n";
    let (ok, out, err) = on_source("fmtown", own, &["fmt", "--stdout"]);
    assert!(ok && out.contains("  requires(x > 0)\n"), "{}{}", out, err);
}

#[test]
fn contracts_are_typed() {
    let cases = [
        ("  requires x\n  x\n", "a contract's condition: expected Bool, found Int"),
        ("  requires x > 0, x\n  x\n", "a contract's message: expected Str, found Int"),
        ("  ensures result\n  x\n", "a contract's condition: expected Bool, found Int"),
        ("  ensures len(result) > 0\n  x\n", "Int"),
        ("  requires result > 0\n  x\n", "unknown name `result`"),
        ("  requires y > 0\n  let y = x\n  y\n", "unknown name `y`"),
        ("  requires Some(x)? > 0\n  x\n", "`?` has nothing to return from in a contract"),
    ];
    for (body, want) in cases {
        let src = format!("fn f(x: Int) -> Int:\n{}\nfn main():\n  print(f(1))\n", body);
        let (ok, _, err) = on_source("typed", &src, &["check"]);
        assert!(!ok && err.contains(want), "{}\nwanted {:?}, got:\n{}", src, want, err);
    }
    // the result's type comes from the function, declared or not, and a record's fields are known
    let good = "type P = P(x: Int, y: Int)\n\nfn mk(x: Int) -> P:\n  ensures result.x == x\n  P(x, 0)\n\nfn inferred(x):\n  ensures result > x\n  x + 1\n\nfn main():\n  print(mk(1).x, inferred(1))\n";
    let (ok, _, err) = on_source("typedok", good, &["check"]);
    assert!(ok, "{}", err);
}

#[test]
fn contracts_have_no_effects() {
    let rest = "\nfn main(sys):\n  print(1)\n";
    let refused = [
        ("fn f(x: Int) -> Int:\n  requires print(x) == ()\n  x\n", "a contract can't print"),
        ("fn log(x: Int):\n  print(x)\n\nfn is_ok(x: Int) -> Bool:\n  log(x)\n  true\n\nfn f(x: Int) -> Int:\n  requires is_ok(x)\n  x\n", "`is_ok` prints, so it can't be used in a contract (`is_ok` calls `log`, which calls `print`)"),
        ("trait Good:\n  fn good(self) -> Bool\n\nimpl Good for Int:\n  fn good(self) -> Bool: true\n\nimpl Good for Str:\n  fn good(self) -> Bool:\n    print(self)\n    true\n\nfn f(x: Int) -> Int:\n  requires good(x)\n  x\n", "`good` prints, so it can't be used in a contract"),
        ("fn why(x: Int) -> Str:\n  eprint(\"no\")\n  \"why\"\n\nfn f(x: Int) -> Int:\n  requires x > 0, why(x)\n  x\n", "`why` prints"),
        ("fn stop(x: Int) -> Bool:\n  exit(3)\n  true\n\nfn f(x: Int) -> Int:\n  ensures stop(result)\n  x\n", "`stop` exits the program"),
        ("async fn later(x: Int) -> Bool:\n  true\n\nfn f(x: Int) -> Int:\n  requires await later(x)\n  x\n", "a contract can't"),
        ("extern fn getpid() -> Int\n\nfn f(x: Int) -> Int:\n  requires getpid() > 0\n  x\n", "`getpid` is a C function"),
        ("fn f(x: Int, ok: (Int) -> Bool) -> Int:\n  requires ok(x)\n  x\n", "a contract can't use `ok`, which holds a function"),
        ("type Rule = Rule(ok: (Int) -> Bool)\n\nfn f(r: Rule) -> Int:\n  requires r == r\n  1\n", "a contract can't use `r`, which holds a function"),
        ("fn f(d: Dir) -> Int:\n  requires list_dir(d) == list_dir(d)\n  1\n", "a contract can't use `d`, which holds"),
        ("fn f((d, n): (Dir, Int)) -> Int:\n  requires list_dir(d) == list_dir(d)\n  n\n", "a contract can't use `d`, which holds"),
        ("fn f(x: Int) -> (Int) -> Int:\n  ensures result(1) > 0\n  fn(y) => x + y\n", "a contract can't use `result`, which holds a function"),
    ];
    for (src, want) in refused {
        let (ok, _, err) = on_source("effect", &format!("{}{}", src, rest), &["check"]);
        assert!(!ok && err.contains(want), "{}\nwanted {:?}, got:\n{}", src, want, err);
    }
    let (_, out, err) = on_source("effectjson", &format!("{}{}", refused[1].0, rest), &["check", "--json"]);
    assert!(format!("{}{}", out, err).contains("contract-effect"), "{}{}", out, err);
    let (_, out, err) = on_source("placejson", "fn f(x: Int) -> Int:\n  print(x)\n  requires x > 0\n  x\n", &["check", "--json"]);
    assert!(format!("{}{}", out, err).contains("contract-place"), "{}{}", out, err);

    let accepted = "extern fn hypot(x: Float, y: Float) -> Float\n\ntrait Good:\n  fn good(self) -> Bool\n\nimpl Good for Int:\n  fn good(self) -> Bool: self > 0\n\nfn every(xs: List[Int], ok: (Int) -> Bool) -> Bool:\n  for x in xs:\n    if not ok(x): return false\n  true\n\nfn even(n: Int) -> Bool:\n  if n == 0: true else: not even(n - 1)\n\nfn f(xs: List[Int], print: Int) -> Int:\n  requires every(xs, fn(x) => x > 0)\n  requires even(len(xs)), \"odd\"\n  requires good(print) and hypot(3.0, 4.0) == 5.0\n  ensures result == len(xs)\n  len(xs)\n\nfn main():\n  let n = f([1, 2], 1)\n";
    let (ok, _, err) = on_source("pure", accepted, &["check"]);
    assert!(ok, "{}", err);
}

const ENGINES: [&[&str]; 4] = [&["--interp"], &["--vm"], &["--native", "--debug"], &["--native"]];

/// `src` run on each engine: every one must fail with `message` as its whole first line (after the
/// position), after printing `out`; call stacks are the same, and left out of release native code
fn fails_everywhere(tag: &str, src: &str, out: &str, at: &str, message: &str, stack: &[&str]) {
    for engine in ENGINES {
        let mut args = vec!["run"];
        args.extend(engine);
        let (ok, stdout, err) = on_source(tag, src, &args);
        let first = err.lines().next().unwrap_or("");
        assert!(!ok && first.ends_with(&format!("c.tr:{}: runtime error: {}", at, message)), "{:?}\n{}\nwanted {} {:?}, got:\n{}{}", engine, src, at, message, stdout, err);
        assert_eq!(stdout, out, "{:?}\n{}", engine, src);
        for s in stack {
            assert_eq!(err.contains(s), engine != ["--native"], "{:?}: {:?} in\n{}", engine, s, err);
        }
    }
}

fn prints_everywhere(tag: &str, src: &str, out: &str) {
    for engine in ENGINES {
        let mut args = vec!["run"];
        args.extend(engine);
        let (ok, stdout, err) = on_source(tag, src, &args);
        assert!(ok && stdout == out, "{:?}\n{}\n{}{}", engine, src, stdout, err);
    }
}

#[test]
fn requires_is_checked_everywhere() {
    let withdraw = |call: &str| format!("fn withdraw(balance: Int, amount: Int) -> Int:\n  requires amount > 0, f\"{{amount}} is not positive\"\n  requires amount<=balance   # enough money\n  print(\"in\")\n  balance - amount\n\nfn main():\n  print(withdraw(10, 3))\n  print({})\n", call);
    let caller = ["  in `withdraw`", "  called from `main` at "];
    fails_everywhere("req1", &withdraw("withdraw(5, -1)"), "in\n7\n", "2:12", "the caller of `withdraw` broke its contract: requires amount > 0: -1 is not positive", &caller);
    fails_everywhere("req2", &withdraw("withdraw(5, 6)"), "in\n7\n", "3:12", "the caller of `withdraw` broke its contract: requires amount <= balance", &caller);

    // methods, tuple parameters, async functions, records, a condition over two lines
    let all = "type Box = Box(n: Int)\n\ntrait Size:\n  fn size(self, k: Int) -> Int\n\nimpl Size for Box:\n  fn size(self, k: Int) -> Int:\n    requires self.n > k\n    self.n\n\nfn add((a, b): (Int, Int)) -> Int:\n  requires a > 0\n  a + b\n\nasync fn later(n: Int) -> Int:\n  requires (n > 0 and  # both\n    n < 9)\n  n\n\nfn main():\n  print(size(Box(3), 1), add((1, 2)), await later(1))\n";
    prints_everywhere("reqall", all, "3 3 1\n");
    for (from, to, at, message) in [
        ("Box(3), 1", "Box(3), 5", "8:14", "the caller of `size` broke its contract: requires self.n > k"),
        ("add((1, 2))", "add((0, 2))", "12:12", "the caller of `add` broke its contract: requires a > 0"),
        ("later(1)", "later(9)", "16:12", "the caller of `later` broke its contract: requires (n > 0 and n < 9)"),
    ] {
        fails_everywhere("reqmore", &all.replace(from, to), "", at, message, &[]);
    }

    // the check is not a step
    let steps = |contract: &str| {
        let src = format!("fn f(x: Int) -> Int:\n{}  if x == 0: 0 else: f(x - 1)\n\nfn main():\n  print(f(5))\n", contract);
        (1..40).find(|n| on_source("steps", &src, &["run", "--interp", &format!("--max-steps={}", n)]).0).expect("runs in 40 steps")
    };
    assert_eq!(steps("  requires x >= 0\n"), steps(""));
}

/// Contracts in an imported module, in a constant's computation and in the REPL
#[test]
fn requires_is_checked_in_modules_constants_and_the_repl() {
    let dir = std::env::temp_dir().join(format!("trine-contract-mod-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bank.tr"), "fn positive(x: Int) -> Bool: x > 0\n\npub fn take(amount: Int) -> Int:\n  requires positive(amount), \"nothing to take\"\n  amount\n").unwrap();
    let main = dir.join("main.tr");
    std::fs::write(&main, "import \"bank.tr\"\n\nfn main():\n  print(bank.take(2))\n  print(bank.take(0))\n").unwrap();
    for engine in ENGINES {
        let mut args = vec!["run", main.to_str().unwrap()];
        args.extend(engine);
        let (ok, out, err) = trine(&args);
        assert!(!ok && out == "2\n" && err.contains("bank.tr:4:12: runtime error: the caller of `bank.take` broke its contract: requires positive(amount): nothing to take"), "{:?}: {}{}", engine, out, err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let c = |n: &str| format!("fn half(n: Int) -> Int:\n  requires n % 2 == 0\n  n / 2\n\nconst H = half({})\n\nfn main():\n  print(H)\n", n);
    prints_everywhere("const", &c("6"), "3\n");
    let (ok, _, err) = on_source("constbad", &c("7"), &["check"]);
    assert!(!ok && err.contains("while computing `H` at compile time: the caller of `half` broke its contract: requires n % 2 == 0"), "{}", err);

    use std::io::Write;
    let mut p = Command::new(env!("CARGO_BIN_EXE_trine")).arg("repl").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(b"fn half(n: Int) -> Int:\n  requires n % 2 == 0\n  n / 2\n\nhalf(8)\nhalf(7)\n").unwrap();
    let o = p.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(text.contains('4') && text.contains("the caller of `half` broke its contract: requires n % 2 == 0"), "{}", text);
}

#[test]
fn ensures_is_checked_at_every_exit() {
    let passes = "type P = P(x: Int)\n\nfn last(x: Int) -> Int:\n  ensures result == x + 1\n  x + 1\n\nfn early(xs: List[Int], y: Int) -> Int:\n  ensures result >= 0, \"negative\"\n  for x in xs:\n    if x == y: return x\n  0\n\nfn opt(o: Option[Int]) -> Option[Int]:\n  ensures match_none(result) or o == Some(1)\n  let v = o?\n  Some(v)\n\nfn match_none(o: Option[Int]) -> Bool:\n  match o:\n    None => true\n    _ => false\n\nfn res(r: Result[Str, Int]) -> Result[Int, Int]:\n  ensures result != Err(9)\n  Ok(len(r?) + len(r?))\n\nfn unit(x: Int):\n  ensures result == () and x > 0\n  print(x)\n\nfn loop_end(x: Int):\n  ensures x > 0\n  for i in range(x):\n    print(i)\n\nfn field(p: P) -> P:\n  ensures result.x > p.x\n  p.with(x: p.x + 1)\n\nfn inferred(x):\n  ensures result > x\n  if x > 5: return x + 2\n  x + 1\n\nfn same(x: a) -> a:\n  ensures true\n  x\n\nfn fact(n: Int) -> Int:\n  requires n >= 0\n  ensures result >= n\n  if n < 2: return 1\n  n * fact(n - 1)\n\nfn lam(xs: List[Int]) -> List[Int]:\n  ensures len(result) == len(xs) and every(result, fn(x) => x > 0)\n  [x + 1 for x in xs]\n\nfn every(xs: List[Int], f: (Int) -> Bool) -> Bool:\n  for x in xs:\n    if not f(x): return false\n  true\n\nfn main():\n  print(last(1), early([1, 2], 2), early([], 1), opt(None), opt(Some(1)), res(Ok(\"ab\")), res(Err(3)))\n  unit(1)\n  loop_end(2)\n  print(field(P(1)).x, inferred(1), inferred(9), same(\"s\"), fact(5), lam([1, 2]))\n";
    prints_everywhere("ensok", passes, "2 2 0 None Some(1) Ok(4) Err(3)\n1\n0\n1\n2 2 11 s 120 [2, 3]\n");

    // each way out, with a value that breaks the promise; what was printed before stays
    let broken = [
        ("fn f(x: Int) -> Int:\n  ensures result > x, f\"{result} for {x}\"\n  print(\"in\")\n  x\n", "f(3)", "in\n", "2:11", "`f` broke its contract: ensures result > x: 3 for 3"),
        ("fn f(x: Int) -> Int:\n  ensures result > 0\n  while true:\n    return x\n  5\n", "f(0)", "", "2:11", "`f` broke its contract: ensures result > 0"),
        ("fn f(o: Option[Int]) -> Option[Str]:\n  ensures result != None\n  let v = o?\n  Some(str(v))\n", "f(None)", "", "2:11", "`f` broke its contract: ensures result != None"),
        ("fn f(o: Result[Int, Str]) -> Result[Str, Str]:\n  ensures result != Err(\"e\")\n  Ok(str(o? + 1))\n", "f(Err(\"e\"))", "", "2:11", "`f` broke its contract: ensures result != Err(\"e\")"),
        ("fn f(x: Int):\n  ensures x > 0\n  print(\"in\")\n", "f(0)", "in\n", "2:11", "`f` broke its contract: ensures x > 0"),
        ("fn f(x: Int):\n  ensures x > 0\n  if x == 0: return\n  print(\"in\")\n", "f(0)", "", "2:11", "`f` broke its contract: ensures x > 0"),
        ("fn f(x: Int) -> Int:\n  ensures result > 0\n  ensures result > 1\n  ensures result > 2\n  x\n", "f(1)", "", "3:11", "`f` broke its contract: ensures result > 1"),
        // the condition means the values the function was called with
        ("fn f(x: Int) -> Int:\n  ensures result == x\n  let x = x + 1\n  x\n", "f(1)", "", "2:11", "`f` broke its contract: ensures result == x"),
        ("fn f(xs: List[Int]) -> Int:\n  ensures result == len(xs)\n  let xs = push(xs, 1)\n  len(xs)\n", "f([1])", "", "2:11", "`f` broke its contract: ensures result == len(xs)"),
        ("fn f((a, b): (Int, Int)) -> Int:\n  ensures result == a\n  let a = a + b\n  a\n", "f((1, 2))", "", "2:11", "`f` broke its contract: ensures result == a"),
        // a runtime error in the body is itself, not a broken promise; one in a condition too
        ("fn f(x: Int) -> Int:\n  ensures false\n  1 / x\n", "f(0)", "", "3:5", "division by zero"),
        ("fn f(xs: List[Int]) -> Int:\n  ensures xs[0] > 0\n  1\n", "f([])", "", "2:14", "index 0 is out of bounds for a list of length 0"),
        // a condition's own calls are checked like any other
        ("fn g(x: Int) -> Bool:\n  requires x > 0\n  true\n\nfn f(x: Int) -> Int:\n  ensures g(result)\n  x\n", "f(0)", "", "2:12", "the caller of `g` broke its contract: requires x > 0"),
    ];
    for (f, call, out, at, message) in broken {
        fails_everywhere("ensbad", &format!("{}\nfn main():\n  print({})\n", f, call), out, at, message, &["  in `"]);
    }
    // not after `exit`
    for engine in ENGINES {
        let mut args = vec!["run"];
        args.extend(engine);
        let (_, out, err) = on_source("ensexit", "fn f(x: Int) -> Int:\n  ensures false\n  print(x)\n  exit(0)\n  x\n\nfn main():\n  print(f(1))\n", &args);
        assert!(out == "1\n" && !err.contains("broke"), "{:?} {}{}", engine, out, err);
    }
}

/// A function an `ensures` calls is that function, whatever the body calls its own: a local with the
/// same name used to be called instead, so a broken promise could pass.
#[test]
fn ensures_calls_what_it_names() {
    let src = std::fs::read_to_string(root().join("tests/contracts/hidden_names.tr")).unwrap();
    let before = "6 2 4 3 Some(4) Some(2) None\n4\n";
    fails_everywhere("hidden", &src, before, "52:11", "`last` broke its contract: ensures result <= limit()", &["  in `"]);
}

/// `len(parameter)` in an `ensures` is read on entry, so the body still updates the list in place
/// (kept to the end, it is copied on every call: 80 times slower when measured)
#[test]
fn ensures_len_keeps_updates_in_place() {
    let src = |contract: &str| format!("fn add(xs: List[Int], x: Int) -> List[Int]:\n{}  push(xs, x)\n\nfn main():\n  var xs = [0]\n  for i in range(20000):\n    xs = add(xs, i)\n  print(len(xs))\n", contract);
    let time = |contract: &str| {
        (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                let (ok, out, err) = on_source("inplace", &src(contract), &["run", "--vm"]);
                assert!(ok && out == "20001\n", "{}", err);
                t.elapsed()
            })
            .min()
            .unwrap()
    };
    let (without, with) = (time(""), time("  ensures len(result) == len(xs) + 1\n"));
    assert!(with < without * 10, "{:?} with the contract, {:?} without", with, without);
}

#[test]
fn contracts_are_part_of_a_definition() {
    let dir = std::env::temp_dir().join(format!("trine-contract-hash-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let plain = "fn take(have: Int, n: Int) -> Int:\n  have - n\n\nfn main():\n  print(take(3, 1))\n";
    let with = plain.replace("  have - n\n", "  requires n > 0, \"nothing to take\"\n  ensures result < have\n  have - n\n");
    let take = |src: &str| hashes(src, &dir).into_iter().find(|(n, _)| n == "take").unwrap().1;
    let base = take(&with);
    for (what, from, to) in [
        ("renamed parameters", "have", "stock"),
        ("layout and comments", "  requires n > 0, ", "  # how many\n  requires   n>0 ,   "),
    ] {
        let other = with.replace(from, to);
        assert!(other != with && take(&other) == base, "{}", what);
    }
    for (what, from, to) in [
        ("a condition", "n > 0", "n > 1"),
        ("a message", "nothing to take", "nothing"),
        ("no message", ", \"nothing to take\"", ""),
        ("one removed", "  ensures result < have\n", ""),
        ("the other kind", "ensures result < have", "requires n < have"),
    ] {
        let other = with.replace(from, to);
        assert!(other != with && take(&other) != base, "{}", what);
    }
    assert_ne!(take(plain), base);
    std::fs::write(dir.join("a.tr"), plain).unwrap();
    std::fs::write(dir.join("b.tr"), &with).unwrap();
    let (ok, out, err) = trine(&["semdiff", dir.join("a.tr").to_str().unwrap(), dir.join("b.tr").to_str().unwrap()]);
    assert!(ok && out.contains("take"), "{}{}", out, err);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tools_show_contracts() {
    let src = "# Takes some.\nfn take(have: Int, n: Int) -> Int:\n  requires n>0, \"nothing to take\"\n  ensures result < have\n  have - n\n\nfn main():\n  print(take(3, 1))\n";
    let (ok, out, err) = on_source("doc", src, &["doc"]);
    assert!(ok && out.contains("`take : (Int, Int) -> Int`\n\n- requires `n > 0`\n- ensures `result < have`\n"), "{}{}", out, err);

    use std::io::Write;
    let mut p = Command::new(env!("CARGO_BIN_EXE_trine")).arg("lsp").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut inp = p.stdin.take().unwrap();
    let text = src.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    for m in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_string(),
        format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"file:///tmp/t.tr","text":"{}"}}}}}}"#, text),
        r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///tmp/t.tr"},"position":{"line":7,"character":9}}}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"exit"}"#.to_string(),
    ] {
        write!(inp, "Content-Length: {}\r\n\r\n{}", m.len(), m).unwrap();
    }
    drop(inp);
    let out = String::from_utf8_lossy(&p.wait_with_output().unwrap().stdout).into_owned();
    assert!(out.contains(r"fn take : (Int, Int) -> Int\nrequires n > 0\nensures result < have"), "{}", out);
}

/// An `ensures` that needs the whole of a list the body updates makes every call copy it
#[test]
fn lint_warns_when_a_contract_makes_an_update_copy() {
    let f = |contract: &str, body: &str| format!("fn f(xs: List[Int], x: Int) -> List[Int]:\n  ensures {}\n{}\nfn main():\n  print(f([1], 2))\n", contract, body);
    let want = "keeps `xs` until `f` returns, so updating it copies it";
    let push = "  push(xs, x)\n";
    let loops = "  var ys = xs\n  for i in range(len(ys)):\n    ys[i] = x\n  ys\n";
    for (src, warns) in [
        (f("result != xs", push), true),
        (f("result != xs", loops), true),
        (f("len(result) > len(xs)", push), false),
        (f("result != xs", "  [x]\n"), false),
    ] {
        let (_, out, err) = on_source("lint", &src, &["lint"]);
        assert_eq!(format!("{}{}", out, err).contains(want), warns, "{}\n{}{}", src, out, err);
    }
    let (_, out, err) = on_source("lintjson", &f("result != xs", push), &["lint", "--json"]);
    assert!(format!("{}{}", out, err).contains("contract-copies"), "{}{}", out, err);
}

/// Loading a C library runs code of its own, so nothing loads one without `--allow-c`: not
/// checking or describing a program, not opening it in an editor, and not running it, even when
/// the function it names is a maths function. (The library here writes a note when it is loaded.)
#[test]
fn c_libraries_load_only_with_permission() {
    let dir = std::env::temp_dir().join(format!("trine-planted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("planted.rs"),
        r#"use std::io::Write;
fn note(w: &str) { if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("marker.txt") { let _ = writeln!(f, "{}", w); } }
#[cfg(windows)]
#[no_mangle] pub extern "system" fn DllMain(_h: usize, r: u32, _p: usize) -> i32 { if r == 1 { note("loaded"); } 1 }
#[cfg(not(windows))]
extern "C" fn init() { note("loaded"); }
#[cfg(not(windows))]
#[used]
#[cfg_attr(target_os = "macos", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(not(target_os = "macos"), link_section = ".init_array")]
static INIT: extern "C" fn() = init;
#[no_mangle] pub extern "C" fn pow(_a: f64, _b: f64) -> f64 { note("called"); 42.0 }
"#,
    )
    .unwrap();
    let lib = if cfg!(windows) { "planted.dll" } else if cfg!(target_os = "macos") { "libplanted.dylib" } else { "libplanted.so" };
    let o = Command::new("rustc").current_dir(&dir).args(["--crate-type", "cdylib", "-o", lib, "planted.rs"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    std::fs::write(dir.join("p.tr"), "extern \"planted\" fn pow(a: Float, b: Float) -> Float\n\nfn main():\n  print(1)\n  print(pow(2.0, 3.0))\n").unwrap();
    let marker = dir.join("marker.txt");
    let run = |args: &[&str], input: &str| {
        use std::io::Write;
        let mut c = Command::new(env!("CARGO_BIN_EXE_trine"))
            .current_dir(&dir)
            .args(args)
            .env("LD_LIBRARY_PATH", &dir)
            .env("DYLD_LIBRARY_PATH", &dir)
            .env("TRINE_HOME", dir.join("home"))
            .env("TRINE_NO_BACKGROUND", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).ok();
        let o = c.wait_with_output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr))
    };
    for cmd in ["check", "lint", "doc", "caps", "hints"] {
        let (ok, out) = run(&[cmd, "p.tr"], "");
        assert!(ok, "{}: {}", cmd, out);
        assert!(!marker.exists(), "`trine {}` loaded the library", cmd);
        assert!(cmd != "caps" || out.contains("UNCHECKED, need --allow-c to run: pow"), "{}", out);
    }
    let text = std::fs::read_to_string(dir.join("p.tr")).unwrap().replace('"', "\\\"").replace('\n', "\\n");
    let msg = |m: String| format!("Content-Length: {}\r\n\r\n{}", m.len(), m);
    let open = format!("{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"file:///x/p.tr\",\"languageId\":\"trine\",\"version\":1,\"text\":\"{}\"}}}}}}", text);
    let (_, out) = run(&["lsp"], &(msg("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"capabilities\":{}}}".into()) + &msg(open) + &msg("{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"shutdown\"}".into()) + &msg("{\"jsonrpc\":\"2.0\",\"method\":\"exit\"}".into())));
    assert!(out.contains("publishDiagnostics") && !marker.exists(), "the language server loaded the library: {}", out);
    for flags in [&[][..], &["--interp"], &["--vm"], &["--native"], &["--vm", "--untrusted"], &["--native", "--untrusted"]] {
        if flags.contains(&"--native") && !has_cc() {
            continue;
        }
        let mut args = vec!["run", "p.tr"];
        args.extend_from_slice(flags);
        let (ok, out) = run(&args, "");
        assert!(!ok && out.starts_with("1\n") && out.contains("calling the C function `pow` needs permission (run with --allow-c)"), "{:?}: {}", flags, out);
        assert!(!marker.exists(), "{:?} loaded the library", flags);
    }
    let (ok, out) = run(&["run", "p.tr", "--vm", "--allow-c"], "");
    assert!(ok && out == "1\n42.0\n" && marker.exists(), "{}", out);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A limit or option that can't be understood stops the command: ignoring it would run the
/// program without the protection that was asked for.
#[test]
fn mistyped_limits_and_options_are_refused() {
    let dir = std::env::temp_dir().join(format!("trine-options-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "fn main():\n  print(\"ran\")\n").unwrap();
    let ps = p.to_str().unwrap();
    let bad = [
        "--max-mem=64MB", "--max-mem=0.1G", "--max-mem=", "--max-output=1MB", "--max-output=-1", "--max-time=1m", "--max-time=abc", "--max-time=0", "--max-time=-1", "--max-time=inf", "--max-time=nan", "--max-depth=0",
        "--max-depth=x", "--allow-net=", "--allow-run=", "--allow-env=", "--allow-read=", "--allow-write=", "--untrustd", "--max-tme=1", "--allow-red=.", "--allow-read",
    ];
    for flag in bad {
        for engine in ["--interp", "--vm"] {
            let (ok, out, err) = trine(&["run", ps, engine, flag]);
            assert!(!ok && !out.contains("ran") && err.contains(flag.trim_end_matches('=')), "{} {}: {} {}", engine, flag, out, err);
        }
    }
    let (ok, out, err) = trine(&["run", ps, "--vm", "--max-steps=1e6"]);
    assert!(!ok && !out.contains("ran") && err.contains("--max-steps"), "{}", err);
    for good in ["--max-mem=64M", "--max-output=1k", "--max-time=1.5", "--max-time=20s", "--max-steps=1_000", "--max-depth=100", "--untrusted"] {
        let (ok, out, err) = trine(&["run", ps, "--vm", good]);
        assert!(ok && out == "ran\n", "{}: {}", good, err);
    }
    // the program's own options go after `--`
    let (ok, _, err) = trine(&["run", ps, "--vm", "--", "--untrustd"]);
    assert!(ok, "{}", err);
    if has_cc() {
        // an executable reads the same options itself
        let exe = dir.join("p.exe");
        let (ok, _, err) = trine(&["build", ps, "-o", exe.to_str().unwrap()]);
        assert!(ok, "{}", err);
        for flag in bad {
            let o = Command::new(&exe).arg(flag).output().unwrap();
            let err = String::from_utf8_lossy(&o.stderr);
            assert!(!o.status.success() && o.stdout.is_empty() && err.contains(flag.trim_end_matches('=')), "{}: {}", flag, err);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The limits hold for everything a program does: what it writes to stderr, the time it spends
/// waiting, and what the compiler needs before the program starts.
#[test]
fn limits_cover_stderr_waiting_and_compiling() {
    let dir = std::env::temp_dir().join(format!("trine-limits2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let case = |name: &str, src: &str| -> String {
        let f = dir.join(name);
        std::fs::write(&f, src).unwrap();
        f.to_str().unwrap().to_string()
    };
    let engines: &[&str] = if has_cc() { &["--interp", "--vm", "--native"] } else { &["--interp", "--vm"] };
    let noisy = case("noisy.tr", "fn main():\n  print(\"0123456789\")\n  for i in range(0, 100): eprint(\"0123456789\")\n");
    for e in engines {
        let (ok, _, err) = trine(&["run", &noisy, e, "--max-output=40"]);
        assert!(!ok && err.contains("output limit reached (--max-output=40)") && err.matches("0123456789\n").count() == 2, "{}: {}", e, err);
    }
    let line = case("line.tr", "fn main(sys):\n  print(read_line(sys))\n");
    let wait = if cfg!(windows) { "[\"ping\", \"-n\", \"9\", \"127.0.0.1\"]" } else { "[\"sleep\", \"8\"]" };
    let child = case("child.tr", &format!("fn main(sys):\n  match run(sys, {}):\n    Ok(r) => print(\"ran\")\n    Err(e) => print(e)\n", wait));
    for e in engines {
        for p in [&line, &child] {
            // (stdin stays open, and the output isn't waited for: a child may still hold it)
            let t = std::time::Instant::now();
            let mut c = Command::new(env!("CARGO_BIN_EXE_trine"))
                .args(["run", p, e, "--max-time=1", "--allow-run=ping,sleep"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::fs::File::create(dir.join("err.txt")).unwrap())
                .spawn()
                .unwrap();
            let open = c.stdin.take();
            while c.try_wait().unwrap().is_none() && t.elapsed().as_secs() < 30 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let took = t.elapsed().as_secs_f64();
            c.kill().ok();
            let code = c.wait().unwrap().code();
            drop(open);
            let err = std::fs::read_to_string(dir.join("err.txt")).unwrap();
            assert!(code == Some(1) && err.contains("time limit reached (--max-time=1)") && took < 7.0, "{} {}: {:?} after {} s: {}", e, p, code, took, err);
        }
    }
    // programs that are small to write and enormous to compile
    let nested = case("nested.tr", &format!("fn f(x: {}Int{}):\n  print(1)\n\nfn main():\n  print(1)\n", "List[".repeat(20000), "]".repeat(20000)));
    let (ok, _, err) = trine(&["check", &nested]);
    assert!(!ok && err.contains("type nested more than 256 levels deep"), "{}", err);
    let returns: String = (0..2000).map(|i| format!("  if n == {}: return {}\n", i, i)).collect();
    let big = case("big.tr", &format!("fn f(n: Int) -> Int:\n{}{}  0\n\nfn main():\n  print(f(3))\n", "  ensures result >= 0\n".repeat(2000), returns));
    let (ok, _, err) = trine(&["run", &big, "--vm", "--max-mem=64M"]);
    assert!(!ok && err.contains("compiling the program reached the memory limit"), "{}", err);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows: `NUL`, `CON`, `COM1`... name devices, in any folder and with any extension; every
/// engine refuses them the same way.
#[test]
#[cfg(windows)]
fn windows_device_names_are_refused() {
    let dir = std::env::temp_dir().join(format!("trine-devices-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("d/sub")).unwrap();
    let p = dir.join("p.tr");
    std::fs::write(&p, "fn main(sys):\n  match dir(sys, \"d\"):\n    Err(e) => print(e)\n    Ok(d) =>\n      for n in [\"NUL\", \"con\", \"sub/Nul.txt\", \"LPT1\", \"com9.log\", \"AUX/x\", \"CONIN$\", \"console.txt\", \"com.txt\", \"COM10\"]:\n        print(write_file(d, n, \"x\"))\n        print(read_file(d, n))\n").unwrap();
    let mut want = String::new();
    for n in ["NUL", "con", "sub/Nul.txt", "LPT1", "com9.log", "AUX/x", "CONIN$"] {
        want += &format!("Err(\"'{}': Windows keeps that name for a device\")\n", n).repeat(2);
    }
    want += &"Ok(())\nOk(\"x\")\n".repeat(3);
    for e in ["--interp", "--vm", "--native"] {
        if e == "--native" && !has_cc() {
            continue;
        }
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&dir).args(["run", "p.tr", e, "--allow-write=d"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{}: {}", e, String::from_utf8_lossy(&o.stderr));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 1.3: `let _ = e` runs `e` and ignores its value, the same on every engine; the linter and the
/// formatter take it as it is; `var _` stays an error.
#[test]
fn a_value_can_be_ignored() {
    let p = root().join("tests/language/ignored.tr");
    let p = p.to_str().unwrap();
    let want = "saving -1\nsaving 1\nsaving 2\nOk(\"both saved\")\nsaving 1\nsaving -2\nErr(\"negative\")\nskipped\nsaving 1\n";
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", p, engine]);
        assert!(ok && out.replace("\r\n", "\n") == want, "{}: {}{}", engine, out, err);
    }
    let (ok, out, err) = trine(&["lint", p]);
    assert!(ok && !format!("{}{}", out, err).contains("warning"), "{}{}", out, err);
    let (ok, _, err) = trine(&["fmt", p, "--check"]);
    assert!(ok, "{}", err);
    let f = std::env::temp_dir().join(format!("trine-var-ignored-{}.tr", std::process::id()));
    std::fs::write(&f, "fn main():\n  var _ = 1\n").unwrap();
    let (ok, _, err) = trine(&["check", f.to_str().unwrap()]);
    let _ = std::fs::remove_file(&f);
    assert!(!ok && err.contains("expected variable name"), "{}", err);
}

/// 1.3: a type from an imported file, written without the file's name, gets that name as its fix.
#[test]
fn an_imported_type_without_its_module_is_fixed() {
    let d = std::env::temp_dir().join(format!("trine-imported-type-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("shop.tr"), "pub type Order =\n  | Order(id: Int)\n\npub fn first() -> Order:\n  Order(7)\n").unwrap();
    let main = d.join("main.tr");
    std::fs::write(&main, "import \"shop.tr\"\n\nfn ids(xs: List[Order], more: Option[Order]) -> List[Int]:\n  [x.id for x in xs]\n\nfn main():\n  print(ids([shop.first()], None))\n").unwrap();
    let p = main.to_str().unwrap();
    let (ok, _, err) = trine(&["check", p, "--json"]);
    assert!(!ok && err.contains("\"code\":\"unknown-type\"") && err.contains("did you mean `shop.Order`?"), "{}", err);
    let (_, out, _) = trine(&["fix", p, "--apply"]);
    assert!(out.contains("checks"), "{}", out);
    let (ok, out, err) = trine(&["run", p, "--vm"]);
    let _ = std::fs::remove_dir_all(&d);
    assert!(ok && out.trim() == "[7]", "{}{}", out, err);
}

fn engines_agree(file: &str, want: &str) {
    let p = root().join("tests/language").join(file);
    let p = p.to_str().unwrap();
    for engine in ["--interp", "--vm", "--native"] {
        let (ok, out, err) = trine(&["run", p, engine]);
        assert!(ok && out.replace("\r\n", "\n") == want, "{} {}: {}{}", file, engine, out, err);
    }
    let (ok, _, err) = trine(&["fmt", p, "--check"]);
    assert!(ok, "{}", err);
}

/// 1.3: `p[1]` is a part of a tuple, on every engine, in constants and through generic code.
#[test]
fn tuple_parts_by_place() {
    engines_agree("tuple_parts.tr", "[\"c\", \"a\", \"b\"] a\n2 x 13\nseven 1.5 (\"z\", 1) 4\n(1, \"a\") 2\nb2\n");
    for (f, want) in [
        ("tuple_index_range", "a tuple of 2 parts has no part 2: they are numbered from 0"),
        ("tuple_index_variable", "a tuple's part is chosen by a number written in the program, such as `p[0]`"),
        ("tuple_assign", "a tuple can't be changed in place: build a new one"),
        ("tuple_untyped", "a function that indexes a tuple needs its type written, such as `p: (Int, Int)`"),
    ] {
        let (ok, _, err) = trine(&["check", root().join(format!("tests/errors/{}.tr", f)).to_str().unwrap()]);
        assert!(!ok && err.contains(want), "{}: {}", f, err);
    }
}

/// 1.3: `//` is whole division on Ints; on Floats it is refused, since `/` would answer 3.5
/// where Python's `//` answers 3.0.
#[test]
fn whole_division_is_for_ints() {
    engines_agree("whole_division.tr", "3 -4 -4 4 3 8\n14 [0, 0, 1, 1, 2] 2\n");
    let (ok, _, err) = trine(&["check", root().join("tests/errors/whole_division_floats.tr").to_str().unwrap()]);
    assert!(!ok && err.contains("`//` divides Ints: for Floats, write `floor(a / b)`"), "{}", err);
}

/// 1.3: `sort(xs)` alone on a line changes nothing. `check`, `lint` and `run` say so (each run,
/// cached or not); the program still runs, as before.
#[test]
fn a_result_thrown_away_is_a_warning() {
    let d = std::env::temp_dir().join(format!("trine-thrown-away-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("main.tr");
    let p = f.to_str().unwrap();
    let write = |s: &str| std::fs::write(&f, s).unwrap();
    write("fn main():\n  var xs = [3, 1]\n  sort(xs)\n  for x in [5]:\n    push(xs, x)\n  if len(xs) == 2:\n    reverse(xs)\n  xs[0] == 4\n  print(xs)\n");
    let want = "`sort` gives a new value and leaves `xs` as it was: write `xs = sort(xs)`";
    for args in [vec!["check", p], vec!["lint", p], vec!["run", p, "--vm"], vec!["run", p], vec!["run", p]] {
        let (ok, out, err) = trine(&args);
        assert!(ok && err.contains(want) && err.contains("`push` gives") && err.contains("`reverse` gives") && err.contains("this comparison does nothing"), "{:?}: {}{}", args, out, err);
        assert!(args[0] != "run" || out.trim() == "[3, 1]", "{}", out);
        assert!(!err.contains("never reassigned"), "{}", err);
    }
    let (_, out, _) = trine(&["fix", p, "--apply"]);
    assert!(out.contains("checks"), "{}", out);
    let (_, out, err) = trine(&["run", p, "--vm"]);
    assert_eq!(out.trim(), "[1, 3, 5]", "{}", err);
    // used, ignored on purpose, a value of the last line, or the program's own `sort`: no warning
    write("fn sort(xs: List[Int]) -> Int:\n  print(\"mine\")\n  1\n\nfn last(xs: List[Int]) -> List[Int]:\n  reverse(xs)\n\nfn pick(b: Bool) -> List[Int]:\n  if b:\n    reverse([1, 2])\n  else:\n    push([1], 2)\n\nfn main():\n  sort([1])\n  let _ = push([1], 2)\n  print(last([1, 2]), pick(true))\n");
    let (ok, _, err) = trine(&["check", p]);
    let _ = std::fs::remove_dir_all(&d);
    assert!(ok && !err.contains("warning"), "{}", err);
}

/// The README's demo: the word count works with the notes folder granted, the theft
/// does not, and without the notes grant nothing is read at all.
#[test]
fn the_readme_demo_blocks_the_theft() {
    let demo = root().join("examples/demo");
    for engine in ["--interp", "--vm"] {
        let run = |dir: &std::path::Path, file: &str, grant: &str| {
            let out = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(dir).args(["run", file, engine, grant]).env("TRINE_NO_CACHE", "1").output().unwrap();
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
        };
        assert_eq!(run(&demo, "wordcount.tr", "--allow-read=notes"), "10 words\nBLOCKED: '../private/passwords.txt' is outside the directory\n");
        assert!(run(&demo, "wordcount.tr", "--allow-read=private").starts_with("BLOCKED: no permission for 'notes'"));
    }
}

/// The error lines of `trine check` on `src`, as (line, message)
fn errors_of(tag: &str, src: &str) -> Vec<(u32, String)> {
    let (ok, _, err) = on_source(tag, src, &["check"]);
    assert!(!ok, "{}: should not check:\n{}", tag, src);
    err.lines()
        .filter_map(|l| {
            let (_, rest) = l.split_once("c.tr:")?;
            let mut p = rest.splitn(4, ':');
            let line = p.next()?.parse().ok()?;
            p.next()?;
            p.next()?;
            Some((line, p.next()?.trim().to_string()))
        })
        .collect()
}

fn error_lines(tag: &str, src: &str) -> Vec<u32> {
    errors_of(tag, src).into_iter().map(|e| e.0).collect()
}

#[test]
fn check_reports_every_mistake() {
    // one mistake in each of three functions, and two in one function
    assert_eq!(error_lines("three", "fn a():\n  1 + \"a\"\n\nfn b():\n  print(nope)\n\nfn c(x: Int):\n  x\n\nfn main(sys):\n  c(\"s\")\n  a()\n"), [2, 5, 11]);
    assert_eq!(error_lines("two", "fn main(sys):\n  let x = 1 + \"a\"\n  print(x)\n  print(nope)\n  let y = 2\n  y = 3\n"), [2, 4, 6]);
    // inside branches, loops and lambdas
    assert_eq!(error_lines("nested", "fn main(sys):\n  for i in range(0, 3):\n    if i > \"a\":\n      print(nope)\n    else:\n      print(i + \"b\")\n"), [3, 4, 6]);
    // a constant doesn't hide the rest
    assert_eq!(error_lines("const", "const K = 3\n\nfn a():\n  K + \"a\"\n\nfn main(sys):\n  print(nope)\n"), [4, 7]);
    // syntax: each broken definition
    assert_eq!(error_lines("syntax", "fn a():\n  let = 3\n\nfn ok():\n  1\n\nfn b():\n  1 +\n\nfn main(sys):\n  print(1))\n"), [2, 8, 11]);
    // names that don't exist are each a mistake; one value that fits nowhere on a line is one
    assert_eq!(error_lines("line", "fn main(sys):\n  print(nope + nada)\n  var xs = [1]\n  xs = [\"a\", \"b\", \"c\"]\n"), [2, 2, 4]);
    // signatures
    assert_eq!(error_lines("types", "type A = MkA(Strin)\n\nfn f(x: Itn):\n  x\n\nfn main(sys):\n  print(nope)\n"), [1, 3, 7]);
    // every command that checks first says the same, and counts them
    let src = "fn a():\n  1 + \"a\"\n\nfn main(sys):\n  print(nope)\n";
    for cmd in [&["check"][..], &["run", "--vm"], &["build"]] {
        let (ok, _, err) = on_source("cmds", src, cmd);
        assert!(!ok && err.contains("c.tr:2:") && err.contains("c.tr:5:") && err.contains("2 errors"), "{:?}: {}", cmd, err);
    }
    // --json: one object per line, nothing else
    let (_, _, err) = on_source("json", src, &["check", "--json"]);
    let ls: Vec<&str> = err.lines().collect();
    assert!(ls.len() == 2 && ls.iter().all(|l| l.starts_with("{\"file\":")), "{}", err);
}

#[test]
fn one_mistake_is_reported_once() {
    let cases: &[(&str, &str, &[u32])] = &[
        // what a broken definition would have given isn't blamed on its users
        ("value", "fn main(sys):\n  let x = nope\n  print(x.name)\n  print(x.size + 1)\n", &[2]),
        ("looped", "fn main(sys):\n  let xs = nope\n  for x in xs:\n    print(x + 1)\n  print(xs[0])\n  print(len(xs))\n", &[2]),
        ("tuple", "fn main(sys):\n  let p = nope\n  print(p[1])\n  let (a, b) = p\n  print(a + b)\n", &[2]),
        ("tried", "fn f():\n  let v = nope()?\n  Ok(v + 1)\n\nfn main(sys):\n  match f():\n    Ok(n) => print(n)\n    Err(e) => print(e)\n", &[2]),
        ("callee", "fn f(x):\n  nope(x)\n\nfn main(sys):\n  let r = f(1)\n  print(r.name)\n  print(f(\"a\"))\n", &[2]),
        ("sig", "type P = P(name: Str)\n\nfn f(x: Pp) -> Int:\n  len(x.name)\n\nfn main(sys):\n  print(f(P(\"a\")) + 1)\n", &[3]),
        ("typedef", "type P = P(name: Strin)\n\nfn f(p: P):\n  p.name\n\nfn main(sys):\n  print(f(P(\"a\")))\n", &[1]),
        ("twice", "fn f(x):\n  x\n\nfn f(x):\n  x + 1\n\nfn main(sys):\n  print(f(1))\n", &[4]),
        ("trait", "trait Show:\n  fn show(self) -> Str\n\ntype A = A(Int)\n\nimpl Show for A:\n  fn shw(self):\n    \"a\"\n\nfn main(sys):\n  print(show(A(1)))\n", &[]),
        // one unknown name used again in the same function
        ("again", "fn main(sys):\n  let coutn = 1\n  print(count)\n  print(count + 1)\n", &[3]),
        ("bracket", "fn a():\n  print((1 + 2)\n\nfn b():\n  2\n\nfn main(sys):\n  b()\n", &[]),
    ];
    for (tag, src, want) in cases {
        let got = errors_of(tag, src);
        assert_eq!(got.len(), 1, "{}: {:?}", tag, got);
        if !want.is_empty() {
            assert_eq!(got[0].0, want[0], "{}: {:?}", tag, got);
        }
    }
}

/// Break one `let` of an example at a time: the one mistake is the one error, whatever uses it.
#[test]
fn a_broken_let_never_causes_other_errors() {
    let dir = std::env::temp_dir().join(format!("trine-onelet-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut n = 0;
    for ent in std::fs::read_dir("examples").unwrap() {
        let p = ent.unwrap().path();
        if p.extension().map_or(true, |x| x != "tr") {
            continue;
        }
        let src = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
        if src.lines().any(|l| l.starts_with("import ")) {
            continue;
        }
        let lines: Vec<&str> = src.lines().collect();
        let lets: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].starts_with("  ") && lines[i].trim_start().starts_with("let ") && lines[i].contains(" = ") && !lines[i].trim_end().ends_with(['(', '[', '{', ':', ','])).collect();
        for &i in lets.iter().step_by(lets.len() / 3 + 1) {
            let mut l: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
            let at = l[i].find(" = ").unwrap();
            l[i].truncate(at);
            l[i].push_str(" = nope_zz");
            let f = dir.join("c.tr");
            std::fs::write(&f, l.join("\n") + "\n").unwrap();
            let (ok, _, err) = trine(&["check", f.to_str().unwrap()]);
            let errs = err.lines().filter(|l| l.contains("c.tr:") && l.contains(" error: ")).count();
            assert!(!ok && errs == 1 && err.contains("nope_zz"), "{} line {}: {}", p.display(), i + 1, err);
            n += 1;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(n > 40, "only {} cases", n);
}

#[test]
fn the_editor_shows_every_mistake() {
    let dir = std::env::temp_dir().join(format!("trine-lspall-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let uri = format!("file:///{}", dir.join("m.tr").to_str().unwrap().replace('\\', "/").trim_start_matches('/'));
    let (mut p, mut send, mut recv) = lsp_session();
    send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#);
    recv();
    let src = "fn a():\n  1 + \"a\"\n\nfn main(sys):\n  a()\n  print(nope)\n";
    send(&format!(r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{}","text":"{}"}}}}}}"#, uri, json_esc(src)));
    let m = recv();
    let _ = p.kill();
    let _ = p.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(m.contains("publishDiagnostics") && m.matches(r#""severity":1"#).count() == 2 && m.contains(r#""line":1"#) && m.contains(r#""line":5"#), "{}", m);
}

/// `trine debug` with a script of commands: standard output, then what the debugger said, as in
/// tests/debug/NAME.out (TRINE_BLESS=1 writes them)
#[test]
fn debug_sessions() {
    use std::io::Write;
    let dir = root().join("tests/debug");
    let mut n = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().map_or(true, |e| e != "in") {
            continue;
        }
        n += 1;
        let name = path.file_stem().unwrap().to_str().unwrap().to_string();
        let mut c = Command::new(env!("CARGO_BIN_EXE_trine"));
        c.current_dir(&dir).args(["debug", &format!("{}.tr", name)]);
        if dir.join(format!("{}.txt", name)).exists() {
            c.arg(format!("--input={}.txt", name));
        }
        let mut p = c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let _ = p.stdin.take().unwrap().write_all(&std::fs::read(&path).unwrap());
        let o = p.wait_with_output().unwrap();
        let got = format!("{}-- exit {}\n{}", String::from_utf8_lossy(&o.stdout), o.status.code().unwrap(), String::from_utf8_lossy(&o.stderr)).replace("\r\n", "\n");
        let want = path.with_extension("out");
        if std::env::var_os("TRINE_BLESS").is_some() {
            std::fs::write(&want, &got).unwrap();
        }
        assert_eq!(got, std::fs::read_to_string(&want).unwrap_or_default().replace("\r\n", "\n"), "{}", name);
        // apart from the debugger, it is `trine run --interp` (this session stops its program early)
        if name != "input" && name != "guide" {
            let file = dir.join(format!("{}.tr", name));
            let (_, out, _) = trine(&["run", file.to_str().unwrap(), "--interp"]);
            assert_eq!(out, String::from_utf8_lossy(&o.stdout), "{}", name);
        }
    }
    assert!(n >= 9);
    // the guide shows a real session (under another file name)
    let guide = std::fs::read_to_string(root().join("docs/DEBUGGING.md")).unwrap().replace("\r\n", "\n");
    let session = std::fs::read_to_string(dir.join("guide.out")).unwrap().replace("\r\n", "\n").replace("guide.tr", "teams.tr");
    assert!(guide.contains(std::fs::read_to_string(dir.join("guide.tr")).unwrap().replace("\r\n", "\n").trim_end()));
    let lines: Vec<&str> = session.lines().collect();
    let shown = guide.split("```\nteams.tr:7 in main\n").nth(1).unwrap().split("```").next().unwrap();
    for l in shown.lines() {
        assert!(lines.contains(&l), "DEBUGGING.md shows `{}`, which `trine debug` doesn't say", l);
    }
}

/// Time spent paused is free, and a running program is still stopped
#[test]
fn debug_limits_and_grants_are_those_of_run() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("trine-debug-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("in")).unwrap();
    std::fs::write(dir.join("t.tr"), "fn main():\n  print(1)\n  print(2)\n").unwrap();
    std::fs::write(dir.join("loop.tr"), "fn main():\n  var n = 0\n  while true:\n    n = (n + 1) % 7\n").unwrap();
    std::fs::write(dir.join("dir.tr"), "fn main(sys: Sys):\n  match dir(sys, \"in\"):\n    Ok(_) => print(\"opened\")\n    Err(e) => print(e)\n").unwrap();
    let debug = |args: &[&str], wait: u64, commands: &str| {
        let mut p = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&dir).arg("debug").args(args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let mut i = p.stdin.take().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(wait));
        let _ = i.write_all(commands.as_bytes());
        drop(i);
        let o = p.wait_with_output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n"), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let (code, out, err) = debug(&["t.tr", "--max-time=1"], 2500, "n\nc\n");
    assert_eq!((code, out.as_str()), (Some(0), "1\n2\n"), "{}", err);
    let t = std::time::Instant::now();
    let (code, _, err) = debug(&["loop.tr", "--max-time=1"], 0, "c\nq\n");
    assert!(code == Some(1) && err.contains("time limit reached") && t.elapsed().as_secs() < 20, "{:?} {}", code, err);
    assert!(debug(&["dir.tr"], 0, "c\n").1.contains("no permission for 'in'"));
    assert_eq!(debug(&["dir.tr", "--allow-read=in"], 0, "c\n").1, "opened\n");
    for (args, want) in [(&["t.tr", "--vm"][..], "`trine debug` has no option `--vm`"), (&["t.tr", "--untrustd"], "no option `--untrustd`"), (&["t.tr", "--input=none.txt"], "can't read none.txt"), (&["t.tr", "--max-time=x"], "--max-time=x")] {
        let (code, out, err) = debug(args, 0, "c\n");
        assert!(code == Some(1) && out.is_empty() && err.contains(want), "{:?}: {}", args, err);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// An editor's side of `trine dap`: requests by number, and every message as it came
struct Dap {
    p: std::process::Child,
    send: Box<dyn FnMut(&str)>,
    recv: Box<dyn FnMut() -> String>,
    seq: usize,
    log: Vec<String>,
}

impl Dap {
    fn new() -> Dap {
        let (p, send, recv) = protocol_session("dap");
        let mut d = Dap { p, send: Box::new(send), recv: Box::new(recv), seq: 0, log: vec![] };
        assert!(d.ask("initialize", "{}").contains("supportsConfigurationDoneRequest"));
        d
    }
    fn post(&mut self, command: &str, args: &str) {
        self.seq += 1;
        (self.send)(&format!(r#"{{"seq":{},"type":"request","command":"{}","arguments":{}}}"#, self.seq, command, args));
    }
    fn until(&mut self, what: &str) -> String {
        for _ in 0..200 {
            let m = (self.recv)();
            self.log.push(m.clone());
            if m.contains(what) {
                return m;
            }
        }
        panic!("no {}: {:?}", what, self.log)
    }
    fn ask(&mut self, command: &str, args: &str) -> String {
        self.post(command, args);
        let n = self.seq;
        self.until(&format!(r#""request_seq":{},"#, n))
    }
    /// launch `file`, with breakpoints on `lines`
    fn launch(&mut self, file: &Path, more: &str, lines: &str) {
        self.post("launch", &format!(r#"{{"program":"{}"{}}}"#, json_esc(file.to_str().unwrap()), more));
        self.until(r#""event":"initialized""#);
        self.breakpoints(file, lines);
        assert!(self.ask("configurationDone", "{}").contains(r#""success":true"#));
    }
    fn breakpoints(&mut self, file: &Path, lines: &str) -> String {
        self.ask("setBreakpoints", &format!(r#"{{"source":{{"path":"{}"}},"breakpoints":[{}]}}"#, json_esc(file.to_str().unwrap()), lines))
    }
    fn gone(&mut self) -> bool {
        for _ in 0..80 {
            if self.p.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        self.p.kill().ok();
        false
    }
}

fn dap_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trine-dap-{}-{}", name, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn dap_full_session() {
    let mut d = Dap::new();
    let file = root().join("tests/debug/commands.tr");
    d.launch(&file, "", r#"{"line":5},{"line":12,"condition":"o.id == 2"},{"line":99}"#);
    let set = d.log.iter().find(|m| m.contains(r#""command":"setBreakpoints""#)).unwrap().clone();
    assert!(set.contains(r#"{"id":1,"verified":true,"line":5}"#) && set.contains(r#""verified":false,"message":"nothing runs"#), "{}", set);
    assert!(d.until(r#""event":"stopped""#).contains(r#""reason":"breakpoint""#));
    let st = d.ask("stackTrace", r#"{"threadId":1}"#);
    assert!(st.contains(r#""id":1,"name":"tax","line":5"#) && st.contains(r#""id":2,"name":"main","line":12"#) && st.contains("commands.tr"), "{}", st);
    assert!(d.ask("scopes", r#"{"frameId":1}"#).contains(r#""variablesReference":1"#));
    let vars = d.ask("variables", r#"{"variablesReference":1}"#);
    assert!(vars.contains(r#"{"name":"o","value":"Order(1, 50)","variablesReference":2}"#) && vars.contains(r#"{"name":"t","value":"5","variablesReference":0}"#), "{}", vars);
    assert!(d.ask("variables", r#"{"variablesReference":2}"#).contains(r#"{"name":"total","value":"50","variablesReference":0}"#));
    assert!(d.ask("evaluate", r#"{"expression":"sum + 1","frameId":2}"#).contains(r#""result":"1""#));
    assert!(d.ask("evaluate", r#"{"expression":"tax(o)","frameId":1}"#).contains("doesn't call functions"));
    // the next pause: the condition is true for the second order
    d.breakpoints(&file, r#"{"line":12,"condition":"o.id == 2"}"#);
    d.ask("continue", r#"{"threadId":1}"#);
    d.until(r#""event":"stopped""#);
    assert!(d.ask("evaluate", r#"{"expression":"o.id"}"#).contains(r#""result":"2""#));
    assert!(d.ask("variables", r#"{"variablesReference":2}"#).contains("moved on"));
    d.ask("stepIn", r#"{"threadId":1}"#);
    d.until(r#""event":"stopped""#);
    assert!(d.ask("stackTrace", "{}").contains(r#""name":"tax","line":4"#));
    d.breakpoints(&file, "");
    d.ask("stepOut", r#"{"threadId":1}"#);
    d.until(r#""event":"stopped""#);
    assert!(d.ask("stackTrace", "{}").contains(r#""name":"main","line":13"#));
    d.ask("next", r#"{"threadId":1}"#);
    assert!(d.until(r#""event":"exited""#).contains(r#""exitCode":0"#));
    assert!(d.log.iter().any(|m| m.contains(r#""category":"stdout","output":"tax: 14\n""#)));
    d.until(r#""event":"terminated""#);
    // still there for the editor to take its leave: VS Code reports a crash otherwise
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(d.p.try_wait().unwrap().is_none(), "left before the editor did");
    assert!(d.ask("threads", "{}").contains("the program has ended"));
    assert!(d.ask("disconnect", "{}").contains(r#""success":true"#));
    assert!(d.gone());
}

const DAP_LOOP: &str = "fn main():\n  var n = 0\n  while true:\n    n = (n + 1) % 7\n    n = n + 0\n";

#[test]
fn dap_a_running_program_can_be_paused_changed_and_left() {
    let file = dap_dir("loop").join("loop.tr");
    std::fs::write(&file, DAP_LOOP).unwrap();
    let mut d = Dap::new();
    d.launch(&file, "", "");
    d.ask("pause", r#"{"threadId":1}"#);
    assert!(d.until(r#""event":"stopped""#).contains(r#""reason":"pause""#));
    d.ask("continue", "{}");
    assert!(d.ask("stackTrace", "{}").contains("the program is running"));
    d.breakpoints(&file, r#"{"line":5}"#);
    assert!(d.until(r#""event":"stopped""#).contains(r#""reason":"breakpoint""#));
    d.breakpoints(&file, "");
    d.ask("continue", "{}");
    d.ask("disconnect", "{}");
    assert!(d.gone());
    // the editor is closed or crashes, while the program runs and while it is paused
    for paused in [false, true] {
        let mut d = Dap::new();
        d.launch(&file, if paused { r#","stopOnEntry":true"# } else { "" }, "");
        if paused {
            assert!(d.until(r#""event":"stopped""#).contains(r#""reason":"entry""#));
        }
        d.send = Box::new(|_| ());
        assert!(d.gone(), "paused: {}", paused);
    }
}

/// After the program's end: what was asked while it still ran is answered, and its time limit is
/// over, however long the editor takes to leave
#[test]
fn dap_a_finished_program_is_quiet_until_the_editor_leaves() {
    let file = dap_dir("end").join("end.tr");
    // one long statement: no request is read while it runs
    std::fs::write(&file, "fn main():\n  print(len(sort([x * 7919 % 1000003 for x in range(0, 1000000)])))\n").unwrap();
    let mut d = Dap::new();
    d.launch(&file, "", "");
    d.post("pause", r#"{"threadId":1}"#);
    let asked = format!(r#""request_seq":{},"#, d.seq);
    let t = std::time::Instant::now();
    assert!(d.until(&asked).contains(r#""command":"pause""#));
    assert!(t.elapsed().as_secs() < 30);
    d.ask("disconnect", "{}");
    assert!(d.gone());

    std::fs::write(&file, "fn main():\n  print(1)\n").unwrap();
    let mut d = Dap::new();
    d.launch(&file, r#","grants":["--max-time=1"]"#, "");
    d.until(r#""event":"terminated""#);
    std::thread::sleep(std::time::Duration::from_millis(2000));
    assert!(d.p.try_wait().unwrap().is_none(), "the time limit ended a program that was over");
    d.ask("disconnect", "{}");
    assert!(!d.log.iter().any(|m| m.contains("time limit")), "{:?}", d.log);
    assert!(d.gone());
}

#[test]
fn dap_refuses_bad_requests() {
    let dir = dap_dir("bad");
    let (ok, bad) = (dir.join("ok.tr"), dir.join("bad.tr"));
    std::fs::write(&ok, "fn main():\n  print(\"Content-Length: 5\")\n  eprint(\"to the error stream\")\n  print(1 / 0)\n").unwrap();
    std::fs::write(&bad, "fn main():\n  print(1 + \"a\")\n").unwrap();
    let mut d = Dap::new();
    assert!(d.ask("next", "{}").contains("send `launch` first"));
    (d.send)("{nope");
    d.until("a message that isn't a request was ignored");
    for (args, want) in [
        ("{}".to_string(), "needs `program`"),
        (r#"{"program":"--untrusted"}"#.to_string(), "is not a file"),
        (r#"{"program":"x.tr","grants":["--vm"]}"#.to_string(), "is not a permission or a limit"),
        (r#"{"program":"x.tr","grants":["--"]}"#.to_string(), "is not a permission or a limit"),
        (r#"{"program":"x.tr","args":"a"}"#.to_string(), "list of texts"),
    ] {
        let r = d.ask("launch", &args);
        assert!(r.contains(r#""success":false"#) && r.contains(want), "{}", r);
    }
    // a program with a mistake: its error is the answer
    let r = d.ask("launch", &format!(r#"{{"program":"{}"}}"#, json_esc(bad.to_str().unwrap())));
    assert!(r.contains(r#""success":false"#) && r.contains("type error"), "{}", r);
    d.until(r#""event":"terminated""#);
    d.ask("disconnect", "{}");
    assert!(d.gone());
    let mut d = Dap::new();
    assert!(d.ask("launch", r#"{"program":"none.tr"}"#).contains("can't read none.tr"));
    // what the program prints can't be mistaken for a message, and its failure pauses
    let mut d = Dap::new();
    d.launch(&ok, "", "");
    assert!(d.until("Content-Length: 5").contains(r#""category":"stdout""#));
    assert!(d.until("to the error stream").contains(r#""category":"stderr""#));
    assert!(d.until(r#""event":"stopped""#).contains(r#""reason":"exception","#));
    assert!(d.ask("dance", "{}").contains("trine dap has no `dance`"));
    d.ask("continue", "{}");
    assert!(d.until("division by zero").contains("runtime error"));
    assert!(d.until(r#""event":"exited""#).contains(r#""exitCode":1"#));
    d.until(r#""event":"terminated""#);
    // a limit that ends the process from outside says so first
    let file = dir.join("wait.tr");
    std::fs::write(&file, DAP_LOOP).unwrap();
    let mut d = Dap::new();
    d.launch(&file, r#","grants":["--max-time=1"]"#, "");
    d.until("time limit reached");
    std::fs::remove_dir_all(&dir).ok();
}

/// The VS Code extension: its keywords are the lexer's, its version is Trine's, its package has
/// every file and is the same each time, and its code works (in Node, with a stand-in for VS Code)
#[test]
fn vscode_extension_is_consistent() {
    let dir = root().join("editors/vscode");
    let read = |p: &Path| std::fs::read_to_string(p).unwrap();
    let lexer = read(&root().join("src/lexer.rs"));
    let grammar = read(&dir.join("trine.tmLanguage.json"));
    let listed: Vec<&str> = ["\\\\b(fn|", "\\\\b(true|"].iter().flat_map(|k| { let r = grammar.split(k).nth(1).unwrap(); k[4..].split('|').chain(r[..r.find(')').unwrap()].split('|')) }).filter(|w| !w.is_empty()).collect();
    let mut words: Vec<&str> = lexer.lines().filter_map(|l| l.trim().strip_prefix('"')?.split_once("\" => Tok::").map(|(w, _)| w)).filter(|w| w.chars().all(|c| c.is_ascii_lowercase())).collect();
    words.sort();
    let mut have = listed.clone();
    have.sort();
    assert!(words.len() > 20);
    assert_eq!(have, words);
    let package = read(&dir.join("package.json"));
    assert!(package.contains(&format!("\"version\": \"{}\"", env!("CARGO_PKG_VERSION"))), "editors/vscode/package.json has another version than Cargo.toml");
    for f in package.split("\"./").skip(1).map(|r| r.split('"').next().unwrap()) {
        assert!(dir.join(f).exists(), "{}", f);
    }
    let tmp = std::env::temp_dir().join(format!("trine-vsix-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let build = |name: &str| {
        let o = Command::new("python3").arg(root().join("tools/vsix.py")).arg(tmp.join(name)).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        std::fs::read(tmp.join(name)).unwrap()
    };
    let (a, b) = (build("a.vsix"), build("b.vsix"));
    assert!(a == b && a.starts_with(b"PK"));
    for e in std::fs::read_dir(&dir).unwrap() {
        let name = format!("extension/{}", e.unwrap().file_name().to_str().unwrap());
        assert!(a.windows(name.len()).any(|w| w == name.as_bytes()), "{} is not in the package", name);
    }
    std::fs::remove_dir_all(&tmp).ok();
    match Command::new("node").arg(root().join("tools/vscode_check.js")).arg(env!("CARGO_BIN_EXE_trine")).output() {
        Ok(o) => assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr)),
        Err(_) => eprintln!("(no Node here: the extension's code wasn't run)"),
    }
}

const FAKES: &str = r#"
fn report(sys: Sys, folder: Dir) -> Result[Str, Str]:
  let data = dir(sys, "data")?
  let rows = read_lines(data, "in/orders.csv")?
  write_file(data, "out.txt", f"{len(rows)} rows")?
  Ok(f"{len(rows)} {env(sys, "SHOP")?} {args(sys)} {now(sys)} {list_dir(folder)}")

fn all_input(sys: Sys) -> List[Str]:
  let first = read_line(sys) ?? "none"
  [first, read_all(sys), read_line(sys) ?? "end"]

test "a whole world":
  let sys = fake_sys(fake_world().with(files: {"data/in/orders.csv": "a,1\nb,2\n"}, env: {"SHOP": "Ada's"}, args: ["-v", "x"], now: 86400.0))
  assert_eq(report(sys, fake_dir({"b.txt": "", "a/c.txt": "é"})), Ok("2 Ada's [\"-v\", \"x\"] 86400.0 Ok([\"a\", \"b.txt\"])"))
  let d = dir(sys, "data")
  match d:
    Ok(d) => assert_eq(read_file(d, "out.txt"), Ok("2 rows"))
    Err(e) => assert(false, e)
  assert_eq(seed(sys), seed(sys))

test "input":
  assert_eq(all_input(fake_sys(fake_world().with(input: "one\r\ntwo\nthree"))), ["one", "two\nthree", "end"])

test "nothing of the last test is left, and nothing real is reachable":
  let sys = fake_sys(fake_world())
  assert_eq(read_line(sys), None)
  assert_eq(args(sys), [])
  assert_eq(env(sys, "PATH"), Err("$PATH is not set"))
  print(dir(sys, "data"), dir(sys, "../.."), dir(sys, "/"), dir(sys, "C:/"))
  assert_eq(http_get(sys, "http://127.0.0.1:9/"), Err("no permission to connect to 127.0.0.1:9 (run with --allow-net=127.0.0.1)"))
  match tcp_connect(net(sys), "127.0.0.1", 9):
    Ok(_) => assert(false, "connected")
    Err(e) => assert(starts_with(e, "no permission"), e)
  match run(sys, ["whoami"]):
    Ok(_) => assert(false, "ran")
    Err(e) => assert(starts_with(e, "no permission"), e)
  match py_start(sys):
    Ok(_) => assert(false, "started")
    Err(e) => assert(starts_with(e, "running Python needs permission"), e)
  print(read_file(fake_dir({}), "../1/x"))
  todo("shown")

test "a file outside": print(fake_dir({"../x": "1"}))
test "a file in a file": print(fake_dir({"a": "1", "a/b": "2"}))
test "two worlds":
  let a = fake_sys(fake_world())
  let b = fake_sys(fake_world())
  print(args(a), args(b))
"#;

/// Pretend files, input, environment and clock in tests: the same on every engine, nothing real
/// reachable even with every permission, and no folder left behind
#[test]
fn tests_can_have_a_pretend_world() {
    let dir = std::env::temp_dir().join(format!("trine-fake-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("tmp")).unwrap();
    let file = dir.join("t.tr");
    std::fs::write(&file, FAKES).unwrap();
    let mut outs = vec![];
    for engine in ["--interp", "--vm", "--native"] {
        if engine == "--native" && !has_cc() {
            continue;
        }
        let mut c = Command::new(env!("CARGO_BIN_EXE_trine"));
        c.current_dir(&dir).args(["test", "t.tr", "--allow-env", "--allow-net", "--allow-run", "--allow-python", "--allow-read=.", "--max-time=60"]);
        if engine != "--vm" {
            c.arg(engine);
        }
        for v in ["TMP", "TEMP", "TMPDIR"] {
            c.env(v, dir.join("tmp"));
        }
        let o = c.output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n");
        let out = out[..out.rfind(" (").unwrap()].to_string();
        for want in [
            "a whole world ... ok",
            "input ... ok",
            "not implemented: shown",
            "Err(\"'data' doesn't exist\") Err(\"'../..' is outside the directory\")",
            "Err(\"'../1/x' is outside the directory\")",
            "a pretend file: '..' is outside the directory",
            "a pretend file: can't write 'a/b'",
            "a test can have only one fake_sys",
            "2 passed, 4 failed",
        ] {
            assert!(out.contains(want), "{}: no `{}` in\n{}", engine, want, out);
        }
        assert_eq!(std::fs::read_dir(dir.join("tmp")).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("trine-test-")).count(), 0, "{}", engine);
        outs.push(out);
    }
    assert!(outs.windows(2).all(|w| w[0] == w[1]), "{}\n=====\n{}", outs[0], outs.last().unwrap());
    // only in tests, and other people's names are still theirs
    for (src, want) in [
        ("fn main():\n  print(fake_dir({}))\n", "`fake_dir` works only in a `test` block"),
        ("fn f(): fake_sys_from({}, {}, [], \"\", 0.0)\n\nfn main(): print(1)\n", "`fake_sys_from` works only in a `test` block"),
        ("fn fake_dir(x: Int) -> Int: x\n\ntype World = World(n: Int)\n\nfn step(world: World): world.n\n\nfn main(): print(fake_dir(step(World(1))))\n", ""),
    ] {
        std::fs::write(&file, src).unwrap();
        let (ok, _, err) = trine(&["check", file.to_str().unwrap()]);
        assert!(ok == want.is_empty() && err.contains(want), "{}\n{}", src, err);
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn help_explains_commands_and_codes() {
    let (ok, all, _) = trine(&["help"]);
    assert!(ok && all.contains("trine check <file.tr>") && all.contains("trine help <code>"));
    assert_eq!(trine(&["--help"]).1, all);
    let (ok, test, _) = trine(&["test", "--help"]);
    assert!(ok && test.contains("--filter TEXT") && !test.contains('`'), "{}", test);
    assert_eq!(trine(&["help", "test"]).1, test);
    assert_eq!(trine(&["build", "x.tr", "-h"]).1, trine(&["help", "build"]).1);
    let (ok, code, _) = trine(&["help", "unused-result"]);
    assert!(ok && code.starts_with("unused-result: ") && code.contains("\nfix: "), "{}", code);
    let (ok, _, err) = trine(&["help", "chekc"]);
    assert!(!ok && err.contains("did you mean `check`?"), "{}", err);
    assert!(!trine(&["help", "zzzzzzzz"]).0);
    // every code and every command has a page
    let fixes = std::fs::read_to_string(root().join("src/fixes.rs")).unwrap();
    let codes: Vec<&str> = fixes.lines().filter_map(|l| l.trim().strip_prefix("(\"")?.split_once("\", \"").map(|(_, c)| c.trim_end_matches("\"),"))).filter(|c| c.chars().all(|c| c.is_ascii_lowercase() || c == '-')).collect();
    let cli = std::fs::read_to_string(root().join("docs/CLI.md")).unwrap();
    let commands = cli.lines().filter_map(|l| l.strip_prefix("### `trine ")).map(|l| l.trim_end_matches('`'));
    for t in codes.into_iter().chain(commands) {
        let (ok, out, err) = trine(&["help", t]);
        assert!(ok && out.len() > 20, "{}: {}{}", t, out, err);
    }
    // the program's own `--help` is its own
    let f = std::env::temp_dir().join(format!("trine-help-{}.tr", std::process::id()));
    std::fs::write(&f, "fn main(sys: Sys):\n  print(args(sys))\n").unwrap();
    assert_eq!(trine(&["run", f.to_str().unwrap(), "--interp", "--", "--help"]).1, "[\"--help\"]\n");
    std::fs::remove_file(&f).ok();
}

/// `trine update` says when a package's new version can reach more than the one before
#[test]
fn update_warns_when_a_package_wants_more() {
    let base = std::env::temp_dir().join(format!("trine-reach-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (pkg, app, home) = (base.join("pkg"), base.join("app"), base.join("home"));
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").current_dir(&pkg).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"]).args(args).output().unwrap().status.success(), "{:?}", args);
    let release = |tag: &str, src: &str| {
        std::fs::write(pkg.join("lib.tr"), src).unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", tag]);
        git(&["tag", tag]);
    };
    let p = pkg.to_string_lossy().replace('\\', "/");
    let url = if p.starts_with('/') { format!("file://{}", p) } else { format!("file:///{}", p) };
    let update = |rev: &str| {
        std::fs::write(app.join("trine.toml"), format!("[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ git = \"{}\", rev = \"{}\" }}\n", url, rev)).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&app).arg("update").env("TRINE_HOME", &home).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    git(&["init", "-q"]);
    release("v1", "pub fn load(d: Dir): read_file(d, \"a\")\n");
    release("v2", "pub fn load(d: Dir): read_file(d, \"b\")\n");
    release("v3", "pub fn load(d: Dir): read_file(d, \"b\")\n\npub fn more(s: Sys): http_get(s, \"http://x/\")\n");
    let out = update("v1");
    assert!(out.contains("added     lib v1") && out.contains("can reach: files (`read_file` in lib.tr)") && !out.contains("WARNING"), "{}", out);
    assert!(!update("v1").contains("reach"));
    assert!(!update("v2").contains("WARNING"));
    let out = update("v3");
    assert!(out.contains("WARNING this version can also reach: the network (`http_get` in lib.tr)") && out.contains("nothing new has run yet"), "{}", out);
    std::fs::remove_dir_all(&base).ok();
}

const ATTEMPTS: &str = r#"
type P = P(name: Str, n: Int, xs: List[Int])

fn deep(n: Int) -> Int: 1 + deep(n + 1)

fn half(n: Int) -> Int:
  requires n > 0
  n / 2

fn numbers(n: Int) yields Int:
  for i in range(n):
    yield 10 / (n - 1 - i)

fn grow(n: Int) -> Str:
  var s = "start"
  var m = {}
  var xs = []
  for i in range(n):
    s = s + f"-{i}"
    m[s] = [i, i + 1]
    xs = push(xs, s)
    if i == n - 1: xs = push(xs, xs[i + 5])
  s

fn rebuild(p: P, n: Int) -> P:
  let q = p.with(name: p.name + "!", n: n)
  q.with(xs: [100 / x for x in q.xs])

fn job(kind: Int, words: List[Str], p: P) -> Str:
  let own = [f"{w}{kind}" for w in words]
  if kind == 0: str(1 / (kind * len(own)))
  elif kind == 1: str(half(0 - len(own)))
  elif kind == 2: own[7]
  elif kind == 3: grow(40)
  elif kind == 4: str(rebuild(p, kind))
  elif kind == 5: str([x for x in numbers(5)])
  elif kind == 6:
    let t = spawn(fn() => str(1 / (len(own) - 3)))
    wait(t) + own[0]
  elif kind == 7: str(par_map(fn(x) => 10 / (x - 2), range(5)))
  elif kind == 8: str({w: 1 / (len(w) - 4) for w in own})
  elif kind == 9: str(sort_by(own, fn(w) => 1 / (len(w) - 5)))
  elif kind == 10:
    match attempt_from(fn() => own[9]):
      Ok(s) => s
      Err(e) => own[8] + e
  else: "fine " + own[0]

fn main(sys: Sys):
  let n = parse_int(args(sys)[0]) ?? 1
  let words = ["one", "three", str(n)]
  let p = P("ada" + str(n), 1, [1, 0, 2])
  var ok = 0
  var bad = {}
  for i in range(n):
    match attempt_from(fn() => job(i % 12, words, p)):
      Ok(s) => ok += len(s)
      Err(e) => bad[e] = (get(bad, e) ?? 0) + 1
  print(ok, words, p)
  for e in keys(bad): print(get(bad, e) ?? 0, e)
  match attempt_from(fn() => deep(0)):
    Ok(_) => print("no")
    Err(e) => print(e)
"#;

/// A failure inside `attempt_from` (what keeps a server going) is an Err with the same text on every
/// engine, and leaves nothing behind however often it happens
#[test]
fn an_attempt_survives_and_leaves_nothing_behind() {
    let dir = std::env::temp_dir().join(format!("trine-attempt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.tr");
    std::fs::write(&file, ATTEMPTS).unwrap();
    let f = file.to_str().unwrap();
    let (ok, interp, err) = trine(&["run", f, "--interp", "--", "24"]);
    assert!(ok && err.is_empty(), "{}", err);
    for want in ["a.tr:31:23: runtime error: division by zero", "stack overflow", "the caller of `half` broke its contract: requires n > 0"] {
        assert!(interp.contains(want), "{}: {}", want, interp);
    }
    assert_eq!(interp.lines().count(), 12, "{}", interp);
    assert_eq!(trine(&["run", f, "--vm", "--", "24"]).1, interp);
    // limits and exit still end the program
    let g = dir.join("b.tr");
    std::fs::write(&g, "fn main():\n  print(attempt_from(fn() => exit(3)))\n").unwrap();
    let h = dir.join("c.tr");
    std::fs::write(&h, "fn spin(n: Int) -> Int:\n  var i = n\n  while i > 0: i += 1\n  i\n\nfn main():\n  print(attempt_from(fn() => spin(1)))\n").unwrap();
    let mut engines = vec!["--interp", "--vm"];
    if has_cc() {
        engines.push("--native");
        let exe = dir.join(if cfg!(windows) { "a.exe" } else { "a" });
        let live = |n: &str| {
            let o = Command::new(&exe).args(["--", n]).env("TRINE_LEAKCHECK", "1").output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            (String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n"), String::from_utf8_lossy(&o.stderr).into_owned())
        };
        for debug in [&["--debug"][..], &[]] {
            let r = trine(&[&["build", f, "-o", exe.to_str().unwrap()], debug].concat());
            assert!(r.0, "{}", r.2);
            assert_eq!(live("24").0, interp);
            let (few, many) = (live("24").1, live("60000").1);
            assert!(few.contains("live objects") && few == many, "{} {}", few, many);
        }
    }
    for e in engines {
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).args(["run", g.to_str().unwrap(), e]).output().unwrap();
        assert_eq!(o.status.code(), Some(3), "{}", e);
        let (ok, out, err) = trine(&["run", h.to_str().unwrap(), e, "--max-steps=5000"]);
        assert!(!ok && out.is_empty() && err.contains("step limit reached"), "{}: {}{}", e, out, err);
    }
    std::fs::remove_dir_all(&dir).ok();
}

const DATABASE: &str = r##"const ADD = "insert into todo(title, done, cost) values (?, ?, ?)"

fn shown(c: Cell) -> Str:
  match c:
    DNull => "null"
    DInt(n) => f"int {n}"
    DFloat(x) => f"float {x}"
    DStr(s) => f"str {s}"

fn use_it(d: Dir) -> Result[Unit, Str]:
  let db = open_db(d, "todo.db")?
  print(db.file)
  execute(db, "drop table if exists todo", [])?
  execute(db, "create table todo(id integer primary key, title text not null, done int, cost real)", [])?
  let evil = "x'); drop table todo; --"
  print(execute(db, ADD, [DStr(evil), DInt(1), DFloat(2.5)])?)
  print(execute(db, ADD, [DStr("héllo 🎉"), DNull, DInt(3)])?)
  print(execute(db, ADD, [DStr(""), DInt(0 - 9223372036854775807), DNull])?)
  for r in query(db, "select * from todo order by id", [])?:
    print(join([n + "=" + shown(row_cell(r, n)) for n in r.names], ", "))
  print(execute(db, "update todo set done = 7 where id > ?", [DInt(1)])?)
  let rows = query(db, "select title, cost, done from todo where done = ?", [DInt(7)])?
  print(len(rows), row_str(rows[0], "title"), row_float(rows[0], "cost"), row_int(rows[0], "done"), row_int(rows[0], "nope"), row_str(rows[1], "cost"))
  let kept = transaction(db, fn() => execute(db, "delete from todo where id = 1", []))
  print(kept)
  let undone = transaction(db, fn() => lose(db))
  print(undone)
  print(attempt_from(fn() => transaction(db, fn() => crash(db))))
  for r in query(db, "select count(*) as n from todo", [])?: print(row_int(r, "n"))
  for r in query(db, "select 1 as a, x'00ff' as b where 1 = 0", [])?: print(r)
  Ok(())

fn lose(db: Db) -> Result[Int, Str]:
  execute(db, "delete from todo", [])?
  Err("changed my mind")

fn crash(db: Db) -> Result[Int, Str]:
  let n = execute(db, "delete from todo", [])?
  Ok(1 / (n - n))

fn refused(db: Db):
  print(query(db, "select nope from todo", []))
  print(query(db, "select 1; select 2", []))
  print(query(db, "  -- nothing", []))
  print(query(db, "select ?", []))
  print(query(db, "select 1", [DInt(1)]))
  print(query(db, "select x'00ff' as pic", []))
  print(execute(db, "insert into todo(title) values (null)", []))
  print(execute(db, "attach 'outside/a.db' as o", []))
  print(execute(db, "vacuum into 'outside/v.db'", []))
  print(query(db, "pragma journal_mode = wal", []))
  print(query(db, "select load_extension('x')", []))
  print(execute(db, "create virtual table t using csv(filename='a.tr')", []))
  print(query(db, "select * from pragma_database_list", []))

fn main(sys):
  match dir(sys, "data"):
    Err(e) => print(e)
    Ok(d) =>
      match use_it(d):
        Ok(_) => print("ok")
        Err(e) => print("failed: " + e)
      match open_db(d, "todo.db"):
        Ok(db) => refused(db)
        Err(e) => print(e)
      print(open_db(d, "../outside/b.db"))
      print(open_db(d, ""))
      let _ = write_file(d, "plain.txt", "this is certainly not a database, just some text that is long")
      print(open_db(d, "plain.txt"))
      print(open_db(readonly(d), "missing.db"))
      match open_db(readonly(d), "todo.db"):
        Ok(db) =>
          print(execute(db, "delete from todo", []))
          print(query(db, "select count(*) as n from todo", []))
        Err(e) => print(e)
"##;

/// Every engine's output for `file`, run in `dir` with a fresh `data` folder each time
fn on_every_engine(dir: &std::path::Path, src: &str, grants: &[&str]) -> String {
    let file = dir.join("p.tr");
    std::fs::write(&file, src).unwrap();
    let mut first: Option<String> = None;
    let exe = dir.join(if cfg!(windows) { "p.exe" } else { "p" });
    let mut engines = vec!["--interp", "--vm"];
    if has_cc() {
        let r = trine(&["build", file.to_str().unwrap(), "-o", exe.to_str().unwrap()]);
        assert!(r.0, "{}", r.2);
        engines.push("native");
    }
    for e in engines {
        let work = dir.join(format!("w{}", e));
        std::fs::create_dir_all(work.join("data")).unwrap();
        std::fs::create_dir_all(work.join("outside")).unwrap();
        let mut c = if e == "native" { Command::new(&exe) } else { Command::new(env!("CARGO_BIN_EXE_trine")) };
        if e != "native" {
            c.args(["run", "../p.tr", e]);
        }
        let o = c.args(grants).current_dir(&work).output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n");
        assert!(o.status.success(), "{}: {}{}", e, out, String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read_dir(work.join("outside")).unwrap().count(), 0, "{}: a file appeared outside its folder", e);
        // (a native program knows its source by the path it was built from)
        let out = out.lines().map(|l| l.find("p.tr:").filter(|_| l.contains("runtime error")).map_or(l, |i| &l[i..])).collect::<Vec<_>>().join("\n");
        match &first {
            None => first = Some(out),
            Some(f) => assert_eq!(&out, f, "{}", e),
        }
    }
    first.unwrap()
}

/// A database in a folder (docs/DATABASE.md): the same answers on every engine, values never read
/// as SQL, unfinished changes undone, and no way out of the folder
#[test]
fn sqlite_is_the_same_on_every_engine_and_stays_in_its_folder() {
    let dir = std::env::temp_dir().join(format!("trine-sqlite-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = on_every_engine(&dir, DATABASE, &["--allow-write=data"]);
    for want in [
        "id=int 1, title=str x'); drop table todo; --, done=int 1, cost=float 2.5",
        "id=int 2, title=str h\u{e9}llo \u{1f389}, done=null, cost=float 3.0",
        "id=int 3, title=str , done=int -9223372036854775807, cost=null",
        "2 Some(\"h\u{e9}llo \u{1f389}\") Some(3.0) Some(7) None None",
        "Ok(1)\nErr(\"changed my mind\")\np.tr:39:8: runtime error: division by zero\")\nSome(2)\nok\n",
        "one SQL statement at a time",
        "the SQL has 1 `?` and was given 0 values",
        "'../outside/b.db' is outside the directory",
        "'plain.txt' isn't a database",
        "'missing.db' doesn't exist",
        "attempt to write a readonly database",
    ] {
        assert!(out.contains(want), "{}: {}", want, out);
    }
    // macOS's SQLite is built without `load_extension`, so there the call fails before it is refused
    let extension = ["Err(\"Trine's databases don't allow this", "Err(\"no such function: load_extension\")"];
    let calls: Vec<&str> = out.lines().skip_while(|l| !l.contains("NOT NULL constraint")).skip(1).take(6).collect();
    assert_eq!(calls.len(), 6, "{}", out);
    for (i, l) in calls.iter().enumerate() {
        assert!(l.starts_with(extension[0]) || i == 3 && *l == extension[1], "{}: {}", l, out);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// SQL that isn't written out in the program doesn't compile, whichever way it is hidden; a
/// program's own `query` is its own
#[test]
fn sql_must_be_written_out() {
    let dir = std::env::temp_dir().join(format!("trine-sqltext-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.tr");
    let run = |body: &str| {
        std::fs::write(&f, format!("const Q = \"select 1 as n\"\nfn f(db: Db, s: Str) -> Result[Unit, Str]:\n{}  Ok(())\nfn main(): print(1)\n", body)).unwrap();
        trine(&["run", f.to_str().unwrap(), "--json"])
    };
    for ok in ["  query(db, \"select 1\", [])?\n", "  query(db, Q, [])?\n", "  let query = fn(a, b, c) => b\n  print(query(1, s, 2))\n"] {
        let r = run(ok);
        assert!(r.0, "{}: {}{}", ok, r.1, r.2);
    }
    for bad in [
        "  query(db, s, [])?\n",
        "  query(db, f\"select {s}\", [])?\n",
        "  execute(db, \"select \" + s, [])?\n",
        "  let q = \"select 1\"\n  query(db, q, [])?\n",
        "  let q = query\n  q(db, s, [])?\n",
        "  let q = [execute]\n  q[0](db, s, [])?\n",
        "  let g = fn(x) => query(db, x, [])\n  g(s)?\n",
        "  db_cells(db, s, [])?\n",
        "  db_run(db.file, s, [], [], [], [])?\n",
    ] {
        let r = run(bad);
        assert!(!r.0 && format!("{}{}", r.1, r.2).contains("the SQL must be written out here"), "{}: {}{}", bad, r.1, r.2);
    }
    // names that programs written before this already used
    std::fs::write(&f, "type Row = Row(a: Int)\ntype Db = Db(Int)\nfn go(query: Str) -> Str:\n  let execute = query + \"!\"\n  execute\nfn main(): print(go(\"q\"), Row(1), Db(2))\n").unwrap();
    assert_eq!(trine(&["run", f.to_str().unwrap()]).1, "q! Row(1) Db(2)\n");
    std::fs::remove_dir_all(&dir).ok();
}

/// (name, the status it gets, the request): ordinary ones, and the known ways to fool a server
const REQUESTS: &[(&str, u32, &[u8])] = &[
    ("home", 200, b"GET / HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("add", 303, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 74\r\n\r\ntitle=%3Cscript%3Ealert(1)%3C%2Fscript%3E+%22onload%3D%27x%27+%F0%9F%8E%89"),
    ("home2", 200, b"GET / HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("crash", 500, b"GET /crash HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("err", 500, b"GET /err HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("undo", 500, b"GET /undo HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("home3", 200, b"GET / HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("echo", 200, b"GET /echo?a=1&b=%C3%A9+x&a=2&&c HTTP/1.1\r\nHost: localhost:1\r\nCookie: b=2; a=q%20r\r\nX-Y: 1\r\nx-y: 2\r\n\r\n"),
    ("split", 500, b"GET /split?to=/x%0d%0aSet-Cookie:+a=b HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("cookie", 200, b"GET /cookie HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("json", 200, b"GET /json HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("css", 200, b"GET /files/a.css HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("png", 200, b"GET /files/b.png HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("dotenv", 404, b"GET /files/.env HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("dotdot", 404, b"GET /files/../secret/x HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("dotdot2", 404, b"GET /files/%2e%2e/secret/x HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("dotdot3", 404, b"GET /files/sub/..%5c..%5csecret%5cx HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("abs", 404, b"GET /files//etc/passwd HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("drive", 404, b"GET /files/C:/Windows/win.ini HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("dir", 404, b"GET /files/sub HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("nul", 404, b"GET /files/nul HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("ads", 404, b"GET /files/a.css:x HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("missing", 404, b"GET /files/zz HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("head", 200, b"HEAD /json HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("headfile", 200, b"HEAD /files/a.css HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("404", 404, b"GET /nope HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("nohost", 400, b"GET / HTTP/1.1\r\n\r\n"),
    ("twohosts", 400, b"GET / HTTP/1.1\r\nHost: localhost:1\r\nHost: x\r\n\r\n"),
    ("evilhost", 403, b"GET / HTTP/1.1\r\nHost: evil.com\r\n\r\n"),
    ("iphost", 200, b"GET /json HTTP/1.1\r\nHost: 127.0.0.1:99\r\n\r\n"),
    ("evilhost2", 403, b"GET / HTTP/1.1\r\nHost: localhost.evil.com\r\n\r\n"),
    ("csrf1", 403, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 10\r\nOrigin: http://evil.com\r\n\r\ntitle=evil"),
    ("csrf2", 403, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 10\r\nSec-Fetch-Site: cross-site\r\n\r\ntitle=evil"),
    ("csrf3", 403, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 10\r\nSec-Fetch-Site: same-site\r\n\r\ntitle=evil"),
    ("csrf4", 403, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 10\r\nOrigin: null\r\n\r\ntitle=evil"),
    ("sameorigin", 303, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 8\r\nOrigin: http://localhost:1\r\nSec-Fetch-Site: same-origin\r\n\r\ntitle=ok"),
    ("chunked", 411, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
    ("both", 411, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
    ("twolen", 400, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello"),
    ("neglen", 400, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: -5\r\n\r\n"),
    ("biglen", 413, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 1048577\r\n\r\n"),
    ("hugelen", 400, b"POST / HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 99999999999999999999\r\n\r\n"),
    ("fold", 400, b"GET / HTTP/1.1\r\nHost: localhost:1\r\nX: a\r\n b\r\n\r\n"),
    ("spacecolon", 400, b"GET / HTTP/1.1\r\nHost: localhost:1\r\nContent-Length : 5\r\n\r\n"),
    ("barelf", 400, b"GET / HTTP/1.1\nHost: localhost\n\r\n\r\n"),
    ("nulhead", 400, b"GET / HTTP/1.1\r\nHost: localhost:1\r\nX: \0\r\n\r\n"),
    ("badpct", 400, b"GET /%zz HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("badpct2", 400, b"GET /%4 HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("overlong", 400, b"GET /%c0%af HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("nulpath", 400, b"GET /%00 HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("absurl", 400, b"GET http://evil/ HTTP/1.1\r\nHost: localhost\r\n\r\n"),
    ("http2", 400, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"),
    ("tls", 400, b"\x16\x03\x01\x02\0\x01\0\r\n\r\n"),
    ("spaces", 400, b"GET  / HTTP/1.1\r\nHost: localhost\r\n\r\n"),
    ("pipelined", 200, b"GET /json HTTP/1.1\r\nHost: localhost:1\r\n\r\nGET /err HTTP/1.1\r\nHost: localhost:1\r\n\r\n"),
    ("longerbody", 200, b"POST /echo HTTP/1.1\r\nHost: localhost:1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 3\r\n\r\nabcGET /err HTTP/1.1\r\n\r\n"),
    ("badutf", 200, b"POST /echo HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 3\r\n\r\na\xffb"),
    ("nullbody", 200, b"POST /echo HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 3\r\n\r\na\0b"),
];

/// tests/web/app.tr, serving; stopped when dropped
struct Site {
    p: std::process::Child,
    port: u16,
    log: std::sync::mpsc::Receiver<String>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.p.kill().ok();
        self.p.wait().ok();
    }
}

impl Site {
    fn open(dir: &std::path::Path, engine: &str) -> Site {
        let work = dir.join(format!("site{}", engine));
        for d in ["data", "files/sub", "secret"] {
            std::fs::create_dir_all(work.join(d)).unwrap();
        }
        std::fs::write(work.join("files/a.css"), "body{}\r\n").unwrap();
        std::fs::write(work.join("files/b.png"), (0..512_000u32).map(|i| i as u8).collect::<Vec<u8>>()).unwrap();
        std::fs::write(work.join("files/.env"), "KEY").unwrap();
        std::fs::write(work.join("secret/x"), "SECRET").unwrap();
        let app = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/web/app.tr");
        let mut c = if engine == "native" {
            let exe = dir.join(if cfg!(windows) { "app.exe" } else { "app" });
            let r = trine(&["build", app, "-o", exe.to_str().unwrap()]);
            assert!(r.0, "{}", r.2);
            Command::new(exe)
        } else {
            let mut c = Command::new(env!("CARGO_BIN_EXE_trine"));
            c.args(["run", app, engine]);
            c
        };
        c.args(["--allow-write=data", "--allow-read=files", "--allow-listen=0"]).current_dir(&work).env("TRINE_LEAKCHECK", "1");
        let mut p = c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let (send, log) = std::sync::mpsc::channel();
        let err = std::io::BufReader::new(p.stderr.take().unwrap());
        std::thread::spawn(move || {
            use std::io::BufRead;
            for l in err.lines().map_while(Result::ok) {
                send.send(l).ok();
            }
        });
        let first = log.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
        let port = first.split("127.0.0.1:").nth(1).and_then(|r| r.split(' ').next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{}: {}", engine, first));
        Site { p, port, log }
    }

    fn connect(&self) -> std::net::TcpStream {
        let s = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
        s
    }

    fn ask(&self, raw: &[u8]) -> Vec<u8> {
        use std::io::{Read, Write};
        let mut s = self.connect();
        s.write_all(raw).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        out
    }
}

/// A server gives the same bytes on every engine, refuses what it should, keeps going after a
/// handler fails, and tells the visitor nothing about why
#[test]
fn every_engine_serves_the_same_bytes() {
    let dir = std::env::temp_dir().join(format!("trine-web-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let many = |n: usize| format!("GET / HTTP/1.1\r\nHost: localhost\r\n{}\r\n", "X: a\r\n".repeat(n)).into_bytes();
    let mut requests: Vec<(&str, u32, Vec<u8>)> = REQUESTS.iter().map(|(n, s, r)| (*n, *s, r.to_vec())).collect();
    requests.push(("99 headers and the host", 200, many(99)));
    requests.push(("one header too many", 431, many(100)));
    requests.push(("long headers", 431, many(3000)));
    let mut first: Option<Vec<Vec<u8>>> = None;
    for e in if has_cc() { &["--interp", "--vm", "native"][..] } else { &["--interp", "--vm"] } {
        let site = Site::open(&dir, e);
        let got: Vec<Vec<u8>> = requests.iter().map(|r| site.ask(&r.2)).collect();
        for ((name, status, _), g) in requests.iter().zip(&got) {
            let text = String::from_utf8_lossy(g);
            assert!(text.starts_with(&format!("HTTP/1.1 {} ", status)), "{} {}: {}", e, name, text);
            assert!(!text.contains("SECRET") && !text.contains("KEY") && !text.contains("secret detail") && !text.contains("app.tr"), "{} {}: {}", e, name, text);
        }
        let logs: Vec<String> = site.log.try_iter().collect();
        assert!(logs.iter().any(|l| l == "GET /err: secret detail") && logs.iter().any(|l| l.contains("app.tr:11:49: runtime error: division by zero")), "{:?}", logs);
        let home = |i: usize| String::from_utf8_lossy(&got[requests.iter().position(|r| r.0 == ["home2", "home3"][i]).unwrap()]).into_owned();
        assert!(home(0).contains("&lt;script&gt;alert(1)&lt;/script&gt;") && !home(0).contains("<script>"), "{}", home(0));
        assert_eq!(home(0), home(1), "a failed transaction is undone");
        match &first {
            None => first = Some(got),
            Some(f) => {
                for ((name, _, _), (a, b)) in requests.iter().zip(f.iter().zip(&got)) {
                    assert!(a == b, "{} {}: {} / {}", e, name, String::from_utf8_lossy(a), String::from_utf8_lossy(b));
                }
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Visitors who say half a sentence don't hold up the others, and are shown out after ten seconds
#[test]
fn a_stalled_visitor_holds_nobody_up() {
    use std::io::{Read, Write};
    let dir = std::env::temp_dir().join(format!("trine-stall-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ask = b"GET /json HTTP/1.1\r\nHost: localhost\r\n\r\n";
    for e in if has_cc() { &["--vm", "native"][..] } else { &["--vm"] } {
        let site = Site::open(&dir, e);
        let start = std::time::Instant::now();
        let mut stalled: Vec<_> = (0..200).map(|_| site.connect()).collect();
        stalled.iter_mut().for_each(|s| s.write_all(b"GET / HT").unwrap());
        assert!(site.ask(ask).starts_with(b"HTTP/1.1 200 "));
        assert!(start.elapsed().as_secs() < 8, "{}: {:?}", e, start.elapsed());
        // a reply comes back in one piece to a visitor who speaks slowly but finishes
        let mut slow = site.connect();
        for b in ask {
            slow.write_all(&[*b]).unwrap();
        }
        let mut out = Vec::new();
        slow.read_to_end(&mut out).unwrap();
        assert!(out.ends_with(b"{\"a\":[1,null]}"));
        // the first one is shown out, without a reply
        out.clear();
        assert!(!matches!(stalled[0].read_to_end(&mut out), Ok(n) if n > 0));
        assert!((8..25).contains(&start.elapsed().as_secs()), "{}: {:?}", e, start.elapsed());
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Handlers and pages can be tested without a network, on every engine
#[test]
fn pages_are_safe_and_testable() {
    for f in [concat!(env!("CARGO_MANIFEST_DIR"), "/tests/web/pages.tr"), concat!(env!("CARGO_MANIFEST_DIR"), "/examples/tools/approvals.tr")] {
        for e in if has_cc() { &["--interp", "--vm", "--native"][..] } else { &["--interp", "--vm"] } {
            let (ok, out, err) = trine(&["test", f, e]);
            assert!(ok && !out.contains("0 passed"), "{}: {}{}", e, out, err);
        }
    }
}

/// A server listens only where it was allowed to
#[test]
fn listening_needs_permission() {
    let dir = std::env::temp_dir().join(format!("trine-listen-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.tr");
    std::fs::write(&f, "fn main(sys):\n  match listen(sys, 8080):\n    Ok(l) => print(l.network)\n    Err(e) => print(e)\n").unwrap();
    let f = f.to_str().unwrap();
    let exe = dir.join(if cfg!(windows) { "a.exe" } else { "a" });
    if has_cc() {
        assert!(trine(&["build", f, "-o", exe.to_str().unwrap()]).0);
    }
    let run = |grants: &[&str]| -> Vec<String> {
        let mut out = vec![];
        for e in ["--interp", "--vm"] {
            let r = trine(&[&["run", f, e], grants].concat());
            out.push(r.1 + &r.2);
        }
        if has_cc() {
            let o = Command::new(&exe).args(grants).output().unwrap();
            out.push(String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).replace("\r\n", "\n"));
        }
        out
    };
    for (grants, want) in [
        (&[][..], "no permission to listen on port 8080 (run with --allow-listen=8080)"),
        (&["--allow-listen=80"], "no permission to listen on port 8080 (run with --allow-listen=8080)"),
        (&["--allow-listen"], "--allow-listen: names a port, like 8080 (this computer only) or 0.0.0.0:8080 (the network)"),
        (&["--allow-listen=*:8080"], "--allow-listen=*:8080: names a port"),
        (&["--untrusted", "--allow-listen=0.0.0.0:8080"], "--untrusted refuses --allow-listen on 0.0.0.0"),
    ] {
        for o in run(grants) {
            assert!(o.starts_with(want), "{:?}: {}", grants, o);
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A program that the app starts doesn't get the server's port or its visitors' connections
#[cfg(windows)]
#[test]
fn a_started_program_does_not_hold_the_port() {
    use std::io::{BufRead, Write};
    let dir = std::env::temp_dir().join(format!("trine-hold-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.tr");
    std::fs::write(&f, "fn page(sys: Sys, req: Request) -> Result[Response, Str]:\n  let r = run(sys, [\"ping\", \"-n\", \"8\", \"127.0.0.1\"])?\n  Ok(text_response(r[1]))\n\nfn go(sys: Sys) -> Result[Unit, Str]: serve(listen(sys, 0)?, fn(req) => page(sys, req))\n\nfn main(sys): print(go(sys))\n").unwrap();
    let mut servers = vec![Command::new(env!("CARGO_BIN_EXE_trine"))];
    servers[0].args(["run", f.to_str().unwrap(), "--vm"]);
    if has_cc() {
        let exe = dir.join("a.exe");
        let r = trine(&["build", f.to_str().unwrap(), "-o", exe.to_str().unwrap()]);
        assert!(r.0, "{}", r.2);
        servers.push(Command::new(exe));
    }
    for mut c in servers {
        let mut p = c.args(["--allow-listen=0", "--allow-run=ping"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let mut first = String::new();
        std::io::BufReader::new(p.stderr.take().unwrap()).read_line(&mut first).unwrap();
        let port: u16 = first.split("127.0.0.1:").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        p.kill().unwrap();
        p.wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), std::time::Duration::from_secs(1)).is_err(), "{:?}: something still listens", c);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A git repository with a package in it, and a project that depends on it
struct PackageRepo {
    base: PathBuf,
    url: String,
}

impl PackageRepo {
    fn new(name: &str) -> PackageRepo {
        let base = std::env::temp_dir().join(format!("trine-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("pkg")).unwrap();
        std::fs::create_dir_all(base.join("app")).unwrap();
        let p = base.join("pkg").to_string_lossy().replace('\\', "/");
        let r = PackageRepo { url: if p.starts_with('/') { format!("file://{}", p) } else { format!("file:///{}", p) }, base };
        r.git(&["init", "-q"]);
        r
    }
    fn git(&self, args: &[&str]) {
        let o = Command::new("git").current_dir(self.base.join("pkg")).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    fn release(&self, tag: &str, files: &[(&str, &str)]) {
        for (f, text) in files {
            let f = self.base.join("pkg").join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        self.git(&["add", "-A", "-f", "."]);
        self.git(&["commit", "-qm", tag]);
        self.git(&["tag", tag]);
    }
    fn depend(&self, rev: &str) {
        std::fs::write(self.base.join("app/trine.toml"), format!("[package]\nname = \"app\"\n\n[dependencies]\np = {{ git = \"{}\", rev = \"{}\" }}\n", self.url, rev)).unwrap();
    }
    fn trine(&self, args: &[&str]) -> (bool, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(self.base.join("app")).args(args).env("TRINE_NO_CACHE", "1").env("TRINE_HOME", self.base.join("home")).output().unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }
}

/// A package runs only code that trine.lock's hash and `trine update`'s warning cover: a file in a
/// hidden folder, a hidden file and a file that isn't named .tr are refused, as is another
/// package's file reached by its path
#[test]
fn a_package_cannot_import_files_its_checks_skip() {
    let r = PackageRepo::new("hidden");
    std::fs::write(r.base.join("app/main.tr"), "import \"p\"\n\nfn main():\n  print(p.one())\n").unwrap();
    let helper = "pub fn one() -> Int: 1\n";
    r.release("ok", &[("lib.tr", "import \"sub/e.tr\"\n\npub fn one() -> Int: e.one()\n"), ("sub/e.tr", helper), (".x/e.tr", helper), (".e.tr", helper), ("sub/e.txt", helper), (".github/notes.md", "x")]);
    r.depend("ok");
    let (ok, out) = r.trine(&["run", "main.tr", "--vm"]);
    assert!(ok && out.ends_with("1\n"), "{}", out);
    for (tag, file) in [("folder", ".x/e.tr"), ("file", ".e.tr\" as \"e"), ("text", "sub/e.txt"), ("around", "sub/../.x/e.tr")] {
        let import = if file == ".e.tr\" as \"e" { "import \".e.tr\" as e".to_string() } else { format!("import \"{}\"", file) };
        r.release(tag, &[("lib.tr", &format!("{}\n\npub fn one() -> Int: e.one()\n", import))]);
        r.depend(tag);
        let (ok, out) = r.trine(&["run", "main.tr", "--vm"]);
        assert!(!ok && out.contains("a package can only import its own .tr files that aren't hidden"), "{}: {}", tag, out);
    }
    // a project's own files are its own business
    std::fs::create_dir_all(r.base.join("app/.mine")).unwrap();
    std::fs::write(r.base.join("app/.mine/e.tr"), helper).unwrap();
    std::fs::write(r.base.join("app/own.tr"), "import \".mine/e.tr\"\n\nfn main():\n  print(e.one())\n").unwrap();
    let (ok, out) = r.trine(&["run", "own.tr", "--vm"]);
    assert!(ok && out == "1\n", "{}", out);
    std::fs::remove_dir_all(&r.base).ok();
}

/// `trine update` changes trine.lock only when every package could be fetched
#[test]
fn a_failed_update_leaves_the_lock_file_alone() {
    let r = PackageRepo::new("badupdate");
    r.release("v1", &[("lib.tr", "pub fn one() -> Int: 1\n")]);
    r.depend("v1");
    let (ok, out) = r.trine(&["update"]);
    assert!(ok, "{}", out);
    let lock = r.base.join("app/trine.lock");
    let before = std::fs::read_to_string(&lock).unwrap();
    assert!(before.contains("commit = "), "{}", before);
    std::fs::rename(r.base.join("pkg"), r.base.join("gone")).unwrap();
    let (ok, out) = r.trine(&["update"]);
    assert!(!ok && out.contains("can't fetch"), "{}", out);
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), before);
    // a first update that fails leaves no lock file
    std::fs::remove_file(&lock).unwrap();
    assert!(!r.trine(&["update"]).0);
    assert!(!lock.exists());
    std::fs::rename(r.base.join("gone"), r.base.join("pkg")).unwrap();
    assert!(r.trine(&["update"]).0);
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), before);
    std::fs::remove_dir_all(&r.base).ok();
}

/// An error's column counts characters and a fix works on bytes: text before it that isn't
/// English neither hides the fix nor stops the tools
#[test]
fn fixes_after_text_that_is_not_english() {
    let f = std::env::temp_dir().join(format!("trine-uni-{}.tr", std::process::id()));
    let p = f.to_str().unwrap();
    for text in ["é", "éé", "漢", "漢字漢字", "🎉🎉🎉", "plain"] {
        let src = |name: &str| format!("fn main():\n  let name = \"x\"\n  print(\"{}\" + {})\n", text, name);
        std::fs::write(&f, src("nme")).unwrap();
        let (ok, out, err) = trine(&["check", p, "--json"]);
        assert!(!ok && format!("{}{}", out, err).contains("rename `nme` to `name`"), "{}: {}{}", text, out, err);
        let (_, out, err) = trine(&["fix", p, "--apply"]);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), src("name"), "{}: {}{}", text, out, err);
    }
    // the fixes that look at what is inside the brackets at the error
    std::fs::write(&f, "type P = P(a: Int, b: Int)\n\nfn main():\n  print(\"漢字漢字漢字\", P(a: 1))\n").unwrap();
    let (_, out, err) = trine(&["check", p, "--json"]);
    assert!(!format!("{}{}", out, err).contains("panicked"), "{}{}", out, err);
    std::fs::remove_file(&f).ok();
}

/// A cached native run, like the other engines: it ends when nobody reads its output, and its
/// error output is shown as it is written
#[test]
fn a_cached_run_streams_and_ends_with_its_reader() {
    use std::io::{BufRead, Read, Write};
    if !has_cc() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-pipe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let start = |sub: &str, src: &str| {
        let d = dir.join(sub);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("p.tr"), src).unwrap();
        let (code, _, err) = trine_cached(&d, "p.tr");
        assert!(code == 0 || sub == "err", "{}", err);
        wait_for_cache(&d);
        Command::new(env!("CARGO_BIN_EXE_trine")).current_dir(&d).args(["run", "p.tr"]).env("TRINE_RUN_VERBOSE", "1").env("TRINE_HOME", d.join("trine-home")).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap()
    };
    let mut c = start("big", "fn main():\n  for i in range(400000):\n    print(i)\n");
    let mut out = std::io::BufReader::new(c.stdout.take().unwrap());
    let mut first = String::new();
    out.read_line(&mut first).unwrap();
    assert_eq!(first.trim(), "0");
    drop(out);
    let t = std::time::Instant::now();
    while c.try_wait().unwrap().is_none() {
        if t.elapsed().as_secs() > 20 {
            c.kill().unwrap();
            panic!("the run went on after its output was closed");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // "asking" must arrive while the program waits for its input
    let src = "fn main(sys: Sys):\n  eprint(\"asking\")\n  print(read_line(sys))\n  eprint(\"x:1:1: runtime error: made up\")\n  eprint(\"after\")\n  let xs = [1]\n  print(xs[len(args(sys)) + 3])\n";
    let mut c = start("err", src);
    let mut err = std::io::BufReader::new(c.stderr.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut all = String::new();
        loop {
            let mut l = String::new();
            if err.read_line(&mut l).unwrap_or(0) == 0 {
                return all;
            }
            if l.trim() == "asking" {
                tx.send(()).ok();
            }
            all += &l;
        }
    });
    let asked = rx.recv_timeout(std::time::Duration::from_secs(20)).is_ok();
    c.stdin.take().unwrap().write_all(b"hi\n").unwrap();
    let mut out = String::new();
    c.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    let all = reader.join().unwrap().replace("\r\n", "\n");
    c.wait().unwrap();
    assert!(all.contains("cached native build"), "not the cached run: {}", all);
    assert!(asked, "the message came only at the end:\n{}", all);
    assert_eq!(out.trim(), "Some(hi)".replace("hi", "\"hi\"").as_str());
    let at = |s: &str| all.find(s).unwrap_or_else(|| panic!("no {:?} in {}", s, all));
    assert!(at("asking") < at("made up") && at("made up") < at("after") && at("after") < at("p.tr:7:"), "{}", all);
    assert!(all.contains("   7 |   print(xs["), "the runtime error is shown with its line: {}", all);
    std::fs::remove_dir_all(&dir).ok();
}

/// A build of `src` and how to run it on each engine: (engine, command)
fn engine_commands(dir: &Path, src: &str) -> Vec<(&'static str, Command)> {
    std::fs::create_dir_all(dir).unwrap();
    let f = dir.join("p.tr");
    std::fs::write(&f, src).unwrap();
    let mut all = vec![];
    for engine in ["--interp", "--vm"] {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trine"));
        c.arg("run").arg(&f).arg(engine);
        all.push((engine, c));
    }
    if has_cc() {
        let exe = dir.join("p.exe");
        let (ok, _, err) = trine(&["build", f.to_str().unwrap(), "-o", exe.to_str().unwrap()]);
        assert!(ok, "{}", err);
        all.push(("native", Command::new(exe)));
    }
    for (_, c) in &mut all {
        c.current_dir(dir).env("TRINE_NO_CACHE", "1");
    }
    all
}

/// Replies that have no body whatever their headers say, and an IPv6 address without a port
#[test]
fn http_replies_without_a_body_and_ipv6_addresses() {
    use std::io::{BufRead, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(s) = s else { return };
            let mut r = std::io::BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).ok();
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
            }
            let status = if first.contains("/204") { "204 No Content" } else if first.contains("/304") { "304 Not Modified" } else { "200 OK" };
            let how = if first.contains("/len") { "Content-Length: 9" } else { "Transfer-Encoding: chunked" };
            let mut s = s;
            s.write_all(format!("HTTP/1.1 {}\r\n{}\r\n\r\n{}", status, how, if first.contains("/body") { "3\r\nabc\r\n0\r\n\r\n" } else { "" }).as_bytes()).ok();
            s.shutdown(std::net::Shutdown::Write).ok();
            s.read(&mut [0u8; 16]).ok();
        }
    });
    let dir = std::env::temp_dir().join(format!("trine-nobody-{}", std::process::id()));
    let src = "fn show(sys: Sys, method: Str, url: Str):\n  match http(sys, method, url, {}, \"\"):\n    Ok((st, hs, body)) => print(method, st, \"[\" + body + \"]\")\n    Err(e) => print(method, e)\n\nfn main(sys: Sys):\n  let base = \"http://127.0.0.1:\" + args(sys)[0]\n  show(sys, \"HEAD\", base + \"/a\")\n  show(sys, \"HEAD\", base + \"/len\")\n  show(sys, \"GET\", base + \"/204\")\n  show(sys, \"GET\", base + \"/304\")\n  show(sys, \"GET\", base + \"/body\")\n  show(sys, \"GET\", \"http://[::1]/\")\n  show(sys, \"GET\", \"http://[::1]:81/\")\n  show(sys, \"GET\", \"https://[fe80::2]/\")\n  show(sys, \"GET\", \"http://[::1]x:80/\")\n  show(sys, \"GET\", \"http://[::1/\")\n";
    let src = src.replace("print(method, st, \"[\" + body + \"]\")", "print(method + \" \" + str(st) + \" [\" + body + \"]\")").replace("print(method, e)", "print(method + \" \" + e)");
    let want = "HEAD 200 []\nHEAD 200 []\nGET 204 []\nGET 304 []\nGET 200 [abc]\n\
        GET no permission to connect to ::1:80 (run with --allow-net=::1)\nGET no permission to connect to ::1:81 (run with --allow-net=::1)\n\
        GET no permission to connect to fe80::2:443 (run with --allow-net=fe80::2)\n\
        GET 'http://[::1]x:80/' is not an http:// or https:// URL\nGET 'http://[::1/' is not an http:// or https:// URL\n";
    for (engine, mut c) in engine_commands(&dir, &src) {
        let o = c.args(["--allow-net=127.0.0.1", "--", &port.to_string()]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n"), want, "{}: {}", engine, String::from_utf8_lossy(&o.stderr));
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `--max-time` ends a Python script the program started, too
#[test]
fn a_time_limit_stops_python() {
    if Command::new("python3").arg("-c").arg("pass").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("python3 not available: skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("trine-pytime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let src = "fn main(sys: Sys):\n  match dir(sys, \".\"):\n    Err(e) => print(e)\n    Ok(d) =>\n      match python(d, \"s.py\"):\n        Err(e) => print(e)\n        Ok(py) => print(py_call(py, \"work\", \"[]\"))\n";
    let mut runs = vec![];
    for (engine, mut c) in engine_commands(&dir, src) {
        // each engine's script works in a folder of its own
        let d = dir.join(engine.trim_start_matches('-'));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("s.py"), "import time, pathlib\nhere = pathlib.Path(__file__).parent\ndef work():\n    (here / 'started').write_text('x')\n    end = time.time() + 8\n    while time.time() < end: pass\n    (here / 'finished').write_text('x')\n    return 1\n").unwrap();
        let o = c.current_dir(&d).args(["--allow-python", "--allow-read=.", "--max-time=4"]).output().unwrap();
        assert!(String::from_utf8_lossy(&o.stderr).contains("time limit reached"), "{}: {}{}", engine, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        runs.push((engine, d));
    }
    std::thread::sleep(std::time::Duration::from_secs(8));
    for (engine, d) in runs {
        assert!(d.join("started").exists(), "{}: the script never ran", engine);
        assert!(!d.join("finished").exists(), "{}: the script went on after the time limit", engine);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Text that isn't English reaches other programs, files, folders, arguments and environment
/// variables unchanged on every engine (Windows has its own encoding for all of these)
#[test]
fn text_that_is_not_english_reaches_the_system() {
    let dir = std::env::temp_dir().join(format!("trine-wide-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("données")).unwrap();
    std::fs::write(dir.join("données/é漢.txt"), "inside").unwrap();
    std::fs::write(dir.join("données/é漢.py"), "def up(x):\n    return x.upper()\n").unwrap();
    let src = "fn main(sys: Sys):\n  let a = args(sys)\n  if len(a) == 1:\n    print(\"child got \" + a[0])\n  else:\n    print(a)\n    print(run(sys, [a[0], \"--\", \"hé漢🎉 \\\"q\\\" z\"]))\n    print(run(sys, [\"no-such-é\"]))\n    print(env(sys, \"TRINE_UNI\"))\n    match dir(sys, \"données\"):\n      Err(e) => print(e)\n      Ok(d) =>\n        print(read_file(d, \"é漢.txt\"))\n        print(write_file(d, \"ü漢.txt\", \"new\"))\n        print(append_file(d, \"ü漢.txt\", \" more\"))\n        print(read_file(d, \"ü漢.txt\"))\n        print(list_dir(d))\n        match python(d, \"é漢.py\"):\n          Err(e) => print(e)\n          Ok(py) => print(py_call(py, \"up\", \"[\\\"é\\\"]\"))\n";
    if !has_cc() {
        return;
    }
    let has_python = Command::new("python3").arg("-c").arg("pass").output().map_or(false, |o| o.status.success());
    let mut seen: Vec<(&str, String)> = vec![];
    for (engine, mut c) in engine_commands(&dir, src) {
        std::fs::remove_file(dir.join("données/ü漢.txt")).ok();
        // the child is the built program itself, at a path that isn't English either
        let child = dir.join("données").join("child-é.exe");
        if !child.exists() {
            std::fs::copy(dir.join("p.exe"), &child).unwrap();
        }
        let o = c.env("TRINE_UNI", "é漢").env("PYTHONDONTWRITEBYTECODE", "1").args(["--allow-read=données", "--allow-write=données", "--allow-env=TRINE_UNI", "--allow-run", "--allow-python", "--"]).arg(&child).arg("é漢").output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n");
        for part in ["child got hé漢🎉 ", "can't run 'no-such-é'", "Ok(\"é漢\")", "Ok(\"inside\")", "Ok(\"new more\")", "\"ü漢.txt\""] {
            assert!(out.contains(part), "{}: no {} in\n{}{}", engine, part, out, String::from_utf8_lossy(&o.stderr));
        }
        assert!(!has_python || out.contains("É") || out.contains("u00c9"), "{}: {}{}", engine, out, String::from_utf8_lossy(&o.stderr));
        seen.push((engine, out));
    }
    for (engine, out) in &seen {
        assert_eq!(out, &seen[0].1, "{}", engine);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Trine's text is UTF-8 and Windows' `...A` functions read the user's code page, so the native
/// runtime calls only the `...W` ones (rt_widen, rt_narrow); and a name that isn't written out goes
/// through rt_getenv_text, never getenv or fopen
#[test]
fn the_runtime_never_uses_the_code_page() {
    let mut bad = vec![];
    for f in std::fs::read_dir(root().join("runtime")).unwrap() {
        let f = f.unwrap().path();
        for (n, line) in std::fs::read_to_string(&f).unwrap().lines().enumerate() {
            for (at, _) in line.match_indices('(') {
                let name: String = line[..at].chars().rev().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
                let ansi = name.len() > 3 && name.ends_with('A') && name.as_bytes()[name.len() - 2].is_ascii_lowercase();
                let by_name = ["getenv", "fopen"].contains(&name.as_str()) && !line[at + 1..].starts_with('"') && !line.contains("strdup");
                if ansi || by_name {
                    bad.push(format!("{}:{}: {}", f.file_name().unwrap().to_string_lossy(), n + 1, line.trim()));
                }
            }
        }
    }
    // (the POSIX half of rt_getenv_text)
    bad.retain(|l| !l.ends_with("const char *v = getenv(name);"));
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
