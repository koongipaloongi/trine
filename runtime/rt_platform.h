/* Trine runtime platform layer (M0 P1).
 *
 * Everything the runtime needs from the operating system goes through this header, so the rest
 * of trine_rt.h is plain C11 plus the GNU extensions Clang and GCC share (statement expressions,
 * __thread, __atomic_*, __builtin_*_overflow). Three implementations:
 *
 *   - POSIX (Linux, macOS, the BSDs): pthreads, open(O_NOFOLLOW), realpath, fork/exec;
 *   - Win32 (Windows with Clang): Win32 threads, CreateFile, GetFinalPathNameByHandle,
 *     CreateProcess, job objects;
 *   - TRINE_NO_THREADS (WASI and other single-threaded targets): threads never start, so
 *     `spawn` and `par_map` run in place (the meaning is sequential anyway).
 *
 * Paths handed to the rest of the runtime always use '/' separators, on Windows too
 * ("C:/Users/x"), so path_inside and the error messages are the same everywhere.
 */
#ifndef TRINE_RT_PLATFORM_H
#define TRINE_RT_PLATFORM_H

#define dup trine_posix_dup_ /* the runtime's dup() is reference counting, not the C library's */
#if defined(_WIN32)
#define RT_WIN32 1
#ifndef _CRT_RAND_S
#define _CRT_RAND_S /* rand_s */
#endif
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#if defined(_MSC_VER) || defined(__clang__)
#pragma comment(lib, "ws2_32")
#endif
#include <windows.h>
#include <io.h>
#include <direct.h>
#include <process.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <time.h>
#undef ERROR
#undef IN
#undef OUT
#undef OPTIONAL
#undef interface
#undef small
#undef near
#undef far
typedef intptr_t ssize_t;
#else
#define RT_POSIX 1
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <time.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <dirent.h>
#if defined(__wasi__) && !defined(TRINE_NO_THREADS)
#define TRINE_NO_THREADS /* WASI preview 1: one thread */
#endif
#if !defined(__wasi__)
#include <signal.h>
#endif
#ifndef TRINE_NO_THREADS
#include <pthread.h>
#endif
#if !defined(TRINE_NO_PROCESSES) && !defined(__wasi__)
#include <sys/wait.h>
#include <sys/resource.h>
#include <poll.h>
#endif
#if !defined(__wasi__)
#include <sys/socket.h>
#include <sys/time.h>
#include <netdb.h>
#include <netinet/in.h>
#endif
#if defined(__linux__)
#include <sys/syscall.h>
#endif
#include <unistd.h>
#endif
#include <limits.h>
/* setjmp/longjmp unwind par_map workers and task threads only; with one thread neither runs, and
   WASI has no setjmp without the exception-handling proposal */
#if defined(__wasi__)
typedef int jmp_buf[1];
#define setjmp(b) ((void)(b), 0)
#define longjmp(b, v) ((void)(b), (void)(v), abort())
#else
#include <setjmp.h>
#endif
#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

/* ---------------- threads, locks, condition variables ---------------- */
/* (dup stays renamed while this header is read: the POSIX code below calls dup2 only) */

typedef void *(*rt_thread_fn)(void *);

/* each thread's stack: 1 GiB, more for a deep --max-depth (trine_rt.h rt_parse_grants) */
static size_t rt_stack_bytes = (size_t)1 << 30;
#if defined(TRINE_NO_THREADS)
typedef int rt_thread_t;
typedef int rt_mutex_t;
typedef int rt_cond_t;
#define RT_MUTEX_INIT 0
#define RT_COND_INIT 0
static int rt_thread_start(rt_thread_t *t, rt_thread_fn f, void *arg) { (void)t; (void)f; (void)arg; return 0; }
static void rt_thread_join(rt_thread_t t) { (void)t; }
static int rt_thread_join_timeout(rt_thread_t t, double secs) { (void)t; (void)secs; return 1; }
static void rt_mutex_lock(rt_mutex_t *m) { (void)m; }
static void rt_mutex_unlock(rt_mutex_t *m) { (void)m; }
static void rt_cond_wait(rt_cond_t *c, rt_mutex_t *m) { (void)c; (void)m; }
static void rt_cond_broadcast(rt_cond_t *c) { (void)c; }

#elif defined(RT_WIN32)
typedef struct { HANDLE h; } rt_thread_t;
typedef SRWLOCK rt_mutex_t;
typedef CONDITION_VARIABLE rt_cond_t;
#define RT_MUTEX_INIT SRWLOCK_INIT
#define RT_COND_INIT CONDITION_VARIABLE_INIT
typedef struct { rt_thread_fn f; void *arg; } rt_thread_boot;
static DWORD WINAPI rt_thread_tramp(LPVOID p) {
    rt_thread_boot b = *(rt_thread_boot *)p;
    free(p);
    b.f(b.arg);
    return 0;
}
/* 1 GiB stacks, as on POSIX: deep recursion is limited by depth, not by the C stack */
static int rt_thread_start(rt_thread_t *t, rt_thread_fn f, void *arg) {
    rt_thread_boot *b = malloc(sizeof *b);
    if (!b) return 0;
    b->f = f; b->arg = arg;
    t->h = CreateThread(NULL, (SIZE_T)rt_stack_bytes, rt_thread_tramp, b, STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    if (!t->h) { free(b); return 0; }
    return 1;
}
static void rt_thread_join(rt_thread_t t) { WaitForSingleObject(t.h, INFINITE); CloseHandle(t.h); }
/* 0: joined; 1: the deadline passed first */
static int rt_thread_join_timeout(rt_thread_t t, double secs) {
    DWORD ms = secs * 1000.0 > 4.0e9 ? INFINITE - 1 : (DWORD)(secs * 1000.0);
    if (WaitForSingleObject(t.h, ms) == WAIT_TIMEOUT) return 1;
    CloseHandle(t.h);
    return 0;
}
static void rt_mutex_lock(rt_mutex_t *m) { AcquireSRWLockExclusive(m); }
static void rt_mutex_unlock(rt_mutex_t *m) { ReleaseSRWLockExclusive(m); }
static void rt_cond_wait(rt_cond_t *c, rt_mutex_t *m) { SleepConditionVariableSRW(c, m, INFINITE, 0); }
static void rt_cond_broadcast(rt_cond_t *c) { WakeAllConditionVariable(c); }

#else
typedef pthread_t rt_thread_t;
typedef pthread_mutex_t rt_mutex_t;
typedef pthread_cond_t rt_cond_t;
#define RT_MUTEX_INIT PTHREAD_MUTEX_INITIALIZER
#define RT_COND_INIT PTHREAD_COND_INITIALIZER
static int rt_thread_start(rt_thread_t *t, rt_thread_fn f, void *arg) {
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, rt_stack_bytes); /* deep recursion is limited by depth, not the C stack */
    int ok = pthread_create(t, &attr, f, arg) == 0;
    pthread_attr_destroy(&attr);
    return ok;
}
static void rt_thread_join(rt_thread_t t) { pthread_join(t, NULL); }
static void rt_mutex_lock(rt_mutex_t *m) { pthread_mutex_lock(m); }
static void rt_mutex_unlock(rt_mutex_t *m) { pthread_mutex_unlock(m); }
static void rt_cond_wait(rt_cond_t *c, rt_mutex_t *m) { pthread_cond_wait(c, m); }
static void rt_cond_broadcast(rt_cond_t *c) { pthread_cond_broadcast(c); }
/* 0: joined; 1: the deadline passed first. Portable (macOS has no pthread_timedjoin_np): the
   thread's own exit isn't observable, so the caller's thread function sets rt_main_done. */
