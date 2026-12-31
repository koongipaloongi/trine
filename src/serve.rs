//! The web server's lowest layer (docs/WEB.md): it collects requests and sends replies, one request
//! to a connection. `runtime/rt_serve.h` is the same for native code: the same limits and the same
//! bytes. What a request means is read in Trine (`src/std/web.tr`).
//!
//! The program handles one request at a time. While it waits for the next, every open connection is
//! served, so a slow visitor doesn't hold up the others. A connection carries one request and is
//! then closed: nothing a visitor sends after it can be taken for another request.

/// The most a request line and headers may take, in bytes and in headers
pub const HEAD: usize = 16 * 1024;
pub const HEADERS: usize = 100;
/// Open connections; more wait to be accepted
pub const CONNS: usize = 256;
/// Seconds to send a whole request, and that a visitor may take nothing of a reply
pub const PATIENCE: u64 = 10;

/// Where the headers end (after the empty line), if they are all here
pub fn head_end(b: &[u8]) -> Option<usize> {
    b[..b.len().min(HEAD)].windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// How long the body is, from the headers; or the status that refuses the request. Strict: two
/// programs that disagree on where a request ends are how requests get smuggled past a server.
pub fn body_length(head: &[u8], most: usize) -> Result<usize, &'static str> {
    const BAD: &str = "400 Bad Request";
    let mut length = None;
    let text = &head[..head.len() - 4];
    let mut lines = 0;
    let mut at = 0;
    while at <= text.len() {
        let end = text[at..].windows(2).position(|w| w == b"\r\n").map_or(text.len(), |i| at + i);
        let line = &text[at..end];
        at = end + 2;
        if line.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return Err(BAD);
        }
        lines += 1;
        if lines == 1 {
            continue; // the request line, for web.tr
        }
        if lines > HEADERS + 1 {
            return Err("431 Request Header Fields Too Large");
        }
        let colon = line.iter().position(|b| *b == b':').ok_or(BAD)?;
        let name = &line[..colon];
        if name.is_empty() || name.iter().any(|b| *b <= b' ' || *b >= 127) {
            return Err(BAD);
        }
        if name.eq_ignore_ascii_case(b"transfer-encoding") {
            return Err("411 Length Required");
        }
        if name.eq_ignore_ascii_case(b"content-length") {
            let mut v = &line[colon + 1..];
            while let [b' ' | b'\t', rest @ ..] = v {
                v = rest;
            }
            while let [rest @ .., b' ' | b'\t'] = v {
                v = rest;
            }
            if length.is_some() || v.is_empty() || v.len() > 18 || !v.iter().all(|b| b.is_ascii_digit()) {
                return Err(BAD);
            }
            length = Some(v.iter().fold(0usize, |n, b| n * 10 + (*b - b'0') as usize));
        }
    }
    match length.unwrap_or(0) {
        n if n > most => Err("413 Content Too Large"),
        n => Ok(n),
    }
}

/// The reply to a request that never reaches the program
pub fn refusal(status: &str) -> Vec<u8> {
    format!("HTTP/1.1 {}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}\n", status, status.len() + 1, status).into_bytes()
}

/// `--allow-listen=8080,0.0.0.0:9000`: each is (answers the network, port)
pub fn parse_grant(v: &str) -> Option<Vec<(bool, u16)>> {
    v.split(',')
        .map(|x| {
            let (network, port) = match x.rsplit_once(':') {
                None => (false, x),
                Some(("127.0.0.1" | "localhost", p)) => (false, p),
                Some(("0.0.0.0", p)) => (true, p),
                Some(_) => return None,
            };
            if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((network, port.parse().ok()?))
        })
        .collect()
}

/// Does the program answer the network on `port`? Err: it may not listen there at all
pub fn allowed(port: i64) -> Result<bool, String> {
    let of: Vec<bool> = crate::sysio::grants().listen.iter().filter(|(_, p)| *p as i64 == port).map(|(n, _)| *n).collect();
    if of.is_empty() {
        return Err(format!("no permission to listen on port {} (run with --allow-listen={})", port, port));
    }
    Ok(of.contains(&true))
}

#[cfg(any(unix, windows))]
pub use real::*;

