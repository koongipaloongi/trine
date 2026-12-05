"""Hostile HTTP responses for `hostile_inputs_are_refused_the_same_everywhere` (tests/golden.rs).

GET /r/N answers with RESPONSES[N] exactly; GET /line answers with the length of the request
line it received. Serves until killed; writes its port to the file named by argv[1].
"""
import socket, sys, threading

RESPONSES = [
    # a lone \r inside the header block
    b"HTTP/1.1 200 OK\r\nX-A: 1\rX-B: 2\r\nContent-Length: 2\r\n\r\nok",
    # a lone \n inside the header block
    b"HTTP/1.1 200 OK\r\nX-A: 1\nX-B: 2\r\nContent-Length: 2\r\n\r\nok",
    # a lone \r in the status line
    b"HTTP/1.1 404 \rNot Found\r\n\r\nnope",
    # a chunk extension with bytes that aren't UTF-8 (allowed: extensions are ignored)
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;x=\xff\xfe\r\nabc\r\n0\r\n\r\n",
    # a chunk size with a sign (not hex)
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+3\r\nabc\r\n0\r\n\r\n",
    # a Content-Length with a sign: not a number, so the whole body
    b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\nabcdef",
    # two Content-Lengths that disagree: not a number, so the whole body
    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 4\r\n\r\nabcdef",
    # a non-breaking space around a header value is part of the value
    "HTTP/1.1 200 OK\r\nX-A:  v \r\nContent-Length: 0\r\n\r\n".encode(),
    # a status of 19 digits
    b"HTTP/1.1 1000000000000000000 Big\r\n\r\n",
    # an ordinary answer, to show the rest still works
    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
]


def serve(c):
    try:
        req = b""
        while b"\r\n\r\n" not in req:
            d = c.recv(65536)
            if not d:
                return
            req += d
        line = req.split(b"\r\n", 1)[0]
        path = line.split(b" ")[1] if line.count(b" ") >= 2 else b"/"
        if path.startswith(b"/r/"):
            c.sendall(RESPONSES[int(path[3:])])
        else:
            body = str(len(line)).encode()
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n%s" % (len(body), body))
    finally:
        c.close()


s = socket.socket()
s.bind(("127.0.0.1", 0))
s.listen(32)
with open(sys.argv[1] + ".tmp", "w") as f:
    f.write(str(s.getsockname()[1]))
import os
os.replace(sys.argv[1] + ".tmp", sys.argv[1])
while True:
    c, _ = s.accept()
    threading.Thread(target=serve, args=(c,), daemon=True).start()