static pthread_mutex_t rt_done_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t rt_done_cv = PTHREAD_COND_INITIALIZER;
static int rt_main_done = 0;
static void rt_signal_done(void) {
    pthread_mutex_lock(&rt_done_mu);
    rt_main_done = 1;
    pthread_cond_broadcast(&rt_done_cv);
    pthread_mutex_unlock(&rt_done_mu);
}
static int rt_thread_join_timeout(rt_thread_t t, double secs) {
    struct timespec dl;
    timespec_get(&dl, TIME_UTC);
    double whole = (double)(long long)secs;
    dl.tv_sec += (time_t)whole;
    dl.tv_nsec += (long)((secs - whole) * 1e9);
    if (dl.tv_nsec >= 1000000000L) { dl.tv_sec++; dl.tv_nsec -= 1000000000L; }
    pthread_mutex_lock(&rt_done_mu);
    int timed_out = 0;
    while (!rt_main_done && !timed_out) timed_out = pthread_cond_timedwait(&rt_done_cv, &rt_done_mu, &dl) == ETIMEDOUT;
    int done = rt_main_done;
    pthread_mutex_unlock(&rt_done_mu);
    if (!done) return 1;
    pthread_join(t, NULL);
    return 0;
}
#endif
#if !defined(RT_POSIX) || defined(TRINE_NO_THREADS)
static void rt_signal_done(void) {}
#endif

/* ---------------- time, sleeping, processors ---------------- */

/* seconds since the epoch, as a double (C11 timespec_get: glibc, macOS 10.15+, the UCRT, WASI) */
static double rt_now(void) {
    struct timespec ts;
    timespec_get(&ts, TIME_UTC);
    return (double)ts.tv_sec + (double)ts.tv_nsec / 1e9;
}
static void rt_sleep_us(long us) {
#if defined(RT_WIN32)
    Sleep((DWORD)((us + 999) / 1000));
#else
    usleep((useconds_t)us);
#endif
}
static int rt_ncpu(void) {
#if defined(TRINE_NO_THREADS)
    return 1;
#elif defined(RT_WIN32)
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    return (int)si.dwNumberOfProcessors;
#else
    long c = sysconf(_SC_NPROCESSORS_ONLN);
    return c < 1 ? 1 : (int)c;
#endif
}
/* 8 random bytes from the operating system's cryptographic source; 0 if there are none */
static int rt_os_random(uint64_t *v) {
#if defined(RT_WIN32)
    unsigned int a, b;
    if (rand_s(&a) || rand_s(&b)) return 0;  /* rand_s: RtlGenRandom, the system CSPRNG */
    *v = (uint64_t)a << 32 | b;
    return 1;
#elif defined(__wasi__)
    return getentropy(v, 8) == 0;
#else
    FILE *f = fopen("/dev/urandom", "rb");
    if (!f) return 0;
    int ok = fread(v, 1, 8, f) == 8;
    fclose(f);
    return ok;
#endif
}

/* ---------------- files and directories ---------------- */

/* one line from f, without the limit getline has on some systems; -1 at the end */
static ssize_t rt_getline(char **ln, size_t *cap, FILE *f) {
    size_t n = 0;
    int c;
    for (;;) {
        c = getc(f);
        if (c == EOF) break;
        if (n + 2 > *cap) {
            size_t nc = *cap ? *cap * 2 : 128;
            char *p = realloc(*ln, nc);
            if (!p) return -1;
            *ln = p; *cap = nc;
        }
        (*ln)[n++] = (char)c;
        if (c == '\n') break;
    }
    if (n == 0 && c == EOF) return -1;
    if (!*ln) { *ln = malloc(1); *cap = 1; }
    (*ln)[n] = 0;
    return (ssize_t)n;
}

/* an absolute path on this platform ("/x"; on Windows also "\x", "C:x", "C:/x") */
static int rt_is_abs(const char *p) {
#if defined(RT_WIN32)
    if (p[0] == '/' || p[0] == '\\') return 1;
    if (((p[0] | 32) >= 'a' && (p[0] | 32) <= 'z') && p[1] == ':') return 1;
    return 0;
#else
    return p[0] == '/';
#endif
}

#if defined(RT_WIN32)
/* Trine's text is UTF-8; the system's A functions read it in the user's code page, so everything
   that names a file, a program, an argument or a variable goes through the W functions */
