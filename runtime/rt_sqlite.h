/* The database for native programs: the same calls, limits and messages as src/sqlite.rs, which
   explains them. Included only by programs that use `db_open` (TRINE_DB). */
#if defined(__wasi__)
static V rt_db_open(Cap *d, const char *name) { (void)d; (void)name; return cap_errf("databases aren't available in WebAssembly"); }
static V rt_db_run(Cap *c, V *a) { (void)c; (void)a; return cap_errf("databases aren't available in WebAssembly"); }
static void rt_db_close(Cap *c) { (void)c; }
static void rt_db_undo(void) {}
#else
#if !defined(RT_WIN32)
#include <dlfcn.h>
#endif
typedef int (*sq_auth)(void *, int, const char *, const char *, const char *, const char *);
#define SQ_API(X) \
    X(int, open_v2, (const char *, void **, int, const char *)) X(int, close, (void *)) X(int, limit, (void *, int, int)) \
    X(int, set_authorizer, (void *, sq_auth, void *)) X(int, busy_timeout, (void *, int)) \
    X(int, prepare_v2, (void *, const char *, int, void **, const char **)) X(int, finalize, (void *)) X(int, step, (void *)) \
    X(const char *, errmsg, (void *)) X(int, changes, (void *)) X(int, total_changes, (void *)) X(int, get_autocommit, (void *)) \
    X(int, bind_parameter_count, (void *)) X(int, bind_null, (void *, int)) X(int, bind_int64, (void *, int, int64_t)) \
    X(int, bind_double, (void *, int, double)) X(int, bind_text, (void *, int, const char *, int, void (*)(void *))) \
    X(int, column_count, (void *)) X(const char *, column_name, (void *, int)) X(int, column_type, (void *, int)) \
    X(int64_t, column_int64, (void *, int)) X(double, column_double, (void *, int)) \
    X(const char *, column_text, (void *, int)) X(int, column_bytes, (void *, int))
