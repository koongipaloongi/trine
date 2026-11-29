// A minimal WASI (preview 1) host for the Trine playground: the compiler (trine.wasm, built with
// `cargo build --target wasm32-wasip1`) runs in the browser, or in Node for testing.
//
// What it provides: arguments and environment, stdout/stderr captured as text, an in-memory
// directory preopened as "/" holding the program's files, a clock and randomness. Everything
// else answers ENOSYS (52) or EBADF (8), which the compiler handles as ordinary I/O errors.

export function runWasi(module, { args = [], env = {}, files = {}, stdin = "" } = {}) {
  const ENC = new TextEncoder(), DEC = new TextDecoder();
  const out = [], err = [];
  let memory;
  const view = () => new DataView(memory.buffer);
  const bytes = () => new Uint8Array(memory.buffer);
  // the file system: path -> Uint8Array; directories are implied by paths
  const fs = new Map(Object.entries(files).map(([p, t]) => [p.replace(/^\/+/, ""), typeof t === "string" ? ENC.encode(t) : t]));
  const stdinBytes = ENC.encode(stdin);
  let stdinPos = 0;
  // open file descriptors: 3 = the preopened root directory
  const fds = new Map([[3, { dir: "" }]]);
  let nextFd = 4;
  const isDir = (p) => p === "" || [...fs.keys()].some((k) => k.startsWith(p + "/"));
  const norm = (base, rel) => {
    const parts = (base ? base + "/" + rel : rel).split("/");
    const outp = [];
    for (const s of parts) {
      if (s === "" || s === ".") continue;
      if (s === "..") { if (!outp.length) return null; outp.pop(); } else outp.push(s);
    }
    return outp.join("/");
  };
  const str = (ptr, len) => DEC.decode(bytes().subarray(ptr, ptr + len));
  const writeU64 = (ptr, v) => view().setBigUint64(ptr, BigInt(v), true);
  const filestat = (ptr, size, dir) => {
    const b = bytes(); b.fill(0, ptr, ptr + 64);
    view().setUint8(ptr + 16, dir ? 3 : 4); // filetype: directory / regular file
    writeU64(ptr + 24, 1); // nlink
    writeU64(ptr + 32, size);
  };
  class Exit { constructor(code) { this.code = code; } }

  const wasi = {
    args_sizes_get(argc, bufSize) {
      const all = ["trine", ...args];
      view().setUint32(argc, all.length, true);
      view().setUint32(bufSize, all.reduce((n, a) => n + ENC.encode(a).length + 1, 0), true);
      return 0;
    },
    args_get(argv, buf) {
      let p = buf;
      ["trine", ...args].forEach((a, i) => {
        const e = ENC.encode(a);
        view().setUint32(argv + 4 * i, p, true);
        bytes().set(e, p); bytes()[p + e.length] = 0; p += e.length + 1;
      });
      return 0;
    },
    environ_sizes_get(count, bufSize) {
      const all = Object.entries(env).map(([k, v]) => `${k}=${v}`);
      view().setUint32(count, all.length, true);
      view().setUint32(bufSize, all.reduce((n, a) => n + ENC.encode(a).length + 1, 0), true);
      return 0;
    },
    environ_get(environ, buf) {
      let p = buf;
      Object.entries(env).map(([k, v]) => `${k}=${v}`).forEach((a, i) => {
        const e = ENC.encode(a);
        view().setUint32(environ + 4 * i, p, true);
        bytes().set(e, p); bytes()[p + e.length] = 0; p += e.length + 1;
      });
      return 0;
    },
    fd_write(fd, iovs, iovsLen, nwritten) {
      let n = 0;
      for (let i = 0; i < iovsLen; i++) {
        const ptr = view().getUint32(iovs + 8 * i, true), len = view().getUint32(iovs + 8 * i + 4, true);
        const chunk = bytes().slice(ptr, ptr + len);
        if (fd === 1) out.push(chunk); else if (fd === 2) err.push(chunk);
        else {
          const f = fds.get(fd);
          if (!f || f.dir !== undefined) return 8;
          const old = fs.get(f.path) || new Uint8Array(0);
          const grown = new Uint8Array(old.length + chunk.length); grown.set(old); grown.set(chunk, old.length);
          fs.set(f.path, grown);
        }
        n += len;
      }
      view().setUint32(nwritten, n, true);
      return 0;
    },
    fd_read(fd, iovs, iovsLen, nread) {
      let n = 0;
      for (let i = 0; i < iovsLen; i++) {
        const ptr = view().getUint32(iovs + 8 * i, true), len = view().getUint32(iovs + 8 * i + 4, true);
        let src, pos;
        if (fd === 0) { src = stdinBytes; pos = stdinPos; }
        else { const f = fds.get(fd); if (!f || f.dir !== undefined) return 8; src = fs.get(f.path); pos = f.pos; }
        const k = Math.max(0, Math.min(len, src.length - pos));
        bytes().set(src.subarray(pos, pos + k), ptr);
        if (fd === 0) stdinPos += k; else fds.get(fd).pos += k;
        n += k;
        if (k < len) break;
      }
      view().setUint32(nread, n, true);
      return 0;
    },
    fd_close(fd) { fds.delete(fd); return 0; },
    fd_seek(fd, offset, whence, newOffset) {
      const f = fds.get(fd); if (!f || f.dir !== undefined) return 8;
      const size = (fs.get(f.path) || []).length;
      const o = Number(offset);
      f.pos = whence === 0 ? o : whence === 1 ? f.pos + o : size + o;
      writeU64(newOffset, f.pos);
      return 0;
    },
    fd_tell(fd, ptr) { const f = fds.get(fd); if (!f) return 8; writeU64(ptr, f.pos || 0); return 0; },
    fd_fdstat_get(fd, ptr) {
      bytes().fill(0, ptr, ptr + 24);
      const f = fds.get(fd);
      view().setUint8(ptr, fd <= 2 ? 2 : f && f.dir !== undefined ? 3 : 4); // character device / directory / file
      writeU64(ptr + 8, 0xffffffffn); writeU64(ptr + 16, 0xffffffffn); // rights
      return fd <= 2 || f ? 0 : 8;
    },
    fd_fdstat_set_flags() { return 0; },
    fd_filestat_get(fd, ptr) {
      if (fd <= 2) { filestat(ptr, 0, false); view().setUint8(ptr + 16, 2); return 0; }
      const f = fds.get(fd); if (!f) return 8;
      if (f.dir !== undefined) filestat(ptr, 0, true); else filestat(ptr, (fs.get(f.path) || []).length, false);
      return 0;
    },
    fd_prestat_get(fd, ptr) {
      if (fd !== 3) return 8;
      view().setUint32(ptr, 0, true); view().setUint32(ptr + 4, 1, true); // a directory named "/"
      return 0;
    },
    fd_prestat_dir_name(fd, ptr, len) { if (fd !== 3) return 8; bytes()[ptr] = 47; return 0; },
    path_open(dirfd, dirflags, pathPtr, pathLen, oflags, rightsBase, rightsInh, fdflags, fdOut) {
      const d = fds.get(dirfd); if (!d || d.dir === undefined) return 8;
      const p = norm(d.dir, str(pathPtr, pathLen)); if (p === null) return 76; // ENOTCAPABLE
      const create = oflags & 1, directory = oflags & 2, excl = oflags & 4, trunc = oflags & 8;
      if (isDir(p)) { if (!directory && (create || trunc)) return 31; fds.set(nextFd, { dir: p }); }
      else {
        if (directory) return 54; // ENOTDIR
        if (!fs.has(p)) { if (!create) return 44; fs.set(p, new Uint8Array(0)); }
        else if (excl) return 20;
        if (trunc) fs.set(p, new Uint8Array(0));
        fds.set(nextFd, { path: p, pos: 0 });
      }
      view().setUint32(fdOut, nextFd++, true);
      return 0;
    },
    path_filestat_get(dirfd, flags, pathPtr, pathLen, ptr) {
      const d = fds.get(dirfd); if (!d || d.dir === undefined) return 8;
      const p = norm(d.dir, str(pathPtr, pathLen)); if (p === null) return 76;
      if (isDir(p)) { filestat(ptr, 0, true); return 0; }
      if (!fs.has(p)) return 44; // ENOENT
      filestat(ptr, fs.get(p).length, false);
      return 0;
    },
    path_readlink() { return 28; }, // EINVAL: nothing is a link
    fd_readdir(fd, buf, bufLen, cookie, used) {
      const d = fds.get(fd); if (!d || d.dir === undefined) return 8;
      const pre = d.dir ? d.dir + "/" : "";
      const names = [...new Set([...fs.keys()].filter((k) => k.startsWith(pre)).map((k) => k.slice(pre.length).split("/")[0]))].sort();
      let p = buf, end = buf + bufLen;
      for (let i = Number(cookie); i < names.length && p < end; i++) {
        const e = ENC.encode(names[i]);
        const ent = new Uint8Array(24 + e.length);
        const dv = new DataView(ent.buffer);
        dv.setBigUint64(0, BigInt(i + 1), true); dv.setBigUint64(8, BigInt(i + 1), true);
        dv.setUint32(16, e.length, true); dv.setUint8(20, isDir(pre + names[i]) ? 3 : 4);
        ent.set(e, 24);
        const k = Math.min(ent.length, end - p);
        bytes().set(ent.subarray(0, k), p); p += k;
      }
      view().setUint32(used, p - buf, true);
      return 0;
    },
    clock_time_get(id, precision, ptr) {
      const ns = id === 0 ? BigInt(Date.now()) * 1000000n : BigInt(Math.round(performance.now() * 1e6));
      writeU64(ptr, ns);
      return 0;
    },
    clock_res_get(id, ptr) { writeU64(ptr, 1000); return 0; },
    random_get(ptr, len) { crypto.getRandomValues(bytes().subarray(ptr, ptr + len)); return 0; },
    proc_exit(code) { throw new Exit(code); },
    sched_yield() { return 0; },
    poll_oneoff() { return 52; },
  };
  const imports = { wasi_snapshot_preview1: new Proxy(wasi, { get: (t, k) => t[k] || (() => 52) }) };
  const inst = new WebAssembly.Instance(module, imports);
  memory = inst.exports.memory;
  let code = 0;
  try { inst.exports._start(); }
  catch (e) { if (e instanceof Exit) code = e.code; else { err.push(ENC.encode("\n" + (e && e.message || String(e)) + "\n")); code = 134; } }
  const join = (cs) => DEC.decode(cs.reduce((a, c) => { const m = new Uint8Array(a.length + c.length); m.set(a); m.set(c, a.length); return m; }, new Uint8Array(0)));
  return { code, stdout: join(out), stderr: join(err), files: fs };
}