static int rt_widen(const char *s, wchar_t *out, int n) {
    int k = MultiByteToWideChar(CP_UTF8, 0, s, -1, out, n);
    if (!k) out[0] = 0;
    return k > 0;
}
static int rt_narrow(const wchar_t *s, char *out, int n) {
    int k = WideCharToMultiByte(CP_UTF8, 0, s, -1, out, n, NULL, NULL);
    if (!k) out[0] = 0;
    return k > 0;
}
#define RT_WIDE(w, s) wchar_t w[PATH_MAX]; rt_widen(s, w, PATH_MAX)
static void rt_slashes(char *p) { for (; *p; p++) if (*p == '\\') *p = '/'; }
/* the final path of an open handle, '/'-separated, without the \\?\ prefix */
static int rt_handle_path(HANDLE h, char *out) {
    wchar_t wide[PATH_MAX]; char tmp[PATH_MAX + 8];
    DWORD n = GetFinalPathNameByHandleW(h, wide, PATH_MAX, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    if (n == 0 || n >= PATH_MAX || !rt_narrow(wide, tmp, sizeof tmp)) return 0;
    const char *s = tmp;
    if (!strncmp(s, "\\\\?\\UNC\\", 8)) { out[0] = '/'; out[1] = '/'; s += 8; strncpy(out + 2, s, PATH_MAX - 3); out[PATH_MAX - 1] = 0; rt_slashes(out); return 1; }
    if (!strncmp(s, "\\\\?\\", 4)) s += 4;
    strncpy(out, s, PATH_MAX - 1);
    out[PATH_MAX - 1] = 0;
    rt_slashes(out);
    return 1;
}
#endif

/* the canonical path of an existing file or directory (links followed), or 0 */
static int rt_realpath(const char *p, char *out) {
#if defined(RT_WIN32)
    RT_WIDE(w, p);
    HANDLE h = CreateFileW(w, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    int ok = rt_handle_path(h, out);
    CloseHandle(h);
    return ok;
#else
    return realpath(p, out) != NULL;
#endif
}
static int rt_getcwd(char *out, size_t n) {
#if defined(RT_WIN32)
    wchar_t w[PATH_MAX];
    if (!_wgetcwd(w, PATH_MAX) || !rt_narrow(w, out, (int)n)) { out[0] = 0; return 0; }
    rt_slashes(out);
    return 1;
#else
    if (!getcwd(out, n)) { out[0] = 0; return 0; }
    return 1;
#endif
}
static int rt_mkdir(const char *p) {
#if defined(RT_WIN32)
    RT_WIDE(w, p);
    return CreateDirectoryW(w, NULL) != 0;
#else
    return mkdir(p, 0700) == 0;
#endif
}
static int rt_is_dir(const char *p) {
#if defined(RT_WIN32)
    RT_WIDE(w, p);
    DWORD a = GetFileAttributesW(w);
    return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY);
#else
    struct stat st;
    return stat(p, &st) == 0 && S_ISDIR(st.st_mode);
#endif
}
static int rt_is_file(const char *p) {
#if defined(RT_WIN32)
    RT_WIDE(w, p);
    DWORD a = GetFileAttributesW(w);
    return a != INVALID_FILE_ATTRIBUTES && !(a & FILE_ATTRIBUTE_DIRECTORY);
#else
    struct stat st;
    return stat(p, &st) == 0 && S_ISREG(st.st_mode);
#endif
}

/* Open a file for reading, or for writing (created, truncated), never following a symbolic link
   at the last step (it could point outside a granted directory). A file descriptor, or -1. */
/* mode: 0 read; 1 write (created, truncated); 2 append (created) */
/* Linux: open `rel` inside the directory `grant` with openat2(RESOLVE_BENEATH), so the kernel
   refuses every step out of it while it opens (a directory swapped for a link between the check
   and the open can't redirect it). -2 where openat2 isn't available (Linux before 5.6, or a
   sandbox that blocks it): the caller opens by path. Elsewhere always -2. (as sysio.rs) */
static int rt_open_beneath(const char *grant, const char *rel, int flags) {
#if defined(__linux__)
    struct { uint64_t flags, mode, resolve; } how;
    how.flags = (uint64_t)(flags | O_CLOEXEC);
    how.mode = (flags & O_CREAT) ? 0666 : 0;  /* a mode only with O_CREAT */
    how.resolve = 0x08 /* RESOLVE_BENEATH */ | 0x02 /* RESOLVE_NO_MAGICLINKS */;
    int dfd = open(grant, O_PATH | O_DIRECTORY | O_CLOEXEC);
    if (dfd < 0) return -2;
    long r = syscall(437 /* SYS_openat2, the same on every architecture */, dfd, rel[0] ? rel : ".", &how, sizeof how);
    int e = errno;
    close(dfd);
    if (r < 0 && (e == ENOSYS || e == EPERM || e == E2BIG)) return -2;
    errno = e;
    return (int)r;
#else
    (void)grant; (void)rel; (void)flags;
    return -2;
#endif
}
static int rt_open_nofollow(const char *p, int mode) {
#if defined(RT_WIN32)
    RT_WIDE(w, p);
    DWORD a = GetFileAttributesW(w);
    if (a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_REPARSE_POINT)) return -1;
    HANDLE h = CreateFileW(w, mode == 2 ? FILE_APPEND_DATA : mode ? GENERIC_WRITE : GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                           mode ? OPEN_ALWAYS : OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    if (h == INVALID_HANDLE_VALUE) return -1;
    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(h, &info) || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)) { CloseHandle(h); return -1; }
    if (mode == 1 && !SetEndOfFile(h)) { CloseHandle(h); return -1; }
    int fd = _open_osfhandle((intptr_t)h, (mode == 2 ? _O_WRONLY | _O_APPEND : mode ? _O_WRONLY : _O_RDONLY) | _O_BINARY);
    if (fd < 0) CloseHandle(h);
    return fd;
#else
    if (mode == 2) return open(p, O_WRONLY | O_CREAT | O_APPEND | O_NOFOLLOW | O_CLOEXEC, 0666);
    return mode ? open(p, O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW | O_CLOEXEC, 0666) : open(p, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
#endif
}
static ssize_t rt_fd_read(int fd, void *b, size_t n) {
#if defined(RT_WIN32)
    return _read(fd, b, (unsigned)(n > 1u << 30 ? 1u << 30 : n));
#else
    return read(fd, b, n);
#endif
}
static ssize_t rt_fd_write(int fd, const void *b, size_t n) {
#if defined(RT_WIN32)
    return _write(fd, b, (unsigned)(n > 1u << 30 ? 1u << 30 : n));
#else
    return write(fd, b, n);
#endif
}
/* the size of an open file; -1 if it isn't an ordinary file */
static int64_t rt_fd_size(int fd) {
#if defined(RT_WIN32)
    struct _stat64 st; return _fstat64(fd, &st) == 0 && (st.st_mode & _S_IFMT) == _S_IFREG ? (int64_t)st.st_size : -1;
#else
    struct stat st; return fstat(fd, &st) == 0 && S_ISREG(st.st_mode) ? (int64_t)st.st_size : -1;
#endif
}
static void rt_fd_close(int fd) {
#if defined(RT_WIN32)
    _close(fd);
#else
    close(fd);
#endif
}