#[cfg(not(any(unix, windows)))]
pub struct Server;
#[cfg(not(any(unix, windows)))]
impl Server {
    pub fn open(_: u16, _: bool) -> Result<Server, String> {
        Err("a server isn't available in WebAssembly".into())
    }
    pub fn port(&self) -> u16 {
        0
    }
    pub fn next(&mut self, _: usize) -> Option<(i64, Vec<u8>, Vec<u8>)> {
        None
    }
    pub fn reply(&mut self, _: i64, _: Vec<u8>, _: Option<(std::fs::File, u64)>) {}
}
#[cfg(not(any(unix, windows)))]
pub fn outlive_interrupt() {}

#[cfg(any(unix, windows))]
mod real {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// Ctrl-C was pressed: finish the request in hand and stop. A second one ends the program.
    static STOP: AtomicBool = AtomicBool::new(false);

    #[cfg(unix)]
    mod os {
        use super::*;
        use std::os::fd::AsRawFd;
        #[repr(C)]
        pub struct Poll {
            fd: i32,
            events: i16,
            pub got: i16,
        }
        pub const IN: i16 = 1;
        pub const OUT: i16 = 4;
        #[cfg(target_os = "macos")]
        type Count = u32;
        #[cfg(not(target_os = "macos"))]
        type Count = std::ffi::c_ulong;
        unsafe extern "C" {
            fn poll(p: *mut Poll, n: Count, ms: i32) -> i32;
            fn signal(n: i32, f: usize) -> usize;
            fn _exit(code: i32) -> !;
        }
        pub fn entry(s: &impl AsRawFd, events: i16) -> Poll {
            Poll { fd: s.as_raw_fd(), events, got: 0 }
        }
        pub fn wait(p: &mut [Poll], ms: i32) {
            if unsafe { poll(p.as_mut_ptr(), p.len() as Count, ms) } < 0 {
                p.iter_mut().for_each(|x| x.got = 0); // (interrupted)
            }
        }
        extern "C" fn stop(_: i32) {
            if STOP.swap(true, Ordering::SeqCst) {
                unsafe { _exit(130) }
            }
        }
        extern "C" fn nothing(_: i32) {}
        pub fn on_interrupt(stops: bool) {
            let f = if stops { stop as extern "C" fn(i32) } else { nothing as extern "C" fn(i32) };
            unsafe {
                signal(2, f as usize);
                if stops {
                    signal(15, f as usize);
                }
            }
        }
        pub fn off() {
            unsafe {
                signal(2, 0);
                signal(15, 0);
            }
        }
    }

    #[cfg(windows)]
    mod os {
        use super::*;
        use std::os::windows::io::AsRawSocket;
        #[repr(C)]
        pub struct Poll {
            fd: usize,
            events: i16,
            pub got: i16,
        }
        pub const IN: i16 = 0x0100;
        pub const OUT: i16 = 0x0010;
        #[link(name = "ws2_32")]
        unsafe extern "system" {
            fn WSAPoll(p: *mut Poll, n: u32, ms: i32) -> i32;
        }
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(f: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
        }
        pub fn entry(s: &impl AsRawSocket, events: i16) -> Poll {
            Poll { fd: s.as_raw_socket() as usize, events, got: 0 }
        }
        pub fn wait(p: &mut [Poll], ms: i32) {
            if p.is_empty() {
                std::thread::sleep(Duration::from_millis(ms as u64));
            } else if unsafe { WSAPoll(p.as_mut_ptr(), p.len() as u32, ms) } < 0 {
                p.iter_mut().for_each(|x| x.got = 0);
            }
        }
        extern "system" fn stop(_: u32) -> i32 {
            !STOP.swap(true, Ordering::SeqCst) as i32
        }
        extern "system" fn nothing(_: u32) -> i32 {
            1
        }
        pub fn on_interrupt(stops: bool) {
            unsafe { SetConsoleCtrlHandler(Some(if stops { stop } else { nothing }), 1) };
        }
        pub fn off() {
            unsafe { SetConsoleCtrlHandler(Some(stop), 0) };
        }
    }

    /// For `trine run`, waiting for a compiled server: Ctrl-C is for the server, which ends when it
    /// has finished
    pub fn outlive_interrupt() {
        os::on_interrupt(false);
    }

    #[derive(PartialEq, Clone, Copy)]
    enum Stage {
        /// collecting the request
        Reading,
        /// complete: waits for the program, or the program has it
        Ready,
        Handed,
        Writing,
        /// the reply is sent: closing now could destroy it on its way if the visitor is still
        /// sending, so what it sends is read and dropped for a moment
        Leaving,
    }