static struct {
#define X(r, n, a) r (*n) a;
    SQ_API(X)
#undef X
} sq;
static int sq_load(void) {
    static int state; /* 1: loaded, -1: isn't there */
    if (state) return state > 0;
    state = -1;
#if defined(RT_WIN32)
    HMODULE h = LoadLibraryExA("winsqlite3.dll", NULL, 0x800 /* LOAD_LIBRARY_SEARCH_SYSTEM32 */);
#define SQ_SYM(n) GetProcAddress(h, n)
#elif defined(__APPLE__)
    void *h = dlopen("/usr/lib/libsqlite3.dylib", RTLD_LAZY);
#define SQ_SYM(n) dlsym(h, n)
#else
    static const char *const dirs[] = {"/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/lib/x86_64-linux-gnu", "/lib/aarch64-linux-gnu", "/usr/lib64", "/lib64", "/usr/lib", "/lib", "/usr/local/lib"};
    void *h = NULL;
    for (size_t i = 0; !h && i < sizeof dirs / sizeof *dirs; i++) { char p[128]; snprintf(p, sizeof p, "%s/libsqlite3.so.0", dirs[i]); h = dlopen(p, RTLD_LAZY); }
#define SQ_SYM(n) dlsym(h, n)
#endif
    if (!h) return 0;
#define X(r, n, a) *(void **)&sq.n = (void *)SQ_SYM("sqlite3_" #n); if (!sq.n) return 0;
    SQ_API(X)
#undef X
    state = 1;
    return 1;
}
static int sq_is(const char *p, const char *const *names) {
    for (; p && *names; names++) {
        const char *a = p, *b = *names;
        while (*a && (*a >= 'A' && *a <= 'Z' ? *a + 32 : *a) == *b) a++, b++;
        if (!*a && !*b) return 1;
    }
    return 0;
}
static int sq_authorize(void *u, int action, const char *a, const char *b, const char *c, const char *d) {
    static const char *const fns[] = {"load_extension", "readfile", "writefile", "edit", NULL}, *const mods[] = {"fts4", "fts5", "rtree", NULL};
    (void)u; (void)a; (void)c; (void)d;
    if (action == 24 || action == 25 || action == 19) return 1; /* attach, detach, pragma */
    if (action == 31 && sq_is(b, fns)) return 1;
    if (action == 29 && !sq_is(b, mods)) return 1;              /* create virtual table */
    return 0;
}
static int sq_exec(void *db, const char *q) {
    void *st = NULL;
    int r = sq.prepare_v2(db, q, (int)strlen(q), &st, NULL);
    if (r == 0) { do r = sq.step(st); while (r == 100); sq.finalize(st); }
    return r;
}
static Cap *sq_open; /* the open databases, by `sq_next` */
static void rt_db_close(Cap *c) {
    if (!c->db) return;
    for (Cap **p = &sq_open; *p; p = &(*p)->sq_next) if (*p == c) { *p = c->sq_next; break; }
    sq.close(c->db); c->db = NULL;
}
/* after a failure that didn't end the program: changes that were never finished are undone */
static void rt_db_undo(void) {
    for (Cap *c = sq_open; c; c = c->sq_next) if (!sq.get_autocommit(c->db)) sq_exec(c->db, "rollback");
}
static V rt_db_open(Cap *d, const char *name) {
    char p[PATH_MAX]; int ok;
    V e = cap_resolve(d->root, name, d->write, p, &ok);
    if (!ok) return e;
    if (is_dir(p)) return cap_errf("'%s' is a directory", name);
    if (!sq_load()) return cap_errf("SQLite isn't installed on this system (on Linux, install the package libsqlite3-0 or sqlite-libs)");
    void *db = NULL;
    if (sq.open_v2(p, &db, (d->write ? 6 : 1) | 0x01000000, NULL) != 0) { if (db) sq.close(db); return cap_errf("can't open '%s'", name); }
    sq.busy_timeout(db, 5000);
    sq.limit(db, 7, 0); /* attached databases */
    sq_exec(db, "pragma foreign_keys = on"); sq_exec(db, "pragma temp_store = memory"); sq_exec(db, "pragma trusted_schema = off");
    int r = sq_exec(db, "select count(*) from sqlite_master");
    if (r != 101) {
        V x = r == 26 ? cap_errf("'%s' isn't a database", name) : cap_errf("can't open '%s': %s", name, sq.errmsg(db));
        sq.close(db);
        return x;
    }
    sq.set_authorizer(db, sq_authorize, NULL);
    Cap *c = cap_new(0, 0, NULL, name);
    c->db = db; c->sq_next = sq_open; sq_open = c;
    return cap_ok(mk_obj(c));
}
static V sq_error(Cap *c) {
    const char *m = sq.errmsg(c->db);
    if (!strncmp(m, "not authorized", 14) || !strcmp(m, "authorization denied"))
        m = "Trine's databases don't allow this: `attach`, `pragma`, `vacuum into`, extensions and tables outside the file are refused";
    return cap_errf("%s", m);
}
static V sq_fail(Cap *c, void *st) { V e = sq_error(c); if (st) sq.finalize(st); return e; }
/* db_run(db, sql, kinds, ints, floats, strs) */
static V rt_db_run(Cap *c, V *a) {
    Str *q = AS_STR(a[1]);
    List *kinds = AS_LIST(a[2]), *ints = AS_LIST(a[3]), *floats = AS_LIST(a[4]), *strs = AS_LIST(a[5]);
    void *st = NULL; const char *tail = NULL;
    if (q->len > INT32_MAX) return cap_errf("the SQL or a value is too long");
    if (sq.prepare_v2(c->db, q->data, (int)q->len, &st, &tail) != 0) return sq_fail(c, NULL);
    if (!st) return cap_errf("there is no SQL statement here");
    for (; tail && tail < q->data + q->len; tail++) if (!strchr(" \t\r\n\v\f", *tail) || !*tail) { sq.finalize(st); return cap_errf("one SQL statement at a time"); }
    int want = sq.bind_parameter_count(st);
    if (want != kinds->len) { sq.finalize(st); return cap_errf("the SQL has %d `?` and was given %lld value%s", want, (long long)kinds->len, kinds->len == 1 ? "" : "s"); }
    int64_t i = 0, f = 0, s = 0;
    for (int k = 0; k < want; k++) {
        int r;
        switch (list_get(kinds, k).u.i) {
        case 1: r = sq.bind_int64(st, k + 1, list_get(ints, i++).u.i); break;
        case 2: r = sq.bind_double(st, k + 1, list_get(floats, f++).u.f); break;
        case 3: {
            Str *t = AS_STR(list_get(strs, s++));
            if (t->len > INT32_MAX) { sq.finalize(st); return cap_errf("the SQL or a value is too long"); }
            r = sq.bind_text(st, k + 1, t->data, (int)t->len, (void (*)(void *))(intptr_t)-1); /* (copied) */
            break;
        }
        default: r = sq.bind_null(st, k + 1);
        }
        if (r != 0) return sq_fail(c, st);
    }
    int before = sq.total_changes(c->db), cols = sq.column_count(st), r;
    List *names = list_new(0), *ok = list_new(0), *oi = list_new(0), *of = list_new(0), *os = list_new(0);
    V bad = UNIT;
    for (int k = 0; k < cols; k++) { const char *n = sq.column_name(st, k); list_push_raw(names, str_lossy(n, (int64_t)strlen(n))); }
    while ((r = sq.step(st)) == 100) {
        for (int k = 0; k < cols; k++) {
            int t = sq.column_type(st, k);
            if (t == 1) list_push_raw(oi, mk_int(sq.column_int64(st, k)));
            else if (t == 2) list_push_raw(of, mk_float(sq.column_double(st, k)));
            else if (t == 3) { const char *p = sq.column_text(st, k); int n = sq.column_bytes(st, k); list_push_raw(os, str_lossy(n ? p : "", n)); }
            else if (t == 4) { bad = cap_errf("the column '%s' holds binary data, which Trine can't read as text", AS_STR(list_get(names, k))->data); goto done; }
            list_push_raw(ok, mk_int(t == 5 ? 0 : t));
        }
    }
    if (r != 101) bad = sq_error(c);
done:
    sq.finalize(st);
    if (bad.tag != T_UNIT) { drop(mk_obj(names)); drop(mk_obj(ok)); drop(mk_obj(oi)); drop(mk_obj(of)); drop(mk_obj(os)); return bad; }
    int64_t changed = sq.total_changes(c->db) != before ? sq.changes(c->db) : 0;
    return cap_ok(rt_pair(t3_new(mk_int(changed), mk_obj(names), mk_obj(ok)), t3_new(mk_obj(oi), mk_obj(of), mk_obj(os))));
}
#endif
