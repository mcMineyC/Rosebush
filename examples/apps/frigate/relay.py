"""Hands the live streams of Frigate to the display. That plays videos from addresses, but it knows neither Frigate's session nor
its certificate, and Frigate sends its streams through a web socket."""

import secrets
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import quote, unquote

from frigate import Problem


class Relay:
    def __init__(self, stream):
        """`stream` gets the id of a camera, and yields its video."""
        # Other programs on this computer could ask as well, but they do not know this.
        start = f"/{secrets.token_urlsafe(16)}/"

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                if not self.path.startswith(start):
                    return self.send_error(404)
                parts = stream(unquote(self.path[len(start):]))
                begun = False
                try:
                    first = next(parts, None)
                    if first is None:
                        return self.send_error(502)
                    begun = True
                    self.send_response(200)
                    self.send_header("Content-Type", "video/mp4")
                    self.end_headers()
                    self.wfile.write(first)
                    for part in parts:
                        self.wfile.write(part)
                except Problem as problem:
                    print(f"A stream ended: {problem}")
                    # If it had begun, the end of the connection tells enough.
                    if not begun:
                        self.send_error(502)
                except OSError:
                    # The display wants no more.
                    pass
                finally:
                    parts.close()

            def log_message(self, *_):
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._start = f"http://127.0.0.1:{self._server.server_port}{start}"
        threading.Thread(target=self._server.serve_forever, daemon=True).start()

    def address(self, camera):
        return self._start + quote(camera, safe="")
