/* Trine native runtime.
 *
 * Values are tagged (16 bytes). Heap objects carry a reference count; literals are immortal
 * (rc < 0) and never counted. The generated code performs exactly the dup / move / drop operations
 * the ownership pass decided, so this file contains no reference-counting policy of its own.
 *
 * Every user-visible behaviour (printing, errors, integer semantics) matches the reference
 * interpreter byte for byte; the differential tests depend on it.
 */
#include "rt_platform.h" /* everything from the operating system (M0 P1) */
#include <math.h>

/* T_IMM: a one-field constructor whose field is a scalar (`Some(3)`, `Ok(2.5)`), held in the value
   itself instead of a heap cell: aux = constructor id | field tag << 24, u = the field (42a) */
enum { T_UNIT, T_INT, T_FLOAT, T_BOOL, T_OBJ, T_FN, T_BUILTIN, T_CTORFN, T_IMM };
enum { K_STR, K_LIST, K_CTOR, K_CLOSURE, K_MAP, K_SET, K_CAP, K_TASK, K_MARK };

/* `cls`: the small-object pool class it came from (16-byte steps), 0 = malloc */
/* TRINE_SERVE: every live value is on a list (see "a failure that doesn't end the program") */
#ifdef TRINE_SERVE
typedef struct Obj { int64_t rc; int32_t kind; int32_t cls; struct Obj *prev, *next; } Obj;
static Obj *rt_all;
static inline void rt_link(Obj *o) { o->prev = NULL; o->next = rt_all; if (rt_all) rt_all->prev = o; rt_all = o; }
static inline void rt_unlink(Obj *o) { if (o->prev) o->prev->next = o->next; else rt_all = o->next; if (o->next) o->next->prev = o->prev; }
/* o was moved by realloc: its neighbours still point at the old place */
static inline void rt_moved(Obj *o) { if (o->prev) o->prev->next = o; else rt_all = o; if (o->next) o->next->prev = o; }
#else
typedef struct Obj { int64_t rc; int32_t kind; int32_t cls; } Obj;
#define rt_link(o) ((void)0)
#define rt_unlink(o) ((void)0)
#define rt_moved(o) ((void)0)
#endif
typedef struct V { int32_t tag; int32_t aux; union { int64_t i; double f; Obj *o; } u; } V;

typedef struct { Obj h; int64_t len; int64_t nchars; int32_t ascii; char data[]; } Str;
/* Lists adapt their storage to their contents (like PyPy's list strategies): all-Int lists hold raw
 * int64, all-Float raw double, all-Bool one byte per element, anything else tagged values. A list
 * switches to tagged storage only if a value of another kind is stored into it. */
enum { ST_EMPTY, ST_INT, ST_FLOAT, ST_BOOL, ST_V };
/* 45b: a list of all-Float records (compiled code's `TRk`) stores their fields flat, N doubles
 * per element, with storage ST_R0 + k. Only compiled code that knows the record type reads and
 * writes it as such; any other access first turns it into tagged storage (boxing each element),
 * which is unobservable: elements are values. */
#define ST_R0 8
static const int *trine_rec_n;    /* fields per record kind k */
static const int *trine_rec_ctor; /* constructor id of record kind k */
/* `dcls`: pool class of the element buffer `d` (0 = malloc) */
typedef struct List_ { Obj h; int64_t len; int64_t cap; int32_t st; int32_t dcls; void *d; } List;
#define LI(l) ((int64_t *)(l)->d)
#define LF(l) ((double *)(l)->d)
#define LB(l) ((uint8_t *)(l)->d)
#define LV(l) ((V *)(l)->d)
typedef struct { Obj h; int32_t ctor; int32_t n; V f[]; } Ctor;
/* lent: the environment is borrowed from the creating frame (non-escaping closure), not owned. */
typedef struct { Obj h; int32_t fn; int32_t n; int32_t lent; V env[]; } Closure;
/* Maps and sets (a set's values are unused): insertion-ordered hash tables. Entries live in
   arrays in insertion order (removed ones are marked dead until compaction); `ix` is an
   open-addressing index of entry numbers (-1 = empty). */
typedef struct { Obj h; int64_t n, cap, live, ixcap; V *k, *v; uint64_t *hs; uint8_t *alive; int64_t *ix; } Map;
#define AS_MAP(x) ((Map *)(x).u.o)
/* a capability (see "capability-gated I/O"): Sys, or a directory (`root` canonical, `shown` as written) */
/* py: a running Python script (37a): its process and the pipes to and from its driver */
/* lines: a file read line by line (M2), through `rf`; conn: a TCP connection (M2), `sock`, with
   bytes read ahead in rb[0..rbn) */
typedef struct Cap { Obj h; int32_t sys, write; char *root, *shown; int32_t py; intptr_t pid; FILE *to, *from;
                 int32_t lines, conn; FILE *rf; intptr_t sock; char *rb; int64_t rbn; int32_t net;
                 void *db; struct Cap *sq_next; /* a database (rt_sqlite.h) */
                 void *sv;                     /* a server (rt_serve.h) */ } Cap;
/* net (M4): `net(sys)`, the network part of Sys (http, tcp_connect) */
#define CAP_IS_DIR(c) (!(c)->sys && !(c)->py && !(c)->lines && !(c)->conn && !(c)->net && !(c)->db && !(c)->sv)
static void py_close(Cap *c);
static void cap_close_io(Cap *c);
static void rt_db_close(Cap *c);
static void rt_db_undo(void);
static void rt_web_close(Cap *c);
#define AS_CAP(x) ((Cap *)(x).u.o)
static void map_free_parts(Map *m);
static int map_eq(Map *a, Map *b, int line, int col);
struct Buf;

static const char *trine_path = "program.tr";
static const char *const *trine_ctor_names;
static const char *const *trine_fn_names;
/* call stacks in runtime errors (M7, stack.rs): module k's path, and the line each function
   starts at (absolute: module lines are offset by 1000000 * k) */
static const char *const *trine_mod_paths;
static int trine_n_mods;
static const int64_t *trine_fn_at_line;
static const char *const *trine_fn_at_name;
static int trine_n_fn_at;
/* rt_cs[d]: the call site (line << 16 | col) of the call made at depth d that is in progress;
   -1: not a frame (a trait dispatcher). Positions passed to the runtime carry the depth in the
   column's upper bits (DPC), so an error knows its depth, and so its stack.
   Recorded in debug builds (TRINE_STACKS): a store per call costs little, but it stops the C
   compiler from reshaping recursion (fib: 6 -> 45 ms), so release builds leave it out. */
#if defined(TRINE_STACKS)
/* deeper than the default 20,000 levels (--max-depth, #17), sites aren't recorded and the depth an
   error carries stops at 20,001: its stack shows the outer 20,000 calls */
#define DPC ((int)((dp < 20001 ? dp : 20001) << 16))
#define RT_SITE(d, s) ((d) < 20002 ? (void)(rt_cs[d] = (s)) : (void)0)
#else
#define DPC 0
#define RT_SITE(d, s) ((void)0)
#endif
#if defined(TRINE_STACKS) && defined(TRINE_ONE_THREAD)
static int64_t rt_cs[20002];
#elif defined(TRINE_STACKS)
static __thread int64_t rt_cs[20002];
#endif
/* live objects, per thread (tasks allocate on their own threads); threads add theirs to
   rt_live_done when they finish */
static __thread int64_t trine_live = 0;
static int64_t rt_live_done = 0;

#define UNIT ((V){T_UNIT, 0, {.i = 0}})
static inline V mk_int(int64_t i) { V v = {T_INT, 0, {.i = i}}; return v; }
static inline V mk_float(double f) { V v = {T_FLOAT, 0, {.f = f}}; return v; }
static inline V mk_bool(int b) { V v = {T_BOOL, 0, {.i = b != 0}}; return v; }
static inline V mk_obj(void *o) { V v = {T_OBJ, 0, {.o = (Obj *)o}}; return v; }
static inline V mk_fn(int idx) { V v = {T_FN, idx, {.i = 0}}; return v; }
static inline V mk_builtin(int idx) { V v = {T_BUILTIN, idx, {.i = 0}}; return v; }
static inline V mk_ctorfn(int ctor, int arity) { V v = {T_CTORFN, ctor, {.i = arity}}; return v; }

#define IS_OBJ(v, k) ((v).tag == T_OBJ && (v).u.o->kind == (k))
#define AS_STR(v) ((Str *)(v).u.o)
#define AS_LIST(v) ((List *)(v).u.o)
#define AS_CTOR(v) ((Ctor *)(v).u.o)
/* constructor access that works on both representations (cell or T_IMM) */
#define IS_CTOR(v) ((v).tag == T_IMM || IS_OBJ(v, K_CTOR))
#define CTOR_ID(v) ((v).tag == T_IMM ? ((v).aux & 0xffffff) : AS_CTOR(v)->ctor)
#define CTOR_IS(v, id) ((v).tag == T_IMM ? ((v).aux & 0xffffff) == (id) : (IS_OBJ(v, K_CTOR) && AS_CTOR(v)->ctor == (id)))
#define CTOR_N(v) ((v).tag == T_IMM ? 1 : AS_CTOR(v)->n)
#define CTOR_F(v, i) ((v).tag == T_IMM ? imm_field(v) : AS_CTOR(v)->f[i])
static inline V imm_field(V v) { V r = {(int32_t)((uint32_t)v.aux >> 24), 0, {.i = v.u.i}}; return r; }
static inline V mk_imm(int ctor, V x) { V r = {T_IMM, ctor | (x.tag << 24), {.i = x.u.i}}; return r; }
#define IS_SCALAR(x) ((x).tag <= T_BOOL)
#define AS_CLO(v) ((Closure *)(v).u.o)

/* ---------------- errors ---------------- */

/* set on a par_map worker thread: an error there unwinds to the worker instead of exiting, and the
   map is then rerun on the main thread so the error reported is the first one, as in sequence */
static __thread jmp_buf *rt_worker_jb;
/* scoped tasks (28b): on a task's thread, an error is recorded and unwinds the task */
static __thread jmp_buf *rt_task_jb;
/* inside `attempt_from`: an error is kept as text and unwinds to it. A limit clears it first, so it ends the program */
static jmp_buf *rt_attempt_jb;
static char *rt_attempt_err;
static void rt_task_error(const char *text);
static int rt_tasks_pending(void);
static void rt_main_error(const char *text);
/* "path:line" of an absolute line */
static void rt_where(char *b, size_t n, int64_t line) {
    int64_t k = line / 1000000;
    const char *p = (k > 0 && k < trine_n_mods) ? trine_mod_paths[k] : trine_path;
    snprintf(b, n, "%s:%lld", p, (long long)(k > 0 && k < trine_n_mods ? line % 1000000 : line));
}
/* the function a line is in: the last one starting at or before it, in the same file */
static const char *rt_fn_at(int64_t line) {
    int lo = 0, hi = trine_n_fn_at - 1, best = -1;
    while (lo <= hi) {
        int mid = (lo + hi) / 2;
        if (trine_fn_at_line[mid] <= line) { best = mid; lo = mid + 1; } else hi = mid - 1;
    }
    if (best < 0 || trine_fn_at_line[best] / 1000000 != line / 1000000) return "?";
    return trine_fn_at_name[best];
}
typedef struct { const char *fn; int64_t line; int col; int64_t times; } RtFrame;
/* the stack under an error line, as stack.rs renders it: empty for an error in `main` */
static void rt_stack_text(char *out, size_t cap, int depth, int64_t line, int col) {
    out[0] = 0;
#if !defined(TRINE_STACKS)
    (void)depth; (void)line; (void)col;
    return;
#else
    if (depth < 2 || !trine_n_fn_at) return;
    RtFrame *fs = malloc(sizeof(RtFrame) * (size_t)(depth + 1));
    if (!fs) return;
    int n = 0;
    fs[n++] = (RtFrame){rt_fn_at(line), line, col, 1};
    for (int k = depth - 1; k >= 1 && k < 20002; k--) {
        int64_t v = rt_cs[k];
        if (v == -1) continue;
        if (v == 0) break;
        RtFrame f = {rt_fn_at(v >> 16), v >> 16, (int)(v & 0xffff), 1};
        RtFrame *l = &fs[n - 1];
        if (n > 1 && l->line == f.line && l->col == f.col) l->times++;
        else fs[n++] = f;
    }
    if (n < 2) { free(fs); return; }
    size_t at = 0;
#define RT_PUT(...) do { if (at < cap) at += (size_t)snprintf(out + at, cap - at, __VA_ARGS__); } while (0)
    RT_PUT("  in `%s`\n", fs[0].fn);
    int callers = n - 1;
    for (int i = 1; i < n; i++) {
        if (callers > 12 && i == 7) { RT_PUT("  ... %d more\n", callers - 11); i = n - 5; }
        char w[600];
        rt_where(w, sizeof w, fs[i].line);
        if (fs[i].times > 1) RT_PUT("  called from `%s` at %s:%d, %lld times\n", fs[i].fn, w, fs[i].col, (long long)fs[i].times);
        else RT_PUT("  called from `%s` at %s:%d\n", fs[i].fn, w, fs[i].col);
    }
#undef RT_PUT
    free(fs);
#endif
}
static void rt_error(int line, int col, const char *msg) {
    if (rt_worker_jb) longjmp(*rt_worker_jb, 1);
    int depth = (int)((unsigned)col >> 16);
    col &= 0xffff;
    char w[600], st[4096];
    rt_where(w, sizeof w, line);
    if (rt_attempt_jb) {
        size_t n = strlen(w) + strlen(msg) + 64;
        rt_attempt_err = malloc(n);
        if (rt_attempt_err) { snprintf(rt_attempt_err, n, "%s:%d: runtime error: %s", w, col, msg); longjmp(*rt_attempt_jb, 1); }
    }
    rt_stack_text(st, sizeof st, depth, line, col);
    if (rt_task_jb || rt_tasks_pending()) {
        char t[5120];
        snprintf(t, sizeof t, "%s:%d: runtime error: %s\n%s", w, col, msg, st);
        if (rt_task_jb) rt_task_error(t); /* does not return */
        rt_main_error(t);                 /* does not return */
    }
    fflush(stdout);
    /* no position (a limit noticed outside the program's code): the file alone, not `file:0:0` */
    if (line == 0) fprintf(stderr, "%s: runtime error: %s\n", trine_path, msg);
    else fprintf(stderr, "%s:%d: runtime error: %s\n%s", w, col, msg, st);
    exit(1);
}
static void rt_errorf(int line, int col, const char *fmt, ...) __attribute__((format(printf, 3, 4)));
#include <stdarg.h>
static void rt_errorf(int line, int col, const char *fmt, ...) {
    char buf[512];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    rt_error(line, col, buf);
}

/* ---------------- allocation & reference counting ---------------- */

/* Small objects (<= 256 bytes: most strings, constructors, closures, list headers) come from
   per-size free lists: freeing pushes the cell, allocating pops one, no malloc/free in steady
   state. Single-threaded (the program runs on one thread). Under AddressSanitizer the pool is off
   so use-after-free is still detected. */
#if defined(__SANITIZE_ADDRESS__) && !defined(TRINE_NO_POOL)
#define TRINE_NO_POOL
#endif
#define POOL_MAX 256
/* per thread: a task's thread has its own free lists (28b); cells freed on another thread join
   that thread's lists */
static __thread void *pool_free[POOL_MAX / 16 + 1];
/* resource limits (S4; set from --max-steps / --max-mem / --max-time / --max-output) */
static int64_t rt_steps = INT64_MAX;
static int64_t rt_max_steps = -1, rt_max_mem = -1, rt_max_output = -1, rt_emitted = 0;
/* calls may nest this deep (--max-depth, #17; as sysio.rs DEFAULT_DEPTH) */
static int64_t rt_max_depth = 20000;
static double rt_max_time = -1;
static void rt_error(int line, int col, const char *msg);
static void rt_oom(void) {
    rt_attempt_jb = NULL;
    if (rt_max_mem >= 0) {
        char m[96]; snprintf(m, sizeof m, "memory limit reached (--max-mem=%lld)", (long long)rt_max_mem);
        rt_error(0, 0, m);
    }
    fflush(stdout); fprintf(stderr, "%s: runtime error: out of memory\n", trine_path); exit(1);
}
/* a call's depth or step budget ran out (the check is one predictable branch per call) */
static void rt_call_limit(int64_t dp, int line, int col);
static void rt_steps_out(int line, int col) {
    rt_attempt_jb = NULL;
    rt_errorf(line, col, "step limit reached (--max-steps=%lld)", (long long)rt_max_steps);
}
#define STEP_LOOP(l, c) do { if (__builtin_expect(--rt_steps < 0, 0)) rt_steps_out(l, c); } while (0)
#ifdef TRINE_COUNT_STEPS
#define STEP_CALL() (--rt_steps < 0)
#else
#define STEP_CALL() 0
#endif
static void *rt_alloc(size_t n) {
    void *p;
#ifndef TRINE_NO_POOL
    if (n <= POOL_MAX) {
        size_t c = (n + 15) >> 4;
        p = pool_free[c];
        if (p) pool_free[c] = *(void **)p;
        else if (!(p = malloc(c << 4))) rt_oom();
        ((Obj *)p)->cls = (int32_t)c;
        rt_link((Obj *)p);
        trine_live++;
        return p;
    }
#endif
    p = malloc(n);
    if (!p) rt_oom();
    ((Obj *)p)->cls = 0;
    rt_link((Obj *)p);
    trine_live++;
    return p;
}
/* element buffers: pooled when small (their class is kept in the list), else malloc */
static void *buf_alloc(size_t n, int32_t *cls) {
#ifndef TRINE_NO_POOL
    if (n <= POOL_MAX) {
        size_t c = (n + 15) >> 4;
        void *p = pool_free[c];
        if (p) pool_free[c] = *(void **)p;
        else if (!(p = malloc(c << 4))) rt_oom();
        *cls = (int32_t)c;
        return p;
    }
#endif
    void *p = malloc(n);
    if (!p) rt_oom();
    *cls = 0;
    return p;
}
static inline void buf_free(void *p, int32_t cls) {
    if (!p) return;
#ifndef TRINE_NO_POOL
    if (cls > 0) {
#ifdef TRINE_VERIFY_BOUNDS
        memset(p, 0xAB, (size_t)cls << 4);
#endif
        *(void **)p = pool_free[cls]; pool_free[cls] = p; return;
    }
#endif
    (void)cls;
    free(p);
}
/* release an object's own cell (not its children) */
static inline void rt_free(Obj *o) {
    rt_unlink(o);
#ifndef TRINE_NO_POOL
    int32_t c = o->cls;
    if (c > 0 && c <= POOL_MAX / 16) {
#ifdef TRINE_VERIFY_BOUNDS
        memset(o, 0xAB, (size_t)c << 4); /* debug builds: a use after free reads garbage, not stale data */
#endif
        *(void **)o = pool_free[c]; pool_free[c] = o; return;
    }
#endif
    free(o);
}
static void free_obj(Obj *o);
static void rt_task_release(Obj *o);
/* rc >= 0: an ordinary count. rc == -1: immortal. rc <= -2: shared between threads (28b): the
   count is -(rc + 1), changed atomically. A shared object is never "unique" (rc == 1 tests fail),
   so nothing updates it in place. */
/* (The count is read with a relaxed atomic load: another thread may be changing a shared
   object's count at that moment. It costs nothing on x86 and arm64, and an object that isn't
   shared is only ever touched by one thread.) */
/* A program with no tasks (no `spawn`, no `par_map`: the compiler then defines TRINE_ONE_THREAD)
   never shares an object between threads, so a plain read is exact, and it leaves the C compiler
   free to keep list storage and counts in registers across a loop (an atomic load, even a
   relaxed one, stops it: nbody 91 -> 36 ms). */
#if defined(TRINE_ONE_THREAD)
#define RC_OF(o) ((o)->rc)
#else
#define RC_OF(o) __atomic_load_n(&(o)->rc, __ATOMIC_RELAXED)
#endif
static inline void dup(V v) {
    if (v.tag != T_OBJ) return;
    Obj *o = v.u.o;
    int64_t rc = RC_OF(o);
    if (rc >= 0) o->rc = rc + 1;
    else if (rc < -1) __atomic_fetch_sub(&o->rc, 1, __ATOMIC_RELAXED);
}
static inline void drop(V v) {
    if (v.tag != T_OBJ) return;
    Obj *o = v.u.o;
    int64_t rc = RC_OF(o);
    if (rc >= 0) { o->rc = rc - 1; if (rc == 1) free_obj(o); }
    else if (rc < -1 && __atomic_fetch_add(&o->rc, 1, __ATOMIC_ACQ_REL) == -2) free_obj(o);
}
static inline V cpy(V v) { dup(v); return v; }
static void free_obj(Obj *o) {
    switch (o->kind) {
    case K_LIST: { List *l = (List *)o; if (l->st == ST_V) for (int64_t i = 0; i < l->len; i++) drop(LV(l)[i]); buf_free(l->d, l->dcls); break; }
    case K_CTOR: { Ctor *c = (Ctor *)o; for (int i = 0; i < c->n; i++) drop(c->f[i]); break; }
    case K_CLOSURE: { Closure *c = (Closure *)o; if (!c->lent) for (int i = 0; i < c->n; i++) drop(c->env[i]); break; }
    case K_MAP: case K_SET: map_free_parts((Map *)o); break;
    case K_CAP: if (((Cap *)o)->py) py_close((Cap *)o); cap_close_io((Cap *)o); free(((Cap *)o)->root); free(((Cap *)o)->shown); break;
    case K_TASK: rt_task_release(o); break;
    default: break;
    }
    trine_live--;
    rt_free(o);
}

/* ---------------- strings ---------------- */

static int64_t utf8_count(const char *s, int64_t n, int *ascii) {
    int64_t c = 0; *ascii = 1;
    int64_t i = 0;
    /* ASCII runs eight bytes at a time */
    for (; i + 8 <= n; i += 8) {
        uint64_t w; memcpy(&w, s + i, 8);
        if (w & UINT64_C(0x8080808080808080)) break;
        c += 8;
    }
    for (; i < n; i++) {
        unsigned char b = (unsigned char)s[i];
        if (b >= 0x80) *ascii = 0;
        if ((b & 0xC0) != 0x80) c++;
    }
    return c;
}
static Str *str_new(const char *s, int64_t n) {
    Str *r = rt_alloc(sizeof(Str) + n + 1);
    r->h.rc = 1; r->h.kind = K_STR; r->len = n;
    memcpy(r->data, s, n); r->data[n] = 0;
    r->nchars = utf8_count(s, n, &r->ascii);
    return r;
}
static V str_v(const char *s, int64_t n) { return mk_obj(str_new(s, n)); }
/* a piece of a string known to be ASCII (no need to count characters) */
static V str_v_ascii(const char *p, int64_t n) {
    Str *r = rt_alloc(sizeof(Str) + n + 1);
    r->h.rc = 1; r->h.kind = K_STR; r->len = n; r->nchars = n; r->ascii = 1;
    memcpy(r->data, p, n); r->data[n] = 0;
    return mk_obj(r);
}

/* immortal literal (created once at startup) */
static V str_lit(const char *s, int64_t n) {
    Str *r = malloc(sizeof(Str) + n + 1);
    r->h.rc = -1; r->h.kind = K_STR; r->len = n;
    memcpy(r->data, s, n); r->data[n] = 0;
    r->nchars = utf8_count(s, n, &r->ascii);
    return mk_obj(r);
}
/* byte offset of the i-th character */
static int64_t utf8_offset(Str *s, int64_t i) {
    if (s->ascii) return i;
    int64_t c = 0;
    for (int64_t b = 0; b < s->len; b++) {
        if (((unsigned char)s->data[b] & 0xC0) != 0x80) { if (c == i) return b; c++; }
    }
    return s->len;
}
static int64_t utf8_len_at(Str *s, int64_t off) {
    int64_t e = off + 1;
    while (e < s->len && ((unsigned char)s->data[e] & 0xC0) == 0x80) e++;
    return e - off;
}

/* ---------------- list storage ---------------- */

