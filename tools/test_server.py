"""A small local HTTP and TCP server for Trine's network tests (M2).

python3 tools/test_server.py PORTFILE: listens on two free localhost ports (HTTP, then a line
echo service over TCP), writes "HTTP_PORT TCP_PORT" to PORTFILE, and serves until killed.
"""
import http.server, json, socketserver, sys, threading


class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send(self, status, body, ctype="text/plain; charset=utf-8", extra=()):
        b = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(b)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(b)

    def do_GET(self):
        if self.path == "/json":
            self.send(200, json.dumps({"name": "trine", "version": [0, 52], "tags": ["fast", "safe"], "stars": 4.5}), "application/json")
        elif self.path == "/chunked":
            self.send_response(200)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("X-Twice", "a")
            self.send_header("X-Twice", "b")
            self.end_headers()
            for part in ["héllo ", "chunked ", "world"]:
                b = part.encode()
                self.wfile.write(b"%x\r\n%s\r\n" % (len(b), b))
            self.wfile.write(b"0\r\n\r\n")
        elif self.path == "/redirect":
            self.send(301, "moved", extra=[("Location", "/json")])
        elif self.path.startswith("/slow/"):
            # /slow/MS/NAME: answers NAME after MS milliseconds (M4: parallel fetches)
            _, _, ms, name = self.path.split("/", 3)
            import time
            time.sleep(int(ms) / 1000)
            self.send(200, f"{name}\n" * 3)
        elif self.path.startswith("/query"):
            self.send(200, self.path)
        elif self.path == "/headers":
            self.send(200, "\n".join(f"{k.lower()}: {v}" for k, v in sorted(self.headers.items())))
        else:
            self.send(404, "not found")

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(n).decode()
        self.send(201, f"{self.headers.get('Content-Type')}|{body}")

    do_PUT = do_POST

    def do_DELETE(self):
        self.send(204, "")


class Echo(socketserver.StreamRequestHandler):
    def handle(self):
        self.wfile.write(b"hello\r\n")
        for line in self.rfile:
            text = line.decode(errors="replace").rstrip("\r\n")
            if text == "bye":
                self.wfile.write(b"bye\n")
                return
            self.wfile.write(("echo " + text + "\n").encode())


class T(socketserver.ThreadingMixIn, socketserver.TCPServer):
    daemon_threads = True
    allow_reuse_address = True


class Web(http.server.ThreadingHTTPServer):
    # The default lets 5 connections wait to be accepted. A test opens 7 at once, and on a busy
    # machine the extra ones were dropped and retried a second later, which looked like
    # requests that didn't overlap.
    request_queue_size = 64

    def server_bind(self):
        # HTTPServer.server_bind looks up its own name (socket.getfqdn), which can stall for many
        # seconds on machines with slow reverse DNS (macOS CI runners): skip it
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = "localhost", self.server_address[1]


def main():
    web = Web(("127.0.0.1", 0), H)
    echo = T(("127.0.0.1", 0), Echo)
    for s in (web, echo):
        threading.Thread(target=s.serve_forever, daemon=True).start()
    with open(sys.argv[1] + ".tmp", "w") as f:
        f.write(f"{web.server_address[1]} {echo.server_address[1]}")
    import os
    os.replace(sys.argv[1] + ".tmp", sys.argv[1])
    threading.Event().wait()


if __name__ == "__main__":
    main()