/* The names in a directory (without "." and ".."), malloc'd; 0 if it can't be read. */
/* the entries of root, or of the open directory dfd when it isn't -1 (it is then consumed) */
static int rt_list_dir(const char *root, int dfd, char ***names, int64_t *count) {
    char **v = NULL;
    int64_t k = 0, cap = 0;
#if defined(RT_WIN32)
    (void)dfd;
    char pat[PATH_MAX + 4];
    snprintf(pat, sizeof pat, "%s/*", root);
    RT_WIDE(w, pat);
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(w, &fd);
    if (h == INVALID_HANDLE_VALUE) {
        if (GetLastError() != ERROR_FILE_NOT_FOUND) return 0;
        *names = NULL; *count = 0; return 1;
    }
    do {
        char nm[MAX_PATH * 4];
        rt_narrow(fd.cFileName, nm, sizeof nm);
#else
    DIR *d = dfd >= 0 ? fdopendir(dfd) : opendir(root);
    if (!d) { if (dfd >= 0) close(dfd); return 0; }
    struct dirent *de;
    while ((de = readdir(d))) {
        const char *nm = de->d_name;
#endif
        if (!strcmp(nm, ".") || !strcmp(nm, "..")) continue;
        if (k == cap) { cap = cap ? cap * 2 : 16; v = realloc(v, sizeof(char *) * (size_t)cap); }
        size_t len = strlen(nm);
        v[k] = malloc(len + 1);
        memcpy(v[k], nm, len + 1);
        k++;
#if defined(RT_WIN32)
    } while (FindNextFileW(h, &fd));
    FindClose(h);
#else
    }
    closedir(d);
#endif
    *names = v; *count = k;
    return 1;
}

/* ---------------- child processes (the Python bridge) ---------------- */

typedef struct { char *p; int64_t n, cap; } rt_bytes;
static void rt_bytes_put(rt_bytes *b, const char *p, int64_t n) {
    if (b->n + n + 1 > b->cap) { b->cap = (b->n + n + 1) * 2 + 256; b->p = realloc(b->p, b->cap); if (!b->p) { fprintf(stderr, "out of memory\n"); exit(1); } }
    memcpy(b->p + b->n, p, n); b->n += n; b->p[b->n] = 0;
}
#if defined(RT_WIN32)
/* Windows command lines: each argument quoted by the C runtime's rules */
static void rt_quote_arg(rt_bytes *cmd, const char *a) {
    if (cmd->n) rt_bytes_put(cmd, " ", 1);
    if (*a && !strpbrk(a, " \t\n\v\"")) { rt_bytes_put(cmd, a, (int64_t)strlen(a)); return; }
    rt_bytes_put(cmd, "\"", 1);
    for (const char *p = a;; p++) {
        int bs = 0;
        while (*p == '\\') { p++; bs++; }
        if (!*p) { for (int i = 0; i < bs * 2; i++) rt_bytes_put(cmd, "\\", 1); break; }
        if (*p == '"') { for (int i = 0; i < bs * 2 + 1; i++) rt_bytes_put(cmd, "\\", 1); rt_bytes_put(cmd, "\"", 1); }
        else { for (int i = 0; i < bs; i++) rt_bytes_put(cmd, "\\", 1); rt_bytes_put(cmd, p, 1); }
    }
    rt_bytes_put(cmd, "\"", 1);
}
#endif

typedef struct { FILE *to, *from; intptr_t pid; } rt_proc;

/* the programs this one started and waits for, by `run` and for Python (a process handle on
   Windows, else a pid), so a time limit stops them too: rt_kill_children. More than 64 at once aren't recorded. */
static intptr_t rt_children[64];
static int rt_child_add(intptr_t c) {
    for (int i = 0; i < 64; i++) {
        intptr_t none = 0;
        if (__atomic_compare_exchange_n(&rt_children[i], &none, c, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)) return i;
    }
    return -1;
}
static void rt_child_done(int i) { if (i >= 0) __atomic_store_n(&rt_children[i], 0, __ATOMIC_SEQ_CST); }
static void rt_child_forget(intptr_t c) {
    for (int i = 0; i < 64; i++) { intptr_t x = c; if (__atomic_compare_exchange_n(&rt_children[i], &x, 0, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)) return; }
}
static void rt_kill_children(void) {
    for (int i = 0; i < 64; i++) {
        intptr_t c = __atomic_exchange_n(&rt_children[i], 0, __ATOMIC_SEQ_CST);
        if (!c) continue;
#if defined(RT_WIN32)
        TerminateProcess((HANDLE)c, 1);
#elif !defined(TRINE_NO_PROCESSES) && !defined(__wasi__)
        kill((pid_t)c, SIGKILL);
#endif
    }
}

#if defined(RT_WIN32)
/* Windows: find a program the way the interpreter (Rust's Command) does: a name with a path is
   used as given; a bare name is looked up on the PATH only, never in the current directory
   (CreateProcess would search the current directory first, so a planted curl.exe or python3.exe
   in a project folder would run). 0 if it isn't found. */
static int rt_win_find(const char *name, char *out, DWORD outn) {
    if (strpbrk(name, "\\/:")) { snprintf(out, outn, "%s", name); return 1; }
    wchar_t *path = _wgetenv(L"PATH"), found[PATH_MAX];
    if (!path || !*path) return 0;
    RT_WIDE(w, name);
    DWORD n = SearchPathW(path, w, L".exe", PATH_MAX, found, NULL);
    return n > 0 && n < PATH_MAX && rt_narrow(found, out, (int)outn);
}
/* CreateProcess with UTF-8 text */
static int rt_create_process(const char *exe, const rt_bytes *cmd, STARTUPINFOW *si, PROCESS_INFORMATION *pi) {
    RT_WIDE(w, exe);
    wchar_t *c = malloc(((size_t)cmd->n + 1) * sizeof(wchar_t)); /* never more units than bytes */
    if (!c) return 0;
    int ok = rt_widen(cmd->p, c, (int)cmd->n + 1) && CreateProcessW(w, c, NULL, NULL, TRUE, 0, NULL, NULL, si, pi);
    free(c);
    return ok;
}
static int rt_ieq_tail(const char *s, const char *tail) {
    size_t a = strlen(s), b = strlen(tail);
    if (a < b) return 0;
    for (size_t i = 0; i < b; i++) { char x = s[a - b + i]; if (x >= 'A' && x <= 'Z') x += 32; if (x != tail[i]) return 0; }
    return 1;
}
/* A batch file runs under cmd.exe, which re-reads its arguments (`&`, `|`, `%VAR%`, ...): only
   arguments made of plain characters are passed to one ("BatBadBut"; Rust refuses the rest too) */
