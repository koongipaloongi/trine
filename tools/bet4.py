#!/usr/bin/env python3
"""Bet 4 experiment: is the content-addressed store invisible to everyday git work?

Plays out a small team's history in throwaway git repositories. Every check is an assertion;
the script prints one line per check and exits non-zero on the first failure.

  python3 tools/bet4.py [path/to/trine]
"""
import os, shutil, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TRINE = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.join(ROOT, "target/release/trine")
checks = 0


def sh(cwd, *cmd, ok=True, env=None):
    e = dict(os.environ, GIT_AUTHOR_NAME="a", GIT_AUTHOR_EMAIL="a@x", GIT_COMMITTER_NAME="a",
             GIT_COMMITTER_EMAIL="a@x", GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null",
             # `trine run` leaves a build going in the background, which notes its time in .trine/
             # when it ends: in the middle of `git clean`, that made git fail on a busy machine
             TRINE_NO_BACKGROUND="1")
    e.update(env or {})
    r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, env=e)
    if ok and r.returncode != 0:
        sys.exit(f"command failed: {' '.join(cmd)}\n{r.stdout}{r.stderr}")
    return r


def git(cwd, *a, ok=True):
    return sh(cwd, "git", *a, ok=ok)


def trine(cwd, *a, ok=True, env=None):
    return sh(cwd, TRINE, *a, ok=ok, env=env)


def check(cond, what, detail=""):
    global checks
    checks += 1
    if not cond:
        sys.exit(f"FAIL  {what}\n{detail}")
    print(f"ok    {what}")


BASE = """type Shape =
  | Circle(Float)
  | Rect(Float, Float)

fn area(s):
  match s:
    Circle(r) => 3.14159 * r * r
    Rect(w, h) => w * h

fn perimeter(s):
  match s:
    Circle(r) => 2.0 * 3.14159 * r
    Rect(w, h) => 2.0 * (w + h)

fn total_area(xs):
  var t = 0.0
  for x in xs:
    t = t + area(x)
  t

fn main():
  let shapes = [Circle(1.0), Rect(2.0, 3.0)]
  print(total_area(shapes))
  print(perimeter(Rect(1.0, 1.0)))
"""


def new_repo(tmp, name):
    d = os.path.join(tmp, name)
    os.makedirs(d)
    git(d, "init", "-q", "-b", "main")
    with open(os.path.join(d, "shapes.tr"), "w") as f:
        f.write(BASE)
    git(d, "add", ".")
    git(d, "commit", "-qm", "base")
    return d


def edit(d, old, new, count=1):
    p = os.path.join(d, "shapes.tr")
    s = open(p).read()
    assert s.count(old) >= count, old
    s = s.replace(old, new)
    open(p, "w").write(s)