static inline int st_of(V x) {
    switch (x.tag) { case T_INT: return ST_INT; case T_FLOAT: return ST_FLOAT; case T_BOOL: return ST_BOOL; default: return ST_V; }
}
static inline size_t st_width(int st) {
    if (st >= ST_R0) return 8 * (size_t)trine_rec_n[st - ST_R0];
    switch (st) { case ST_INT: case ST_FLOAT: return 8; case ST_BOOL: return 1; default: return sizeof(V); }
}
static void list_generalize(struct List_ *l);
/* element i as a value (borrowed when the storage is tagged) */
static inline V list_get(List *l, int64_t i) {
    switch (l->st) {
    case ST_INT: return mk_int(LI(l)[i]);
    case ST_FLOAT: return mk_float(LF(l)[i]);
    case ST_BOOL: return mk_bool(LB(l)[i]);
    case ST_V: case ST_EMPTY: return LV(l)[i];
    default: list_generalize(l); return LV(l)[i]; /* flat records: box them all, once */
    }
}
static List *list_new(int64_t n) {
    (void)n;
    List *l = rt_alloc(sizeof(List));
    l->h.rc = 1; l->h.kind = K_LIST; l->len = 0; l->cap = 0; l->st = ST_EMPTY; l->dcls = 0; l->d = NULL;
    return l;
}
static void list_grow(List *l, int64_t need) {
    if (need <= l->cap) return;
    int64_t c = l->cap ? l->cap : 4;
    while (c < need) c = c > INT64_MAX / 2 ? need : c * 2;
    size_t w = st_width(l->st == ST_EMPTY ? ST_V : l->st);
    /* a size in bytes that doesn't fit in memory can't be allocated: checked before multiplying,
       so it can't wrap around to a small buffer (range(2**62) did) */
    if ((uint64_t)c > SIZE_MAX / (w > sizeof(V) ? w : sizeof(V))) rt_oom(); /* (and as tagged values, list_generalize) */
    if (l->dcls == 0 && l->d && w * c > POOL_MAX) {
        l->d = realloc(l->d, w * c);
        if (!l->d) rt_oom();
    } else {
        int32_t nc;
        void *nd = buf_alloc(w * c, &nc);
        if (l->d) { if (l->st != ST_EMPTY && l->len) memcpy(nd, l->d, st_width(l->st) * l->len); buf_free(l->d, l->dcls); }
        l->d = nd; l->dcls = nc;
    }
    l->cap = c;
}
/* switch to tagged storage (a value of another kind is being stored) */
static Ctor *ctor_new(int ctor, int n);
static void list_generalize(List *l) {
    if (l->st == ST_V) return;
    int64_t c = l->cap ? l->cap : 4;
    int32_t nc;
    V *nv = buf_alloc(sizeof(V) * c, &nc);
    if (l->st >= ST_R0) {
        int k = l->st - ST_R0, n = trine_rec_n[k], id = trine_rec_ctor[k];
        for (int64_t i = 0; i < l->len; i++) {
            Ctor *r = ctor_new(id, n);
            for (int j = 0; j < n; j++) r->f[j] = mk_float(LF(l)[i * n + j]);
            nv[i] = mk_obj(r);
        }
    } else
    for (int64_t i = 0; i < l->len; i++) nv[i] = list_get(l, i);
    buf_free(l->d, l->dcls);
    l->d = nv; l->dcls = nc; l->cap = c; l->st = ST_V;
}
static inline void list_store(List *l, int64_t i, V x) {
    switch (l->st) {
    case ST_INT: LI(l)[i] = x.u.i; break;
    case ST_FLOAT: LF(l)[i] = x.u.f; break;
    case ST_BOOL: LB(l)[i] = (uint8_t)x.u.i; break;
    default: LV(l)[i] = x;
    }
}
/* append x (ownership of x moves into the list) */
static void list_push_slow(List *l, V x);
static inline void list_push_raw(List *l, V x) {
    /* common case: room left and the value matches the storage */
    if (l->len < l->cap && l->st == st_of(x)) { list_store(l, l->len, x); l->len++; return; }
    list_push_slow(l, x);
}
static void list_push_slow(List *l, V x) {
    int s = st_of(x);
    if (l->st == ST_EMPTY) { if (l->cap) { buf_free(l->d, l->dcls); l->d = NULL; l->dcls = 0; l->cap = 0; } l->st = s; }
    else if (l->st != s && l->st != ST_V) list_generalize(l);
    list_grow(l, l->len + 1);
    list_store(l, l->len, x);
    l->len++;
}
/* replace element i (ownership of x moves in; the old element is released) */
static inline void list_set(List *l, int64_t i, V x) {
    int s = st_of(x);
    if (l->st != s && l->st != ST_V) list_generalize(l);
    if (l->st == ST_V) { V old = LV(l)[i]; LV(l)[i] = x; drop(old); }
    else list_store(l, i, x);
}

/* Interned single-character strings: immortal, so indexing a string or splitting it into
 * characters allocates nothing and needs no reference counting. */
static V char_cache[128];
typedef struct { char key[5]; V v; } CharSlot;
static CharSlot char_table[4096];
static V rt_char_str(const char *p, int64_t n) {
    if (n == 1 && (unsigned char)p[0] < 128) {
        V *c = &char_cache[(unsigned char)p[0]];
        if (c->tag != T_OBJ) *c = str_lit(p, 1);
        return *c;
    }
    if (rt_task_jb) return str_v(p, n); /* on a task's thread: the table isn't shared */
    uint32_t h = 2166136261u;
    for (int64_t i = 0; i < n; i++) h = (h ^ (unsigned char)p[i]) * 16777619u;
    for (uint32_t k = 0; k < 4096; k++) {
        CharSlot *e = &char_table[(h + k) & 4095];
        if (e->v.tag != T_OBJ) { memcpy(e->key, p, n); e->key[n] = 0; e->v = str_lit(p, n); return e->v; }
        if ((int64_t)strlen(e->key) == n && memcmp(e->key, p, n) == 0) return e->v;
    }
    return str_lit(p, n); /* table full: still immortal, never freed */
}

/* growable byte buffer for formatting */
typedef struct { char *p; int64_t n, cap; } Buf;
static void buf_put(Buf *b, const char *s, int64_t n) {
    if (b->n + n + 1 > b->cap) {
        if (n > INT64_MAX / 4 - b->n) rt_oom();
        b->cap = (b->n + n + 1) * 2; b->p = realloc(b->p, b->cap);
        if (!b->p) rt_oom();
    }
    memcpy(b->p + b->n, s, n); b->n += n; b->p[b->n] = 0;
}
static void buf_s(Buf *b, const char *s) { buf_put(b, s, strlen(s)); }

/* Rust's `{:?}` for f64: shortest round-trip digits; exponent form outside [1e-5, 1e16). */
static void fmt_float(Buf *b, double x) {
    if (isnan(x)) { buf_s(b, "NaN"); return; }
    if (isinf(x)) { buf_s(b, x < 0 ? "-inf" : "inf"); return; }
    if (x == 0) { buf_s(b, signbit(x) ? "-0.0" : "0.0"); return; }
    char tmp[64];
    int prec;
    for (prec = 1; prec <= 17; prec++) {
        snprintf(tmp, sizeof tmp, "%.*e", prec - 1, x);
        if (strtod(tmp, NULL) == x) break;
    }
    /* tmp = [-]d.ddde[+-]xx  -> digits and exponent */
    char digits[32]; int nd = 0, neg = 0, i = 0;
    if (tmp[0] == '-') { neg = 1; i = 1; }
    for (; tmp[i] && tmp[i] != 'e'; i++) if (tmp[i] != '.') digits[nd++] = tmp[i];
    digits[nd] = 0;
    int exp10 = atoi(tmp + i + 1);
    while (nd > 1 && digits[nd - 1] == '0') digits[--nd] = 0;
    if (neg) buf_s(b, "-");
    double ax = fabs(x);
    if (ax >= 1e16 || ax < 1e-5) {
        buf_put(b, digits, 1);
        if (nd > 1) { buf_s(b, "."); buf_put(b, digits + 1, nd - 1); }
        char e[16]; snprintf(e, sizeof e, "e%d", exp10); buf_s(b, e);
    } else if (exp10 >= 0) {
        if (nd <= exp10 + 1) {
            buf_put(b, digits, nd);
            for (int k = nd; k <= exp10; k++) buf_s(b, "0");
            buf_s(b, ".0");
        } else {
            buf_put(b, digits, exp10 + 1); buf_s(b, "."); buf_put(b, digits + exp10 + 1, nd - exp10 - 1);
        }
    } else {
        buf_s(b, "0.");
        for (int k = 0; k < -exp10 - 1; k++) buf_s(b, "0");
        buf_put(b, digits, nd);
    }
}

/* Rust's `{:?}` for str */
static void fmt_str_repr(Buf *b, Str *s) {
    buf_s(b, "\"");
    for (int64_t i = 0; i < s->len; i++) {
        unsigned char c = (unsigned char)s->data[i];
        switch (c) {
        case '"': buf_s(b, "\\\""); break;
        case '\\': buf_s(b, "\\\\"); break;
        case '\n': buf_s(b, "\\n"); break;
        case '\t': buf_s(b, "\\t"); break;
        case '\r': buf_s(b, "\\r"); break;
        case 0: buf_s(b, "\\0"); break;
        default:
            if (c < 0x20 || c == 0x7f) { char e[16]; snprintf(e, sizeof e, "\\u{%x}", c); buf_s(b, e); }
            else buf_put(b, (const char *)&c, 1);
        }
    }
    buf_s(b, "\"");
}

static const char *builtin_names[] = {"print", "len", "push", "range", "str", "sqrt", "float", "int", "abs", "chars", "join", "split", "min", "max", "grid", "sum", "#head", "get", "keys", "values", "remove", "add", "set", "union", "intersection", "difference", "#map", "#in", "#elements", "#mget", "#mset", "args", "env", "read_line", "read_all", "dir", "read_file", "write_file", "list_dir", "subdir", "readonly", "parse_int", "parse_float", "starts_with", "ends_with", "trim", "format_float", "todo", "ord", "chr", "now", "seed", "random", "random_below", "par_map", "python", "py_call", "spawn", "wait", "#slice", "#slice_from", "find", "replace", "lower", "upper", "sort", "sort_by", "reverse", "floor", "ceil", "round", "pow", "exp", "log", "log2", "log10", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "hypot", "#pad", "#fail", "append_file", "open_lines", "next_line", "run", "run_input", "tcp_connect", "tcp_send", "tcp_read_line", "tcp_read_all", "tcp_close", "http", "eprint", "exit", "net", "py_start", "pop", "truncate", "checked_add", "checked_sub", "checked_mul", "checked_div", "checked_rem", "checked_neg", "swap", "fake_sys_from", "fake_dir_from", "attempt_from", "db_open", "db_run", "web_listen", "web_next", "web_reply", "web_file"};

static int trine_fn_uncounted(int fn);
static const char *trine_gen_name(int fn);
static void fmt_repr(Buf *b, V v) {
    char t[32];
    switch (v.tag) {
    case T_UNIT: buf_s(b, "()"); return;
    case T_INT: snprintf(t, sizeof t, "%lld", (long long)v.u.i); buf_s(b, t); return;
    case T_FLOAT: fmt_float(b, v.u.f); return;
    case T_BOOL: buf_s(b, v.u.i ? "true" : "false"); return;
    case T_FN: buf_s(b, "<fn "); buf_s(b, trine_fn_names[v.aux]); buf_s(b, ">"); return;
    case T_CTORFN: buf_s(b, "<fn "); buf_s(b, trine_ctor_names[v.aux]); buf_s(b, ">"); return;
    case T_BUILTIN: buf_s(b, "<builtin "); buf_s(b, builtin_names[v.aux]); buf_s(b, ">"); return;
    case T_IMM: {
        const char *nm = trine_ctor_names[CTOR_ID(v)], *dot = strrchr(nm, '.');
        buf_s(b, dot ? dot + 1 : nm); buf_s(b, "("); fmt_repr(b, imm_field(v)); buf_s(b, ")");
        return;
    }
    }
    switch (v.u.o->kind) {
    case K_STR: fmt_str_repr(b, AS_STR(v)); return;
    case K_LIST: {
        List *l = AS_LIST(v); buf_s(b, "[");
        for (int64_t i = 0; i < l->len; i++) { if (i) buf_s(b, ", "); fmt_repr(b, list_get(l, i)); }
        buf_s(b, "]"); return;
    }
    case K_CTOR: {
        Ctor *c = AS_CTOR(v);
        const char *tn = trine_ctor_names[c->ctor];
        if (tn[0] == '#' && tn[1] == 'T') { /* a tuple: (a, b) */
            buf_s(b, "("); for (int i = 0; i < c->n; i++) { if (i) buf_s(b, ", "); fmt_repr(b, c->f[i]); } buf_s(b, ")");
            return;
        }
        { const char *nm = tn, *dot = strrchr(nm, '.'); buf_s(b, dot ? dot + 1 : nm); } /* without the module */
        if (c->n) { buf_s(b, "("); for (int i = 0; i < c->n; i++) { if (i) buf_s(b, ", "); fmt_repr(b, c->f[i]); } buf_s(b, ")"); }
        return;
    }
    case K_CLOSURE: {
        const char *g = trine_gen_name(((Closure *)v.u.o)->fn);
        if (g) { buf_s(b, "<generator "); buf_s(b, g); buf_s(b, ">"); } else buf_s(b, "<lambda>");
        return;
    }
    case K_TASK: buf_s(b, "<task>"); return;
    case K_CAP: {
        Cap *c = AS_CAP(v);
        if (c->sys) { buf_s(b, "<sys>"); return; }
        if (c->py) { buf_s(b, "<python "); buf_s(b, c->shown); buf_s(b, ">"); return; }
        if (c->lines) { buf_s(b, "<lines "); buf_s(b, c->shown); buf_s(b, ">"); return; }
        if (c->conn) { buf_s(b, "<connection "); buf_s(b, c->shown); buf_s(b, ">"); return; }
        if (c->net) { buf_s(b, "<net>"); return; }
        if (c->sv) { buf_s(b, "<listening on "); buf_s(b, c->shown); buf_s(b, ">"); return; }
        if (c->db) { buf_s(b, "<database "); buf_s(b, c->shown); buf_s(b, ">"); return; }
        buf_s(b, "<dir "); buf_s(b, c->shown); buf_s(b, c->write ? ">" : " (read-only)>"); return;
    }
    case K_MAP: case K_SET: {
        Map *m = AS_MAP(v); int first = 1;
        if (v.u.o->kind == K_SET && m->live == 0) { buf_s(b, "set()"); return; }
        buf_s(b, "{");
        for (int64_t e = 0; e < m->n; e++) {
            if (!m->alive[e]) continue;
            if (!first) buf_s(b, ", ");
            first = 0;
            fmt_repr(b, m->k[e]);
            if (v.u.o->kind == K_MAP) { buf_s(b, ": "); fmt_repr(b, m->v[e]); }
        }
        buf_s(b, "}"); return;
    }
    }
}
/* Display: strings raw, everything else as repr */
static void fmt_display(Buf *b, V v) {
    if (IS_OBJ(v, K_STR)) buf_put(b, AS_STR(v)->data, AS_STR(v)->len);
    else fmt_repr(b, v);
}

/* ---------------- lists: operations ---------------- */

/* copy-on-write: a fresh list holding new references to every element */
static List *list_clone(List *src) {
    List *l = list_new(src->len);
    l->st = src->st;
    if (src->len) {
        list_grow(l, src->len);
        if (src->st == ST_V) for (int64_t i = 0; i < src->len; i++) LV(l)[i] = cpy(LV(src)[i]);
        else memcpy(l->d, src->d, st_width(src->st) * src->len);
    }
    l->len = src->len;
    return l;
}
/* push consumes `list` and `x` */
static inline V rt_push(V list, V x, int line, int col) {
    if (!IS_OBJ(list, K_LIST)) rt_error(line, col, "bad arguments to `push`");
    List *l = AS_LIST(list);
    if (RC_OF(&l->h) == 1) { list_push_raw(l, x); return list; }        /* unique: in place */
    List *c = list_clone(l); drop(list); list_push_raw(c, x); return mk_obj(c);
}
#define PUSH_TYPED(NAME, CT, ST, ARR, MK)                                                   \
    static inline V NAME(V list, CT x, int line, int col) {                                  \
        List *l = AS_LIST(list);                                                             \
        if (RC_OF(&l->h) == 1 && l->st == ST && l->len < l->cap) { ARR(l)[l->len++] = x; return list; } \
        return rt_push(list, MK(x), line, col);                                              \
    }
PUSH_TYPED(rt_push_i, int64_t, ST_INT, LI, mk_int)
PUSH_TYPED(rt_push_f, double, ST_FLOAT, LF, mk_float)
PUSH_TYPED(rt_push_b, int, ST_BOOL, LB, mk_bool)

#define NEG_HINT(i) ((i) < 0 ? " (Trine has no negative indexes: the last one is len - 1)" : "")
static void bounds_fail(int64_t i, int64_t len, int line, int col) {
    rt_errorf(line, col, "index %lld is out of bounds for a list of length %lld%s", (long long)i, (long long)len, NEG_HINT(i));
}
#ifdef TRINE_VERIFY_BOUNDS
#define VERIFY_ERASED(checked, i, len, line, col) \
    if (!(checked) && ((i) < 0 || (i) >= (len))) rt_errorf(line, col, "verifier bug: index %lld proven in bounds", (long long)(i));
