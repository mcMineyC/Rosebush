"""Lets someone log in with a phone. The screen shows a QR code with the address of a small page that this serves.

Browsers offer no encryption to a page without a certificate, so the page brings its own: the QR code has a key behind
the "#", which browsers never send. What the phone sends is encrypted with that key, so nobody who listens in the network
can read the password, and only someone who saw the screen can log in.
"""

import base64
import hashlib
import hmac
import json
import os
import secrets
import socket
import socketserver
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PAGE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "phone.html")
MAX_BODY = 20_000


def own_address():
    """The address in the local network, or `None` without one. This sends nothing."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.connect(("192.0.2.1", 9))
            return probe.getsockname()[0]
        except OSError:
            return None


def _mac(key, message):
    return hmac.new(key, message, hashlib.sha256).digest()


def decrypt(key, message):
    """`message` is 16 bytes by chance, the contents and 32 bytes that prove who wrote them. `None` if it is not from our page."""
    start, contents, proof = message[:16], message[16:-32], message[-32:]
    if len(message) < 48 or not hmac.compare_digest(proof, _mac(_mac(key, b"proof"), start + contents)):
        return None
    secret = _mac(key, b"contents")
    stream = b"".join(_mac(secret, start + number.to_bytes(4, "big")) for number in range(len(contents) // 32 + 1))
    return bytes(a ^ b for a, b in zip(contents, stream))


class _Server(ThreadingHTTPServer):
    daemon_threads = True

    def server_bind(self):
        # The usual one looks for the name of this computer, which can take many seconds and is of no use here.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address

    def handle_error(self, request, client_address):
        """Connections that break are nothing special."""
        if not isinstance(sys.exc_info()[1], OSError):
            super().handle_error(request, client_address)


class Door:
    """Open from the start until `close`. `log_in` gets what the person entered and returns an error for them, or ""."""

    def __init__(self, address, log_in):
        key = secrets.token_bytes(16)
        door = self

        class Handler(BaseHTTPRequestHandler):
            timeout = 30

            def do_GET(self):
                if self.path != "/":
                    return self.send_error(404)
                with open(PAGE, "rb") as file:
                    self.answer(200, "text/html; charset=utf-8", file.read())

            def do_POST(self):
                length = self.headers.get("Content-Length", "")
                if self.path != "/" or not length.isdecimal() or int(length) > MAX_BODY:
                    return self.send_error(400)
                try:
                    entered = decrypt(key, base64.b64decode(self.rfile.read(int(length))))
                    entered = entered and json.loads(entered)
                except ValueError:
                    entered = None
                error = log_in(door, entered) if entered else "Scan the code on the screen again."
                self.answer(200, "application/json", json.dumps({"error": error}).encode())

            def answer(self, status, kind, contents):
                self.send_response(status)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(contents)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Frame-Options", "DENY")
                self.end_headers()
                self.wfile.write(contents)

            def log_message(self, *_):
                pass

        self._server = _Server((address, 0), Handler)
        self.site = f"http://{address}:{self._server.server_port}/"
        self.link = self.site + "#" + base64.urlsafe_b64encode(key).decode().rstrip("=")
        threading.Thread(target=self._server.serve_forever, daemon=True).start()

    def close(self):
        """Not from the thread that serves. Answers that are on their way still arrive."""
        self._server.shutdown()
        self._server.socket.close()