static int rt_batch_args_ok(char **argv) {
    for (char **a = argv + 1; *a; a++)
        for (const char *p = *a; *p; p++)
            if (!((*p >= '0' && *p <= '9') || (*p >= 'a' && *p <= 'z') || (*p >= 'A' && *p <= 'Z') || strchr(" _-.,/:=+@\\", *p))) return 0;
    return 1;
}
/* Windows: the driver is written to a temporary file (a multi-line -c argument doesn't survive
   command-line quoting), then `python3`, or `python` when that isn't on the PATH, runs it. */
static int rt_proc_python(const char *driver, const char *script, rt_proc *pr, char *err, size_t errn) {
    wchar_t dir[MAX_PATH + 1], wdrv[MAX_PATH]; char drv[MAX_PATH * 4];
    if (!GetTempPathW(MAX_PATH + 1, dir) || !GetTempFileNameW(dir, L"trp", 0, wdrv)) { snprintf(err, errn, "no temporary directory"); return 0; }
    FILE *f = _wfopen(wdrv, L"wb");
    if (!f || !rt_narrow(wdrv, drv, sizeof drv)) { snprintf(err, errn, "no temporary directory"); return 0; }
    fputs(driver, f);
    fclose(f);
    SECURITY_ATTRIBUTES sa = { sizeof sa, NULL, TRUE };
    HANDLE in_r, in_w, out_r, out_w;
    if (!CreatePipe(&in_r, &in_w, &sa, 0)) { snprintf(err, errn, "can't make a pipe"); return 0; }
    if (!CreatePipe(&out_r, &out_w, &sa, 0)) { CloseHandle(in_r); CloseHandle(in_w); snprintf(err, errn, "can't make a pipe"); return 0; }
    SetHandleInformation(in_w, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
    STARTUPINFOW si;
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = in_r;
    si.hStdOutput = out_w;
    si.hStdError = GetStdHandle(STD_ERROR_HANDLE);
    PROCESS_INFORMATION pi;
    const char *exes[] = { "python3", "python" };
    int started = 0;
    for (int i = 0; i < 2 && !started; i++) {
        char exe[PATH_MAX];
        if (!rt_win_find(exes[i], exe, sizeof exe)) continue;
        rt_bytes cmd = {0};
        rt_quote_arg(&cmd, exes[i]); rt_quote_arg(&cmd, drv); rt_quote_arg(&cmd, script);
        started = rt_create_process(exe, &cmd, &si, &pi);
        free(cmd.p);
    }
    CloseHandle(in_r);
    CloseHandle(out_w);
    if (!started) {
        CloseHandle(in_w); CloseHandle(out_r);
        snprintf(err, errn, "No such file or directory");
        return 0;
    }
    CloseHandle(pi.hThread);
    pr->pid = (intptr_t)pi.hProcess;
    rt_child_add(pr->pid);
    pr->to = _fdopen(_open_osfhandle((intptr_t)in_w, _O_WRONLY | _O_BINARY), "wb");
    pr->from = _fdopen(_open_osfhandle((intptr_t)out_r, _O_RDONLY | _O_BINARY), "rb");
    return 1;
}
static void rt_proc_wait(intptr_t pid) {
    WaitForSingleObject((HANDLE)pid, INFINITE);
    rt_child_forget(pid);
    CloseHandle((HANDLE)pid);
}
#elif defined(TRINE_NO_PROCESSES) || defined(__wasi__)
static int rt_proc_python(const char *driver, const char *script, rt_proc *pr, char *err, size_t errn) {
    (void)driver; (void)script; (void)pr;
    snprintf(err, errn, "this platform can't start processes");
    return 0;
}
static void rt_proc_wait(intptr_t pid) { (void)pid; }
#else
static int rt_proc_python(const char *driver, const char *script, rt_proc *pr, char *err, size_t errn) {
    int in[2], out[2], status[2];
    if (pipe(in) || pipe(out) || pipe(status)) { snprintf(err, errn, "%s", strerror(errno)); return 0; }
    fcntl(status[1], F_SETFD, FD_CLOEXEC);
    signal(SIGPIPE, SIG_IGN);
    pid_t pid = fork();
    if (pid < 0) { snprintf(err, errn, "%s", strerror(errno)); return 0; }
    if (pid == 0) {
        dup2(in[0], 0); dup2(out[1], 1);
        close(in[0]); close(in[1]); close(out[0]); close(out[1]); close(status[0]);
        execlp("python3", "python3", "-c", driver, script, (char *)NULL);
        int e = errno; ssize_t w = write(status[1], &e, sizeof e); (void)w; _exit(127);
    }
    close(in[0]); close(out[1]); close(status[1]);
    int e = 0;
    ssize_t k = read(status[0], &e, sizeof e);
    close(status[0]);
    if (k == (ssize_t)sizeof e) {
        close(in[1]); close(out[0]);
        int s_;
        waitpid(pid, &s_, 0);
        snprintf(err, errn, "%s", strerror(e));
        return 0;
    }
    pr->pid = pid;
    rt_child_add((intptr_t)pid);
    pr->to = fdopen(in[1], "w");
    pr->from = fdopen(out[0], "r");
    return 1;
}
static void rt_proc_wait(intptr_t pid) {
    /* wait without reaping first: once reaped, the pid may be another process's */
    siginfo_t info;
    while (waitid(P_PID, (id_t)pid, &info, WEXITED | WNOWAIT) < 0 && errno == EINTR) {}
    rt_child_forget(pid);
    int st;
    while (waitpid((pid_t)pid, &st, 0) < 0 && errno == EINTR) {}
}
#endif

/* an environment variable's value as UTF-8 (the caller frees it), or NULL */
static char *rt_getenv_text(const char *name) {
#if defined(RT_WIN32)
    RT_WIDE(w, name);
    const wchar_t *v = _wgetenv(w);
    if (!v) return NULL;
    size_t n = wcslen(v) * 3 + 1;
    char *s = malloc(n);
    if (s) rt_narrow(v, s, (int)n);
    return s;
#else
    const char *v = getenv(name);
    return v ? strdup(v) : NULL;
#endif
}
/* the program's arguments as UTF-8: on Windows `main` gets them in the user's code page, so they
   are read again from the command line, by the C runtime's rules (they live until the end) */
static void rt_utf8_args(int *argc, char ***argv) {
#if defined(RT_WIN32)
    const wchar_t *c = GetCommandLineW();
    size_t len = wcslen(c);
    wchar_t *one = malloc((len + 1) * sizeof(wchar_t));
    char **v = calloc(len + 2, sizeof(char *));
    if (!one || !v) { free(one); free(v); return; }
    int n = 0;
    while (*c || n == 0) {
        size_t k = 0; int quoted = 0;
        for (; *c; c++) {
            if (n == 0) { /* the program's name: backslashes mean themselves */
                if (*c == L'"') quoted = !quoted;
                else if (!quoted && (*c == L' ' || *c == L'\t')) break;
                else one[k++] = *c;
                continue;
            }
            size_t bs = 0;
            while (c[bs] == L'\\') bs++;
            if (c[bs] == L'"') {
                for (size_t i = 0; i < bs / 2; i++) one[k++] = L'\\';
                c += bs;
                if (bs % 2) one[k++] = L'"';
                else if (quoted && c[1] == L'"') { one[k++] = L'"'; c++; }
                else quoted = !quoted;
            } else if (bs) {
                for (size_t i = 0; i < bs; i++) one[k++] = L'\\';
                c += bs - 1;
            } else if (!quoted && (*c == L' ' || *c == L'\t')) break;
            else one[k++] = *c;
        }
        one[k] = 0;
        v[n] = malloc(k * 3 + 1);
        if (!v[n]) break;
        rt_narrow(one, v[n++], (int)(k * 3 + 1));
        while (*c == L' ' || *c == L'\t') c++;
    }
    free(one);
    *argc = n; *argv = v;
#else
    (void)argc; (void)argv;
#endif
}

/* ---------------- running programs (M2: `run`) ----------------
   rt_run: run argv[0] (found on the PATH, no shell) with `in` as its standard input; collect its
   output and error output. Returns 0 when it can't be started. *status: the exit status, or
   128 + the signal that stopped it. */
#if defined(RT_WIN32)
typedef struct { HANDLE h; rt_bytes *out; const char *in; int64_t inn; } rt_pipe_job;
static DWORD WINAPI rt_pipe_reader(LPVOID p) {
    rt_pipe_job *j = p; char t[65536]; DWORD k;
    while (ReadFile(j->h, t, sizeof t, &k, NULL) && k > 0) rt_bytes_put(j->out, t, k);
    return 0;
}
static DWORD WINAPI rt_pipe_writer(LPVOID p) {
    rt_pipe_job *j = p; int64_t off = 0; DWORD k;
    while (off < j->inn && WriteFile(j->h, j->in + off, (DWORD)(j->inn - off > 65536 ? 65536 : j->inn - off), &k, NULL) && k > 0) off += k;
    CloseHandle(j->h);
    return 0;
}
static int rt_run(char **argv, const char *in, int64_t inn, rt_bytes *out, rt_bytes *err, int *status) {
    char exe[PATH_MAX];
    if (!rt_win_find(argv[0], exe, sizeof exe)) return 0;
    if ((rt_ieq_tail(exe, ".bat") || rt_ieq_tail(exe, ".cmd")) && !rt_batch_args_ok(argv)) return 0;
    rt_bytes cmd = {0};
    for (char **a = argv; *a; a++) rt_quote_arg(&cmd, *a);
    SECURITY_ATTRIBUTES sa = { sizeof sa, NULL, TRUE };
    HANDLE ir, iw, or_, ow, er, ew;
    if (!CreatePipe(&ir, &iw, &sa, 0)) { free(cmd.p); return 0; }
    if (!CreatePipe(&or_, &ow, &sa, 0)) { CloseHandle(ir); CloseHandle(iw); free(cmd.p); return 0; }
    if (!CreatePipe(&er, &ew, &sa, 0)) { CloseHandle(ir); CloseHandle(iw); CloseHandle(or_); CloseHandle(ow); free(cmd.p); return 0; }
    SetHandleInformation(iw, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(or_, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(er, HANDLE_FLAG_INHERIT, 0);
    STARTUPINFOW si; memset(&si, 0, sizeof si); si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES; si.hStdInput = ir; si.hStdOutput = ow; si.hStdError = ew;
    PROCESS_INFORMATION pi;
    int ok = rt_create_process(exe, &cmd, &si, &pi);
    free(cmd.p);
    CloseHandle(ir); CloseHandle(ow); CloseHandle(ew);
    if (!ok) { CloseHandle(iw); CloseHandle(or_); CloseHandle(er); return 0; }
    CloseHandle(pi.hThread);
    int slot = rt_child_add((intptr_t)pi.hProcess);
    rt_pipe_job jw = { iw, NULL, in, inn }, jo = { or_, out, NULL, 0 }, je = { er, err, NULL, 0 };
    HANDLE tw = CreateThread(NULL, 0, rt_pipe_writer, &jw, 0, NULL);
    HANDLE te = CreateThread(NULL, 0, rt_pipe_reader, &je, 0, NULL);
    rt_pipe_reader(&jo);
    if (tw) { WaitForSingleObject(tw, INFINITE); CloseHandle(tw); } else CloseHandle(iw);
    if (te) { WaitForSingleObject(te, INFINITE); CloseHandle(te); }
    CloseHandle(or_); CloseHandle(er);
    WaitForSingleObject(pi.hProcess, INFINITE);
    rt_child_done(slot);
    DWORD code = 1; GetExitCodeProcess(pi.hProcess, &code); CloseHandle(pi.hProcess);
    *status = (int)code;
    return 1;
}
#elif defined(TRINE_NO_PROCESSES) || defined(__wasi__)
static int rt_run(char **argv, const char *in, int64_t inn, rt_bytes *out, rt_bytes *err, int *status) {
    (void)argv; (void)in; (void)inn; (void)out; (void)err; (void)status;
    return 0;
}
#else
static int rt_run(char **argv, const char *in, int64_t inn, rt_bytes *out, rt_bytes *err, int *status) {
    int pin[2], pout[2], perr[2], pst[2];
    if (pipe(pin)) return 0;
    if (pipe(pout)) { close(pin[0]); close(pin[1]); return 0; }
    if (pipe(perr)) { close(pin[0]); close(pin[1]); close(pout[0]); close(pout[1]); return 0; }
    if (pipe(pst)) { close(pin[0]); close(pin[1]); close(pout[0]); close(pout[1]); close(perr[0]); close(perr[1]); return 0; }
    fcntl(pst[1], F_SETFD, FD_CLOEXEC);
    signal(SIGPIPE, SIG_IGN);
    fflush(stdout); fflush(stderr);
    pid_t pid = fork();
    if (pid < 0) { close(pin[0]); close(pin[1]); close(pout[0]); close(pout[1]); close(perr[0]); close(perr[1]); close(pst[0]); close(pst[1]); return 0; }
    if (pid == 0) {
        dup2(pin[0], 0); dup2(pout[1], 1); dup2(perr[1], 2);
        close(pin[0]); close(pin[1]); close(pout[0]); close(pout[1]); close(perr[0]); close(perr[1]); close(pst[0]);
        signal(SIGPIPE, SIG_DFL);
        execvp(argv[0], argv);
        int e = errno; ssize_t w = write(pst[1], &e, sizeof e); (void)w; _exit(127);
    }
    close(pin[0]); close(pout[1]); close(perr[1]); close(pst[1]);
    int e = 0;
    ssize_t k = read(pst[0], &e, sizeof e);
    close(pst[0]);
    if (k == (ssize_t)sizeof e) {
        close(pin[1]); close(pout[0]); close(perr[0]);
        int st; waitpid(pid, &st, 0);
        return 0;
    }
    int slot = rt_child_add((intptr_t)pid);
    /* write the input and read both outputs together, so neither side can block the other */
    int64_t off = 0;
    int fin = pin[1], fo = pout[0], fe = perr[0];
    if (inn == 0) { close(fin); fin = -1; }
    else fcntl(fin, F_SETFL, fcntl(fin, F_GETFL) | O_NONBLOCK);
    char t[65536];
    while (fin >= 0 || fo >= 0 || fe >= 0) {
        struct pollfd ps[3]; int np = 0, ii = -1, io = -1, ie = -1;
        if (fin >= 0) { ps[np].fd = fin; ps[np].events = POLLOUT; ii = np++; }
        if (fo >= 0) { ps[np].fd = fo; ps[np].events = POLLIN; io = np++; }
        if (fe >= 0) { ps[np].fd = fe; ps[np].events = POLLIN; ie = np++; }
        if (poll(ps, np, -1) < 0) { if (errno == EINTR) continue; break; }
        if (ii >= 0 && ps[ii].revents) {
            ssize_t w = write(fin, in + off, (size_t)(inn - off > 65536 ? 65536 : inn - off));
            if (w > 0) off += w;
            if ((w < 0 && errno != EAGAIN && errno != EINTR) || off >= inn || (ps[ii].revents & (POLLERR | POLLHUP))) { close(fin); fin = -1; }
        }
        if (io >= 0 && ps[io].revents) {
            ssize_t r = read(fo, t, sizeof t);
            if (r > 0) rt_bytes_put(out, t, r); else if (r == 0 || errno != EINTR) { close(fo); fo = -1; }
        }
        if (ie >= 0 && ps[ie].revents) {
            ssize_t r = read(fe, t, sizeof t);
            if (r > 0) rt_bytes_put(err, t, r); else if (r == 0 || errno != EINTR) { close(fe); fe = -1; }
        }
    }
    if (fin >= 0) close(fin);
    if (fo >= 0) close(fo);
    if (fe >= 0) close(fe);
    /* wait without reaping first: once reaped, the pid may be another process's */
    siginfo_t info;
    while (waitid(P_PID, (id_t)pid, &info, WEXITED | WNOWAIT) < 0 && errno == EINTR) {}
    rt_child_done(slot);
    int st = 0;
    while (waitpid(pid, &st, 0) < 0 && errno == EINTR) {}
    *status = WIFEXITED(st) ? WEXITSTATUS(st) : WIFSIGNALED(st) ? 128 + WTERMSIG(st) : 1;
    return 1;
}
#endif

/* ---------------- TCP connections (M2) ----------------
   rt_tcp_connect: a connected socket (sends and reads time out after 60 seconds), or -1 with
   *why = 1 (the host isn't found) or 2 (no connection). */
#if defined(__wasi__)
static intptr_t rt_tcp_connect(const char *host, int port, int *why) { (void)host; (void)port; *why = 3; return -1; }
static int rt_sock_send(intptr_t s, const char *p, int64_t n) { (void)s; (void)p; (void)n; return 0; }
static int64_t rt_sock_recv(intptr_t s, char *p, int64_t n) { (void)s; (void)p; (void)n; return -1; }
static void rt_sock_close(intptr_t s) { (void)s; }
#else
#if defined(RT_WIN32)
typedef SOCKET rt_sock_t;
#define RT_BADSOCK INVALID_SOCKET
#define rt_closesock closesocket
#else
typedef int rt_sock_t;
#define RT_BADSOCK (-1)
#define rt_closesock close
#endif
static intptr_t rt_tcp_connect(const char *host, int port, int *why) {
#if defined(RT_WIN32)
    static int started = 0;
    if (!started) { WSADATA w; if (WSAStartup(MAKEWORD(2, 2), &w)) { *why = 2; return -1; } started = 1; }
#else
    signal(SIGPIPE, SIG_IGN);
#endif
    char ps[16]; snprintf(ps, sizeof ps, "%d", port);
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC; hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, ps, &hints, &res) || !res) { *why = 1; return -1; }
    rt_sock_t s = RT_BADSOCK;
    for (struct addrinfo *a = res; a; a = a->ai_next) {
        s = socket(a->ai_family, a->ai_socktype, a->ai_protocol);
        if (s == RT_BADSOCK) continue;
        if (connect(s, a->ai_addr, (int)a->ai_addrlen) == 0) break;
        rt_closesock(s); s = RT_BADSOCK;
    }
    freeaddrinfo(res);
    if (s == RT_BADSOCK) { *why = 2; return -1; }
#if defined(RT_WIN32)
    DWORD tmo = 60000;
    setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (const char *)&tmo, sizeof tmo);
    setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (const char *)&tmo, sizeof tmo);
