/* The web server's lowest layer for native programs: the same limits, strictness and bytes as
   src/serve.rs, which explains them. Included only by programs that use `web_listen` (TRINE_WEB). */
#if defined(__wasi__)
static V rt_web_listen(int64_t port) { (void)port; return cap_errf("a server isn't available in WebAssembly"); }
static V rt_web_next(Cap *c, int64_t most) { (void)c; (void)most; return cap_none(); }
static void rt_web_reply(Cap *c, int64_t id, const char *a, int64_t na, const char *b, int64_t nb, int fd, int64_t left) { (void)c; (void)id; (void)a; (void)na; (void)b; (void)nb; (void)fd; (void)left; }
static void rt_web_close(Cap *c) { (void)c; }
#else
#define SV_HEAD (16 * 1024)
#define SV_HEADERS 100
#define SV_CONNS 256
#define SV_PATIENCE 10000
#if defined(RT_WIN32)
#define SV_IN 0x0100
#define SV_OUT 0x0010
#define sv_poll WSAPoll
#define SV_AGAIN (WSAGetLastError() == WSAEWOULDBLOCK)
#define SV_INTR 0
typedef WSAPOLLFD sv_pollfd;
#else
#define SV_IN POLLIN
#define SV_OUT POLLOUT
#define sv_poll poll
#define SV_AGAIN (errno == EAGAIN || errno == EWOULDBLOCK)
#define SV_INTR (errno == EINTR)
typedef struct pollfd sv_pollfd;
#endif
enum { SV_READING, SV_READY, SV_HANDED, SV_WRITING, SV_LEAVING };
typedef struct {
    int64_t id; rt_sock_t s; int stage;
    char *got; int64_t ngot, cgot, at, body; /* at: where the body starts, 0 until the headers are here */
    char *out; int64_t nout, sent;
    int fd; int64_t left;                     /* a file to send after `out` */
    int64_t until;
} SvConn;
typedef struct { rt_sock_t s; int port, n; int64_t ids, away; SvConn c[SV_CONNS]; } Sv;
#if defined(RT_WIN32)
static volatile LONG sv_stop;
static BOOL WINAPI sv_interrupt(DWORD k) { (void)k; return !InterlockedExchange(&sv_stop, 1); }
static int64_t sv_now(void) { return (int64_t)GetTickCount64(); }
static int sv_nonblock(rt_sock_t s) {
    SetHandleInformation((HANDLE)s, HANDLE_FLAG_INHERIT, 0); /* (a program the app runs would hold the port) */
    u_long on = 1; return ioctlsocket(s, FIONBIO, &on) == 0;
}
#else
static volatile sig_atomic_t sv_stop;
static void sv_interrupt(int k) { (void)k; if (sv_stop) _exit(130); sv_stop = 1; }
static int64_t sv_now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000; }
static int sv_nonblock(rt_sock_t s) {
    fcntl(s, F_SETFD, FD_CLOEXEC);
#if defined(SO_NOSIGPIPE)
    int one = 1; setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    return fcntl(s, F_SETFL, fcntl(s, F_GETFL, 0) | O_NONBLOCK) == 0;
}
#endif
static int sv_is(const char *p, int64_t n, const char *name) {
    if ((int64_t)strlen(name) != n) return 0;
    for (int64_t i = 0; i < n; i++) if ((p[i] >= 'A' && p[i] <= 'Z' ? p[i] + 32 : p[i]) != name[i]) return 0;
    return 1;
}
static int64_t sv_line(const char *p, int64_t n) { /* the length of the line at p, up to "\r\n" or n */
    for (int64_t i = 0; i + 1 < n; i++) if (p[i] == '\r' && p[i + 1] == '\n') return i;
    return n;
}
/* the body's length, or the status that refuses the request */
static const char *sv_length(const char *p, int64_t n, int64_t most, int64_t *length) {
    static const char *const BAD = "400 Bad Request";
    int have = 0, lines = 0;
    *length = 0;
    for (int64_t at = 0; at <= n;) {
        const char *l = p + at; int64_t k = sv_line(l, n - at);
        at += k + 2;
        for (int64_t i = 0; i < k; i++) if (l[i] == '\r' || l[i] == '\n' || !l[i]) return BAD;
        if (++lines == 1) continue;
        if (lines > SV_HEADERS + 1) return "431 Request Header Fields Too Large";
        const char *colon = memchr(l, ':', (size_t)k);
        if (!colon || colon == l) return BAD;
        int64_t name = colon - l;
        for (int64_t i = 0; i < name; i++) if ((unsigned char)l[i] <= ' ' || (unsigned char)l[i] >= 127) return BAD;
        if (sv_is(l, name, "transfer-encoding")) return "411 Length Required";
        if (sv_is(l, name, "content-length")) {
            int64_t a = name + 1, b = k;
            while (a < b && (l[a] == ' ' || l[a] == '\t')) a++;
            while (b > a && (l[b - 1] == ' ' || l[b - 1] == '\t')) b--;
            if (have++ || b == a || b - a > 18) return BAD;
            for (; a < b; a++) { if (l[a] < '0' || l[a] > '9') return BAD; *length = *length * 10 + (l[a] - '0'); }
        }
    }
    return *length > most ? "413 Content Too Large" : NULL;
}
static void sv_start(SvConn *c, char *out, int64_t n, int fd, int64_t left) {
    free(c->got); c->got = NULL; c->ngot = c->cgot = 0;
    c->stage = SV_WRITING; c->out = out; c->nout = n; c->sent = 0; c->fd = fd; c->left = left; c->until = sv_now() + SV_PATIENCE;
}
static void sv_refuse(SvConn *c, const char *status) {
    char *b = malloc(512); if (!b) rt_oom();
    int n = snprintf(b, 512, "HTTP/1.1 %s\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s\n", status, (int)strlen(status) + 1, status);
    sv_start(c, b, n, -1, 0);
}
static void sv_drop(Sv *v, int i) {
    SvConn *c = &v->c[i];
    rt_closesock(c->s); free(c->got); free(c->out); if (c->fd >= 0) rt_fd_close(c->fd);
    memmove(c, c + 1, (size_t)(v->n - i - 1) * sizeof *c); v->n--;
}
static void sv_look(SvConn *c, int64_t most) {
    if (!c->at) {
        int64_t n = c->ngot < SV_HEAD ? c->ngot : SV_HEAD, i = 0;
        while (i + 3 < n && memcmp(c->got + i, "\r\n\r\n", 4)) i++;
        if (i + 3 < n) {
            const char *no = sv_length(c->got, i, most, &c->body);
            if (no) { sv_refuse(c, no); return; }
            c->at = i + 4;
        } else if (c->ngot >= SV_HEAD) { sv_refuse(c, "431 Request Header Fields Too Large"); return; }
    }
    if (c->at && c->ngot - c->at >= c->body) c->stage = SV_READY;
}
/* 0: the connection is over */
static int sv_read(SvConn *c, int64_t most) {
    char t[16 * 1024];
    for (;;) {
        int k = (int)recv(c->s, t, sizeof t, 0);
        if (k == 0) return 0;
        if (k < 0) { if (SV_AGAIN) return 1; if (SV_INTR) continue; return 0; }
        if (c->stage == SV_LEAVING) continue;
        if (c->ngot + k > c->cgot) { c->cgot = (c->ngot + k) * 2; c->got = realloc(c->got, (size_t)c->cgot); if (!c->got) rt_oom(); }
        memcpy(c->got + c->ngot, t, (size_t)k); c->ngot += k;
        sv_look(c, most);
        if (c->stage != SV_READING) return 1;
    }
}
static int sv_write(SvConn *c) {
    for (;;) {
        if (c->sent == c->nout) {
            if (c->fd >= 0 && c->left > 0) {
                free(c->out); c->out = malloc(1 << 16); if (!c->out) rt_oom();
                ssize_t k = rt_fd_read(c->fd, c->out, (size_t)(c->left < 1 << 16 ? c->left : 1 << 16));
                if (k <= 0) return 0;
                c->left -= k; c->nout = k; c->sent = 0;
            } else {
                c->stage = SV_LEAVING; c->until = sv_now() + 2000;
#if defined(RT_WIN32)
                return shutdown(c->s, SD_SEND) == 0;
#else
                return shutdown(c->s, SHUT_WR) == 0;
#endif
            }
        }
        int64_t n = c->nout - c->sent;
        int k = (int)send(c->s, c->out + c->sent, (int)(n > 1 << 20 ? 1 << 20 : n), 0);
        if (k > 0) { c->sent += k; c->until = sv_now() + SV_PATIENCE; continue; }
        if (k < 0 && SV_AGAIN) return 1;
        if (k < 0 && SV_INTR) continue;
        return 0;
    }
}
static V rt_web_listen(int64_t port) {
    int may = 0, network = 0;
    for (int i = 0; i < g_nlisten; i++) if (g_listen[i].port == port) { may = 1; network |= g_listen[i].network; }
    if (!may) return cap_errf("no permission to listen on port %lld (run with --allow-listen=%lld)", (long long)port, (long long)port);
#if defined(RT_WIN32)
    WSADATA w; if (WSAStartup(MAKEWORD(2, 2), &w)) return cap_errf("can't listen on port %lld", (long long)port);
#else
    signal(SIGPIPE, SIG_IGN);
#endif
    struct sockaddr_in a; memset(&a, 0, sizeof a);
    a.sin_family = AF_INET; a.sin_port = htons((uint16_t)port); a.sin_addr.s_addr = htonl(network ? INADDR_ANY : INADDR_LOOPBACK);
    rt_sock_t s = socket(AF_INET, SOCK_STREAM, 0);
    if (s == RT_BADSOCK) return cap_errf("can't listen on port %lld", (long long)port);
#if !defined(RT_WIN32)
    int one = 1; setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
#endif
    if (bind(s, (struct sockaddr *)&a, sizeof a) || listen(s, 128) || !sv_nonblock(s)) {
#if defined(RT_WIN32)
        int used = WSAGetLastError() == WSAEADDRINUSE;
#else
        int used = errno == EADDRINUSE;
#endif
        rt_closesock(s);
        return cap_errf("can't listen on port %lld%s", (long long)port, used ? ": another program is using it" : "");
    }
    socklen_t len = sizeof a; getsockname(s, (struct sockaddr *)&a, &len);
    Sv *v = calloc(1, sizeof *v); if (!v) rt_oom();
    v->s = s; v->port = ntohs(a.sin_port); v->away = sv_now();
    sv_stop = 0;
#if defined(RT_WIN32)
    SetConsoleCtrlHandler(sv_interrupt, TRUE);
#else
    signal(SIGINT, sv_interrupt); signal(SIGTERM, sv_interrupt);
#endif
    char shown[64]; snprintf(shown, sizeof shown, "%s:%d", network ? "0.0.0.0" : "127.0.0.1", v->port);
    Cap *c = cap_new(0, 0, NULL, shown);
    c->sv = v;
    return cap_ok(t3_new(mk_obj(c), mk_bool(network), mk_int(v->port)));
}
static void rt_web_close(Cap *c) {
    Sv *v = c->sv; c->sv = NULL;
    while (v->n) sv_drop(v, v->n - 1);
    rt_closesock(v->s); free(v);
#if defined(RT_WIN32)
    SetConsoleCtrlHandler(sv_interrupt, FALSE);
#else
    signal(SIGINT, SIG_DFL); signal(SIGTERM, SIG_DFL);
#endif
}
static V rt_web_next(Cap *cap, int64_t most) {
    Sv *v = cap->sv;
    fflush(stdout);
    int64_t away = sv_now() - v->away;
    for (int i = v->n - 1; i >= 0; i--) { v->c[i].until += away; if (v->c[i].stage == SV_HANDED) sv_drop(v, i); /* (never answered) */ }
    static sv_pollfd ps[SV_CONNS + 1];
    for (;;) {
        int stopping = sv_stop;
        if (stopping) {
            for (int i = v->n - 1; i >= 0; i--) if (v->c[i].stage != SV_WRITING) sv_drop(v, i);
            if (!v->n) return cap_none();
        } else for (int i = 0; i < v->n; i++) {
            SvConn *c = &v->c[i];
            if (c->stage != SV_READY) continue;
            c->stage = SV_HANDED;
            V r = t3_new(mk_int(c->id), str_lossy(c->got, c->at - 4), str_lossy(c->got + c->at, c->body));
            free(c->got); c->got = NULL; c->ngot = c->cgot = 0;
            v->away = sv_now();
            return cap_some(r);
        }
        int n = v->n, accepting = !stopping && n < SV_CONNS;
        int64_t now = sv_now(), soon = 200; /* (at most: Windows doesn't wake it for Ctrl-C) */
        for (int i = 0; i < n; i++) {
            SvConn *c = &v->c[i];
            ps[i].fd = c->s; ps[i].revents = 0;
            ps[i].events = c->stage == SV_WRITING ? SV_OUT : c->stage == SV_HANDED ? 0 : SV_IN;
            if (c->until - now < soon) soon = c->until - now < 0 ? 1 : c->until - now + 1;
        }
        if (accepting) { ps[n].fd = v->s; ps[n].events = SV_IN; ps[n].revents = 0; }
        if (sv_poll(ps, (unsigned)(n + accepting), (int)soon) < 0) for (int i = 0; i < n; i++) ps[i].revents = 0;
        for (int i = n - 1; i >= 0; i--) {
            SvConn *c = &v->c[i];
            int alive = 1;
            if (ps[i].revents) {
                if (c->stage == SV_WRITING) alive = sv_write(c);
                else if (c->stage == SV_READING || c->stage == SV_LEAVING) alive = sv_read(c, most);
            }
            if (!alive || (c->stage != SV_READY && c->stage != SV_HANDED && sv_now() >= c->until)) sv_drop(v, i);
        }
        while (accepting && v->n < SV_CONNS) {
            rt_sock_t s = accept(v->s, NULL, NULL);
            if (s == RT_BADSOCK) break;
            if (!sv_nonblock(s)) { rt_closesock(s); continue; }
            SvConn *c = &v->c[v->n++];
            memset(c, 0, sizeof *c);
            c->id = ++v->ids; c->s = s; c->stage = SV_READING; c->fd = -1; c->until = sv_now() + SV_PATIENCE;
        }
    }
}
/* a reply: a, then b, then `left` bytes of the file fd */
static void rt_web_reply(Cap *cap, int64_t id, const char *a, int64_t na, const char *b, int64_t nb, int fd, int64_t left) {
    Sv *v = cap->sv;
    for (int i = 0; i < v->n; i++) {
        SvConn *c = &v->c[i];
        if (c->id != id || c->stage != SV_HANDED) continue;
        char *o = malloc((size_t)(na + nb + 1)); if (!o) rt_oom();
        memcpy(o, a, (size_t)na); memcpy(o + na, b, (size_t)nb);
        sv_start(c, o, na + nb, fd, left);
        if (!sv_write(c)) sv_drop(v, i);
        return;
    }
    if (fd >= 0) rt_fd_close(fd);
}
#endif
/* web_listen(sys, port), web_next(l, most), web_reply(l, id, head, body), web_file(l, id, head, dir, name) */
static int rt_web(int id, V *a, V *r) {
    if (id == 115 && IS_OBJ(a[0], K_CAP) && AS_CAP(a[0])->sys) { *r = rt_web_listen(a[1].u.i); return 1; }
    if (!IS_OBJ(a[0], K_CAP) || !AS_CAP(a[0])->sv) return 0;
    Cap *c = AS_CAP(a[0]);
    if (id == 116) { *r = rt_web_next(c, a[1].u.i); return 1; }
    Str *h = AS_STR(a[2]);
    if (id == 117) { Str *b = AS_STR(a[3]); rt_web_reply(c, a[1].u.i, h->data, h->len, b->data, b->len, -1, 0); *r = UNIT; return 1; }
    const char *name = AS_STR(a[4])->data; char p[PATH_MAX]; int ok;
    V e = cap_resolve(AS_CAP(a[3])->root, name, 0, p, &ok);
    if (!ok) { *r = e; return 1; }
    if (is_dir(p)) { *r = cap_errf("'%s' is a directory", name); return 1; }
    int fd = cap_open(p, 0);
    int64_t size = fd < 0 ? -1 : rt_fd_size(fd);
    if (size < 0) { if (fd >= 0) rt_fd_close(fd); *r = cap_errf("can't read '%s'", name); return 1; }
    char l[64]; int n = snprintf(l, sizeof l, "Content-Length: %lld\r\n\r\n", (long long)size);
    rt_web_reply(c, a[1].u.i, h->data, h->len, l, n, fd, size);
    *r = cap_ok(UNIT);
    return 1;
}