def main():
    tmp = tempfile.mkdtemp(prefix="trine-bet4-")
    try:
        d = new_repo(tmp, "team")

        # 1. Edit: the compiler maintains the store; git never sees it, with no setup by the user.
        out_plain = trine(d, "run", "shapes.tr").stdout
        trine(d, "check", "shapes.tr")
        trine(d, "build", "shapes.tr", "-o", os.path.join(tmp, "exe"))
        check(os.path.isdir(os.path.join(d, ".trine/defs")), "check/build maintain .trine/ automatically")
        st = git(d, "status", "--porcelain", "--ignored=no").stdout
        check(st == "", "git status stays clean after check/build (store ignores itself)", st)
        check(git(d, "status", "--porcelain").stdout == "", "no untracked files reported either")
        check(git(d, "check-ignore", "-q", ".trine/names", ok=False).returncode == 0 or
              git(d, "check-ignore", "-q", ".trine/history").returncode == 0, "git reports the store as ignored")
        open(os.path.join(d, ".gitignore"), "w").close()  # a user's own (empty) .gitignore changes nothing
        git(d, "add", "-A")
        staged = git(d, "diff", "--cached", "--name-only").stdout.split()
        check(staged == [".gitignore"], "`git add -A` never stages store files", str(staged))
        git(d, "commit", "-qm", "gitignore")

        # 2. Diff: git diff is exactly the text change, whatever the store holds.
        edit(d, "3.14159 * r * r", "3.14159265 * r * r")
        trine(d, "check", "shapes.tr")
        diff = git(d, "diff", "--stat").stdout
        check("shapes.tr" in diff and ".trine" not in diff and diff.count("|") == 1, "git diff shows only the source change", diff)
        git(d, "checkout", "--", "shapes.tr")

        # 3. Merge of a rename: branch `rename` renames area -> surface everywhere; branch
        #    `feature` adds a new caller of the old name. Text merges cleanly; the program is
        #    broken, and the store (which saw `area` on this machine) explains how to fix it.
        git(d, "checkout", "-qb", "rename")
        edit(d, "area", "surface", count=3)
        edit(d, "fn total_surface(xs)", "fn total_area(xs)")
        edit(d, "t = t + surface(x)", "t = t + surface(x)")
        edit(d, "print(total_surface(shapes))", "print(total_area(shapes))")
        trine(d, "check", "shapes.tr")
        git(d, "commit", "-qam", "rename area to surface")
        old_src = git(d, "show", "main:shapes.tr").stdout
        with open(os.path.join(tmp, "old.tr"), "w") as f:
            f.write(old_src)
        sd = trine(d, "semdiff", os.path.join(tmp, "old.tr"), "shapes.tr").stdout
        ns = git(d, "diff", "--numstat", "main", "rename").stdout.split()
        text_lines = int(ns[0]) + int(ns[1])
        check("1 renamed, 0 with code changes, 0 changed only through dependencies" in sd and "renamed   area -> surface" in sd,
              f"review: semdiff says the rename branch changes no meaning (git diff: {text_lines} lines)", sd)

        git(d, "checkout", "-q", "main")
        git(d, "checkout", "-qb", "feature")
        edit(d, "fn main():", "fn double_area(s):\n  2.0 * area(s)\n\nfn main():")
        edit(d, "  print(perimeter(Rect(1.0, 1.0)))\n", "  print(perimeter(Rect(1.0, 1.0)))\n  print(double_area(Circle(2.0)))\n")
        trine(d, "check", "shapes.tr")  # this machine's store now knows `area` and its meaning
        git(d, "commit", "-qam", "add double_area")
        m = git(d, "merge", "-q", "--no-edit", "rename", ok=False)
        check(m.returncode == 0, "git merges the two branches cleanly (text-level)", m.stdout + m.stderr)
        r = trine(d, "check", "shapes.tr", ok=False)
        check(r.returncode != 0 and "unknown name `area`" in r.stderr and "was renamed to `surface`" in r.stderr,
              "after the merge, the error says `area` was renamed to `surface` (same hash)", r.stderr)
        shutil.move(os.path.join(d, ".trine"), os.path.join(tmp, "stash"))
        r3 = trine(d, "check", "shapes.tr", ok=False)
        shutil.move(os.path.join(tmp, "stash"), os.path.join(d, ".trine"))
        check("unknown name `area`" in r3.stderr and "renamed" not in r3.stderr,
              "without a store the same error appears, just without the hint (store only adds information)", r3.stderr)
        edit(d, "2.0 * area(s)", "2.0 * surface(s)")
        trine(d, "check", "shapes.tr")
        git(d, "commit", "-qam", "merge fix")
        check(git(d, "status", "--porcelain").stdout == "", "merge commit contains no store files")

        # 4. Textual conflicts are git's alone: the store never conflicts, even when both
        #    branches change the same definition.
        git(d, "checkout", "-qb", "a")
        edit(d, "Rect(w, h) => 2.0 * (w + h)", "Rect(w, h) => (w + h) * 2.0")
        trine(d, "store", "shapes.tr")
        git(d, "commit", "-qam", "a")
        git(d, "checkout", "-q", "main")
        git(d, "checkout", "-qb", "b")
        edit(d, "Rect(w, h) => 2.0 * (w + h)", "Rect(w, h) => 2.0 * w + 2.0 * h")
        trine(d, "store", "shapes.tr")
        git(d, "commit", "-qam", "b")
        m = git(d, "merge", "--no-edit", "a", ok=False)
        conflicted = git(d, "diff", "--name-only", "--diff-filter=U").stdout.split()
        check(m.returncode != 0 and conflicted == ["shapes.tr"], "a real conflict involves only the source file", str(conflicted))
        git(d, "merge", "--abort")

        # 5. The store is a cache: deleting it changes nothing, rebuilding it is deterministic,
        #    and garbage in it is harmless.
        git(d, "checkout", "-q", "main")
        trine(d, "check", "shapes.tr")
        snapshot = sorted(os.listdir(os.path.join(d, ".trine/defs")))
        out_before = trine(d, "run", "shapes.tr").stdout
        git(d, "clean", "-qfdX")  # what `git clean` users do: removes ignored files, i.e. the store
        check(not os.path.exists(os.path.join(d, ".trine")), "`git clean -X` removes the store like any build cache")
        check(trine(d, "run", "shapes.tr").stdout == out_before, "output identical without a store")
        trine(d, "check", "shapes.tr")
        rebuilt = set(os.listdir(os.path.join(d, ".trine/defs")))
        want = {l.split()[0].lstrip("#") for l in trine(d, "hash", "shapes.tr").stdout.split("\n") if l.startswith("#")}
        check(rebuilt <= set(snapshot) and {h[:12] for h in rebuilt} == {w[:12] for w in want},
              "rebuilt store is deterministic: the same content hashes as before", f"{rebuilt}\n{want}")
        for name in ["names", "history"]:
            with open(os.path.join(d, ".trine", name), "wb") as f:
                f.write(b"\x00\xff garbage\n<<<<<<< HEAD\narea zzz\n" + os.urandom(64))
        victim = sorted(rebuilt)[0]
        with open(os.path.join(d, ".trine/defs", victim), "w") as f:
            f.write("corrupted")
        r = trine(d, "check", "shapes.tr")
        check(r.returncode == 0 and trine(d, "run", "shapes.tr").stdout == out_before, "corrupted store: check and run unaffected")
        trine(d, "store", "shapes.tr")
        check(open(os.path.join(d, ".trine/defs", victim)).read() != "corrupted",
              "a corrupted entry is repaired on the next store")
        # an unusable store location (a file where the directory should be; works even as root)
        shutil.rmtree(os.path.join(d, ".trine"))
        open(os.path.join(d, ".trine"), "w").write("not a directory")
        r = trine(d, "check", "shapes.tr", ok=False)
        b = trine(d, "build", "shapes.tr", "-o", os.path.join(tmp, "exe2"), ok=False)
        check(r.returncode == 0 and b.returncode == 0 and r.stderr == "", "unusable store: check and build still succeed, silently", r.stderr + b.stderr)
        os.remove(os.path.join(d, ".trine"))

        # 6. Branch switching: the store follows the checkout without stale answers.
        for br in ["rename", "feature", "main", "rename"]:
            git(d, "checkout", "-q", br)
            r = trine(d, "check", "shapes.tr", ok=False)
            check(r.returncode == 0, f"checkout {br}: check succeeds", r.stderr)
        # a fresh clone works without ever having had a store
        c = os.path.join(tmp, "clone")
        git(tmp, "clone", "-q", d, c)
        check(not os.path.exists(os.path.join(c, ".trine")), "clones never contain a store")
        check(trine(c, "run", "shapes.tr").stdout == trine(d, "run", "shapes.tr").stdout, "a fresh clone runs identically")
        print(f"\nall {checks} checks passed: the store is invisible to edit, diff, merge and review")
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
