#!/usr/bin/env python3
"""Run a WASI program (`trine build --target wasm32-wasi`) with wasmtime's Python API.

Usage: python3 tools/wasi_run.py prog.wasm [--dir HOST[::GUEST]]... [-- program args...]

stdin, stdout and stderr are the terminal's; the exit status is the program's. Directories are
visible only when given with --dir (WASI's own capability model, matching Trine's grants: a
program run with --allow-read=data needs `--dir data` here too). Environment variables named in
--env NAME are passed through.
"""
import os, sys

import wasmtime


def main():
    argv = sys.argv[1:]
    if not argv:
        sys.exit(__doc__)
    wasm, rest = argv[0], argv[1:]
    prog_args, dirs, envs = [], [], []
    i = 0
    while i < len(rest):
        a = rest[i]
        if a == "--":
            prog_args += rest[i + 1:]
            break
        if a == "--dir":
            dirs.append(rest[i + 1]); i += 2; continue
        if a == "--env":
            envs.append(rest[i + 1]); i += 2; continue
        prog_args.append(a)
        i += 1
    cfg = wasmtime.Config()
    engine = wasmtime.Engine(cfg)
    store = wasmtime.Store(engine)
    wasi = wasmtime.WasiConfig()
    wasi.argv = [os.path.basename(wasm)] + prog_args
    wasi.inherit_stdin()
    wasi.inherit_stdout()
    wasi.inherit_stderr()
    for d in dirs:
        host, _, guest = d.partition("::")
        wasi.preopen_dir(host, guest or host)
    wasi.env = [(n, os.environ[n]) for n in envs if n in os.environ]
    store.set_wasi(wasi)
    linker = wasmtime.Linker(engine)
    linker.define_wasi()
    module = wasmtime.Module.from_file(engine, wasm)
    inst = linker.instantiate(store, module)
    try:
        inst.exports(store)["_start"](store)
    except wasmtime.ExitTrap as e:
        sys.stdout.flush()
        os._exit(e.code)
    except wasmtime.Trap as e:
        sys.stdout.flush()
        msg = str(e).splitlines()[0] if str(e) else "trap"
        sys.stderr.write("wasm trap: %s\n" % msg)
        os._exit(134)
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