#else
    struct timeval tv = { 60, 0 };
    setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
#if defined(SO_NOSIGPIPE)
    int one = 1; setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    fcntl(s, F_SETFD, FD_CLOEXEC);
#endif
    return (intptr_t)s;
}
static int rt_sock_send(intptr_t s, const char *p, int64_t n) {
    int64_t off = 0;
    while (off < n) {
        int k = (int)send((rt_sock_t)s, p + off, (int)(n - off > 65536 ? 65536 : n - off), 0);
        if (k <= 0) return 0;
        off += k;
    }
    return 1;
}
static int64_t rt_sock_recv(intptr_t s, char *p, int64_t n) {
    for (;;) {
        int k = (int)recv((rt_sock_t)s, p, (int)(n > 65536 ? 65536 : n), 0);
#if !defined(RT_WIN32)
        if (k < 0 && errno == EINTR) continue;
#endif
        return k;
    }
}
static void rt_sock_close(intptr_t s) {
#if defined(RT_WIN32)
    shutdown((rt_sock_t)s, SD_BOTH);
#else
    shutdown((rt_sock_t)s, SHUT_RDWR);
#endif
    rt_closesock((rt_sock_t)s);
}
#endif

/* ---------------- process start ---------------- */

/* Output is bytes, the same on every platform: no "\n" → "\r\n" on Windows. */
static void rt_platform_init(void) {
#if defined(RT_WIN32)
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
    _setmode(_fileno(stdin), _O_BINARY);
#endif
}