#define ARITH_ERASED(x, OP, F, y, line, col) \
    ({ int64_t r_; if (__builtin_##F##_overflow((x), (y), &r_)) rt_errorf(line, col, "verifier bug: arithmetic proven not to overflow"); r_; })
#else
#define VERIFY_ERASED(checked, i, len, line, col)
#define ARITH_ERASED(x, OP, F, y, line, col) ((x) OP (y))
#endif

/* xs[i] = v on a slot: in place when unique, copy otherwise. Consumes v. */
static void rt_set_index_slow(V *slot, int64_t i, V val, int checked, int line, int col);
/* element write: unique, tagged storage in bounds is the common case and stays inline */
static inline void rt_set_index(V *slot, int64_t i, V val, int checked, int line, int col) {
    if (IS_OBJ(*slot, K_LIST)) {
        List *l = AS_LIST(*slot);
        if (RC_OF(&l->h) == 1 && l->st == ST_V && (!checked || (i >= 0 && i < l->len))) {
            VERIFY_ERASED(checked, i, l->len, line, col)
            V old = LV(l)[i]; LV(l)[i] = val; drop(old); return;
        }
    }
    rt_set_index_slow(slot, i, val, checked, line, col);
}
static void rt_set_index_slow(V *slot, int64_t i, V val, int checked, int line, int col) {
    if (!IS_OBJ(*slot, K_LIST)) rt_error(line, col, "not a list");
    List *l = AS_LIST(*slot);
    if (checked && (i < 0 || i >= l->len)) bounds_fail(i, l->len, line, col);
    VERIFY_ERASED(checked, i, l->len, line, col)
    if (RC_OF(&l->h) != 1) { List *c = list_clone(l); drop(*slot); *slot = mk_obj(c); l = c; }
    list_set(l, i, val);
}
#define SET_TYPED(NAME, CT, ST, ARR, MK)                                                     \
    static inline void NAME(V *slot, int64_t i, CT x, int checked, int line, int col) {      \
        List *l = AS_LIST(*slot);                                                            \
        if (RC_OF(&l->h) == 1 && l->st == ST && (!checked || (i >= 0 && i < l->len))) {           \
            VERIFY_ERASED(checked, i, l->len, line, col)                                     \
            ARR(l)[i] = x; return;                                                           \
        }                                                                                    \
        rt_set_index(slot, i, MK(x), checked, line, col);                                    \
    }
SET_TYPED(rt_set_index_i, int64_t, ST_INT, LI, mk_int)
SET_TYPED(rt_set_index_f, double, ST_FLOAT, LF, mk_float)
SET_TYPED(rt_set_index_b, int, ST_BOOL, LB, mk_bool)

/* element read; for tagged storage the result is borrowed (the caller dups unless the IR borrows) */
static V rt_index_slow(V base, int64_t i, int checked, int line, int col);
static inline V rt_index(V base, int64_t i, int checked, int line, int col) {
    if (IS_OBJ(base, K_LIST)) {
        List *l = AS_LIST(base);
        if (l->st == ST_V && (!checked || (i >= 0 && i < l->len))) { VERIFY_ERASED(checked, i, l->len, line, col) return LV(l)[i]; }
    }
    return rt_index_slow(base, i, checked, line, col);
}
static V rt_index_slow(V base, int64_t i, int checked, int line, int col) {
    if (IS_OBJ(base, K_LIST)) {
        List *l = AS_LIST(base);
        if (checked && (i < 0 || i >= l->len)) bounds_fail(i, l->len, line, col);
        VERIFY_ERASED(checked, i, l->len, line, col)
        return list_get(l, i);
    }
    if (IS_OBJ(base, K_STR)) {
        Str *s = AS_STR(base);
        if (i < 0 || i >= s->nchars)
            rt_errorf(line, col, "index %lld is out of bounds for a string of length %lld%s", (long long)i, (long long)s->nchars, NEG_HINT(i));
        int64_t off = utf8_offset(s, i);
        return rt_char_str(s->data + off, utf8_len_at(s, off)); /* interned: immortal */
    }
    rt_error(line, col, "can't index into this value");
    return UNIT;
}
/* `xs[i]` that is overwritten right after: a unique list gives up the element (leaving Unit)
   instead of sharing it, so the element stays unique and can be updated in place. */
static inline V rt_index_take(V *slot, int64_t i, int checked, int line, int col) {
    if (IS_OBJ(*slot, K_LIST)) {
        List *l = AS_LIST(*slot);
        if (RC_OF(&l->h) == 1 && l->st == ST_V && (!checked || (i >= 0 && i < l->len))) {
            VERIFY_ERASED(checked, i, l->len, line, col)
            V *d = (V *)l->d;
            V el = d[i];
            d[i] = UNIT;
            return el;
        }
    }
    return cpy(rt_index(*slot, i, checked, line, col));
}
/* Lists whose elements are always heap objects (the type says so: records, strings, lists, ...):
   when non-empty their storage is tagged, so element access needs no storage or kind test. */
#ifdef TRINE_VERIFY_BOUNDS
#define VERIFY_OBJ_LIST(l, line, col) if ((l)->len && (l)->st != ST_V) rt_errorf(line, col, "internal error: object list with scalar storage");
#else
#define VERIFY_OBJ_LIST(l, line, col)
#endif
static inline V rt_index_o(V base, int64_t i, int checked, int line, int col) {
    List *l = AS_LIST(base);
    if (__builtin_expect(l->st >= ST_R0, 0)) list_generalize(l);
    if (checked && (i < 0 || i >= l->len)) bounds_fail(i, l->len, line, col);
    VERIFY_ERASED(checked, i, l->len, line, col)
    VERIFY_OBJ_LIST(l, line, col)
    return LV(l)[i];
}
static inline V rt_index_take_o(V *slot, int64_t i, int checked, int line, int col) {
    List *l = AS_LIST(*slot);
    if (__builtin_expect(l->st >= ST_R0, 0)) list_generalize(l);
    if (checked && (i < 0 || i >= l->len)) bounds_fail(i, l->len, line, col);
    VERIFY_ERASED(checked, i, l->len, line, col)
    VERIFY_OBJ_LIST(l, line, col)
    if (RC_OF(&l->h) == 1) { V el = LV(l)[i]; LV(l)[i] = UNIT; return el; }
    return cpy(LV(l)[i]);
}
static inline void rt_set_index_o(V *slot, int64_t i, V val, int checked, int line, int col) {
    List *l = AS_LIST(*slot);
    if (RC_OF(&l->h) == 1 && l->st == ST_V && (!checked || (i >= 0 && i < l->len))) {
        VERIFY_ERASED(checked, i, l->len, line, col)
        V old = LV(l)[i]; LV(l)[i] = val; drop(old); return;
    }
    rt_set_index_slow(slot, i, val, checked, line, col);
}
#define INDEX_TYPED(NAME, CT, ST, ARR, FIELD)                                                \
    static inline CT NAME(V base, int64_t i, int checked, int line, int col) {               \
        List *l = AS_LIST(base);                                                             \
        if (checked && (i < 0 || i >= l->len)) bounds_fail(i, l->len, line, col);            \
        VERIFY_ERASED(checked, i, l->len, line, col)                                         \
        if (l->st == ST) return ARR(l)[i];                                                   \
        return (CT)list_get(l, i).u.FIELD;                                                   \
    }
INDEX_TYPED(rt_index_i, int64_t, ST_INT, LI, i)
INDEX_TYPED(rt_index_f, double, ST_FLOAT, LF, f)
INDEX_TYPED(rt_index_b, int, ST_BOOL, LB, i)

/* ---------------- equality & ordering ---------------- */

static int rt_eq(V a, V b, int line, int col) {
    if (a.tag == T_IMM || b.tag == T_IMM) {
        if (!IS_CTOR(a) || !IS_CTOR(b) || CTOR_ID(a) != CTOR_ID(b) || CTOR_N(a) != CTOR_N(b)) return 0;
        return rt_eq(CTOR_F(a, 0), CTOR_F(b, 0), line, col);
    }
    if (a.tag != b.tag) {
        if (a.tag == T_FN || a.tag == T_BUILTIN || a.tag == T_CTORFN || b.tag == T_FN || b.tag == T_BUILTIN || b.tag == T_CTORFN)
            rt_error(line, col, "functions can't be compared for equality");
        return 0;
    }
    switch (a.tag) {
    case T_UNIT: return 1;
    case T_INT: case T_BOOL: return a.u.i == b.u.i;
    case T_FLOAT: return a.u.f == b.u.f;
    case T_OBJ: break;
    default: rt_error(line, col, "functions can't be compared for equality");
    }
    if (a.u.o->kind == K_CAP || b.u.o->kind == K_CAP) rt_error(line, col, "capabilities can't be compared for equality");
    if (a.u.o->kind == K_TASK || b.u.o->kind == K_TASK) rt_error(line, col, "tasks can't be compared for equality");
    if (a.u.o == b.u.o && a.u.o->kind != K_CLOSURE) return 1;
    if (a.u.o->kind != b.u.o->kind) return 0;
    switch (a.u.o->kind) {
    case K_STR: return AS_STR(a)->len == AS_STR(b)->len && memcmp(AS_STR(a)->data, AS_STR(b)->data, AS_STR(a)->len) == 0;
    case K_LIST: {
        List *x = AS_LIST(a), *y = AS_LIST(b);
        if (x->len != y->len) return 0;
        for (int64_t i = 0; i < x->len; i++) if (!rt_eq(list_get(x, i), list_get(y, i), line, col)) return 0;
        return 1;
    }
    case K_CTOR: {
        Ctor *x = AS_CTOR(a), *y = AS_CTOR(b);
        if (x->ctor != y->ctor) return 0;
        for (int i = 0; i < x->n; i++) if (!rt_eq(x->f[i], y->f[i], line, col)) return 0;
        return 1;
    }
    case K_MAP: case K_SET: return map_eq(AS_MAP(a), AS_MAP(b), line, col);
    default: rt_error(line, col, "functions can't be compared for equality");
    }
    return 0;
}
static int rt_cmp(V a, V b, int line, int col) {
    if (a.tag == T_INT && b.tag == T_INT) return (a.u.i > b.u.i) - (a.u.i < b.u.i);
    if (a.tag == T_FLOAT && b.tag == T_FLOAT) {
        if (isnan(a.u.f) || isnan(b.u.f)) rt_error(line, col, "can't compare NaN");
        return (a.u.f > b.u.f) - (a.u.f < b.u.f);
    }
    if (IS_OBJ(a, K_STR) && IS_OBJ(b, K_STR)) {
        Str *x = AS_STR(a), *y = AS_STR(b);
        int64_t n = x->len < y->len ? x->len : y->len;
        int c = memcmp(x->data, y->data, n);
        if (c) return c < 0 ? -1 : 1;
        return (x->len > y->len) - (x->len < y->len);
    }
    if (IS_OBJ(a, K_CTOR) && IS_OBJ(b, K_CTOR)) {           /* tuples: element by element */
        Ctor *x = AS_CTOR(a), *y = AS_CTOR(b);
        const char *nm = trine_ctor_names[x->ctor];
        if (x->ctor == y->ctor && nm[0] == '#' && nm[1] == 'T') {
            for (int i = 0; i < x->n; i++) { int c = rt_cmp(x->f[i], y->f[i], line, col); if (c) return c; }
            return 0;
        }
    }
    rt_error(line, col, "values are not comparable");
    return 0;
}

/* inline fast paths: Int/Int comparisons and equality never leave the caller */
#define CMP_FAST(a, b, OP, line, col) \
    ((a).tag == T_INT && (b).tag == T_INT ? ((a).u.i OP (b).u.i) : (rt_cmp((a), (b), (line), (col)) OP 0))
#define EQ_FAST(a, b, line, col) \
    (((a).tag == T_INT && (b).tag == T_INT) || ((a).tag == T_BOOL && (b).tag == T_BOOL) ? ((a).u.i == (b).u.i) : rt_eq((a), (b), (line), (col)))

/* ---------------- arithmetic ---------------- */

#define OVERFLOW_MSG "integer overflow (Trine Ints never silently wrap)"
/* Int division rounds toward negative infinity and `%` takes the sign of the divisor (floor
   division, SPEC 4; Python's // and %); Float `%` follows the same sign rule */
static inline int64_t rt_idiv(int64_t x, int64_t y, int line, int col) {
    if (y == 0) rt_error(line, col, "division by zero");
    if (x == INT64_MIN && y == -1) rt_error(line, col, OVERFLOW_MSG);
    int64_t q = x / y, r = x % y;
    if (r != 0 && ((r < 0) != (y < 0))) q -= 1;
    return q;
}
static inline int64_t rt_imod(int64_t x, int64_t y, int line, int col) {
    if (y == 0) rt_error(line, col, "division by zero");
    if (x == INT64_MIN && y == -1) rt_error(line, col, OVERFLOW_MSG);
    int64_t r = x % y;
    if (r != 0 && ((r < 0) != (y < 0))) r += y;
    return r;
}
static inline double rt_fmod(double x, double y) {
    double r = fmod(x, y);
    if (r != 0 && ((r < 0) != (y < 0))) r += y;
    return r;
}
static V arith_slow(int op, V a, V b, int line, int col);
enum { OP_ADD, OP_SUB, OP_MUL, OP_DIV, OP_MOD };
static inline V rt_add(V a, V b, int line, int col) {
    if (a.tag == T_INT && b.tag == T_INT) { int64_t r; if (__builtin_add_overflow(a.u.i, b.u.i, &r)) rt_error(line, col, OVERFLOW_MSG); return mk_int(r); }
    return arith_slow(OP_ADD, a, b, line, col);
}
static inline V rt_sub(V a, V b, int line, int col) {
    if (a.tag == T_INT && b.tag == T_INT) { int64_t r; if (__builtin_sub_overflow(a.u.i, b.u.i, &r)) rt_error(line, col, OVERFLOW_MSG); return mk_int(r); }
    return arith_slow(OP_SUB, a, b, line, col);
}
static inline V rt_mul(V a, V b, int line, int col) {
    if (a.tag == T_INT && b.tag == T_INT) { int64_t r; if (__builtin_mul_overflow(a.u.i, b.u.i, &r)) rt_error(line, col, OVERFLOW_MSG); return mk_int(r); }
    return arith_slow(OP_MUL, a, b, line, col);
}
static V rt_div(V a, V b, int line, int col) { return arith_slow(OP_DIV, a, b, line, col); }
static V rt_mod(V a, V b, int line, int col) { return arith_slow(OP_MOD, a, b, line, col); }
static V arith_slow(int op, V a, V b, int line, int col) {
    if (a.tag == T_INT && b.tag == T_INT) {
        int64_t x = a.u.i, y = b.u.i;
        if (y == 0) rt_error(line, col, "division by zero");
        if (x == INT64_MIN && y == -1) rt_error(line, col, OVERFLOW_MSG);
        return mk_int(op == OP_DIV ? rt_idiv(x, y, line, col) : rt_imod(x, y, line, col));
    }
    if (a.tag == T_FLOAT && b.tag == T_FLOAT) {
        double x = a.u.f, y = b.u.f;
        switch (op) {
        case OP_ADD: return mk_float(x + y);
        case OP_SUB: return mk_float(x - y);
        case OP_MUL: return mk_float(x * y);
        case OP_DIV: return mk_float(x / y);
        default: return mk_float(rt_fmod(x, y));
        }
    }
    if (op == OP_ADD && IS_OBJ(a, K_STR) && IS_OBJ(b, K_STR)) {
        Str *x = AS_STR(a), *y = AS_STR(b);
        Str *r = rt_alloc(sizeof(Str) + x->len + y->len + 1);
        r->h.rc = 1; r->h.kind = K_STR; r->len = x->len + y->len;
        memcpy(r->data, x->data, x->len); memcpy(r->data + x->len, y->data, y->len); r->data[r->len] = 0;
        r->nchars = x->nchars + y->nchars; r->ascii = x->ascii && y->ascii;
        return mk_obj(r);
    }
    if (op == OP_ADD && IS_OBJ(a, K_LIST) && IS_OBJ(b, K_LIST)) {   /* lists: a new list, a then b */
        V r = mk_obj(list_clone(AS_LIST(a)));
        List *y = AS_LIST(b);
        for (int64_t i = 0; i < y->len; i++) r = rt_push(r, cpy(list_get(y, i)), line, col);
        return r;
    }
    Buf ba = {0}, bb = {0};
    fmt_repr(&ba, a); fmt_repr(&bb, b);
    rt_errorf(line, col, "unsupported operands %s and %s", ba.p, bb.p);
    return UNIT;
}
/* `a + b` where the caller gives up `a`: a unique string grows in place (amortized doubling)
   instead of being copied, so `s = s + t` in a loop is linear */
static V rt_add_own(V a, V b, int line, int col) {
    /* `xs = xs + ys` with a unique xs: appended in place */
    if (IS_OBJ(a, K_LIST) && IS_OBJ(b, K_LIST) && RC_OF(a.u.o) == 1 && a.u.o != b.u.o) {
        List *y = AS_LIST(b);
        for (int64_t i = 0; i < y->len; i++) a = rt_push(a, cpy(list_get(y, i)), line, col);
        return a;
    }
    if (IS_OBJ(a, K_STR) && IS_OBJ(b, K_STR) && RC_OF(a.u.o) == 1 && a.u.o != b.u.o) {
        Str *x = AS_STR(a), *y = AS_STR(b);
        size_t need = sizeof(Str) + x->len + y->len + 1;
        if (x->h.cls) {
            /* a pooled string: append in place while it fits its cell, else move it to malloc */
            if (need <= ((size_t)x->h.cls << 4)) goto append;
            Str *m = malloc(need * 2);
            if (!m) rt_oom();
            memcpy(m, x, sizeof(Str) + x->len + 1);
            rt_free(&x->h);
            m->h.cls = 0;
            rt_link(&m->h);
            x = m;
            goto append;
        }
        if (rt_usable_size(x) < need) { x = realloc(x, need * 2); if (!x) rt_oom(); rt_moved(&x->h); }
    append:
        memcpy(x->data + x->len, y->data, y->len);
        x->len += y->len; x->data[x->len] = 0;
        x->nchars += y->nchars; x->ascii = x->ascii && y->ascii;
        return mk_obj(x);
    }
    V r = rt_add(a, b, line, col);
    drop(a);
    return r;
}
/* str(Int) without printf */
static V rt_str_i(int64_t v) {
    char t[24]; int n = 0; uint64_t u = v < 0 ? (uint64_t)0 - (uint64_t)v : (uint64_t)v;
    do { t[23 - n++] = (char)('0' + u % 10); u /= 10; } while (u);
    if (v < 0) t[23 - n++] = '-';
    return str_v_ascii(t + 24 - n, n);
}

static V rt_neg(V a, int line, int col) {
    if (a.tag == T_INT) { if (a.u.i == INT64_MIN) rt_error(line, col, "integer overflow"); return mk_int(-a.u.i); }
    if (a.tag == T_FLOAT) return mk_float(-a.u.f);
    rt_error(line, col, "bad operand"); return UNIT;
}

/* ---------------- builtins (arguments borrowed, result owned) ---------------- */

/* ---------------- output in program order (28b) ----------------
   A task's output appears as if the task ran at its `spawn`: each task writes into its own
   segment, the code after a `spawn` into a new one after it, and segments are written out in
   order as they complete. Without tasks, output goes straight to stdout. */
/* code: an `exit(status)` in program order (status + 1; 0: none) */
typedef struct Seg { char *p; int64_t n, cap; int done; char *err; int code; struct Seg *next; } Seg;
static rt_mutex_t seg_mu = RT_MUTEX_INIT;
static Seg *seg_head = NULL;
static __thread Seg *my_seg = NULL;
static Seg *seg_new(void) { Seg *s = calloc(1, sizeof(Seg)); if (!s) rt_oom(); return s; }
/* write out completed segments from the front (lock held) */
static void seg_flush_locked(void) {
    while (seg_head && seg_head->done && !seg_head->err) {
        Seg *s = seg_head;
        if (s->n) fwrite(s->p, 1, s->n, stdout);
        seg_head = s->next;
        free(s->p); free(s);
    }
}
static void rt_out(const char *p, int64_t n) {
    if (!my_seg) { fwrite(p, 1, n, stdout); return; }
    rt_mutex_lock(&seg_mu);
    if (my_seg == seg_head && !rt_task_jb) {
        /* the program's own segment reached the front: everything before it is out */
        if (my_seg->n) fwrite(my_seg->p, 1, my_seg->n, stdout);
        fwrite(p, 1, n, stdout);
        seg_head = my_seg->next;
        free(my_seg->p); free(my_seg);
        my_seg = NULL;
    } else {
        Seg *s = my_seg;
        if (s->n + n > s->cap) { s->cap = (s->n + n) * 2 + 64; s->p = realloc(s->p, s->cap); if (!s->p) rt_oom(); }
        memcpy(s->p + s->n, p, n); s->n += n;
    }
    rt_mutex_unlock(&seg_mu);
}

static V rt_print(V v) {
    Buf b = {0}; fmt_display(&b, v); buf_s(&b, "\n");
    if (rt_max_output >= 0) {
        if (rt_emitted + b.n > rt_max_output) { free(b.p); rt_attempt_jb = NULL; rt_errorf(0, 0, "output limit reached (--max-output=%lld)", (long long)rt_max_output); }
        rt_emitted += b.n;
    }
    rt_out(b.p, b.n); free(b.p);
    return UNIT;
}
static V rt_str(V v) { Buf b = {0}; fmt_display(&b, v); V r = str_v(b.p ? b.p : "", b.n); free(b.p); return r; }
static inline int64_t rt_len_i(V v, int line, int col) {
    if (IS_OBJ(v, K_LIST)) return AS_LIST(v)->len;
    if (IS_OBJ(v, K_MAP) || IS_OBJ(v, K_SET)) return AS_MAP(v)->live;
    if (IS_OBJ(v, K_STR)) return AS_STR(v)->nchars;
    rt_error(line, col, "bad arguments to `len`"); return 0;
}
static V rt_len(V v, int line, int col) {
    if (IS_OBJ(v, K_LIST)) return mk_int(AS_LIST(v)->len);
    if (IS_OBJ(v, K_MAP) || IS_OBJ(v, K_SET)) return mk_int(AS_MAP(v)->live);
    if (IS_OBJ(v, K_STR)) return mk_int(AS_STR(v)->nchars);
    rt_error(line, col, "bad arguments to `len`"); return UNIT;
}
static V rt_range2(int64_t a, int64_t z) {
    List *l = list_new(0);
    l->st = ST_INT;
    if (z > a) {
        if ((uint64_t)z - (uint64_t)a > (uint64_t)INT64_MAX) rt_oom(); /* more elements than an Int counts */
        list_grow(l, z - a); for (int64_t i = a; i < z; i++) LI(l)[i - a] = i; l->len = z - a;
    }
    return mk_obj(l);
}
static V rt_chars(V s) {
    Str *x = AS_STR(s); List *l = list_new(x->nchars);
    for (int64_t off = 0; off < x->len;) { int64_t n = utf8_len_at(x, off); list_push_raw(l, rt_char_str(x->data + off, n)); off += n; }
    return mk_obj(l);
}
static V rt_join(V xs, V sep) {
    List *l = AS_LIST(xs); Str *s = AS_STR(sep); Buf b = {0};
    for (int64_t i = 0; i < l->len; i++) { if (i) buf_put(&b, s->data, s->len); fmt_display(&b, list_get(l, i)); }
    V r = str_v(b.p ? b.p : "", b.n); free(b.p); return r;
}
static V rt_split(V sv, V sepv, int line, int col) {
    Str *s = AS_STR(sv), *sep = AS_STR(sepv);
    if (sep->len == 0) rt_error(line, col, "split: separator must not be empty");
    List *l = list_new(4); int64_t start = 0;
    const char *base = s->data, *end = s->data + s->len;
    int64_t m = sep->len;
    const char *p = base;
    /* find the separator's first byte with memchr, then compare the rest */
    while (end - p >= m) {
        const char *q = memchr(p, sep->data[0], (size_t)(end - p - m + 1));
        if (!q) break;
        if (m == 1 || memcmp(q + 1, sep->data + 1, m - 1) == 0) {
            int64_t i = q - base;
            list_push_raw(l, s->ascii ? str_v_ascii(base + start, i - start) : str_v(base + start, i - start));
            start = i + m; p = base + start;
        } else p = q + 1;
    }
    list_push_raw(l, s->ascii ? str_v_ascii(base + start, s->len - start) : str_v(base + start, s->len - start));
    return mk_obj(l);
}
/* ---------------- maps and sets ---------------- */

static inline uint64_t mix64(uint64_t h) { h ^= h >> 33; h *= 0xff51afd7ed558ccdULL; h ^= h >> 33; h *= 0xc4ceb9fe1a85ec53ULL; h ^= h >> 33; return h; }
/* structural hash, consistent with rt_eq for key types (Int, Bool, Str, Unit, lists and
   constructors of those) */
static uint64_t rt_hash(V v) {
    switch (v.tag) {
    case T_INT: return mix64((uint64_t)v.u.i);
    case T_BOOL: return mix64((uint64_t)v.u.i ^ 0x9e3779b97f4a7c15ULL);
    case T_UNIT: return 0x2545f4914f6cdd1dULL;
    case T_IMM: return mix64(mix64((uint64_t)CTOR_ID(v) + 0x51ed27) * 31 + rt_hash(imm_field(v)));
    case T_OBJ: break;
    default: return 0;
    }
    switch (v.u.o->kind) {
    case K_STR: { Str *s = AS_STR(v); uint64_t h = 1469598103934665603ULL; for (int64_t i = 0; i < s->len; i++) { h ^= (uint8_t)s->data[i]; h *= 1099511628211ULL; } return mix64(h); }
    case K_LIST: { List *l = AS_LIST(v); uint64_t h = mix64((uint64_t)l->len + 7); for (int64_t i = 0; i < l->len; i++) h = mix64(h * 31 + rt_hash(list_get(l, i))); return h; }
    case K_CTOR: { Ctor *c = AS_CTOR(v); uint64_t h = mix64((uint64_t)c->ctor + 0x51ed27); for (int i = 0; i < c->n; i++) h = mix64(h * 31 + rt_hash(c->f[i])); return h; }
    default: return 0;
    }
}
static Map *map_new(int kind) {
    Map *m = calloc(1, sizeof(Map));
    if (!m) { fprintf(stderr, "out of memory\n"); exit(1); }
    m->h.rc = 1; m->h.kind = kind; trine_live++; rt_link(&m->h);
    return m;
}
static void map_free_parts(Map *m) {
    for (int64_t e = 0; e < m->n; e++) if (m->alive[e]) { drop(m->k[e]); if (m->h.kind == K_MAP) drop(m->v[e]); }
    free(m->k); free(m->v); free(m->hs); free(m->alive); free(m->ix);
}
static void map_reindex(Map *m, int64_t ixcap) {
    free(m->ix);
    m->ixcap = ixcap; m->ix = malloc(sizeof(int64_t) * ixcap);
    if (!m->ix) { fprintf(stderr, "out of memory\n"); exit(1); }
    for (int64_t j = 0; j < ixcap; j++) m->ix[j] = -1;
    for (int64_t e = 0; e < m->n; e++) {
        if (!m->alive[e]) continue;
        int64_t j = (int64_t)(m->hs[e] & (uint64_t)(ixcap - 1));
        while (m->ix[j] >= 0) j = (j + 1) & (ixcap - 1);
        m->ix[j] = e;
    }
}
static int64_t map_find(Map *m, V k, uint64_t h) {
    if (!m->ixcap) return -1;
    int64_t j = (int64_t)(h & (uint64_t)(m->ixcap - 1));
    while (m->ix[j] >= 0) {
        int64_t e = m->ix[j];
        if (m->alive[e] && m->hs[e] == h && rt_eq(m->k[e], k, 0, 0)) return e;
        j = (j + 1) & (m->ixcap - 1);
    }
    return -1;
}
/* drop dead entries, keeping order */
static void map_compact(Map *m) {
    int64_t w = 0;
    for (int64_t e = 0; e < m->n; e++) if (m->alive[e]) { m->k[w] = m->k[e]; if (m->v) m->v[w] = m->v[e]; m->hs[w] = m->hs[e]; m->alive[w] = 1; w++; }
    m->n = w;
    int64_t c = 8; while (c < 2 * (w + 1)) c *= 2;
    map_reindex(m, c);
}
/* insert or replace (ownership of k and v moves in; a replaced key keeps its position) */
static void map_put(Map *m, V k, V v) {
    uint64_t h = rt_hash(k);
    int64_t e = map_find(m, k, h);
    if (e >= 0) { if (m->h.kind == K_MAP) { drop(m->v[e]); m->v[e] = v; } drop(k); return; }
    if (m->n > 16 && m->n > 2 * m->live) map_compact(m);
    if (m->n == m->cap) {
        int64_t c = m->cap ? m->cap * 2 : 4;
        m->k = realloc(m->k, sizeof(V) * c); m->v = realloc(m->v, sizeof(V) * c);
        m->hs = realloc(m->hs, sizeof(uint64_t) * c); m->alive = realloc(m->alive, c);
        if (!m->k || !m->v || !m->hs || !m->alive) { fprintf(stderr, "out of memory\n"); exit(1); }
        m->cap = c;
    }
    e = m->n++;
    m->k[e] = k; m->v[e] = m->h.kind == K_MAP ? v : UNIT; m->hs[e] = h; m->alive[e] = 1; m->live++;
    if (m->h.kind != K_MAP) drop(v);
    if (2 * (m->n + 1) > m->ixcap) map_reindex(m, m->ixcap ? m->ixcap * 2 : 8);
    else { int64_t j = (int64_t)(h & (uint64_t)(m->ixcap - 1)); while (m->ix[j] >= 0) j = (j + 1) & (m->ixcap - 1); m->ix[j] = e; }
}
static void map_del(Map *m, V k) {
    int64_t e = map_find(m, k, rt_hash(k));
    if (e < 0) return;
    m->alive[e] = 0; m->live--;
    drop(m->k[e]); if (m->h.kind == K_MAP) drop(m->v[e]);
}
/* copy-on-write: a fresh table holding new references */
static Map *map_clone(Map *src) {
    Map *m = map_new(src->h.kind);
    for (int64_t e = 0; e < src->n; e++) if (src->alive[e]) map_put(m, cpy(src->k[e]), src->h.kind == K_MAP ? cpy(src->v[e]) : UNIT);
    return m;
}
/* a table this caller may change: `c` is handed over (consumed) */
static Map *map_own(V c) {
    Map *m = AS_MAP(c);
    if (RC_OF(&m->h) == 1) return m;
    Map *x = map_clone(m); drop(c); return x;
}
static int map_eq(Map *a, Map *b, int line, int col) {
    if (a->live != b->live) return 0;
    for (int64_t e = 0; e < a->n; e++) {
        if (!a->alive[e]) continue;
        int64_t f = map_find(b, a->k[e], a->hs[e]);
        if (f < 0) return 0;
        if (a->h.kind == K_MAP && !rt_eq(a->v[e], b->v[f], line, col)) return 0;
    }
    return 1;
}
static V map_list(Map *m, int vals) {
    List *l = list_new(0);
    for (int64_t e = 0; e < m->n; e++) if (m->alive[e]) list_push_raw(l, cpy(vals ? m->v[e] : m->k[e]));
    return mk_obj(l);
}
static V rt_key_missing(V k, int line, int col) {
    Buf b = {0}; fmt_repr(&b, k);
    rt_errorf(line, col, "key %s is not in the map", b.p);
    return UNIT;
}
/* pop(xs), truncate(xs, n), swap(c, i, v) with the collection handed over: in place when unique
   (#14, #19; messages as interp.rs list_own). `a` are borrowed (swap copies v in). */
static V rt_pair(V a, V b);
static V cap_some(V x);
static V cap_none(void);
static V rt_list_own(int id, V c, V *a, int line, int col) {
    if (id == 109 && IS_OBJ(c, K_MAP)) {                                            /* swap on a Map */
        Map *m = map_own(c); int64_t e = map_find(m, a[0], rt_hash(a[0]));
        if (e < 0) { drop(mk_obj(m)); return rt_key_missing(a[0], line, col); }
        V old = m->v[e]; m->v[e] = cpy(a[1]);
        return rt_pair(old, mk_obj(m));
    }
    if (!IS_OBJ(c, K_LIST)) rt_errorf(line, col, "bad arguments");
    List *l = AS_LIST(c);
    if (id == 101 && l->len == 0) return rt_pair(c, cap_none());                     /* pop of [] */
    if (id == 102) {
        int64_t n = a[0].u.i;
        if (n < 0 || n > l->len) rt_errorf(line, col, "can't truncate a list of length %lld to %lld", (long long)l->len, (long long)n);
        if (n == l->len) return c;
    }
    if (id == 109) {
        int64_t i = a[0].u.i;
        if (i < 0 || i >= l->len) bounds_fail(i, l->len, line, col);
    }
    if (RC_OF(&l->h) != 1) { List *cl = list_clone(l); drop(c); l = cl; c = mk_obj(l); }
    switch (id) {
    case 101: {                                                                    /* pop */
        if (l->st >= ST_R0) list_generalize(l);
        V last = list_get(l, l->len - 1);  /* tagged storage: the list's reference moves out */
        l->len--;
        return rt_pair(c, cap_some(last));
    }
    case 102: {                                                                    /* truncate */
        int64_t n = a[0].u.i;
        /* tagged storage holds references; typed and flat-record storage hold plain numbers */
        if (l->st == ST_V) for (int64_t i = n; i < l->len; i++) drop(LV(l)[i]);
        l->len = n;
        return c;
    }
    default: {                                                                     /* swap */
        int64_t i = a[0].u.i; V v = cpy(a[1]);
        if (l->st != ST_V && l->st != st_of(v)) list_generalize(l);
        V old;
        if (l->st == ST_V) { old = LV(l)[i]; LV(l)[i] = v; }
        else { old = list_get(l, i); list_store(l, i, v); }
        return rt_pair(old, c);
    }
    }
}
/* add(s, x) / remove(c, k) / m[k] = v with the collection handed over: in place when unique.
   `m[k] = v` hands over the key and the value too (a new key is stored as it is, not copied). */
static V rt_coll_own(int id, V c, V *a, int line, int col) {
    if (id == 21 && IS_OBJ(c, K_SET)) { Map *m = map_own(c); map_put(m, cpy(a[0]), UNIT); return mk_obj(m); }
    if (id == 20 && (IS_OBJ(c, K_SET) || IS_OBJ(c, K_MAP))) { Map *m = map_own(c); map_del(m, a[0]); return mk_obj(m); }
    if (id == 30 && IS_OBJ(c, K_MAP)) { Map *m = map_own(c); map_put(m, a[0], a[1]); return mk_obj(m); }
    rt_errorf(line, col, "bad arguments");
    return UNIT;
}

/* ---------------- capability-gated I/O (roadmap #21; mirrors src/sysio.rs) ----------------
   Authority is a value: main(sys) receives the only Sys. Dir capabilities exist only for
   directories granted on the command line, and can only be narrowed. Names that escape a
   directory (`..`, absolute paths, symbolic links) are refused; the last step of a write never
   follows a link. Messages are identical to the interpreter's. */

static Ctor *ctor_new(int ctor, int n);
static int trine_ctor_ok = -1, trine_ctor_err = -1, trine_ctor_some = -1, trine_ctor_none = -1, trine_ctor_t2 = -1, trine_ctor_t3 = -1;
static char **g_read, **g_write, **g_env, **g_args, **g_net, **g_run;
static int g_nread, g_nwrite, g_nenv = -1 /* -1: none, 0: all */, g_nargs, g_nnet = -1, g_nrun = -1;

static Cap *cap_new(int sys, int write, const char *root, const char *shown) {
    Cap *c = rt_alloc(sizeof(Cap));
    c->h.rc = 1; c->h.kind = K_CAP; c->sys = sys; c->write = write;
    c->root = root ? strdup(root) : NULL; c->shown = shown ? strdup(shown) : NULL;
    c->py = 0; c->pid = 0; c->to = c->from = NULL;
    c->lines = c->conn = 0; c->rf = NULL; c->sock = -1; c->rb = NULL; c->rbn = 0; c->net = 0; c->db = NULL; c->sq_next = NULL; c->sv = NULL;
    return c;
}
static V cap_wrap(int ctor, V x) {
    if (ctor < 0) { fflush(stdout); fprintf(stderr, "internal error: Option/Result constructors are missing\n"); exit(1); }
    if (IS_SCALAR(x)) return mk_imm(ctor, x);
    Ctor *c = ctor_new(ctor, 1); c->f[0] = x; return mk_obj(c);
}
static V cap_ok(V x) { return cap_wrap(trine_ctor_ok, x); }
static V cap_some(V x) { return cap_wrap(trine_ctor_some, x); }
static V cap_none(void) { return mk_obj(ctor_new(trine_ctor_none, 0)); }
static V cap_errf(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static V cap_errf(const char *fmt, ...) {
    char buf[2 * PATH_MAX + 256];
    va_list ap; va_start(ap, fmt); int n = vsnprintf(buf, sizeof buf, fmt, ap); va_end(ap);
    if (n < 0) n = 0;
    if (n >= (int)sizeof buf) n = (int)sizeof buf - 1;
    return cap_wrap(trine_ctor_err, str_v(buf, n));
}
/* strict UTF-8 (as Rust's str::from_utf8): length of a valid sequence at p, or 0 */
static int utf8_valid_at(const unsigned char *p, int64_t n) {
    unsigned c = p[0];
    if (c < 0x80) return 1;
    int len; unsigned lo = 0x80, hi = 0xBF;
    if (c >= 0xC2 && c <= 0xDF) len = 2;
    else if (c >= 0xE0 && c <= 0xEF) { len = 3; if (c == 0xE0) lo = 0xA0; if (c == 0xED) hi = 0x9F; }
    else if (c >= 0xF0 && c <= 0xF4) { len = 4; if (c == 0xF0) lo = 0x90; if (c == 0xF4) hi = 0x8F; }
    else return 0;
    if (n < len) return 0;
    if (p[1] < lo || p[1] > hi) return 0;
    for (int i = 2; i < len; i++) if (p[i] < 0x80 || p[i] > 0xBF) return 0;
    return len;
}
static int utf8_valid(const char *s, int64_t n) {
    for (int64_t i = 0; i < n;) { int k = utf8_valid_at((const unsigned char *)s + i, n - i); if (!k) return 0; i += k; }
    return 1;
}
/* each invalid byte becomes U+FFFD (sysio.rs `lossy` does the same) */
static V str_lossy(const char *s, int64_t n) {
    if (utf8_valid(s, n)) return str_v(s, n);
    Buf b = {0};
    for (int64_t i = 0; i < n;) {
        int k = utf8_valid_at((const unsigned char *)s + i, n - i);
        if (k) { buf_put(&b, s + i, k); i += k; } else { buf_s(&b, "\xEF\xBF\xBD"); i++; }
    }
    V r = str_v(b.p ? b.p : "", b.n); free(b.p); return r;
}
static int path_inside(const char *p, const char *root) {
    size_t n = strlen(root);
    if (strncmp(p, root, n) != 0) return 0;
    return p[n] == 0 || p[n] == '/' || (n == 1 && root[0] == '/');
}
static int granted(char **gs, int n, const char *canon) {
    for (int i = 0; i < n; i++) { char r[PATH_MAX]; if (rt_realpath(gs[i], r) && path_inside(canon, r)) return 1; }
    return 0;
}
/* open the checked path p (0 read, 1 write, 2 append) through the innermost granted directory
   holding it, with the kernel refusing any step out (rt_open_beneath); by path where it can't */
static int cap_open(const char *p, int mode) {
#if defined(__linux__)
    if (mode == 3) {  /* a directory, to list */
        char best[PATH_MAX] = "";
        for (int w = 0; w < 2; w++) {
            char **gs = w ? g_write : g_read; int n = w ? g_nwrite : g_nread;
            for (int i = 0; i < n; i++) {
                char r[PATH_MAX];
                if (rt_realpath(gs[i], r) && path_inside(p, r) && strlen(r) > strlen(best)) snprintf(best, sizeof best, "%s", r);
            }
        }
        if (!best[0]) return -1;
        const char *rel = p + strlen(best);
        while (*rel == '/') rel++;
        int fd = rt_open_beneath(best, rel, O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
        return fd == -2 ? -1 : fd;
    }
    char best[PATH_MAX] = "";
    for (int w = 0; w < 2; w++) {
        char **gs = w ? g_write : g_read; int n = w ? g_nwrite : g_nread;
        for (int i = 0; i < n; i++) {
            char r[PATH_MAX];
            if (rt_realpath(gs[i], r) && path_inside(p, r) && strlen(r) > strlen(best)) snprintf(best, sizeof best, "%s", r);
        }
    }
    if (best[0]) {
        const char *rel = p + strlen(best);
        while (*rel == '/') rel++;
        int flags = mode == 2 ? O_WRONLY | O_CREAT | O_APPEND : mode ? O_WRONLY | O_CREAT | O_TRUNC : O_RDONLY;
        int fd = rt_open_beneath(best, rel, flags | O_NOFOLLOW);
        if (fd != -2) return fd;
    }
#endif
    return rt_open_nofollow(p, mode);
}
#if defined(RT_WIN32)
/* is this part of a path a device's name, with any extension (as sysio.rs is_device)? */
static int rt_is_device(const char *p, size_t n) {
    size_t s = 0;
    while (s < n && p[s] != '.') s++;
    while (s > 0 && p[s - 1] == ' ') s--;
    char u[8];
    if (s < 3 || s > 7) return 0;
    for (size_t i = 0; i < s; i++) u[i] = p[i] >= 'a' && p[i] <= 'z' ? (char)(p[i] - 32) : p[i];
    u[s] = 0;
    if (!strcmp(u, "CON") || !strcmp(u, "PRN") || !strcmp(u, "AUX") || !strcmp(u, "NUL") || !strcmp(u, "CONIN$") || !strcmp(u, "CONOUT$")) return 1;
    if (strncmp(u, "COM", 3) && strncmp(u, "LPT", 3)) return 0;
    return (s == 4 && u[3] >= '1' && u[3] <= '9') || !strcmp(u + 3, "\xC2\xB9") || !strcmp(u + 3, "\xC2\xB2") || !strcmp(u + 3, "\xC2\xB3");
}
#endif
/* resolve `name` inside `root` into out (as sysio.rs `resolve`); NULL on success, else the error */
static V cap_resolve(const char *root, const char *name, int for_write, char *out, int *ok) {
    *ok = 0;
    if (!name[0] || rt_is_abs(name)) return cap_errf("'%s' is outside the directory", name);
#if defined(RT_WIN32)
    /* "a.txt:stream" (an alternate data stream) and "dir\\..\\x" (another separator) */
    if (strchr(name, ':') || strchr(name, '\\')) return cap_errf("'%s' is outside the directory", name);
    /* a part ending in a dot or a space: Win32 drops it ("a.txt." opens "a.txt"); refused, as in
       sysio.rs, so every engine agrees (#11) */
    for (const char *q = name; *q;) {
        const char *e = strchr(q, '/');
        size_t len = e ? (size_t)(e - q) : strlen(q);
        int dots = (len == 1 && q[0] == '.') || (len == 2 && q[0] == '.' && q[1] == '.');
        if (len && !dots && (q[len - 1] == '.' || q[len - 1] == ' '))
            return cap_errf("'%s': Windows doesn't keep a name that ends in a dot or a space", name);
        if (rt_is_device(q, len)) return cap_errf("'%s': Windows keeps that name for a device", name);
        q += len;
        if (*q == '/') q++;
    }
#endif
    /* `..` climbing above the directory is outside, whether or not the target exists */
    {
        long depth = 0;
        for (const char *q = name; *q;) {
            const char *e = strchr(q, '/');
            size_t len = e ? (size_t)(e - q) : strlen(q);
            if (len == 2 && q[0] == '.' && q[1] == '.') { if (--depth < 0) return cap_errf("'%s' is outside the directory", name); }
            else if (!(len == 0 || (len == 1 && q[0] == '.'))) depth++;
            q += len;
            if (*q == '/') q++;
        }
    }
    char joined[2 * PATH_MAX];
    snprintf(joined, sizeof joined, "%s/%s", root, name);
    char c[PATH_MAX];
    if (rt_realpath(joined, c)) {
        if (!path_inside(c, root)) return cap_errf("'%s' is outside the directory", name);
        strcpy(out, c); *ok = 1; return UNIT;
    }
    if (!for_write) return cap_errf("'%s' doesn't exist", name);
    /* a new file: its parent must exist inside, and its own name must be a plain name */
    size_t jl = strlen(joined);
    while (jl > 1 && joined[jl - 1] == '/') joined[--jl] = 0;
    char *slash = strrchr(joined, '/');
    const char *file = slash + 1;
    if (!*file || !strcmp(file, "..") || !strcmp(file, ".")) return cap_errf("'%s' is outside the directory", name);
    *slash = 0;
    if (!rt_realpath(joined, c)) return cap_errf("'%s' doesn't exist", name);
    if (!path_inside(c, root)) return cap_errf("'%s' is outside the directory", name);
    snprintf(out, PATH_MAX, "%s/%s", strcmp(c, "/") ? c : "", file);
    *ok = 1; return UNIT;
}
static int is_dir(const char *p) { return rt_is_dir(p); }
static int cmp_cstr(const void *a, const void *b) { return strcmp(*(char *const *)a, *(char *const *)b); }

static int rt_allow_c = 0, rt_allow_python = 0;
static void rt_effect_barrier(void);
static void rt_need_c(const char *sym, int line, int col) {
    if (!rt_allow_c) rt_errorf(line, col, "calling the C function `%s` needs permission (run with --allow-c)", sym);
    rt_effect_barrier();
}
/* C strings and buffers (36b): what an extern call hands C */
#define RT_FFI_GUARD 256
static const char *rt_ffi_cstr(V s, int line, int col) {
    Str *x = AS_STR(s);
    if ((int64_t)strlen(x->data) != x->len) rt_error(line, col, "a string passed to C can't contain a NUL character (C strings end at the first one)");
    return x->data;
}
/* a List[Int] as bytes, followed by guard bytes */
static uint8_t *rt_ffi_bytes(V v, int64_t *n, int line, int col) {
    List *l = AS_LIST(v);
    uint8_t *b = malloc((size_t)l->len + RT_FFI_GUARD);
    if (!b) rt_oom();
    for (int64_t i = 0; i < l->len; i++) {
        V x = list_get(l, i);
        if (x.tag != T_INT || x.u.i < 0 || x.u.i > 255) {
            free(b);
            char m[160];
            snprintf(m, sizeof m, "%lld isn't a byte (0 to 255): a List[Int] passed to C holds bytes", (long long)(x.tag == T_INT ? x.u.i : 0));
            rt_error(line, col, m);
        }
        b[i] = (uint8_t)x.u.i;
    }
    memset(b + l->len, 0xA5, RT_FFI_GUARD);
    *n = l->len;
    return b;
}
static void rt_ffi_check(uint8_t *b, int64_t n, const char *sym, int line, int col) {
    for (int i = 0; i < RT_FFI_GUARD; i++)
        if (b[n + i] != 0xA5) rt_errorf(line, col, "the C function `%s` wrote past the end of a %lld-byte buffer: memory may be corrupted", sym, (long long)n);
}
/* the bytes back as a List[Int] (the buffer freed) */
static V rt_ffi_list(uint8_t *b, int64_t n) {
    List *l = list_new(n);
    for (int64_t i = 0; i < n; i++) list_push_raw(l, mk_int(b[i]));
    free(b);
    return mk_obj(l);
}
static V rt_ffi_str(const char *s, int opt, const char *sym, int line, int col) {
    if (!s) {
        if (opt) return cap_none();
        rt_errorf(line, col, "the C function `%s` returned NULL (declare the result `Option[Str]` if it can)", sym);
    }
    V r = str_v(s, (int64_t)strlen(s));
    return opt ? cap_some(r) : r;
}
/* `512`, `64K`, `256M`, `2G` (powers of 1024; as sysio.rs parse_size); -1 if it isn't one */
static int64_t rt_parse_size(const char *v) {
    char *end;
    long long n = strtoll(v, &end, 10);
    int64_t mul = *end == 'k' || *end == 'K' ? 1 << 10 : *end == 'm' || *end == 'M' ? 1 << 20 : *end == 'g' || *end == 'G' ? (int64_t)1 << 30 : 1;
    if (!(*v >= '0' && *v <= '9') || (mul > 1 && end[1]) || (mul == 1 && *end) || n > INT64_MAX / mul) return -1;
    return (int64_t)n * mul;
}
/* `1000`, `1_000`; -1 if it isn't one */
static int64_t rt_parse_count(const char *v) {
    int64_t n = 0; int digits = 0;
    for (; *v; v++) {
        if (*v == '_') continue;
        if (*v < '0' || *v > '9' || n > (INT64_MAX - 9) / 10) return -1;
        n = n * 10 + (*v - '0'); digits = 1;
    }
    return digits ? n : -1;
}
/* `10`, `0.5`, `10s`: seconds, above 0; -1 if it isn't one */
static double rt_parse_time(const char *v) {
    char *end;
    double t = strtod(v, &end);
    if (end == v || (*end && strcmp(end, "s")) || !(t > 0 && t <= 1e9)) return -1;
    return t;
}
/* a value that can't be understood stops the program: ignoring it would run it without the
   protection it asked for (the messages are sysio.rs's) */
static void rt_bad_option(const char *a, const char *why) { fprintf(stderr, "%s: %s\n", a, why); exit(2); }
/* --allow-listen (serve.rs `parse_grant`) */
static int g_nlisten; static struct { int network, port; } g_listen[64];
/* one entry of --allow-listen; 0: it isn't one */
static int sv_grant(const char *x) {
    int network = 0;
    const char *p = strrchr(x, ':');
    if (p) {
        size_t n = (size_t)(p - x);
        if (n == 7 && !strncmp(x, "0.0.0.0", 7)) network = 1;
        else if (!(n == 9 && (!strncmp(x, "127.0.0.1", 9) || !strncmp(x, "localhost", 9)))) return 0;
        x = p + 1;
    }
    size_t n = strlen(x);
    if (n < 1 || n > 5 || strspn(x, "0123456789") != n || atoi(x) > 65535 || g_nlisten == 64) return 0;
    g_listen[g_nlisten].network = network; g_listen[g_nlisten++].port = atoi(x);
    return 1;
}
static void rt_parse_grants(int argc, char **argv) {
    int untrusted = 0;
    const char *bad_size = "the size is a number of bytes, or one with K, M or G after it, like 64M";
    const char *bad_list = "names nothing to allow (without the `=`, it allows everything)";
    size_t names_max = (size_t)argc + 1; /* every name in the comma-separated lists */
    for (int i = 1; i < argc; i++) for (const char *q = argv[i]; *q; q++) names_max += *q == ',';
    g_read = calloc(argc + 1, sizeof(char *)); g_write = calloc(argc + 1, sizeof(char *));
    g_env = calloc(names_max, sizeof(char *)); g_args = calloc(argc + 1, sizeof(char *));
    g_net = calloc(names_max, sizeof(char *)); g_run = calloc(names_max, sizeof(char *));
    for (int i = 1; i < argc; i++) {
        char *a = argv[i];
        if (!strcmp(a, "--")) { for (int j = i + 1; j < argc; j++) g_args[g_nargs++] = argv[j]; break; }
        else if (!strcmp(a, "--allow-read=") || !strcmp(a, "--allow-write=")) rt_bad_option(a, "names no folder");
        else if (!strncmp(a, "--allow-read=", 13)) g_read[g_nread++] = a + 13;
        else if (!strncmp(a, "--allow-write=", 14)) g_write[g_nwrite++] = a + 14;
        else if (!strcmp(a, "--allow-env")) g_nenv = 0;
        else if (!strcmp(a, "--allow-c")) rt_allow_c = 1;
        else if (!strcmp(a, "--allow-python")) rt_allow_python = 1;
        else if (!strncmp(a, "--max-steps=", 12)) {
#ifndef TRINE_COUNT_STEPS
            fprintf(stderr, "this executable was built without step counting: build it with `trine build --max-steps=N` to use --max-steps\n");
            exit(2);
#endif
            rt_max_steps = rt_parse_count(a + 12);
            if (rt_max_steps < 0) rt_bad_option(a, "the limit is a whole number, like 1000000");
            rt_steps = rt_max_steps;
        }
        else if (!strncmp(a, "--max-mem=", 10)) { rt_max_mem = rt_parse_size(a + 10); if (rt_max_mem < 0) rt_bad_option(a, bad_size); }
        else if (!strncmp(a, "--max-time=", 11)) { rt_max_time = rt_parse_time(a + 11); if (rt_max_time < 0) rt_bad_option(a, "the time is a number of seconds above 0, like 10 or 0.5"); }
        else if (!strncmp(a, "--max-output=", 13)) { rt_max_output = rt_parse_size(a + 13); if (rt_max_output < 0) rt_bad_option(a, bad_size); }
        else if (!strncmp(a, "--max-depth=", 12)) {
            long long d = rt_parse_count(a + 12);
            if (d < 1 || d > 10000000) rt_bad_option(a, "the depth is a whole number from 1 to 10000000");
            if (d >= 1 && d <= 10000000) {
#if defined(TRINE_NO_THREADS)
                /* WebAssembly's stack is fixed when the program is linked (64 MiB) */
                if (d > 20000) { fprintf(stderr, "--max-depth above 20000 needs a native build (a WebAssembly program's stack is fixed)\n"); exit(2); }
#endif
                rt_max_depth = d;
                /* the program's thread: 1 GiB, or 4 KiB a level for a deeper limit (reserved,
                   not used, until the recursion gets there) */
                if ((size_t)d * 4096 > rt_stack_bytes) rt_stack_bytes = (size_t)d * 4096;
            }
        }
        else if (!strcmp(a, "--untrusted")) untrusted = 1;
        else if (!strncmp(a, "--allow-env=", 12)) {
            if (g_nenv < 0) g_nenv = 0;
            char *names = strdup(a + 12);
            for (char *t = strtok(names, ","); t; t = strtok(NULL, ",")) g_env[g_nenv++] = t;
            if (!a[12 + strspn(a + 12, ",")]) rt_bad_option(a, bad_list);
        }
        else if (!strncmp(a, "--allow-listen", 14)) {
            const char *why = "names a port, like 8080 (this computer only) or 0.0.0.0:8080 (the network)";
            if (a[14] != '=') rt_bad_option(a, why);
            for (char *t = strdup(a + 15), *e; t; t = e) { e = strchr(t, ','); if (e) *e++ = 0; if (!sv_grant(t)) rt_bad_option(a, why); }
        }
        else if (!strcmp(a, "--allow-net")) g_nnet = 0;
        else if (!strcmp(a, "--allow-run")) g_nrun = 0;
        else if (!strncmp(a, "--allow-net=", 12) || !strncmp(a, "--allow-run=", 12)) {
            int net = a[8] == 'n';
            int *cnt = net ? &g_nnet : &g_nrun; char **list = net ? g_net : g_run;
            if (*cnt < 0) *cnt = 0;
            if (!a[12 + strspn(a + 12, ",")]) rt_bad_option(a, bad_list);
            char *names = strdup(a + 12);
            for (char *t = strtok(names, ","); t; t = strtok(NULL, ",")) {
                if (net) for (char *q = t; *q; q++) if (*q >= 'A' && *q <= 'Z') *q = (char)(*q + 32);
                list[(*cnt)++] = t;
            }
        }
        /* the program's own arguments start at its first one that isn't an option, so
           `prog input.txt` works; an option that isn't the runtime's is a mistake, not ignored
           (a built program used to drop both silently, #13) */
        else if (strncmp(a, "--", 2)) { for (int j = i; j < argc; j++) g_args[g_nargs++] = argv[j]; break; }
        else {
            const char *me = strrchr(argv[0], '/');
#if defined(RT_WIN32)
            const char *me2 = strrchr(argv[0], '\\');
            if (me2 && (!me || me2 > me)) me = me2;
#endif
            me = me ? me + 1 : argv[0];
            fprintf(stderr, "%s: unknown option '%s' (the program's own options go after `--`: %s -- %s)\n", me, a, me, a);
            exit(2);
        }
    }
    /* --untrusted: limits on unless given, and no grant that gives everything (as sysio.rs) */
    if (untrusted) {
        const char *bad = rt_allow_c ? "--allow-c" : rt_allow_python ? "--allow-python" : g_nrun == 0 ? "--allow-run (with no program names)" : NULL;
        if (bad) { fprintf(stderr, "--untrusted refuses %s: it would give the program everything (drop one of the two)\n", bad); exit(2); }
        for (int i = 0; i < g_nlisten; i++) if (g_listen[i].network) { fprintf(stderr, "--untrusted refuses --allow-listen on 0.0.0.0: it would open the program to the network (use the port alone, for this computer only)\n"); exit(2); }
        if (rt_max_time <= 0) rt_max_time = 30.0;
        if (rt_max_output < 0) rt_max_output = (int64_t)16 << 20;
        if (rt_max_mem <= 0) rt_max_mem = (int64_t)1 << 30;
    }
}

/* ids 31..40: args env read_line read_all dir read_file write_file list_dir subdir readonly */
static V rt_m2_builtin(int id, V *a, int n, int line, int col);
/* ---- a test's pretend world (sysio.rs `fake`): fake_sys_from(files, env, args, input, now) and
   fake_dir_from(files). `trine test` gives each test an empty folder in TRINE_FAKE_ROOT and
   removes it afterwards. A fake Sys replaces the grants, so the checks below refuse the rest. */
static char *fk_root; /* the folder a fake Sys reaches; NULL: there is no fake Sys */
static Map *fk_env;
static Str *fk_input;
static int64_t fk_at;
static double fk_now;
/* (one step, so that `ok` is read after cap_resolve has set it) */
static void fk_resolve(const char *root, const char *name, char *p, int line, int col) {
    int ok;
    V e = cap_resolve(root, name, 1, p, &ok);
    if (!ok) rt_errorf(line, col, "a pretend file: %s", AS_STR(((Ctor *)e.u.o)->f[0])->data);
}
static char *fk_folder(V files, int line, int col) {
    static int made;
    const char *top = getenv("TRINE_FAKE_ROOT");
    char p[PATH_MAX], root[PATH_MAX];
    if (!top || !*top) rt_errorf(line, col, "fake_sys and fake_dir work only under `trine test`");
    snprintf(p, sizeof p, "%s/%d", top, ++made);
    if (!rt_mkdir(p) || !rt_realpath(p, root)) rt_errorf(line, col, "can't create a pretend folder");
    Map *m = AS_MAP(files);
    for (int64_t i = 0; i < m->n; i++) {
        if (!m->alive[i]) continue;
        char *name = strdup(AS_STR(m->k[i])->data);
        Str *text = AS_STR(m->v[i]);
        for (char *q = name; *q; q++) {
            if (*q != '/') continue;
            *q = 0;
            fk_resolve(root, name, p, line, col);
            if (!is_dir(p) && !rt_mkdir(p)) rt_errorf(line, col, "a pretend file: can't write '%s'", AS_STR(m->k[i])->data);
            *q = '/';
        }
        fk_resolve(root, name, p, line, col);
        if (is_dir(p)) rt_errorf(line, col, "a pretend file: '%s' is a directory", name);
        int fd = cap_open(p, 1); int64_t off = 0;
        while (fd >= 0 && off < text->len) { ssize_t k = rt_fd_write(fd, text->data + off, (size_t)(text->len - off)); if (k <= 0) break; off += k; }
        if (fd >= 0) rt_fd_close(fd);
        if (fd < 0 || off < text->len) rt_errorf(line, col, "a pretend file: can't write '%s'", name);
        free(name);
    }
    return strdup(root);
}
static V rt_fake(int id, V *a, int n, int line, int col) {
    if (id == 111) { char *r = fk_folder(a[0], line, col); V d = mk_obj(cap_new(0, 1, r, "fake")); free(r); return d; }
    if (fk_root) rt_errorf(line, col, "a test can have only one fake_sys");
    fk_root = fk_folder(a[0], line, col);
    (void)n;
    static char *grant[1]; grant[0] = fk_root;
    g_read = g_write = grant; g_nread = g_nwrite = 1;
    g_nenv = 0; g_nnet = g_nrun = -1; g_nlisten = 0; rt_allow_c = rt_allow_python = 0;
    fk_env = AS_MAP(cpy(a[1]));
    List *l = AS_LIST(a[2]);
    g_args = calloc((size_t)l->len + 1, sizeof(char *)); g_nargs = (int)l->len;
    for (int64_t i = 0; i < l->len; i++) { V x = list_get(l, i); g_args[i] = strdup(AS_STR(x)->data); }
    fk_input = AS_STR(cpy(a[3])); fk_at = 0;
    fk_now = a[4].u.f;
    return mk_obj(cap_new(1, 0, NULL, NULL));
}
/* the next line of the pretend input, or all that is left of it */
static V fk_read(int all) {
    int64_t left = fk_input->len - fk_at; const char *p = fk_input->data + fk_at;
    if (all) { fk_at = fk_input->len; return str_v(p, left); }
    if (left == 0) return cap_none();
    const char *e = memchr(p, '\n', (size_t)left);
    int64_t k = e ? e - p : left;
    fk_at += k + (e != NULL);
    if (e && k > 0 && p[k - 1] == '\r') k--;
    return cap_some(str_v(p, k));
}
static V rt_cap_builtin(int id, V *a, int n, int line, int col) {
    rt_effect_barrier(); /* tasks spawned before an effect must have succeeded (28b) */
    int sys = n >= 1 && IS_OBJ(a[0], K_CAP) && AS_CAP(a[0])->sys;
    int dir = n >= 1 && IS_OBJ(a[0], K_CAP) && CAP_IS_DIR(AS_CAP(a[0]));
    switch (id) {
    case 31: if (sys && n == 1) { List *l = list_new(0); for (int i = 0; i < g_nargs; i++) list_push_raw(l, str_v(g_args[i], (int64_t)strlen(g_args[i]))); return mk_obj(l); } break;
    case 32: if (sys && n == 2 && IS_OBJ(a[1], K_STR)) {
                const char *name = AS_STR(a[1])->data;
                int allowed = g_nenv == 0;
                for (int i = 0; i < g_nenv && !allowed; i++) allowed = !strcmp(g_env[i], name);
                if (g_nenv < 0) allowed = 0;
                if (!allowed) return cap_errf("no permission to read $%s (run with --allow-env=%s)", name, name);
                if (fk_root) {
                    for (int64_t i = 0; i < fk_env->n; i++) if (fk_env->alive[i] && !strcmp(AS_STR(fk_env->k[i])->data, name)) return cap_ok(cpy(fk_env->v[i]));
                    return cap_errf("$%s is not set", name);
                }
                char *v = rt_getenv_text(name);
                if (!v || !utf8_valid(v, (int64_t)strlen(v))) { free(v); return cap_errf("$%s is not set", name); }
                V s = str_v(v, (int64_t)strlen(v)); free(v); return cap_ok(s);
            } break;
    case 33: if (sys && n == 1) {
                if (fk_root) return fk_read(0);
                fflush(stdout);
                char *ln = NULL; size_t cap = 0;
                ssize_t k = rt_getline(&ln, &cap, stdin);
                if (k <= 0) { free(ln); return cap_none(); }
                if (ln[k - 1] == '\n') { k--; if (k > 0 && ln[k - 1] == '\r') k--; }
                if (!utf8_valid(ln, k)) { free(ln); return cap_none(); }
                V s = str_v(ln, k); free(ln); return cap_some(s);
            } break;
    case 34: if (sys && n == 1) {
                if (fk_root) return fk_read(1);
                fflush(stdout);
                Buf b = {0}; char t[1 << 16]; size_t k;
                while ((k = fread(t, 1, sizeof t, stdin)) > 0) buf_put(&b, t, (int64_t)k);
                V s = str_lossy(b.p ? b.p : "", b.n); free(b.p); return s;
            } break;
    case 35: if (sys && n == 2 && IS_OBJ(a[1], K_STR)) {
                const char *p = AS_STR(a[1])->data;
                char c[PATH_MAX];
                if (fk_root) {
                    int ok; V e = cap_resolve(fk_root, p, 0, c, &ok);
                    if (!ok) return e;
                    if (!is_dir(c)) return cap_errf("'%s' is not a directory", p);
                    return cap_ok(mk_obj(cap_new(0, 1, c, p)));
                }
                if (!rt_realpath(p, c)) {
                    /* don't reveal whether an ungranted path exists */
                    char ab[2 * PATH_MAX + 2];
                    if (rt_is_abs(p)) snprintf(ab, sizeof ab, "%s", p);
                    else { char cwd[PATH_MAX]; rt_getcwd(cwd, sizeof cwd); snprintf(ab, sizeof ab, "%s/%s", cwd, p); }
                    if (granted(g_read, g_nread, ab) || granted(g_write, g_nwrite, ab)) return cap_errf("'%s' doesn't exist", p);
                    return cap_errf("no permission for '%s' (run with --allow-read=%s or --allow-write=%s)", p, p, p);
                }
                int w = granted(g_write, g_nwrite, c), r = w || granted(g_read, g_nread, c);
                if (!r) return cap_errf("no permission for '%s' (run with --allow-read=%s or --allow-write=%s)", p, p, p);
                if (!is_dir(c)) return cap_errf("'%s' is not a directory", p);
                return cap_ok(mk_obj(cap_new(0, w, c, p)));
            } break;
    case 36: if (dir && n == 2 && IS_OBJ(a[1], K_STR)) {
                const char *name = AS_STR(a[1])->data; char p[PATH_MAX]; int ok;
                V e = cap_resolve(AS_CAP(a[0])->root, name, 0, p, &ok);
                if (!ok) return e;
                if (is_dir(p)) return cap_errf("'%s' is a directory", name);
                int fd = cap_open(p, 0);
                if (fd < 0) return cap_errf("can't read '%s'", name);
                Buf b = {0}; char t[1 << 16]; ssize_t k;
                while ((k = rt_fd_read(fd, t, sizeof t)) > 0) buf_put(&b, t, k);
                rt_fd_close(fd);
                if (k < 0) { free(b.p); return cap_errf("can't read '%s'", name); }
                if (!utf8_valid(b.p ? b.p : "", b.n)) { free(b.p); return cap_errf("'%s' is not valid UTF-8", name); }
                V s = str_v(b.p ? b.p : "", b.n); free(b.p); return cap_ok(s);
            } break;
    case 37: if (dir && n == 3 && IS_OBJ(a[1], K_STR) && IS_OBJ(a[2], K_STR)) {
                const char *name = AS_STR(a[1])->data; char p[PATH_MAX]; int ok;
                if (!AS_CAP(a[0])->write) return cap_errf("can't write '%s': the directory is read-only", name);
                V e = cap_resolve(AS_CAP(a[0])->root, name, 1, p, &ok);
                if (!ok) return e;
                if (is_dir(p)) return cap_errf("'%s' is a directory", name);
                int fd = cap_open(p, 1);
                if (fd < 0) return cap_errf("can't write '%s'", name);
                Str *s = AS_STR(a[2]); int64_t off = 0;
                while (off < s->len) { ssize_t k = rt_fd_write(fd, s->data + off, (size_t)(s->len - off)); if (k <= 0) break; off += k; }
                rt_fd_close(fd);
                if (off < s->len) return cap_errf("can't write '%s'", name);
                return cap_ok(UNIT);
            } break;
    case 38: if (dir && n == 1) {
                char **names = NULL; int64_t k = 0;
                /* Linux: the directory opened beneath its grant (cap_open), else by path */
#if defined(__linux__)
                int dfd = cap_open(AS_CAP(a[0])->root, 3);
#else
                int dfd = -1;
#endif
                if (!rt_list_dir(AS_CAP(a[0])->root, dfd, &names, &k)) return cap_errf("can't read '%s'", AS_CAP(a[0])->shown);
                if (k) qsort(names, k, sizeof(char *), cmp_cstr);
                List *l = list_new(0);
                for (int64_t i = 0; i < k; i++) { list_push_raw(l, str_lossy(names[i], (int64_t)strlen(names[i]))); free(names[i]); }
                free(names);
                return cap_ok(mk_obj(l));
            } break;
    case 39: if (dir && n == 2 && IS_OBJ(a[1], K_STR)) {
                const char *name = AS_STR(a[1])->data; char p[PATH_MAX]; int ok;
                V e = cap_resolve(AS_CAP(a[0])->root, name, 0, p, &ok);
                if (!ok) return e;
                if (!is_dir(p)) return cap_errf("'%s' is not a directory", name);
                const char *sh = AS_CAP(a[0])->shown; size_t sl = strlen(sh);
                while (sl > 0 && sh[sl - 1] == '/') sl--;
                char shown[2 * PATH_MAX + 2]; snprintf(shown, sizeof shown, "%.*s/%s", (int)sl, sh, name);
                return cap_ok(mk_obj(cap_new(0, AS_CAP(a[0])->write, p, shown)));
            } break;
    case 40: if (dir && n == 1) return mk_obj(cap_new(0, 0, AS_CAP(a[0])->root, AS_CAP(a[0])->shown)); break;
    }
    rt_errorf(line, col, "bad arguments to %s", builtin_names[id]);
    return UNIT;
}

/* ---------------- text basics (#46; mirrors src/text.rs) ---------------- */
static int float_syntax(const char *b, int64_t n) {
    int64_t i = 0, digits = 0;
    if (i < n && (b[i] == '+' || b[i] == '-')) i++;
    while (i < n && b[i] >= '0' && b[i] <= '9') { i++; digits++; }
    if (i < n && b[i] == '.') { i++; while (i < n && b[i] >= '0' && b[i] <= '9') { i++; digits++; } }
    if (!digits) return 0;
    if (i < n && (b[i] == 'e' || b[i] == 'E')) {
        i++;
        if (i < n && (b[i] == '+' || b[i] == '-')) i++;
        int64_t st = i;
        while (i < n && b[i] >= '0' && b[i] <= '9') i++;
        if (i == st) return 0;
    }
    return i == n;
}
static V rt_text_builtin(int id, V *a, int n, int line, int col) {
    switch (id) {
    case 41: if (n == 1 && IS_OBJ(a[0], K_STR)) {                                   /* parse_int */
                Str *s = AS_STR(a[0]); const char *p = s->data; int64_t len = s->len, i = 0; int neg = 0;
                if (len && (p[0] == '-' || p[0] == '+')) { neg = p[0] == '-'; i = 1; }
                if (i == len) return cap_none();
                int64_t v = 0;
                for (; i < len; i++) {
                    if (p[i] < '0' || p[i] > '9') return cap_none();
                    int64_t d = p[i] - '0';
                    if (__builtin_mul_overflow(v, 10, &v)) return cap_none();
                    if (neg ? __builtin_sub_overflow(v, d, &v) : __builtin_add_overflow(v, d, &v)) return cap_none();
                }
                return cap_some(mk_int(v));
            } break;
    case 42: if (n == 1 && IS_OBJ(a[0], K_STR)) {                                   /* parse_float */
                Str *s = AS_STR(a[0]);
                if ((int64_t)strlen(s->data) != s->len) return cap_none();
                /* what `str` prints for the values that aren't finite reads back (as text.rs) */
                if (!strcmp(s->data, "inf") || !strcmp(s->data, "+inf")) return cap_some(mk_float(INFINITY));
                if (!strcmp(s->data, "-inf")) return cap_some(mk_float(-INFINITY));
                if (!strcmp(s->data, "NaN")) return cap_some(mk_float(NAN));
                if (!float_syntax(s->data, s->len)) return cap_none();
                return cap_some(mk_float(strtod(s->data, NULL)));
            } break;
    case 43: case 44: if (n == 2 && IS_OBJ(a[0], K_STR) && IS_OBJ(a[1], K_STR)) {     /* starts_with, ends_with */
                Str *s = AS_STR(a[0]), *p = AS_STR(a[1]);
                if (p->len > s->len) return mk_bool(0);
                return mk_bool(memcmp(id == 43 ? s->data : s->data + s->len - p->len, p->data, p->len) == 0);
            } break;
    case 45: if (n == 1 && IS_OBJ(a[0], K_STR)) {                                   /* trim */
                Str *s = AS_STR(a[0]); int64_t i = 0, j = s->len;
                #define WS_(c) ((c) == ' ' || (c) == '\t' || (c) == '\n' || (c) == '\r')
                while (i < j && WS_(s->data[i])) i++;
                while (j > i && WS_(s->data[j - 1])) j--;
                #undef WS_
                if (i == 0 && j == s->len) return cpy(a[0]);
                return s->ascii ? str_v_ascii(s->data + i, j - i) : str_v(s->data + i, j - i);
            } break;
    case 46: if (n == 2 && a[0].tag == T_FLOAT && a[1].tag == T_INT) {              /* format_float */
                double x = a[0].u.f; int64_t d = a[1].u.i;
                if (d < 0 || d > 17) rt_errorf(line, col, "format_float: %lld decimal places (use 0 to 17)", (long long)d);
                if (isnan(x)) return str_v("NaN", 3);
                if (isinf(x)) return x < 0 ? str_v("-inf", 4) : str_v("inf", 3);
                int k = snprintf(NULL, 0, "%.*f", (int)d, x);
                char *t = malloc((size_t)k + 1); if (!t) rt_oom();
                snprintf(t, (size_t)k + 1, "%.*f", (int)d, x);
                V r = str_v_ascii(t, k); free(t); return r;
            } break;
    }
    rt_errorf(line, col, "bad arguments to `%s`", builtin_names[id]);
    return UNIT;
}

/* ---------------- the Python bridge (37a; protocol in sysio.rs, driver text from the compiler) ---------------- */
static const char *trine_py_driver;
static void py_close(Cap *c) {
    if (c->to) fclose(c->to);
    if (c->from) fclose(c->from);
    if (c->pid > 0) rt_proc_wait(c->pid);
    c->to = c->from = NULL; c->pid = 0;
}
static V rt_python(Cap *d, const char *name) {
    if (!rt_allow_python) return cap_errf("running Python needs permission (run with --allow-python)");
    char p[PATH_MAX]; int ok;
    V e = cap_resolve(d->root, name, 0, p, &ok);
    if (!ok) return e;
    if (!rt_is_file(p)) return cap_errf("'%s' is not a file", name);
    fflush(stdout);
    rt_proc pr; char err[256];
    if (!rt_proc_python(trine_py_driver, p, &pr, err, sizeof err)) return cap_errf("can't start python3: %s", err);
    Cap *c = cap_new(0, 0, NULL, name);
    c->py = 1; c->pid = pr.pid; c->to = pr.to; c->from = pr.from;
    return cap_ok(mk_obj(c));
}
/* 37b: Python with any importable module, its objects kept by number (library python.tr) */
static V rt_py_objects(void) {
    if (!rt_allow_python) return cap_errf("running Python needs permission (run with --allow-python)");
    fflush(stdout);
    rt_proc pr; char err[256];
    if (!rt_proc_python(trine_py_driver, "--objects", &pr, err, sizeof err)) return cap_errf("can't start python3: %s", err);
    Cap *c = cap_new(0, 0, NULL, "objects");
    c->py = 1; c->pid = pr.pid; c->to = pr.to; c->from = pr.from;
    return cap_ok(mk_obj(c));
}
static V rt_py_call(Cap *c, Str *name, Str *args) {
    if (!c->to || !c->from) return cap_errf("the Python script has stopped");
    Buf b = {0};
    buf_s(&b, "\"");
    for (int64_t i = 0; i < name->len; i++) {
        unsigned char ch = (unsigned char)name->data[i];
        if (ch == '"' || ch == '\\') { char t[2] = {'\\', (char)ch}; buf_put(&b, t, 2); }
        else if (ch < 0x20) { char t[8]; snprintf(t, sizeof t, "\\u%04x", ch); buf_s(&b, t); }
        else buf_put(&b, (const char *)&ch, 1);
    }
    buf_s(&b, "\"\n");
    for (int64_t i = 0; i < args->len; i++) { char ch = args->data[i]; if (ch == '\n' || ch == '\r') ch = ' '; buf_put(&b, &ch, 1); }
    buf_s(&b, "\n");
    int bad = fwrite(b.p, 1, b.n, c->to) != (size_t)b.n || fflush(c->to) != 0;
    free(b.p);
    if (bad) return cap_errf("the Python script has stopped");
    char *ln = NULL; size_t cap = 0;
    ssize_t k = rt_getline(&ln, &cap, c->from);
    if (k <= 0) { free(ln); return cap_errf("the Python script has stopped"); }
    if (ln[k - 1] == '\n') k--;
    V r;
    if (k >= 2 && ln[0] == 'O' && ln[1] == ' ') r = cap_ok(str_lossy(ln + 2, k - 2));
    else if (k >= 2 && ln[0] == 'E' && ln[1] == ' ') r = cap_wrap(trine_ctor_err, str_lossy(ln + 2, k - 2));
    else r = cap_errf("the Python script has stopped");
    free(ln);
    return r;
}

/* ---------------- M2: files line by line, processes, TCP, HTTP (mirrors src/sysio.rs) ---------------- */
static void cap_close_io(Cap *c) {
#ifdef TRINE_DB
    if (c->db) rt_db_close(c);
#endif
#ifdef TRINE_WEB
    if (c->sv) rt_web_close(c);
#endif
    if (c->rf) { fclose(c->rf); c->rf = NULL; }
    if (c->sock >= 0) { rt_sock_close(c->sock); c->sock = -1; }
    free(c->rb); c->rb = NULL; c->rbn = 0;
}
static V rt_pair(V a, V b) {
    if (trine_ctor_t2 < 0) { fflush(stdout); fprintf(stderr, "internal error: the pair constructor is missing\n"); exit(1); }
    Ctor *t = ctor_new(trine_ctor_t2, 2); t->f[0] = a; t->f[1] = b; return mk_obj(t);
}
static V t3_new(V a, V b, V c) {
    if (trine_ctor_t3 < 0) { fflush(stdout); fprintf(stderr, "internal error: the triple constructor is missing\n"); exit(1); }
    Ctor *t = ctor_new(trine_ctor_t3, 3); t->f[0] = a; t->f[1] = b; t->f[2] = c; return mk_obj(t);
}
/* a line without "\n" or "\r\n", invalid UTF-8 replaced */
static V line_v(const char *p, int64_t k) {
    if (k > 0 && p[k - 1] == '\n') { k--; if (k > 0 && p[k - 1] == '\r') k--; }
    return str_lossy(p, k);
}
static int net_allowed(const char *host, int64_t port) {
    if (g_nnet < 0) return 0;
    if (g_nnet == 0) return 1;
    char h[512], hp[600]; size_t i = 0;
    for (; host[i] && i < sizeof h - 1; i++) h[i] = (host[i] >= 'A' && host[i] <= 'Z') ? (char)(host[i] + 32) : host[i];
    h[i] = 0;
    snprintf(hp, sizeof hp, "%s:%lld", h, (long long)port);
    for (int k = 0; k < g_nnet; k++) if (!strcmp(g_net[k], h) || !strcmp(g_net[k], hp)) return 1;
    return 0;
}
/* 0 and *err set (an Err value) on failure */
static intptr_t tcp_open(const char *host, int64_t port, V *err) {
    if (!net_allowed(host, port)) { *err = cap_errf("no permission to connect to %s:%lld (run with --allow-net=%s)", host, (long long)port, host); return -1; }
    if (port < 1 || port > 65535) { *err = cap_errf("port %lld is out of range (1 to 65535)", (long long)port); return -1; }
    int why = 0;
    intptr_t s = rt_tcp_connect(host, (int)port, &why);
    if (s < 0) {
        if (why == 3) *err = cap_errf("the network isn't available in WebAssembly");
        else if (why == 1) *err = cap_errf("can't find the host '%s'", host);
        else *err = cap_errf("can't connect to %s:%lld", host, (long long)port);
    }
    return s;
}
/* read more from a connection into its buffer: bytes read (0 at the end, -1 on failure) */
static int64_t conn_fill(Cap *c) {
    char t[65536];
    int64_t k = rt_sock_recv(c->sock, t, sizeof t);
    if (k <= 0) return k;
    c->rb = realloc(c->rb, c->rbn + k); if (!c->rb) rt_oom();
    memcpy(c->rb + c->rbn, t, k); c->rbn += k;
    return k;
}
static int run_allowed(const char *prog) {
    if (g_nrun < 0) return 0;
    if (g_nrun == 0) return 1;
    for (int k = 0; k < g_nrun; k++) if (!strcmp(g_run[k], prog)) return 1;
    return 0;
}
static V rt_run_v(List *cmd, Str *input) {
    if (cmd->len == 0) return cap_errf("run needs a program to run");
    char **argv = calloc(cmd->len + 1, sizeof(char *));
    for (int64_t i = 0; i < cmd->len; i++) { V x = list_get(cmd, i); argv[i] = IS_OBJ(x, K_STR) ? AS_STR(x)->data : (char *)""; }
    V r;
    if (!run_allowed(argv[0])) r = cap_errf("no permission to run '%s' (run with --allow-run=%s)", argv[0], argv[0]);
#if defined(__wasi__) || defined(TRINE_NO_PROCESSES)
    else r = cap_errf("processes aren't available in WebAssembly");
#else
    else {
        fflush(stdout);
        rt_bytes out = {0}, er = {0}; int status = 0;
        if (!rt_run(argv, input ? input->data : "", input ? input->len : 0, &out, &er, &status)) r = cap_errf("can't run '%s'", argv[0]);
        else r = cap_ok(t3_new(mk_int(status), str_lossy(out.p ? out.p : "", out.n), str_lossy(er.p ? er.p : "", er.n)));
        free(out.p); free(er.p);
    }
#endif
    free(argv);
    return r;
}
/* a parsed URL; 0 if it isn't http:// or https:// */
static int parse_url(const char *url, int *tls, char *host, size_t hn, int64_t *port, rt_bytes *path) {
    const char *r;
    if (!strncmp(url, "http://", 7)) { *tls = 0; r = url + 7; }
    else if (!strncmp(url, "https://", 8)) { *tls = 1; r = url + 8; }
    else return 0;
    size_t hl = strcspn(r, "/?#");
    const char *pth = r + hl;
    size_t pl = strcspn(pth, "#");
    path->n = 0;
    if (pl == 0) rt_bytes_put(path, "/", 1);
    else { if (pth[0] == '?') rt_bytes_put(path, "/", 1); rt_bytes_put(path, pth, (int64_t)pl); }
    if (hl == 0 || hl >= hn) return 0;
    char hp[1024]; memcpy(hp, r, hl); hp[hl] = 0;
    for (size_t i = 0; i < hl; i++) if (hp[i] == '@' || hp[i] == ' ' || hp[i] == '\t' || hp[i] == '\n' || hp[i] == '\r') return 0;
    for (int64_t i = 0; i < path->n; i++) { unsigned char ch = (unsigned char)path->p[i]; if (ch <= ' ' || ch == 127) return 0; }
    char *colon = strrchr(hp, ':');
    if (colon && !strchr(colon, ']')) {
        if (!colon[1]) return 0;
        for (char *q = colon + 1; *q; q++) if (*q < '0' || *q > '9') return 0;
        if (strlen(colon + 1) > 18) return 0;
        *port = atoll(colon + 1); *colon = 0;
    } else *port = *tls ? 443 : 80;
    char *h = hp; size_t L = strlen(h);
    /* an IPv6 address is in brackets, and they are nowhere else */
    if (L && h[0] == '[') { if (h[L - 1] != ']') return 0; h[L - 1] = 0; h++; L -= 2; }
    if (!L || strpbrk(h, "[]")) return 0;
    snprintf(host, hn, "%s", h);
    return 1;
}
static int ieq(const char *a, const char *b) {
    for (; *a && *b; a++, b++) { char x = (*a >= 'A' && *a <= 'Z') ? *a + 32 : *a, y = (*b >= 'A' && *b <= 'Z') ? *b + 32 : *b; if (x != y) return 0; }
    return !*a && !*b;
}
/* the response's status, headers (a Map) and body, or 0 if it isn't HTTP. The answer to a HEAD
   request, a 204 and a 304 have no body, whatever their headers say (RFC 9112, 6.3) */
static int parse_response(const char *raw, int64_t n, int head_only, int64_t *status, V *headers, V *body) {
    const char *rest = raw; int64_t rn = n;
    for (;;) {
        int64_t end = -1;
        for (int64_t i = 0; i + 3 < rn; i++) if (!memcmp(rest + i, "\r\n\r\n", 4)) { end = i; break; }
        if (end < 0) return 0;
        if (!utf8_valid(rest, end)) return 0;
        /* lines end with \r\n only: a lone \r or \n in the head is not HTTP (as sysio.rs) */
        for (int64_t i = 0; i < end; i++) {
            if (rest[i] == '\r' && (i + 1 >= end || rest[i + 1] != '\n')) return 0;
            if (rest[i] == '\n' && (i == 0 || rest[i - 1] != '\r')) return 0;
        }
        const char *after = rest + end + 4; int64_t an = rn - end - 4;
        const char *nl = memchr(rest, '\r', end + 1);
        int64_t sl = nl ? nl - rest : end;
        if (sl < 5 || memcmp(rest, "HTTP/", 5)) return 0;
        const char *sp = memchr(rest, ' ', sl);
        if (!sp) return 0;
        const char *num = sp + 1; int64_t numl = 0;
        while (num + numl < rest + sl && num[numl] != ' ') numl++;
        if (numl == 0 || numl > 18) return 0;
        int64_t st = 0;
        for (int64_t i = 0; i < numl; i++) {
            char ch = num[i];
            if (i == 0 && (ch == '+' || ch == '-')) { if (numl == 1) return 0; continue; }
            if (ch < '0' || ch > '9') return 0;
            st = st * 10 + (ch - '0');
        }
        if (num[0] == '-') st = -st;
        const char *reason = num + numl < rest + sl ? num + numl + 1 : rest + sl;
        int64_t rl = rest + sl - reason;
        char rbuf[64] = {0}; if (rl > 0 && rl < 63) memcpy(rbuf, reason, rl);
        if (((st >= 100 && st < 200) || (st == 200 && ieq(rbuf, "connection established"))) && an >= 5 && !memcmp(after, "HTTP/", 5)) { rest = after; rn = an; continue; }
        Map *m = map_new(K_MAP);
        const char *ln = rest + sl;
        int64_t clen = -1; int chunked = 0, bad = 0;
        while (ln < rest + end) {
            ln += 2; /* "\r\n" */
            const char *e2 = ln; while (e2 < rest + end && *e2 != '\r') e2++;
            const char *colon = memchr(ln, ':', e2 - ln);
            if (!colon) { bad = 1; break; }
            const char *ks = ln, *ke = colon; while (ks < ke && (*ks == ' ' || *ks == '\t')) ks++; while (ke > ks && (ke[-1] == ' ' || ke[-1] == '\t')) ke--;
            const char *vs = colon + 1, *ve = e2; while (vs < ve && (*vs == ' ' || *vs == '\t')) vs++; while (ve > vs && (ve[-1] == ' ' || ve[-1] == '\t')) ve--;
            char *k = malloc(ke - ks + 1); for (int64_t i = 0; i < ke - ks; i++) k[i] = (ks[i] >= 'A' && ks[i] <= 'Z') ? ks[i] + 32 : ks[i]; k[ke - ks] = 0;
            V kv = str_v(k, ke - ks);
            int64_t e = map_find(m, kv, rt_hash(kv));
            if (e >= 0) {
                Str *old = AS_STR(m->v[e]);
                Buf b = {0}; buf_put(&b, old->data, old->len); buf_s(&b, ", "); buf_put(&b, vs, ve - vs);
                V nv = str_v(b.p, b.n); free(b.p);
                map_put(m, kv, nv);
            } else map_put(m, kv, str_v(vs, ve - vs));
            if (!strcmp(k, "content-length")) {
                char t[32] = {0}; int64_t L = ve - vs; int okn = e < 0 && L > 0 && L < 20; /* repeated: joined, so not a number */
                for (int64_t i = 0; okn && i < L; i++) if (vs[i] < '0' || vs[i] > '9') okn = 0;
                if (okn) { memcpy(t, vs, L); clen = atoll(t); } else clen = -2;
            }
            if (!strcmp(k, "transfer-encoding")) {
                for (const char *q = vs; q + 7 <= ve; q++) { char t[8]; for (int i = 0; i < 7; i++) t[i] = (q[i] >= 'A' && q[i] <= 'Z') ? q[i] + 32 : q[i]; t[7] = 0; if (!strcmp(t, "chunked")) chunked = 1; }
            }
            free(k);
            ln = e2;
        }
        if (bad) { drop(mk_obj(m)); return 0; }
        rt_bytes out = {0};
        if (head_only || st == 204 || st == 304) {
        } else if (chunked) {
            const char *b = after; int64_t bn = an;
            for (;;) {
                int64_t e = -1;
                for (int64_t i = 0; i + 1 < bn; i++) if (b[i] == '\r' && b[i + 1] == '\n') { e = i; break; }
                if (e < 0) { free(out.p); drop(mk_obj(m)); return 0; }
                int64_t size = 0, digits = 0, i = 0;
                while (i < e && (b[i] == ' ' || b[i] == '\t')) i++;
                for (; i < e && b[i] != ';' && b[i] != ' ' && b[i] != '\t'; i++) {
                    char ch = b[i]; int d = ch >= '0' && ch <= '9' ? ch - '0' : ch >= 'a' && ch <= 'f' ? ch - 'a' + 10 : ch >= 'A' && ch <= 'F' ? ch - 'A' + 10 : -1;
                    if (d < 0 || size > (INT64_MAX >> 4)) { free(out.p); drop(mk_obj(m)); return 0; }
                    size = size * 16 + d; digits++;
                }
                while (i < e && (b[i] == ' ' || b[i] == '\t')) i++;
                if (!digits || (i < e && b[i] != ';')) { free(out.p); drop(mk_obj(m)); return 0; }
                b += e + 2; bn -= e + 2;
                if (size == 0) break;
                if (bn < size) { free(out.p); drop(mk_obj(m)); return 0; }
                rt_bytes_put(&out, b, size);
                b += size; bn -= size;
                if (bn >= 2 && b[0] == '\r' && b[1] == '\n') { b += 2; bn -= 2; }
            }
        } else if (clen >= 0) rt_bytes_put(&out, after, clen < an ? clen : an);
        else rt_bytes_put(&out, after, an);
        *status = st; *headers = mk_obj(m); *body = str_lossy(out.p ? out.p : "", out.n);
        free(out.p);
        return 1;
    }
}
static int has_header(Map *m, const char *name) {
    for (int64_t e = 0; e < m->n; e++) if (m->alive[e] && IS_OBJ(m->k[e], K_STR) && ieq(AS_STR(m->k[e])->data, name)) return 1;
    return 0;
}
static V rt_http(Str *method, Str *url, Map *hs, Str *body) {
    int tls; char host[512]; int64_t port; rt_bytes path = {0};
    if (!parse_url(url->data, &tls, host, sizeof host, &port, &path) || (int64_t)strlen(url->data) != url->len) { free(path.p); return cap_errf("'%s' is not an http:// or https:// URL", url->data); }
    V r = UNIT;
    if (!net_allowed(host, port)) { free(path.p); return cap_errf("no permission to connect to %s:%lld (run with --allow-net=%s)", host, (long long)port, host); }
    int okm = method->len > 0;
    for (int64_t i = 0; i < method->len; i++) if (method->data[i] < 'A' || method->data[i] > 'Z') okm = 0;
    if (!okm) { free(path.p); return cap_errf("'%s' is not an HTTP method (GET, POST, ...)", method->data); }
    for (int64_t e = 0; e < hs->n; e++) {
        if (!hs->alive[e]) continue;
        Str *k = AS_STR(hs->k[e]), *v = AS_STR(hs->v[e]); int bad = k->len == 0;
        /* names are RFC 9110 tokens (never an option or `@file` to curl); values have no line breaks */
        for (int64_t i = 0; i < k->len; i++) { unsigned char ch = (unsigned char)k->data[i]; if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') || (ch && strchr("!#$%&'*+-.^_`|~", ch)))) bad = 1; }
        for (int64_t i = 0; i < v->len; i++) if (v->data[i] == '\r' || v->data[i] == '\n' || v->data[i] == 0) bad = 1;
        if (bad) { free(path.p); return cap_errf("bad header '%s'", k->data); }
    }
    int send_len = body->len > 0 || !strcmp(method->data, "POST") || !strcmp(method->data, "PUT") || !strcmp(method->data, "PATCH");
    rt_bytes raw = {0};
    if (tls) {
#if defined(__wasi__) || defined(TRINE_NO_PROCESSES)
        free(path.p); return cap_errf("https:// needs curl (it isn't on the PATH)");
#else
        int head = !strcmp(method->data, "HEAD");
        int64_t na = 15 + 2 * hs->n + 4;
        char **argv = calloc(na + 1, sizeof(char *)); char **owned = calloc(hs->n + 1, sizeof(char *)); int k = 0, no = 0;
        /* -q first: ignore ~/.curlrc (it could follow redirects to hosts that aren't granted);
           -g: no URL globbing ({a,b} and [1-9] would make one call into many requests) */
        /* --raw: a chunked body stays as it was sent, for parse_response to decode */
        const char *fixed[] = {"curl", "-q", "-g", "--proto", "=https", "-s", "-S", "-i", "--raw", "--max-time", "60"};
        for (int i = 0; i < 11; i++) argv[k++] = (char *)fixed[i];
        /* -X HEAD would still wait for a body (--head can't send one, and a HEAD's means nothing) */
        if (head) { argv[k++] = "--head"; send_len = 0; }
        else { argv[k++] = "-X"; argv[k++] = method->data; }
        for (int64_t e = 0; e < hs->n; e++) {
            if (!hs->alive[e]) continue;
            Str *hk = AS_STR(hs->k[e]), *hv = AS_STR(hs->v[e]);
            char *h = malloc(hk->len + hv->len + 3); sprintf(h, "%s: %s", hk->data, hv->data);
            argv[k++] = "-H"; argv[k++] = h; owned[no++] = h;
        }
        if (send_len) { argv[k++] = "--data-binary"; argv[k++] = "@-"; }
        argv[k++] = "--"; argv[k++] = url->data;
        rt_bytes er = {0}; int status = 0;
        fflush(stdout);
        int started = rt_run(argv, body->data, send_len ? body->len : 0, &raw, &er, &status);
        for (int i = 0; i < no; i++) free(owned[i]);
        free(owned); free(argv);
        if (!started) { free(er.p); free(raw.p); free(path.p); return cap_errf("https:// needs curl (it isn't on the PATH)"); }
        if (status != 0) {
            /* curl's message, as the interpreter trims it */
            V full = str_lossy(er.p ? er.p : "", er.n);
            Str *fs = AS_STR(full);
            const char *m = fs->data; int64_t L = fs->len;
            while (L > 0 && (*m == ' ' || *m == '\n' || *m == '\r' || *m == '\t')) { m++; L--; }
            while (L > 0 && (m[L - 1] == ' ' || m[L - 1] == '\n' || m[L - 1] == '\r' || m[L - 1] == '\t')) L--;
            while (L >= 6 && !memcmp(m, "curl: ", 6)) { m += 6; L -= 6; }
            const char *last = m; for (int64_t i = 0; i + 1 < L; i++) if (m[i] == ')' && m[i + 1] == ' ') last = m + i + 2;
            r = cap_errf("can't fetch %s: %.*s", url->data, (int)(L - (last - m)), last);
            drop(full); free(er.p); free(raw.p); free(path.p);
            return r;
        }
        free(er.p);
#endif
    } else {
        V e = UNIT;
        intptr_t s = tcp_open(host, port, &e);
        if (s < 0) { free(path.p); return e; }
        Buf q = {0}; char t[700];
        /* the request line can be any length (a fixed buffer cut long URLs short) */
        buf_put(&q, method->data, method->len); buf_s(&q, " "); buf_put(&q, path.p, path.n); buf_s(&q, " HTTP/1.1\r\n");
        if (!has_header(hs, "host")) {
            const char *l = strchr(host, ':') ? "[" : "", *rb = *l ? "]" : "";
            if (port == 80) snprintf(t, sizeof t, "Host: %s%s%s\r\n", l, host, rb); else snprintf(t, sizeof t, "Host: %s%s%s:%lld\r\n", l, host, rb, (long long)port);
            buf_s(&q, t);
        }
        if (!has_header(hs, "user-agent")) buf_s(&q, "User-Agent: trine\r\n");
        if (!has_header(hs, "accept")) buf_s(&q, "Accept: */*\r\n");
        for (int64_t e2 = 0; e2 < hs->n; e2++) {
            if (!hs->alive[e2]) continue;
            Str *hk = AS_STR(hs->k[e2]), *hv = AS_STR(hs->v[e2]);
            if (ieq(hk->data, "connection") || ieq(hk->data, "content-length")) continue;
            buf_put(&q, hk->data, hk->len); buf_s(&q, ": "); buf_put(&q, hv->data, hv->len); buf_s(&q, "\r\n");
        }
        buf_s(&q, "Connection: close\r\n");
        if (send_len) { snprintf(t, sizeof t, "Content-Length: %lld\r\n", (long long)body->len); buf_s(&q, t); }
        buf_s(&q, "\r\n");
        buf_put(&q, body->data, body->len);
        int sent = rt_sock_send(s, q.p, q.n); free(q.p);
        if (!sent) { rt_sock_close(s); free(path.p); return cap_errf("can't send to %s:%lld", host, (long long)port); }
        char b[65536]; int64_t k;
        while ((k = rt_sock_recv(s, b, sizeof b)) > 0) rt_bytes_put(&raw, b, k);
        rt_sock_close(s);
        if (k < 0) { free(raw.p); free(path.p); return cap_errf("can't read from %s:%lld", host, (long long)port); }
    }
    free(path.p);
    int64_t st; V hv, bv;
    if (!parse_response(raw.p ? raw.p : "", raw.n, !strcmp(method->data, "HEAD"), &st, &hv, &bv)) r = cap_errf("%s sent a response that isn't HTTP", host);
    else r = cap_ok(t3_new(mk_int(st), hv, bv));
    free(raw.p);
    return r;
}
static int rt_in_task(void);
static int rt_tasks_pending(void);
static void rt_task_error(const char *text);
static void rt_main_error_code(const char *text, int code);
static V rt_m2_builtin(int id, V *a, int n, int line, int col) {
    /* on a task's thread only what a task may hold is reachable (Net, a Conn or Lines moved into
       it: the isolation rules, M4); those don't wait for other tasks */
    if (id != 97 && id != 98 && !rt_in_task()) rt_effect_barrier();
    Cap *c = n >= 1 && IS_OBJ(a[0], K_CAP) ? AS_CAP(a[0]) : NULL;
    switch (id) {
    case 86: if (c && CAP_IS_DIR(c) && n == 3 && IS_OBJ(a[1], K_STR) && IS_OBJ(a[2], K_STR)) {     /* append_file */
                const char *name = AS_STR(a[1])->data; char p[PATH_MAX]; int ok;
                if (!c->write) return cap_errf("can't write '%s': the directory is read-only", name);
                V e = cap_resolve(c->root, name, 1, p, &ok);
                if (!ok) return e;
                if (is_dir(p)) return cap_errf("'%s' is a directory", name);
                int fd = cap_open(p, 2);
                if (fd < 0) return cap_errf("can't write '%s'", name);
                Str *s = AS_STR(a[2]); int64_t off = 0;
                while (off < s->len) { ssize_t k = rt_fd_write(fd, s->data + off, (size_t)(s->len - off)); if (k <= 0) break; off += k; }
                rt_fd_close(fd);
                if (off < s->len) return cap_errf("can't write '%s'", name);
                return cap_ok(UNIT);
            } break;
    case 87: if (c && CAP_IS_DIR(c) && n == 2 && IS_OBJ(a[1], K_STR)) {                             /* open_lines */
                const char *name = AS_STR(a[1])->data; char p[PATH_MAX]; int ok;
                V e = cap_resolve(c->root, name, 0, p, &ok);
                if (!ok) return e;
                if (is_dir(p)) return cap_errf("'%s' is a directory", name);
                int fd = cap_open(p, 0);
                if (fd < 0) return cap_errf("can't read '%s'", name);
#if defined(RT_WIN32)
                FILE *f = _fdopen(fd, "rb");
#else
                FILE *f = fdopen(fd, "rb");
#endif
                if (!f) { rt_fd_close(fd); return cap_errf("can't read '%s'", name); }
                Cap *l = cap_new(0, 0, NULL, name); l->lines = 1; l->rf = f;
                return cap_ok(mk_obj(l));
            } break;
    case 88: if (c && c->lines && n == 1) {                                                         /* next_line */
                if (!c->rf) return cap_none();
                char *ln = NULL; size_t cap = 0;
                ssize_t k = rt_getline(&ln, &cap, c->rf);
                if (k <= 0) { free(ln); fclose(c->rf); c->rf = NULL; return cap_none(); }
                V s = line_v(ln, k); free(ln);
                return cap_some(s);
            } break;
    case 89: if (c && c->sys && n == 2 && IS_OBJ(a[1], K_LIST)) return rt_run_v(AS_LIST(a[1]), NULL); break;
    case 90: if (c && c->sys && n == 3 && IS_OBJ(a[1], K_LIST) && IS_OBJ(a[2], K_STR)) return rt_run_v(AS_LIST(a[1]), AS_STR(a[2])); break;
    case 100: if (c && c->sys && n == 1) return rt_py_objects(); break; /* py_start */
    case 99: if (c && c->sys && n == 1) { Cap *k = cap_new(0, 0, NULL, NULL); k->net = 1; return mk_obj(k); } break; /* net */
    case 91: if (c && (c->sys || c->net) && n == 3 && IS_OBJ(a[1], K_STR) && a[2].tag == T_INT) {               /* tcp_connect */
                const char *host = AS_STR(a[1])->data; V e = UNIT;
                intptr_t s = tcp_open(host, a[2].u.i, &e);
                if (s < 0) return e;
                char shown[600]; snprintf(shown, sizeof shown, "%s:%lld", host, (long long)a[2].u.i);
                Cap *k = cap_new(0, 0, NULL, shown); k->conn = 1; k->sock = s;
                return cap_ok(mk_obj(k));
            } break;
    case 92: if (c && c->conn && n == 2 && IS_OBJ(a[1], K_STR)) {                                   /* tcp_send */
                if (c->sock < 0) return cap_errf("the connection to %s is closed", c->shown);
                if (!rt_sock_send(c->sock, AS_STR(a[1])->data, AS_STR(a[1])->len)) return cap_errf("can't send to %s", c->shown);
                return cap_ok(UNIT);
            } break;
    case 93: if (c && c->conn && n == 1) {                                                          /* tcp_read_line */
                if (c->sock < 0) return cap_errf("the connection to %s is closed", c->shown);
                int64_t from = 0;
                for (;;) {
                    char *nl = c->rbn > from ? memchr(c->rb + from, '\n', c->rbn - from) : NULL;
                    if (nl) {
                        int64_t k = nl - c->rb + 1;
                        V s = line_v(c->rb, k);
                        memmove(c->rb, c->rb + k, c->rbn - k); c->rbn -= k;
                        return cap_ok(cap_some(s));
                    }
                    from = c->rbn;
                    int64_t got = conn_fill(c);
                    if (got < 0) return cap_errf("can't read from %s", c->shown);
                    if (got == 0) {
                        if (c->rbn == 0) return cap_ok(cap_none());
                        V s = line_v(c->rb, c->rbn); c->rbn = 0;
                        return cap_ok(cap_some(s));
                    }
                }
            } break;
    case 94: if (c && c->conn && n == 1) {                                                          /* tcp_read_all */
                if (c->sock < 0) return cap_errf("the connection to %s is closed", c->shown);
                int64_t got;
                while ((got = conn_fill(c)) > 0) {}
                if (got < 0) return cap_errf("can't read from %s", c->shown);
                V s = str_lossy(c->rb ? c->rb : "", c->rbn); c->rbn = 0;
                return cap_ok(s);
            } break;
    case 95: if (c && c->conn && n == 1) { if (c->sock >= 0) { rt_sock_close(c->sock); c->sock = -1; } c->rbn = 0; return UNIT; } break; /* tcp_close */
    case 96: if (c && (c->sys || c->net) && n == 5 && IS_OBJ(a[1], K_STR) && IS_OBJ(a[2], K_STR) && IS_OBJ(a[3], K_MAP) && IS_OBJ(a[4], K_STR))
                return rt_http(AS_STR(a[1]), AS_STR(a[2]), AS_MAP(a[3]), AS_STR(a[4]));
             break;
    case 97: if (n == 1) {                                                                         /* eprint */
                Buf b = {0}; fmt_display(&b, a[0]); buf_s(&b, "\n");
                if (rt_max_output >= 0) {
                    if (rt_emitted + b.n > rt_max_output) { free(b.p); rt_attempt_jb = NULL; rt_errorf(0, 0, "output limit reached (--max-output=%lld)", (long long)rt_max_output); }
                    rt_emitted += b.n;
                }
                fflush(stdout); fwrite(b.p, 1, b.n, stderr); fflush(stderr); free(b.p);
                return UNIT;
            } break;
    case 98: if (n == 1 && a[0].tag == T_INT) {                                                    /* exit */
                if (a[0].u.i < 0 || a[0].u.i > 255) rt_errorf(line, col, "exit status %lld is out of range (0 to 255)", (long long)a[0].u.i);
                /* with tasks about: in program order, like an error (output after it never appears) */
                if (rt_in_task()) { my_seg->code = (int)a[0].u.i + 1; rt_task_error(""); }
                if (rt_tasks_pending()) rt_main_error_code("", (int)a[0].u.i + 1);
                fflush(stdout); fflush(stderr);
                exit((int)a[0].u.i);
            } break;
    }
    rt_errorf(line, col, "bad arguments to `%s`", builtin_names[id]);
    return UNIT;
}

static V rt_call_value(int64_t dp, V f, V *args, int n, int line, int col);
/* ---- M1 sorting: stable merge sorts (equal elements keep their order, -0.0 and 0.0 too) ---- */
static int sort_line, sort_col;
#define MSORT(NAME, T, LESS)                                                              \
    static void NAME(T *a, T *t, int64_t n) {                                             \
        if (n < 2) return;                                                                \
        int64_t h = n / 2;                                                                \
        NAME(a, t, h); NAME(a + h, t, n - h);                                             \
        if (!(LESS(a[h], a[h - 1]))) return; /* already in order */                       \
        memcpy(t, a, sizeof(T) * n);                                                      \
        int64_t i = 0, j = h, k = 0;                                                      \
        while (i < h && j < n) a[k++] = LESS(t[j], t[i]) ? t[j++] : t[i++];                \
        while (i < h) a[k++] = t[i++];                                                    \
        while (j < n) a[k++] = t[j++];                                                    \
    }
#define LESS_I(x, y) ((x) < (y))
#define LESS_F(x, y) ((isnan(x) || isnan(y)) ? (rt_error(sort_line, sort_col, "can't compare NaN"), 0) : (x) < (y))
#define LESS_V(x, y) (rt_cmp((x), (y), sort_line, sort_col) < 0)
MSORT(msort_i, int64_t, LESS_I)
MSORT(msort_f, double, LESS_F)
MSORT(msort_v, V, LESS_V)
/* (key, index) pairs, by key; ties by position, so the sort is stable */
typedef struct { V k; int64_t i; } KeyIx;
#define LESS_K(x, y) (rt_cmp((x).k, (y).k, sort_line, sort_col) < 0)
MSORT(msort_k, KeyIx, LESS_K)

static V rt_sort(V xs, int line, int col) {
    if (!IS_OBJ(xs, K_LIST)) rt_error(line, col, "bad arguments to `sort`");
    List *l = list_clone(AS_LIST(xs));
    if (l->st >= ST_R0) list_generalize(l);
    sort_line = line; sort_col = col;
    if (l->len > 1) {
        void *t = malloc(st_width(l->st) * l->len);
        if (!t) rt_oom();
        if (l->st == ST_INT) msort_i(LI(l), t, l->len);
        else if (l->st == ST_FLOAT) msort_f(LF(l), t, l->len);
        else if (l->st == ST_V) msort_v(LV(l), t, l->len);
        else { free(t); rt_error(line, col, "values are not comparable"); }
        free(t);
    }
    return mk_obj(l);
}
static V rt_sort_by(int64_t dp, V xs, V f, int line, int col) {
    if (!IS_OBJ(xs, K_LIST)) rt_error(line, col, "bad arguments to `sort_by`");
    List *l = AS_LIST(xs);
    int64_t n = l->len;
    KeyIx *ks = malloc(sizeof(KeyIx) * (n ? n : 1)), *t = malloc(sizeof(KeyIx) * (n ? n : 1));
    if (!ks || !t) rt_oom();
    /* one key per element, left to right */
    for (int64_t i = 0; i < n; i++) { V a[1] = {cpy(list_get(l, i))}; ks[i].k = rt_call_value(dp, f, a, 1, line, col); ks[i].i = i; }
    sort_line = line; sort_col = col;
    msort_k(ks, t, n);
    List *out = list_new(0);
    for (int64_t i = 0; i < n; i++) { list_push_raw(out, cpy(list_get(l, ks[i].i))); drop(ks[i].k); }
    free(ks); free(t);
    return mk_obj(out);
}
static V rt_reverse(V xs, int line, int col) {
    if (!IS_OBJ(xs, K_LIST)) rt_error(line, col, "bad arguments to `reverse`");
    List *l = list_clone(AS_LIST(xs));
    size_t w = st_width(l->st == ST_EMPTY ? ST_V : l->st);
    char tmp[256];
    for (int64_t i = 0, j = l->len - 1; i < j; i++, j--) {
        char *x = (char *)l->d + w * i, *y = (char *)l->d + w * j;
        memcpy(tmp, x, w); memcpy(x, y, w); memcpy(y, tmp, w);
    }
    return mk_obj(l);
}

/* ---- M1 math (mirrors interp.rs) ---- */
static int64_t float_to_int(double w, double f, int line, int col) {
    if (!isfinite(w) || w >= 9.2e18 || w <= -9.2e18) {
        Buf b = {0}; fmt_repr(&b, mk_float(f)); /* as Trine writes it: 1e30 */
        rt_errorf(line, col, "can't convert %s to Int", b.p);
    }
    return (int64_t)w;
}
static V rt_math(int id, V *a, int n, int line, int col) {
    if (id <= 70 && n == 1 && a[0].tag == T_FLOAT) {      /* floor, ceil, round (halves to even) */
        double f = a[0].u.f;
        return mk_int(float_to_int(id == 68 ? floor(f) : id == 69 ? ceil(f) : nearbyint(f), f, line, col));
    }
    if (id == 71 && n == 2) {                              /* pow */
        if (a[0].tag == T_FLOAT && a[1].tag == T_FLOAT) return mk_float(pow(a[0].u.f, a[1].u.f));
        if (a[0].tag == T_INT && a[1].tag == T_INT) {
            int64_t x = a[0].u.i, y = a[1].u.i, r = 1;
            if (y < 0) rt_errorf(line, col, "pow: a negative exponent needs Floats");
            if (x == 0) return mk_int(y == 0);
            if (x == 1) return mk_int(1);
            if (x == -1) return mk_int(y % 2 == 0 ? 1 : -1);
            for (int64_t k = 0; k < y; k++) if (__builtin_mul_overflow(r, x, &r)) rt_errorf(line, col, "integer overflow");
            return mk_int(r);
        }
    }
    if (id >= 72 && id <= 81 && n == 1 && a[0].tag == T_FLOAT) {
        double x = a[0].u.f;
        static double (*const fs[])(double) = {exp, log, log2, log10, sin, cos, tan, asin, acos, atan};
        return mk_float(fs[id - 72](x));
    }
    if (id == 82 && n == 2 && a[0].tag == T_FLOAT && a[1].tag == T_FLOAT) return mk_float(atan2(a[0].u.f, a[1].u.f));
    if (id == 83 && n == 2 && a[0].tag == T_FLOAT && a[1].tag == T_FLOAT) return mk_float(hypot(a[0].u.f, a[1].u.f));
    rt_errorf(line, col, "bad arguments");
    return UNIT;
}

/* ---- M1 strings and slices (mirrors src/text.rs) ---- */
/* the byte offset of character ci (ci may be the length) */
static int64_t str_off(Str *s, int64_t ci) {
    if (s->ascii) return ci;
    int64_t b = 0;
    for (int64_t k = 0; k < ci && b < s->len; k++) { b++; while (b < s->len && ((unsigned char)s->data[b] & 0xC0) == 0x80) b++; }
    return b;
}
static void slice_fail(int64_t lo, const int64_t *hi, const char *what, int64_t len, int line, int col) {
    if (hi) rt_errorf(line, col, "slice [%lld:%lld] is out of bounds for a %s of length %lld%s", (long long)lo, (long long)*hi, what, (long long)len, NEG_HINT(lo < *hi ? lo : *hi));
    rt_errorf(line, col, "slice [%lld:] is out of bounds for a %s of length %lld%s", (long long)lo, what, (long long)len, NEG_HINT(lo));
}
static V rt_slice(V x, int64_t lo, int64_t hi, int has_hi, int line, int col) {
    if (IS_OBJ(x, K_STR)) {
        Str *s = AS_STR(x);
        if (!has_hi) hi = s->nchars;
        if (lo < 0 || hi < lo || hi > s->nchars) slice_fail(lo, has_hi ? &hi : NULL, "string", s->nchars, line, col);
        if (lo == 0 && hi == s->nchars) return cpy(x);
        int64_t b0 = str_off(s, lo), b1 = str_off(s, hi);
        return s->ascii ? str_v_ascii(s->data + b0, b1 - b0) : str_v(s->data + b0, b1 - b0);
    }
    if (IS_OBJ(x, K_LIST)) {
        List *l = AS_LIST(x);
        if (!has_hi) hi = l->len;
        if (lo < 0 || hi < lo || hi > l->len) slice_fail(lo, has_hi ? &hi : NULL, "list", l->len, line, col);
        List *r = list_new(0);
        int64_t k = hi - lo;
        if (k > 0) {
            /* the same storage (flat numbers, flat records or values): one copy */
            r->st = l->st;
            list_grow(r, k);
            size_t w = st_width(l->st);
            memcpy(r->d, (char *)l->d + w * lo, w * k);
            if (l->st == ST_V) for (int64_t i = 0; i < k; i++) LV(r)[i] = cpy(LV(r)[i]);
            r->len = k;
        }
        return mk_obj(r);
    }
    rt_errorf(line, col, "bad arguments to a slice");
    return UNIT;
}
static V rt_str_builtin(int id, V *a, int n, int line, int col) {
    if (id == 59 && n == 3 && a[1].tag == T_INT && a[2].tag == T_INT) return rt_slice(a[0], a[1].u.i, a[2].u.i, 1, line, col);
    if (id == 60 && n == 2 && a[1].tag == T_INT) return rt_slice(a[0], a[1].u.i, 0, 0, line, col);
    if (id == 61 && n == 2 && IS_OBJ(a[0], K_STR) && IS_OBJ(a[1], K_STR)) {     /* find */
        Str *s = AS_STR(a[0]), *p = AS_STR(a[1]);
        for (int64_t b = 0; b + p->len <= s->len; b++) {
            if (p->len && s->data[b] != p->data[0]) continue;
            if (memcmp(s->data + b, p->data, p->len) == 0) {
                int64_t ci = 0;
                if (s->ascii) ci = b;
                else for (int64_t k = 0; k < b; k++) if (((unsigned char)s->data[k] & 0xC0) != 0x80) ci++;
                return cap_some(mk_int(ci));
            }
        }
        return cap_none();
    }
    if (id == 62 && n == 3 && IS_OBJ(a[0], K_STR) && IS_OBJ(a[1], K_STR) && IS_OBJ(a[2], K_STR)) { /* replace */
        Str *s = AS_STR(a[0]), *o = AS_STR(a[1]), *w = AS_STR(a[2]);
        if (o->len == 0) rt_errorf(line, col, "replace: the text to replace is empty");
        Buf b = {0};
        int64_t i = 0, last = 0;
        while (i + o->len <= s->len) {
            if (s->data[i] == o->data[0] && memcmp(s->data + i, o->data, o->len) == 0) {
                buf_put(&b, s->data + last, i - last); buf_put(&b, w->data, w->len);
                i += o->len; last = i;
            } else i++;
        }
        if (last == 0) { free(b.p); return cpy(a[0]); }
        buf_put(&b, s->data + last, s->len - last);
        V r = (s->ascii && w->ascii) ? str_v_ascii(b.p, b.n) : str_v(b.p, b.n);
        free(b.p);
        return r;
    }
    if ((id == 63 || id == 64) && n == 1 && IS_OBJ(a[0], K_STR)) {              /* lower, upper: ASCII letters */
        Str *s = AS_STR(a[0]);
        Str *r = str_new(s->data, s->len);
        for (int64_t i = 0; i < r->len; i++) {
            char c = r->data[i];
            if (id == 63 && c >= 'A' && c <= 'Z') r->data[i] = c + 32;
            if (id == 64 && c >= 'a' && c <= 'z') r->data[i] = c - 32;
        }
        return mk_obj(r);
    }
    rt_errorf(line, col, "bad arguments");
    return UNIT;
}

#ifdef TRINE_DB
#include "rt_sqlite.h"
#endif
#ifdef TRINE_WEB
#include "rt_serve.h"
#endif
static V rt_builtin(int id, V *a, int n, int line, int col) {
    if (id >= 59 && id <= 64) return rt_str_builtin(id, a, n, line, col);
    /* pop, truncate, swap on a shared list: the copying path (rt_list_own copies before changing) */
    if ((id == 101 || id == 102 || id == 109) && n >= 1) return rt_list_own(id, cpy(a[0]), a + 1, line, col);
    /* checked_add .. checked_neg (#16): None where the operator would stop the program */
    if (id >= 103 && id <= 108 && n >= 1 && a[0].tag == T_INT && (id == 108 || (n == 2 && a[1].tag == T_INT))) {
        int64_t x = a[0].u.i, y = n == 2 ? a[1].u.i : 0, r;
        switch (id) {
        case 103: if (__builtin_add_overflow(x, y, &r)) return cap_none(); break;
        case 104: if (__builtin_sub_overflow(x, y, &r)) return cap_none(); break;
        case 105: if (__builtin_mul_overflow(x, y, &r)) return cap_none(); break;
        case 106: case 107:
            if (y == 0 || (x == INT64_MIN && y == -1)) return cap_none();
            r = id == 106 ? rt_idiv(x, y, line, col) : rt_imod(x, y, line, col); break;
        default: if (x == INT64_MIN) return cap_none(); r = -x;
        }
        return cap_some(mk_int(r));
    }
    if (id == 65 && n == 1) return rt_sort(a[0], line, col);
    if (id >= 68 && id <= 83) return rt_math(id, a, n, line, col);
    if (id == 84 && n == 3 && a[1].tag == T_INT && a[2].tag == T_INT) {            /* #pad: f-string widths */
        V t = IS_OBJ(a[0], K_STR) ? cpy(a[0]) : rt_str(a[0]);
        Str *s = AS_STR(t);
        int64_t w = a[1].u.i, code = a[2].u.i, fill = w - s->nchars;
        if (fill <= 0) return t;
        int right = code == 2 || (code == 0 && (a[0].tag == T_INT || a[0].tag == T_FLOAT));
        int64_t l = code == 3 ? fill / 2 : right ? fill : 0, r = fill - l;
        Buf b = {0};
        for (int64_t k = 0; k < l; k++) buf_put(&b, " ", 1);
        buf_put(&b, s->data, s->len);
        for (int64_t k = 0; k < r; k++) buf_put(&b, " ", 1);
        V out = s->ascii ? str_v_ascii(b.p, b.n) : str_v(b.p, b.n);
        free(b.p); drop(t);
        return out;
    }
    if (id == 67 && n == 1) return rt_reverse(a[0], line, col);
    if ((id == 55 || id == 56) && n >= 2) rt_effect_barrier();
    if (id == 55 && n == 2 && IS_OBJ(a[0], K_CAP) && CAP_IS_DIR(AS_CAP(a[0])) && IS_OBJ(a[1], K_STR)) return rt_python(AS_CAP(a[0]), AS_STR(a[1])->data);
    if (id >= 86 && id <= 100) return rt_m2_builtin(id, a, n, line, col);
    if (id == 56 && n == 3 && IS_OBJ(a[0], K_CAP) && AS_CAP(a[0])->py && IS_OBJ(a[1], K_STR) && IS_OBJ(a[2], K_STR)) return rt_py_call(AS_CAP(a[0]), AS_STR(a[1]), AS_STR(a[2]));
    if (id >= 31 && id <= 40) return rt_cap_builtin(id, a, n, line, col);
    if (id >= 41 && id <= 46) return rt_text_builtin(id, a, n, line, col);
    if (id == 47 && n == 1 && IS_OBJ(a[0], K_STR)) rt_errorf(line, col, "not implemented: %s", AS_STR(a[0])->data);
    if (id == 85 && n == 1 && IS_OBJ(a[0], K_STR)) rt_errorf(line, col, "%s", AS_STR(a[0])->data);
    if (id == 50 && n == 1 && IS_OBJ(a[0], K_CAP) && AS_CAP(a[0])->sys) {           /* now */
        return mk_float(fk_root ? fk_now : rt_now());
    }
#ifdef TRINE_WEB
    if (id >= 115 && id <= 118 && n >= 2) { V r; rt_effect_barrier(); if (rt_web(id, a, &r)) return r; }
#endif
#ifdef TRINE_DB
    if ((id == 113 && n == 2 && IS_OBJ(a[0], K_CAP)) || (id == 114 && n == 6 && IS_OBJ(a[0], K_CAP) && AS_CAP(a[0])->db)) {
        rt_effect_barrier();
        return id == 113 ? rt_db_open(AS_CAP(a[0]), AS_STR(a[1])->data) : rt_db_run(AS_CAP(a[0]), a);
    }
#endif
    if (id == 110 || id == 111) return rt_fake(id, a, n, line, col);
    if (id == 51 && n == 1 && IS_OBJ(a[0], K_CAP) && AS_CAP(a[0])->sys) {           /* seed */
        uint64_t v = 0;
        if (fk_root) return mk_int(1); /* a test gives the same result every time */
        /* never a guessable fallback such as the clock: a seed may be used as a secret */
        if (!rt_os_random(&v)) rt_errorf(line, col, "seed: the operating system gave no random bytes (Trine never falls back to a guessable seed)");
        return mk_int((int64_t)v);
    }
    if (id == 52 && n == 1 && a[0].tag == T_INT) {                                     /* random: SplitMix64 */
        uint64_t z = (uint64_t)a[0].u.i + UINT64_C(0x9E3779B97F4A7C15);
        z = (z ^ (z >> 30)) * UINT64_C(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)) * UINT64_C(0x94D049BB133111EB);
        return mk_int((int64_t)(z ^ (z >> 31)));
    }
    if (id == 53 && n == 2 && a[0].tag == T_INT && a[1].tag == T_INT) {                /* random_below */
        if (a[1].u.i <= 0) rt_errorf(line, col, "random_below: the bound must be positive, got %lld", (long long)a[1].u.i);
        return mk_int((int64_t)((uint64_t)a[0].u.i % (uint64_t)a[1].u.i));
    }
    if (id == 48 && n == 1 && IS_OBJ(a[0], K_STR)) {                                   /* ord */
        Str *s = AS_STR(a[0]);
        if (s->nchars != 1) rt_errorf(line, col, "ord: expected one character, got %lld", (long long)s->nchars);
        const unsigned char *p = (const unsigned char *)s->data;
        uint32_t c = p[0];
        if (c >= 0xF0) c = ((c & 7) << 18) | ((p[1] & 63) << 12) | ((p[2] & 63) << 6) | (p[3] & 63);
        else if (c >= 0xE0) c = ((c & 15) << 12) | ((p[1] & 63) << 6) | (p[2] & 63);
        else if (c >= 0xC0) c = ((c & 31) << 6) | (p[1] & 63);
        return mk_int(c);
    }
    if (id == 49 && n == 1 && a[0].tag == T_INT) {                                     /* chr */
        int64_t c = a[0].u.i;
        if (c < 0 || c > 0x10FFFF || (c >= 0xD800 && c <= 0xDFFF)) rt_errorf(line, col, "chr: %lld is not a Unicode character", (long long)c);
        char b[4]; int k;
        if (c < 0x80) { b[0] = (char)c; k = 1; }
        else if (c < 0x800) { b[0] = (char)(0xC0 | (c >> 6)); b[1] = (char)(0x80 | (c & 63)); k = 2; }
        else if (c < 0x10000) { b[0] = (char)(0xE0 | (c >> 12)); b[1] = (char)(0x80 | ((c >> 6) & 63)); b[2] = (char)(0x80 | (c & 63)); k = 3; }
        else { b[0] = (char)(0xF0 | (c >> 18)); b[1] = (char)(0x80 | ((c >> 12) & 63)); b[2] = (char)(0x80 | ((c >> 6) & 63)); b[3] = (char)(0x80 | (c & 63)); k = 4; }
        return k == 1 ? rt_char_str(b, k) : str_v(b, k); /* only ASCII is interned: chr in a loop mustn't fill the immortal table */
    }
    switch (id) {
    case 18: if (n == 1 && IS_OBJ(a[0], K_MAP)) return map_list(AS_MAP(a[0]), 0); break;   /* keys */
    case 28: if (n == 1 && IS_OBJ(a[0], K_SET)) return map_list(AS_MAP(a[0]), 0); break;   /* #elements */
    case 19: if (n == 1 && IS_OBJ(a[0], K_MAP)) return map_list(AS_MAP(a[0]), 1); break;   /* values */
    case 20: case 21: return rt_coll_own(id, cpy(a[0]), a + 1, line, col);                /* remove, add (copying) */
    case 22: if (n == 1 && IS_OBJ(a[0], K_LIST)) {                                         /* set(xs) */
                Map *m = map_new(K_SET); List *l = AS_LIST(a[0]);
                for (int64_t i = 0; i < l->len; i++) map_put(m, cpy(list_get(l, i)), UNIT);
                return mk_obj(m);
            } break;
    case 23: case 24: case 25: if (n == 2 && IS_OBJ(a[0], K_SET) && IS_OBJ(a[1], K_SET)) { /* union, intersection, difference */
                Map *x = AS_MAP(a[0]), *y = AS_MAP(a[1]), *m = map_new(K_SET);
                for (int64_t e = 0; e < x->n; e++) {
                    if (!x->alive[e]) continue;
                    int in_y = map_find(y, x->k[e], x->hs[e]) >= 0;
                    if (id == 23 || (id == 24 && in_y) || (id == 25 && !in_y)) map_put(m, cpy(x->k[e]), UNIT);
                }
                if (id == 23) for (int64_t e = 0; e < y->n; e++) if (y->alive[e]) map_put(m, cpy(y->k[e]), UNIT);
                return mk_obj(m);
            } break;
    case 26: { Map *m = map_new(K_MAP); for (int i = 0; i + 1 < n; i += 2) map_put(m, cpy(a[i]), cpy(a[i + 1])); return mk_obj(m); } /* #map */
    case 27: if (n == 2) {                                                                  /* #in */
                if (IS_OBJ(a[1], K_MAP) || IS_OBJ(a[1], K_SET)) return mk_bool(map_find(AS_MAP(a[1]), a[0], rt_hash(a[0])) >= 0);
                if (IS_OBJ(a[1], K_LIST)) { List *l = AS_LIST(a[1]); for (int64_t i = 0; i < l->len; i++) if (rt_eq(a[0], list_get(l, i), line, col)) return mk_bool(1); return mk_bool(0); }
                if (IS_OBJ(a[1], K_STR) && IS_OBJ(a[0], K_STR)) {
                    Str *x = AS_STR(a[0]), *s = AS_STR(a[1]);
                    if (x->len == 0) return mk_bool(1);
                    for (int64_t i = 0; i + x->len <= s->len; i++) if (memcmp(s->data + i, x->data, x->len) == 0) return mk_bool(1);
                    return mk_bool(0);
                }
            } break;
    case 29: if (n == 2 && IS_OBJ(a[0], K_MAP)) {                                           /* #mget */
                Map *m = AS_MAP(a[0]); int64_t e = map_find(m, a[1], rt_hash(a[1]));
                if (e < 0) return rt_key_missing(a[1], line, col);
                return cpy(m->v[e]);
            } break;
    case 30: { V kv[2] = {cpy(a[1]), cpy(a[2])}; return rt_coll_own(30, cpy(a[0]), kv, line, col); } /* #mset (copying) */
    case 0: if (n == 1) return rt_print(a[0]); break;
    case 1: if (n == 1) return rt_len(a[0], line, col); break;
    case 2: if (n == 2) { dup(a[0]); dup(a[1]); return rt_push(a[0], a[1], line, col); } break;
    case 3: if (n == 1 && a[0].tag == T_INT) return rt_range2(0, a[0].u.i);
            if (n == 2 && a[0].tag == T_INT && a[1].tag == T_INT) return rt_range2(a[0].u.i, a[1].u.i);
            if (n == 3 && a[0].tag == T_INT && a[1].tag == T_INT && a[2].tag == T_INT) {
                int64_t i = a[0].u.i, z = a[1].u.i, st = a[2].u.i;
                if (st == 0) rt_errorf(line, col, "range: the step can't be 0");
                List *l = list_new(0);
                l->st = ST_INT;
                V r = mk_obj(l);
                while (st > 0 ? i < z : i > z) { r = rt_push(r, mk_int(i), line, col); if (__builtin_add_overflow(i, st, &i)) break; }
                return r;
            }
            break;
    case 4: if (n == 1) return rt_str(a[0]); break;
    case 5: if (n == 1 && a[0].tag == T_FLOAT) return mk_float(sqrt(a[0].u.f)); break;
    case 6: if (n == 1 && a[0].tag == T_INT) return mk_float((double)a[0].u.i); break;
    case 7: if (n == 1 && a[0].tag == T_FLOAT) {
                double f = a[0].u.f;
                return mk_int(float_to_int(trunc(f), f, line, col));
            } break;
    case 8: if (n == 1 && a[0].tag == T_INT) { if (a[0].u.i == INT64_MIN) rt_error(line, col, "integer overflow"); return mk_int(a[0].u.i < 0 ? -a[0].u.i : a[0].u.i); }
            if (n == 1 && a[0].tag == T_FLOAT) return mk_float(fabs(a[0].u.f)); break;
    case 9: if (n == 1 && IS_OBJ(a[0], K_STR)) return rt_chars(a[0]); break;
    case 10: if (n == 2 && IS_OBJ(a[0], K_LIST) && IS_OBJ(a[1], K_STR)) return rt_join(a[0], a[1]); break;
    case 11: if (n == 2 && IS_OBJ(a[0], K_STR) && IS_OBJ(a[1], K_STR)) return rt_split(a[0], a[1], line, col); break;
    case 12: if (n == 2) { V r = rt_cmp(a[0], a[1], line, col) > 0 ? a[1] : a[0]; return cpy(r); } break;
    case 13: if (n == 2) { V r = rt_cmp(a[0], a[1], line, col) < 0 ? a[1] : a[0]; return cpy(r); } break;
    case 16: if (n == 1) { /* #head: the run-time type, for trait dispatch */
                const char *h;
                switch (a[0].tag) {
                case T_INT: h = "#Int"; break;
                case T_FLOAT: h = "#Float"; break;
                case T_BOOL: h = "#Bool"; break;
                case T_UNIT: h = "#Unit"; break;
                case T_IMM: h = trine_ctor_names[CTOR_ID(a[0])]; break;
                case T_OBJ:
                    if (a[0].u.o->kind == K_STR) h = "#Str";
                    else if (a[0].u.o->kind == K_LIST) h = "#List";
                    else if (a[0].u.o->kind == K_MAP) h = "#Map";
                    else if (a[0].u.o->kind == K_SET) h = "#Set";
                    else if (a[0].u.o->kind == K_CAP) h = "#Cap";
                    else if (a[0].u.o->kind == K_CTOR) h = trine_ctor_names[AS_CTOR(a[0])->ctor];
                    else h = "#Fn";
                    break;
                default: h = "#Fn";
                }
                return str_v(h, (int64_t)strlen(h));
            } break;
    }
    rt_errorf(line, col, "bad arguments to `%s`", builtin_names[id]);
    return UNIT;
}

/* ---------------- scheduled kernels (bet 3) ---------------- */

#define MAX_(a, b) ((a) > (b) ? (a) : (b))
#define MIN_(a, b) ((a) < (b) ? (a) : (b))
typedef double vd2_ __attribute__((vector_size(16)));
typedef double vd4_ __attribute__((vector_size(32)));
typedef double vd8_ __attribute__((vector_size(64)));
static inline vd2_ vload2_(const double *p) { vd2_ v; memcpy(&v, p, sizeof v); return v; }
static inline vd4_ vload4_(const double *p) { vd4_ v; memcpy(&v, p, sizeof v); return v; }
static inline vd8_ vload8_(const double *p) { vd8_ v; memcpy(&v, p, sizeof v); return v; }
static inline void vstore2_(double *p, vd2_ v) { memcpy(p, &v, sizeof v); }
static inline void vstore4_(double *p, vd4_ v) { memcpy(p, &v, sizeof v); }
static inline void vstore8_(double *p, vd8_ v) { memcpy(p, &v, sizeof v); }

/* shape guard: a list of at least `rows` lists, each holding at least `cols` Floats */
static int kguard_matrix(V x, int64_t rows, int64_t cols) {
    if (!IS_OBJ(x, K_LIST)) return 0;
    List *l = AS_LIST(x);
    if (l->len < rows) return 0;
    if (rows > 0 && l->st != ST_V) return 0;
    for (int64_t r = 0; r < rows; r++) {
        V row = LV(l)[r];
        if (!IS_OBJ(row, K_LIST)) return 0;
        List *rl = AS_LIST(row);
        if (rl->len < cols || (cols > 0 && rl->st != ST_FLOAT)) return 0;
    }
    return 1;
}
static int kguard_vector(V x, int64_t n) {
    if (!IS_OBJ(x, K_LIST)) return 0;
    List *l = AS_LIST(x);
    return l->len >= n && (n == 0 || l->st == ST_FLOAT);
}
/* layouts: row pointers (no copy), a contiguous row-major copy, or a transposed copy */
static const double **kl_rows(V x, int64_t rows) {
    const double **p = malloc(sizeof(double *) * (rows ? rows : 1));
    for (int64_t r = 0; r < rows; r++) { List *rl = AS_LIST(LV(AS_LIST(x))[r]); p[r] = rl->len ? LF(rl) : NULL; }
    return p;
}
static double *kl_flat(V x, int64_t rows, int64_t cols) {
    double *p = malloc(sizeof(double) * (rows * cols ? rows * cols : 1));
    for (int64_t r = 0; r < rows; r++) { List *rl = AS_LIST(LV(AS_LIST(x))[r]); if (cols) memcpy(p + r * cols, LF(rl), sizeof(double) * cols); }
    return p;
}
static double *kl_transposed(V x, int64_t rows, int64_t cols) {
    double *p = malloc(sizeof(double) * (rows * cols ? rows * cols : 1));
    for (int64_t r = 0; r < rows; r++) { List *rl = AS_LIST(LV(AS_LIST(x))[r]); for (int64_t c = 0; c < cols; c++) p[c * rows + r] = LF(rl)[c]; }
    return p;
}

/* ---------------- constructors & closures ---------------- */

static Ctor *ctor_new(int ctor, int n) {
    Ctor *c = rt_alloc(sizeof(Ctor) + sizeof(V) * n);
    c->h.rc = 1; c->h.kind = K_CTOR; c->ctor = ctor; c->n = n;
    return c;
}
/* drop-reuse: if `v` is a uniquely owned constructor, release its fields and keep the cell */
static Ctor *rt_drop_reuse(V v) {
    if (IS_OBJ(v, K_CTOR) && RC_OF(v.u.o) == 1 && AS_CTOR(v)->n > 0) {
        Ctor *c = AS_CTOR(v);
        for (int i = 0; i < c->n; i++) { drop(c->f[i]); c->f[i] = UNIT; }
        return c;
    }
    drop(v);
    return NULL;
}
/* drop-reuse when the constructor is known: only fields whose bit is set in `mask` can hold
   references (the others are Int/Float/Bool and need no drop) */
static inline Ctor *rt_drop_reuse_m(V v, uint64_t mask) {
    if (IS_OBJ(v, K_CTOR) && RC_OF(v.u.o) == 1 && AS_CTOR(v)->n > 0) {
        Ctor *c = AS_CTOR(v);
        while (mask) { int i = __builtin_ctzll(mask); mask &= mask - 1; if (i < c->n) { drop(c->f[i]); c->f[i] = UNIT; } }
        return c;
    }
    drop(v);
    return NULL;
}
/* drop-reuse inside `match v: C(..)` with C having fields: v is known to be a C cell */
static inline Ctor *rt_drop_reuse_k(V v, uint64_t mask) {
    if (v.tag != T_OBJ) return NULL;
    Ctor *c = AS_CTOR(v);
    if (RC_OF(&c->h) == 1) {
        while (mask) { int i = __builtin_ctzll(mask); mask &= mask - 1; drop(c->f[i]); c->f[i] = UNIT; }
        return c;
    }
    drop(v);
    return NULL;
}
/* allocate a constructor of n fields, reusing `tok` when it has the right size */
static Ctor *ctor_alloc(Ctor *tok, int ctor, int n) {
    if (tok) {
        if (tok->n == n) { tok->ctor = ctor; return tok; }
        trine_live--; rt_free(&tok->h);
    }
    return ctor_new(ctor, n);
}
/* a reuse token that ends up unused (the rebuilt value is a T_IMM) */
static inline void rt_tok_free(V t) { if (t.tag == T_OBJ) { trine_live--; rt_free(t.u.o); } }
static Closure *closure_new(int fn, int n) {
    Closure *c = rt_alloc(sizeof(Closure) + sizeof(V) * n);
    c->h.rc = 1; c->h.kind = K_CLOSURE; c->fn = fn; c->n = n; c->lent = 0;
    return c;
}

#define TRINE_MAX_DEPTH rt_max_depth
#define STACK_MSG "stack overflow: recursion is too deep"

/* generated code provides these */
static V trine_dispatch(int64_t dp, int fn, V *args, int n, int line, int col);
static int trine_param_borrowed(int fn, int k);
static V rt_call_value(int64_t dp, V f, V *args, int n, int line, int col);

/* grid(n, m, f): rows i = 0..n, columns j = 0..m, element f(i, j), evaluated in row-major order */
static V rt_grid(int64_t dp, V nv, V mv, V f, int line, int col) {
    if (nv.tag != T_INT || mv.tag != T_INT) rt_error(line, col, "bad arguments to `grid`");
    List *rows = list_new(0);
    for (int64_t i = 0; i < nv.u.i; i++) {
        List *row = list_new(0);
        for (int64_t j = 0; j < mv.u.i; j++) {
            V a[2] = {mk_int(i), mk_int(j)};
            list_push_raw(row, rt_call_value(dp, f, a, 2, line, col));
        }
        list_push_raw(rows, mk_obj(row));
    }
    return mk_obj(rows);
}
/* sum(k, init, f): acc = init; acc = acc + f(t) for t = 0..k, in order */
static V rt_sum(int64_t dp, V kv, V init, V f, int line, int col) {
    if (kv.tag != T_INT) rt_error(line, col, "bad arguments to `sum`");
    V acc = cpy(init);
    for (int64_t t = 0; t < kv.u.i; t++) {
        V a[1] = {mk_int(t)};
        V v = rt_call_value(dp, f, a, 1, line, col);
        V next = rt_add(acc, v, line, col);
        drop(acc); drop(v);
        acc = next;
    }
    return acc;
}

/* generic loops (`Iter`): a generator is a closure over a generator's driver; anything else
   loops as a list (a Map's keys, a Set's elements). The argument is borrowed. */
static int rt_is_gen(V g) { return IS_OBJ(g, K_CLOSURE) && trine_gen_name(((Closure *)g.u.o)->fn) != NULL; }
static V rt_builtin(int id, V *a, int n, int line, int col);
static V rt_iter_list(V x, int line, int col) {
    if (IS_OBJ(x, K_LIST)) return cpy(x);
    /* builtin ids: 18 `keys`, 28 `#elements` */
    if (IS_OBJ(x, K_MAP) || IS_OBJ(x, K_SET)) { V a[1] = {x}; return rt_builtin(IS_OBJ(x, K_MAP) ? 18 : 28, a, 1, line, col); }
    rt_error(line, col, "can only loop over a List, Map, Set or generator");
    return UNIT;
}

/* par_map(f, xs): [f(x) for x in xs]. Same result as map, and the same first error. When f is a
   named function that only does scalar arithmetic (trine_fn_pure: no allocation, no shared state)
   on a large Int/Float list, chunks run on several threads. */
static int trine_fn_pure(int fn);
typedef struct { int64_t dp; V f; List *in; V *out; int64_t lo, hi; int failed; } ParJob;
static void *par_worker(void *p) {
    ParJob *j = p;
    jmp_buf jb;
    if (setjmp(jb)) { j->failed = 1; rt_worker_jb = NULL; return NULL; }
    rt_worker_jb = &jb;
    for (int64_t i = j->lo; i < j->hi; i++) {
        V a[1] = {list_get(j->in, i)};
        j->out[i] = trine_dispatch(j->dp + 1, j->f.aux, a, 1, 0, 0);
    }
    rt_worker_jb = NULL;
    return NULL;
}
#define PAR_MIN_CHUNK 1024
static int par_threads(int64_t n) {
#ifdef TRINE_SERVE
    (void)n; return 1; /* (one thread: a failed request frees what it made, all on one list) */
#endif
    static int ncpu = 0;
    if (!ncpu) { int c = rt_ncpu(); ncpu = c < 1 ? 1 : c > 64 ? 64 : c; }
    const char *e = getenv("TRINE_THREADS");
    int t = e ? atoi(e) : ncpu;
    if (t < 1) t = 1;
    if (t > 64) t = 64;
    int64_t by_size = n / PAR_MIN_CHUNK;
    return by_size < t ? (int)(by_size < 1 ? 1 : by_size) : t;
}
static int par_try(int64_t dp, V f, List *l, List *out, int line, int col) {
#if defined(TRINE_COUNT_STEPS) || defined(TRINE_NO_THREADS)
    (void)dp; (void)f; (void)l; (void)out; (void)line; (void)col; return 0;
#else
    if (f.tag != T_FN || !trine_fn_pure(f.aux) || (l->st != ST_INT && l->st != ST_FLOAT)) return 0;
    if (dp + 1 >= TRINE_MAX_DEPTH) return 0;
    int t = par_threads(l->len);
    if (t < 2) return 0;
    V *res = malloc(sizeof(V) * (size_t)l->len);
    if (!res) return 0;
    ParJob jobs[64]; rt_thread_t th[64]; int started[64] = {0};
    int64_t per = (l->len + t - 1) / t;
    for (int k = 0; k < t; k++) {
        int64_t lo = k * per, hi = lo + per > l->len ? l->len : lo + per;
        jobs[k] = (ParJob){dp, f, l, res, lo, hi, 0};
        if (k > 0) started[k] = rt_thread_start(&th[k], par_worker, &jobs[k]);
    }
    par_worker(&jobs[0]);
    int failed = jobs[0].failed;
    for (int k = 1; k < t; k++) {
        if (started[k]) rt_thread_join(th[k]); else par_worker(&jobs[k]);
        failed |= jobs[k].failed;
    }
    if (failed) { free(res); return 0; } /* rerun in order for the deterministic first error */
    (void)line; (void)col;
    for (int64_t i = 0; i < l->len; i++) list_push_raw(out, res[i]);
    free(res);
    return 1;
#endif
}
/* ---------------- scoped tasks (28b) ----------------
   `spawn(f)` runs f on its own thread; `wait(t)` (or dropping t, at the latest when the function
   that spawned it returns) joins it. The program behaves as if f ran at the spawn: its output is
   ordered there (segments, above), its error is the program's error, and everything the program
   did after the spawn is discarded. The type checker guarantees a task gets data, not
   capabilities, so it can't affect the outside world except by printing. What it captures is
   marked shared first (atomic counts from then on). With --max-steps or --max-output, tasks
   run where they are spawned, which gives the same results and counts. */
/* settings read once at startup, before any task exists */
static int rt_task_delay = 0, rt_task_threads = 2;
static void rt_tasks_init(void) {
    const char *e = getenv("TRINE_TASK_DELAY_US");
    if (e) rt_task_delay = atoi(e);
    e = getenv("TRINE_THREADS");
    if (e) rt_task_threads = atoi(e);
}
/* a task runs f(), or (par_map, 30) f over xs[lo..hi), giving a list */
typedef struct Task { Obj h; rt_thread_t th; int threaded, waited, failed; int64_t dp; V f, result; Seg *seg; V xs; int64_t lo, hi; int chunk; } Task;
static __thread Task *rt_cur_task;
static int rt_in_task(void) { return rt_cur_task != NULL; }
static int rt_running = 0; /* tasks whose thread hasn't finished */
static rt_cond_t rt_task_cv = RT_COND_INIT;
static int rt_tasks_pending(void) { return seg_head != NULL || __atomic_load_n(&rt_running, __ATOMIC_ACQUIRE) > 0; }

/* everything `v` reaches becomes shared (its counts change atomically from now on) */
static void rt_share(V v) {
    int64_t n = 0, cap = 64;
    V *st = malloc(sizeof(V) * cap);
    if (!st) rt_oom();
    st[n++] = v;
    while (n) {
        V x = st[--n];
        if (x.tag != T_OBJ || x.u.o->rc < 0) continue;
        Obj *o = x.u.o;
        if (o->kind == K_LIST && ((List *)o)->st >= ST_R0) list_generalize((List *)o); /* reads must not convert it later */
        o->rc = -(o->rc < 1 ? 1 : o->rc) - 1;
#define SHARE_PUSH(e) do { if (n == cap) { cap *= 2; st = realloc(st, sizeof(V) * cap); if (!st) rt_oom(); } st[n++] = (e); } while (0)
        switch (o->kind) {
        case K_LIST: { List *l = (List *)o; if (l->st == ST_V) for (int64_t i = 0; i < l->len; i++) SHARE_PUSH(LV(l)[i]); break; }
        case K_CTOR: { Ctor *c = (Ctor *)o; for (int i = 0; i < c->n; i++) SHARE_PUSH(c->f[i]); break; }
        case K_CLOSURE: { Closure *c = (Closure *)o; for (int i = 0; i < c->n; i++) SHARE_PUSH(c->env[i]); break; }
        case K_MAP: case K_SET: { Map *m = (Map *)o; for (int64_t i = 0; i < m->n; i++) if (m->alive[i]) { SHARE_PUSH(m->k[i]); if (o->kind == K_MAP) SHARE_PUSH(m->v[i]); } break; }
        default: break;
        }
#undef SHARE_PUSH
    }
    free(st);
}

/* the program failed: wait for every task, write out the output in program order up to the
   first error (a task's, if it came first), report it, stop */
static void rt_fail_all(void) {
    rt_mutex_lock(&seg_mu);
    while (__atomic_load_n(&rt_running, __ATOMIC_ACQUIRE) > 0) rt_cond_wait(&rt_task_cv, &seg_mu);
    for (Seg *s = seg_head; s; s = s->next) {
        if (s->n) fwrite(s->p, 1, s->n, stdout);
        if (s->err && (s->err[0] || s->code)) { fflush(stdout); fputs(s->err, stderr); fflush(stderr); exit(s->code ? s->code - 1 : 1); }
    }
    fflush(stdout);
    exit(1);
}
static void rt_main_error_code(const char *text, int code);
static void rt_main_error(const char *text) { rt_main_error_code(text, 0); }
static void rt_main_error_code(const char *text, int code) {
    if (!my_seg) {
        /* the program's output is direct: tasks still running were spawned by it earlier and
           come first (their segments are all before this point) */
        rt_mutex_lock(&seg_mu);
        Seg *s = seg_new();
        if (!seg_head) seg_head = s; else { Seg *t = seg_head; while (t->next) t = t->next; t->next = s; }
        my_seg = s;
        rt_mutex_unlock(&seg_mu);
    }
    my_seg->err = strdup(text);
    my_seg->code = code;
    my_seg->done = 1;
    rt_fail_all();
}
static void rt_task_error(const char *text) {
    my_seg->err = strdup(text);
    if (rt_cur_task) rt_cur_task->failed = 1;
    longjmp(*rt_task_jb, 1);
}

static void *rt_task_main(void *arg) {
    Task *t = arg;
    rt_cur_task = t;
    my_seg = t->seg;
    /* testing: let the spawner run ahead, so ordering mistakes show up (the fuzzer sets it) */
    if (rt_task_delay > 0 && t->threaded) rt_sleep_us((long)rt_task_delay);
    jmp_buf jb;
    if (!setjmp(jb)) {
        rt_task_jb = &jb;
        if (t->chunk) {
            List *in = AS_LIST(t->xs), *o = list_new(0);
            t->result = mk_obj(o); /* (owned here first, so an error frees it with the task) */
            for (int64_t i = t->lo; i < t->hi; i++) {
                V a[1] = {cpy(list_get(in, i))};
                list_push_raw(o, rt_call_value(t->dp + 1, t->f, a, 1, 0, 0));
            }
        } else {
            t->result = rt_call_value(t->dp + 1, t->f, NULL, 0, 0, 0);
        }
    }
    rt_task_jb = NULL;
    rt_mutex_lock(&seg_mu);
    my_seg->done = 1;
    seg_flush_locked();
    if (t->threaded) __atomic_fetch_add(&rt_live_done, trine_live, __ATOMIC_RELAXED);
    __atomic_fetch_sub(&rt_running, 1, __ATOMIC_RELEASE);
    rt_cond_broadcast(&rt_task_cv);
    rt_mutex_unlock(&seg_mu);
    return NULL;
}

static int rt_tasks_parallel(void) {
#if defined(TRINE_COUNT_STEPS) || defined(TRINE_NO_THREADS) || defined(TRINE_SERVE)
    return 0; /* run each task at its spawn: the meaning, exactly */
#else
    return rt_max_output < 0 && rt_task_threads != 1;
#endif
}

static Task *rt_task_new(int64_t dp) {
    Task *t = rt_alloc(sizeof(Task));
    t->h.rc = 1; t->h.kind = K_TASK;
    t->threaded = 0; t->waited = 1; t->failed = 0; t->dp = dp; t->seg = NULL; t->result = UNIT; t->f = UNIT;
    t->xs = UNIT; t->lo = t->hi = 0; t->chunk = 0;
    return t;
}
/* start t on its own thread, its output ordered at this point (t->f etc. already set and shared) */
static void rt_task_start(Task *t) {
        Seg *ts = seg_new(), *next = seg_new();
        rt_mutex_lock(&seg_mu);
        Seg *cur = my_seg;
        if (!cur) { ts->next = next; next->next = NULL; if (seg_head) { Seg *e = seg_head; while (e->next) e = e->next; e->next = ts; } else seg_head = ts; }
        else { ts->next = next; next->next = cur->next; cur->next = ts; cur->done = 1; }
        my_seg = next;
        t->seg = ts;
        __atomic_fetch_add(&rt_running, 1, __ATOMIC_RELEASE);
        rt_mutex_unlock(&seg_mu);
        t->threaded = 1; t->waited = 0;
        int ok = rt_thread_start(&t->th, rt_task_main, t);
        if (ok) return;
        t->threaded = 0; t->waited = 1;
        /* no thread: run it here, into its own segment */
        Seg *mine = my_seg;
        my_seg = ts;
        Task *was = rt_cur_task;
        rt_task_main(t);
        rt_cur_task = was;
        my_seg = mine;
        if (t->failed) rt_fail_all();
}
static V rt_attempt(int64_t dp, V f, int line, int col);
static V rt_spawn(int64_t dp, V f, int line, int col) {
    Task *t = rt_task_new(dp);
    if (rt_tasks_parallel()) {
        rt_share(f);
        t->f = cpy(f);
        rt_task_start(t);
        return mk_obj(t);
    }
    t->result = rt_call_value(dp, f, NULL, 0, line, col);
    return mk_obj(t);
}
static void rt_task_join(Task *t) {
    if (t->threaded && !t->waited) { rt_thread_join(t->th); t->waited = 1; }
    if (t->failed) {
        /* the task's error is the program's: on a task's own thread, stop it here (its segment
           comes after the failed one, so the walk reports the first error) */
        if (rt_task_jb) { my_seg->err = strdup(""); if (rt_cur_task) rt_cur_task->failed = 1; longjmp(*rt_task_jb, 1); }
        rt_fail_all();
    }
}
/* before an effect on the outside world (a capability, Python, unchecked C): the tasks spawned
   so far must have succeeded, as if they had run at their spawns */
static void rt_effect_barrier(void) {
    if (!rt_tasks_pending()) return;
    rt_mutex_lock(&seg_mu);
    while (__atomic_load_n(&rt_running, __ATOMIC_ACQUIRE) > 0) rt_cond_wait(&rt_task_cv, &seg_mu);
    int failed = 0;
    for (Seg *s = seg_head; s; s = s->next) if (s->err) failed = 1;
    rt_mutex_unlock(&seg_mu);
    if (failed) rt_fail_all();
}
static V rt_wait(V tv, int line, int col) {
    if (!IS_OBJ(tv, K_TASK)) rt_error(line, col, "bad arguments to `wait`");
    Task *t = (Task *)tv.u.o;
    rt_task_join(t);
    return cpy(t->result);
}
static void rt_task_release(Obj *o) {
    Task *t = (Task *)o;
    rt_task_join(t);
    drop(t->result);
    drop(t->f);
    drop(t->xs);
}

/* whether a capability is reachable from v: authority only travels in capability objects, so
   code given none can only compute and print */
static int rt_reaches_cap(V v) {
    int64_t n = 0, cap = 64;
    V *st = malloc(sizeof(V) * cap);
    if (!st) rt_oom();
    st[n++] = v;
    int found = 0;
    while (n && !found) {
        V x = st[--n];
        if (x.tag != T_OBJ) continue;
        Obj *o = x.u.o;
#define REACH_PUSH(e) do { if (n == cap) { cap *= 2; st = realloc(st, sizeof(V) * cap); if (!st) rt_oom(); } st[n++] = (e); } while (0)
        switch (o->kind) {
        case K_CAP: case K_TASK: found = 1; break;
        case K_LIST: { List *l = (List *)o; if (l->st == ST_V) for (int64_t i = 0; i < l->len; i++) REACH_PUSH(LV(l)[i]); break; }
        case K_CTOR: { Ctor *c = (Ctor *)o; for (int i = 0; i < c->n; i++) REACH_PUSH(c->f[i]); break; }
        case K_CLOSURE: { Closure *c = (Closure *)o; for (int i = 0; i < c->n; i++) REACH_PUSH(c->env[i]); break; }
        case K_MAP: case K_SET: { Map *m = (Map *)o; for (int64_t i = 0; i < m->n; i++) if (m->alive[i]) { REACH_PUSH(m->k[i]); if (o->kind == K_MAP) REACH_PUSH(m->v[i]); } break; }
        default: break;
        }
#undef REACH_PUSH
    }
    free(st);
    return found;
}
/* par_map in general (30): any function that can't reach the outside world (no capability in
   it or in the list) runs on chunks of the list as tasks. Values both sides read are shared
   (atomic counts) first; everything else keeps plain counts. Output and the first error come in
   list order, as for tasks. */
static int par_tasks(int64_t dp, V f, V xs, List *out) {
    List *l = AS_LIST(xs);
    if (!rt_tasks_parallel() || l->len < 2 || dp + 2 >= TRINE_MAX_DEPTH) return 0;
    if (!(f.tag == T_FN || IS_OBJ(f, K_CLOSURE))) return 0;
    if (rt_reaches_cap(f) || rt_reaches_cap(xs)) return 0;
    int t = par_threads(l->len * PAR_MIN_CHUNK); /* (any size: a call can be slow) */
    if (t > l->len) t = (int)l->len;
    if (t < 2) return 0;
    rt_share(f);
    rt_share(xs);
    Task *ts[64];
    int64_t per = (l->len + t - 1) / t;
    int k = 0;
    for (int64_t lo = 0; lo < l->len; lo += per, k++) {
        Task *tk = rt_task_new(dp);
        tk->f = cpy(f); tk->xs = cpy(xs); tk->chunk = 1;
        tk->lo = lo; tk->hi = lo + per > l->len ? l->len : lo + per;
        rt_task_start(tk);
        ts[k] = tk;
    }
    for (int i = 0; i < k; i++) {
        rt_task_join(ts[i]);
        List *r = AS_LIST(ts[i]->result);
        for (int64_t j = 0; j < r->len; j++) list_push_raw(out, cpy(list_get(r, j)));
        drop(mk_obj(ts[i]));
    }
    return 1;
}
static V rt_par_map(int64_t dp, V f, V xs, int line, int col) {
    if (xs.tag != T_OBJ || xs.u.o->kind != K_LIST) rt_error(line, col, "bad arguments to `par_map`");
    List *l = AS_LIST(xs);
    List *out = list_new(0);
    if (l->len && par_try(dp, f, l, out, line, col)) return mk_obj(out);
    if (par_tasks(dp, f, xs, out)) return mk_obj(out);
    for (int64_t i = 0; i < l->len; i++) {
        V a[1] = {cpy(list_get(l, i))};
        list_push_raw(out, rt_call_value(dp, f, a, 1, line, col));
    }
    return mk_obj(out);
}

/* calling a function value at call depth dp: arguments are owned */
static V rt_call_value(int64_t dp, V f, V *args, int n, int line, int col) {
    V r = UNIT;
#if defined(TRINE_STACKS)
    /* (a generator's machinery, `f$for1`, isn't a frame) */
    if (dp < 20002) {
        int fnx = f.tag == T_FN ? (int)f.aux : IS_OBJ(f, K_CLOSURE) ? AS_CLO(f)->fn : -1;
        rt_cs[dp] = !line ? 0 : (fnx >= 0 && strchr(trine_fn_names[fnx], '$')) ? -1 : (((int64_t)line << 16) | (col & 0xffff));
    }
#endif
    switch (f.tag) {
    case T_FN:
        if (__builtin_expect(dp >= TRINE_MAX_DEPTH || STEP_CALL(), 0)) rt_call_limit(dp, line, col);
        return trine_dispatch(dp + 1, f.aux, args, n, line, col);
    case T_BUILTIN:
        if (f.aux == 14 && n == 3) r = rt_grid(dp, args[0], args[1], args[2], line, col);
        else if (f.aux == 15 && n == 3) r = rt_sum(dp, args[0], args[1], args[2], line, col);
        else if (f.aux == 54 && n == 2) r = rt_par_map(dp, args[0], args[1], line, col);
        else if (f.aux == 66 && n == 2) r = rt_sort_by(dp, args[0], args[1], line, col);
        else if (f.aux == 57 && n == 1) r = rt_spawn(dp, args[0], line, col);
        else if (f.aux == 112 && n == 1) r = rt_attempt(dp, args[0], line, col);
        else if (f.aux == 58 && n == 1) r = rt_wait(args[0], line, col);
        else r = rt_builtin(f.aux, args, n, line, col);
        for (int i = 0; i < n; i++) drop(args[i]);
        return r;
    case T_CTORFN: if (n == 1 && IS_SCALAR(args[0])) return mk_imm(f.aux, args[0]);
    { Ctor *c = ctor_new(f.aux, n); for (int i = 0; i < n; i++) c->f[i] = args[i]; return mk_obj(c); }
    case T_OBJ:
        if (f.u.o->kind == K_CLOSURE) {
            Closure *c = AS_CLO(f);
            V all[c->n + n + 1];
            for (int k = 0; k < c->n; k++) { all[k] = c->env[k]; if (!trine_param_borrowed(c->fn, k)) dup(all[k]); }
            for (int k = 0; k < n; k++) all[c->n + k] = args[k];
            /* a generator's driver isn't a step (the call that made the generator was) */
            if (__builtin_expect(dp >= TRINE_MAX_DEPTH || (!trine_fn_uncounted(c->fn) && STEP_CALL()), 0)) rt_call_limit(dp, line, col);
            return trine_dispatch(dp + 1, c->fn, all, c->n + n, line, col);
        }
    }
    rt_error(line, col, "this value is not a function");
    return r;
}
/* ---- a failure that doesn't end the program ----
   `attempt_from(f)` runs f and gives `Err(text)` if it fails: the library's server uses it, so that
   one bad request doesn't stop the others. An error jumps out of f's C frames, so the values they
   held would never be dropped. Everything made since the attempt began is therefore freed here,
   each value's own memory only: references aren't followed, so it doesn't matter if a value was
   half built. Nothing older can point at any of it (f can't change what it was given), and what is
   older only ends up with counts that are too high, which keeps it alive. */
#if defined(TRINE_SERVE)
static int64_t rt_failures; /* attempts that failed so far */
static void rt_sweep(Obj *mark) {
    while (rt_all != mark) {
        Obj *o = rt_all;
        switch (o->kind) {
        case K_MARK: rt_unlink(o); free(o); continue;
        case K_LIST: buf_free(((List *)o)->d, ((List *)o)->dcls); break;
        case K_MAP: case K_SET: { Map *m = (Map *)o; free(m->k); free(m->v); free(m->hs); free(m->alive); free(m->ix); break; }
        case K_CAP: { Cap *c = (Cap *)o; if (c->py) py_close(c); cap_close_io(c); free(c->root); free(c->shown); break; }
        default: break;
        }
        trine_live--;
        rt_free(o);
    }
}
#endif
static V rt_attempt(int64_t dp, V f, int line, int col) {
#if !defined(TRINE_SERVE)
    (void)dp; (void)f;
    rt_error(line, col, "bad arguments to attempt_from");
    return UNIT;
#else
    Obj *mark = malloc(sizeof(Obj)); /* (not in this frame: an outer attempt may find it after a jump) */
    if (!mark) rt_oom();
    mark->rc = -1; mark->kind = K_MARK; mark->cls = 0;
    rt_link(mark);
    jmp_buf jb, *outer = rt_attempt_jb;
    int64_t failures = rt_failures;
    V r;
    if (!setjmp(jb)) {
        rt_attempt_jb = &jb;
        r = rt_call_value(dp, f, NULL, 0, line, col);
        rt_attempt_jb = outer;
        /* an attempt inside this one failed, and what was made between the two may have been left
           with a count that is too high. If the result isn't on the heap, none of it is needed:
           this is how a server gives back a failed request itself (web.tr `web_round`) */
        if (rt_failures != failures && r.tag != T_OBJ) rt_sweep(mark);
        rt_unlink(mark); free(mark);
        return cap_ok(r);
    }
    rt_attempt_jb = outer;
    rt_failures++;
    rt_sweep(mark);
    rt_unlink(mark); free(mark);
#ifdef TRINE_DB
    rt_db_undo();
#endif
    r = cap_wrap(trine_ctor_err, str_v(rt_attempt_err, (int64_t)strlen(rt_attempt_err)));
    free(rt_attempt_err); rt_attempt_err = NULL;
    return r;
#endif
}
static void rt_call_limit(int64_t dp, int line, int col) {
    if (dp >= TRINE_MAX_DEPTH) rt_error(line, col, STACK_MSG);
    rt_steps_out(line, col);
}
static void trine_init_literals(void);
static V trine_main(void);
static V trine_sys(void) { return mk_obj(cap_new(1, 0, NULL, NULL)); }

/* --max-mem: allocation past what the process uses now plus the limit fails (rt_platform.h) */
static void rt_apply_mem_limit(void) { rt_platform_mem_limit(rt_max_mem); }
static void *trine_thread(void *arg) {
    (void)arg;
    rt_apply_mem_limit();
#ifdef TRINE_COUNT_STEPS
    if (--rt_steps < 0) rt_steps_out(0, 0); /* calling main is the first step */
#endif
    trine_init_literals();
    for (int c = 0; c < 128; c++) { char ch = (char)c; (void)rt_char_str(&ch, 1); } /* before any task can race on it */
    rt_tasks_init();
    V r = trine_main();
    drop(r);
    /* every task was waited for (the scope rules); write out what is left in order */
    rt_mutex_lock(&seg_mu);
    for (Seg *s = seg_head; s; s = s->next) s->done = 1;
    seg_flush_locked();
    rt_mutex_unlock(&seg_mu);
    my_seg = NULL;
    __atomic_fetch_add(&rt_live_done, trine_live, __ATOMIC_RELAXED);
    rt_signal_done();
    return NULL;
}

int main(int argc, char **argv) {
    rt_platform_init();
    rt_utf8_args(&argc, &argv);
    rt_parse_grants(argc, argv);
    static char outbuf[1 << 16];
    setvbuf(stdout, outbuf, _IOFBF, sizeof outbuf);
    rt_thread_t t;
    if (!rt_thread_start(&t, trine_thread, NULL)) trine_thread(NULL);
    else if (rt_max_time > 0) {
        /* --max-time: wait for the program thread with a deadline */
        if (rt_thread_join_timeout(t, rt_max_time)) {
            fflush(stdout);
            fprintf(stderr, "%s:0:0: runtime error: time limit reached (--max-time=%g)\n", trine_path, rt_max_time);
            rt_kill_children();
            _exit(1);
        }
    }
    else rt_thread_join(t);
    fflush(stdout);
    if (getenv("TRINE_REPORT_STEPS") && rt_max_steps >= 0) fprintf(stderr, "steps: %lld\n", (long long)(rt_max_steps - rt_steps));
    if (getenv("TRINE_LEAKCHECK")) fprintf(stderr, "trine: %lld live objects at exit\n", (long long)(rt_live_done + trine_live));
    return 0;
}