    struct Conn {
        id: i64,
        s: TcpStream,
        stage: Stage,
        got: Vec<u8>,
        /// where the body starts, and how long it is, once the headers are here
        body: Option<(usize, usize)>,
        out: Vec<u8>,
        sent: usize,
        file: Option<(std::fs::File, u64)>,
        until: Instant,
    }

    pub struct Server {
        listener: TcpListener,
        port: u16,
        conns: Vec<Conn>,
        ids: i64,
        /// when the program last took a request: visitors aren't blamed for the time it spends
        left: Instant,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            os::off();
        }
    }

    fn patience() -> Instant {
        Instant::now() + Duration::from_secs(PATIENCE)
    }

    impl Conn {
        /// Read what is there. False: the connection is over
        fn read(&mut self, most: usize) -> bool {
            let mut t = [0u8; 16 * 1024];
            loop {
                match self.s.read(&mut t) {
                    Ok(0) => return false,
                    Ok(_) if self.stage == Stage::Leaving => {}
                    Ok(n) => {
                        self.got.extend_from_slice(&t[..n]);
                        self.look(most);
                        if self.stage != Stage::Reading {
                            return true;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return false,
                }
            }
        }

        fn look(&mut self, most: usize) {
            if self.body.is_none() {
                match head_end(&self.got) {
                    Some(end) => match body_length(&self.got[..end], most) {
                        Ok(n) => self.body = Some((end, n)),
                        Err(status) => return self.start(refusal(status), None),
                    },
                    None if self.got.len() >= HEAD => return self.start(refusal("431 Request Header Fields Too Large"), None),
                    None => {}
                }
            }
            if let Some((at, n)) = self.body {
                if self.got.len() - at >= n {
                    self.got.truncate(at + n);
                    self.stage = Stage::Ready;
                }
            }
        }

        fn start(&mut self, out: Vec<u8>, file: Option<(std::fs::File, u64)>) {
            self.stage = Stage::Writing;
            self.got = Vec::new();
            self.out = out;
            self.sent = 0;
            self.file = file;
            self.until = patience();
        }

        /// Send what can be sent. False: the connection is over
        fn write(&mut self) -> bool {
            loop {
                if self.sent == self.out.len() {
                    match &mut self.file {
                        Some((f, left)) if *left > 0 => {
                            let mut t = vec![0u8; (*left).min(64 * 1024) as usize];
                            match f.read(&mut t) {
                                Ok(n) if n > 0 => {
                                    *left -= n as u64;
                                    t.truncate(n);
                                    self.out = t;
                                    self.sent = 0;
                                }
                                _ => return false, // (the file got shorter: the visitor sees a cut reply)
                            }
                        }
                        _ => {
                            self.stage = Stage::Leaving;
                            self.until = Instant::now() + Duration::from_secs(2);
                            return self.s.shutdown(Shutdown::Write).is_ok();
                        }
                    }
                }
                match self.s.write(&self.out[self.sent..]) {
                    Ok(0) => return false,
                    Ok(n) => {
                        self.sent += n;
                        self.until = patience();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return false,
                }
            }
        }
    }

    impl Server {
        pub fn open(port: u16, network: bool) -> Result<Server, String> {
            let fail = |e: std::io::Error| match e.kind() {
                std::io::ErrorKind::AddrInUse => format!("can't listen on port {}: another program is using it", port),
                _ => format!("can't listen on port {}", port),
            };
            let listener = TcpListener::bind((if network { "0.0.0.0" } else { "127.0.0.1" }, port)).map_err(fail)?;
            listener.set_nonblocking(true).map_err(fail)?;
            let port = listener.local_addr().map_err(fail)?.port();
            STOP.store(false, Ordering::SeqCst);
            os::on_interrupt(true);
            Ok(Server { listener, port, conns: vec![], ids: 0, left: Instant::now() })
        }

        pub fn port(&self) -> u16 {
            self.port
        }

        /// The next whole request: its number, headers and body. None after Ctrl-C
        pub fn next(&mut self, most: usize) -> Option<(i64, Vec<u8>, Vec<u8>)> {
            let away = self.left.elapsed();
            self.conns.iter_mut().for_each(|c| c.until += away);
            self.conns.retain(|c| c.stage != Stage::Handed); // (never answered: the program is past it)
            loop {
                let stopping = STOP.load(Ordering::SeqCst);
                if stopping {
                    self.conns.retain(|c| c.stage == Stage::Writing);
                    if self.conns.is_empty() {
                        return None;
                    }
                } else if let Some(c) = self.conns.iter_mut().find(|c| c.stage == Stage::Ready) {
                    c.stage = Stage::Handed;
                    let mut head = std::mem::take(&mut c.got);
                    let body = head.split_off(c.body.unwrap().0);
                    head.truncate(head.len() - 4);
                    self.left = Instant::now();
                    return Some((c.id, head, body));
                }
                let accepting = !stopping && self.conns.len() < CONNS;
                let mut ps: Vec<os::Poll> = self.conns.iter().map(|c| os::entry(&c.s, if c.stage == Stage::Writing { os::OUT } else { os::IN })).collect();
                if accepting {
                    ps.push(os::entry(&self.listener, os::IN));
                }
                let now = Instant::now();
                let soon = self.conns.iter().map(|c| c.until.saturating_duration_since(now).as_millis() as i32 + 1).min().unwrap_or(200);
                os::wait(&mut ps, soon.min(200)); // (at most: Windows doesn't wake it for Ctrl-C)
                let mut i = 0;
                self.conns.retain_mut(|c| {
                    let got = ps[i].got;
                    i += 1;
                    let alive = match c.stage {
                        _ if got == 0 => true,
                        Stage::Writing => c.write(),
                        Stage::Reading | Stage::Leaving => c.read(most),
                        _ => true,
                    };
                    alive && (matches!(c.stage, Stage::Ready | Stage::Handed) || Instant::now() < c.until)
                });
                while accepting && self.conns.len() < CONNS {
                    match self.listener.accept() {
                        Ok((s, _)) => {
                            if s.set_nonblocking(true).is_ok() {
                                self.ids += 1;
                                self.conns.push(Conn { id: self.ids, s, stage: Stage::Reading, got: vec![], body: None, out: vec![], sent: 0, file: None, until: patience() });
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }

        /// Send a reply: the bytes, then so much of a file
        pub fn reply(&mut self, id: i64, out: Vec<u8>, file: Option<(std::fs::File, u64)>) {
            if let Some(i) = self.conns.iter().position(|c| c.id == id && c.stage == Stage::Handed) {
                self.conns[i].start(out, file);
                if !self.conns[i].write() {
                    self.conns.remove(i);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_has_one_length() {
        let len = |h: &str| body_length(format!("POST / HTTP/1.1\r\n{}\r\n\r\n", h).as_bytes(), 1000);
        assert_eq!(len("Host: x"), Ok(0));
        assert_eq!(len("Host: x\r\nContent-Length:  12\t"), Ok(12));
        assert_eq!(body_length(b"GET / HTTP/1.1\r\n\r\n", 1000), Ok(0));
        assert_eq!(len("content-length: 1001"), Err("413 Content Too Large"));
        assert_eq!(len("Transfer-Encoding: chunked"), Err("411 Length Required"));
        assert_eq!(len("Content-Length: 5\r\nTransfer-Encoding: x"), Err("411 Length Required"));
        for bad in ["Content-Length: 5\r\nContent-Length: 5", "Content-Length: +5", "Content-Length: 5, 5", "Content-Length:", "Content-Length : 5", " Content-Length: 5", "x\r\n y: 1", "a: 1\nContent-Length: 5", "a: \0", "a: b\rc", "nothing", ": 1", "Content-Length: 9999999999999999999"] {
            assert_eq!(len(bad), Err("400 Bad Request"), "{:?}", bad);
        }
        assert_eq!(len(&vec!["a: 1"; 100].join("\r\n")), Ok(0));
        assert_eq!(len(&vec!["a: 1"; 101].join("\r\n")), Err("431 Request Header Fields Too Large"));
    }

    #[test]
    fn listening_grants() {
        assert_eq!(parse_grant("8080"), Some(vec![(false, 8080)]));
        assert_eq!(parse_grant("localhost:1,0.0.0.0:2,127.0.0.1:0"), Some(vec![(false, 1), (true, 2), (false, 0)]));
        for bad in ["", "0.0.0.0", "0.0.0.0:", "x:80", "65536", "+80", "8080,", "*:80", "[::]:80", "192.168.0.1:80"] {
            assert_eq!(parse_grant(bad), None, "{}", bad);
        }
    }
}