/* ---------------- resource limits ---------------- */

/* --max-mem: allocation past the limit (beyond what the process uses now) fails, and the runtime
   reports the limit. Linux: RLIMIT_AS over /proc's current size. Windows: a job object.
   macOS ignores RLIMIT_AS, so there the allocator's own count enforces it (rt_mem_budget). */
static int64_t rt_mem_budget = -1; /* bytes the allocator may still hand out; -1: no limit */
static void rt_platform_mem_limit(int64_t limit) {
    if (limit < 0) return;
#if defined(RT_WIN32)
    HANDLE job = CreateJobObjectW(NULL, NULL);
    if (job) {
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION li;
        memset(&li, 0, sizeof li);
        li.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        /* the process's commit charge now, plus the limit */
        SIZE_T now = 0;
        MEMORY_BASIC_INFORMATION mbi;
        for (char *a = NULL; VirtualQuery(a, &mbi, sizeof mbi) == sizeof mbi; a = (char *)mbi.BaseAddress + mbi.RegionSize)
            if (mbi.State == MEM_COMMIT && mbi.Type == MEM_PRIVATE) now += mbi.RegionSize;
        li.ProcessMemoryLimit = now + (SIZE_T)limit;
        if (SetInformationJobObject(job, JobObjectExtendedLimitInformation, &li, sizeof li)) AssignProcessToJobObject(job, GetCurrentProcess());
    }
#elif defined(__linux__)
    long pages = 0;
    FILE *f = fopen("/proc/self/statm", "r");
    if (f) { if (fscanf(f, "%ld", &pages) != 1) pages = 0; fclose(f); }
    rlim_t cap = (rlim_t)pages * (rlim_t)sysconf(_SC_PAGESIZE) + (rlim_t)limit;
    struct rlimit rl = { cap, cap };
    setrlimit(RLIMIT_AS, &rl);
#else
    rt_mem_budget = limit;
#endif
}

/* the usable size of a malloc'd block, or 0 when the platform can't say */
#if defined(__GLIBC__)
#include <malloc.h>
#define rt_usable_size(p) malloc_usable_size(p)
#elif defined(__APPLE__)
#include <malloc/malloc.h>
#define rt_usable_size(p) malloc_size(p)
#elif defined(RT_WIN32)
#include <malloc.h>
#define rt_usable_size(p) _msize(p)
#else
#define rt_usable_size(p) ((size_t)0)
#endif

/* macOS: --max-mem through the allocator. Every malloc/realloc/free in the runtime goes through
   these while a limit is set; past the budget, allocation fails like it does elsewhere. */
#if defined(__APPLE__)
static int64_t rt_mem_used = 0;
static void *rt_budget_malloc(size_t n) {
    void *p = malloc(n);
    if (p && rt_mem_budget >= 0) {
        int64_t u = __atomic_add_fetch(&rt_mem_used, (int64_t)malloc_size(p), __ATOMIC_RELAXED);
        if (u > rt_mem_budget) { __atomic_sub_fetch(&rt_mem_used, (int64_t)malloc_size(p), __ATOMIC_RELAXED); free(p); return NULL; }
    }
    return p;
}
static void *rt_budget_realloc(void *o, size_t n) {
    if (rt_mem_budget < 0) return realloc(o, n);
    int64_t before = o ? (int64_t)malloc_size(o) : 0;
    void *p = realloc(o, n);
    if (p) {
        int64_t u = __atomic_add_fetch(&rt_mem_used, (int64_t)malloc_size(p) - before, __ATOMIC_RELAXED);
        if (u > rt_mem_budget) return NULL; /* the caller reports the limit and stops */
    }
    return p;
}
static void rt_budget_free(void *p) {
    if (p && rt_mem_budget >= 0) __atomic_sub_fetch(&rt_mem_used, (int64_t)malloc_size(p), __ATOMIC_RELAXED);
    free(p);
}
static void *rt_budget_calloc(size_t a, size_t b) {
    void *p = rt_budget_malloc(a * b);
    if (p) memset(p, 0, a * b);
    return p;
}
#define malloc(n) rt_budget_malloc(n)
#define realloc(p, n) rt_budget_realloc(p, n)
#define free(p) rt_budget_free(p)
#define calloc(a, b) rt_budget_calloc(a, b)
#endif

#undef dup
#endif /* TRINE_RT_PLATFORM_H */
