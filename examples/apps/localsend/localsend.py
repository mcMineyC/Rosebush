"""The receiving half of the LocalSend protocol, version 2: https://github.com/localsend/protocol

It knows nothing of Rosebush. `Receiver` calls these functions of its `screen`, from threads of its own:

    ask(offer, answer)        Someone wants to send files. Call answer(True) or answer(False), now or later.
    withdraw(offer, reason)   The question is over without an answer.
    message(sender, text)     Someone sent a text.
    progress()                `Receiver.offer` has changed.
    finish(offer, reason)     A transfer has ended. The reason is empty if nothing went wrong.
"""

import hashlib
import http.client
import http.server
import json
import os
import queue
import secrets
import shutil
import socket
import socketserver
import ssl
import subprocess
import sys
import threading
import time
import unicodedata
from concurrent.futures import ThreadPoolExecutor
from urllib.parse import parse_qsl, urlsplit

GROUP, PORT = "224.0.0.167", 53317
API = "/api/localsend/v2/"
VERSION = "2.2"
PATIENCE = 30
"""Seconds that a connection may be silent."""
STALLED = 60
"""Seconds without a byte until a transfer is given up."""
ANSWER_WITHIN = 120
"""Seconds that a question stays on the screen."""
SPARE = 500 * 1000 * 1000
"""Bytes that always stay free. A full disk would stop Rosebush too."""
MAX_MESSAGE = 16 * 1024
"""As in LocalSend. A longer text is a file."""
MAX_REQUEST = 8 * 1024 * 1024
ATTEMPTS = 3
"""How often a sender may repeat a file that arrived damaged."""


def clean(text, limit):
    """Without line breaks and invisible characters, and at most `limit` bytes long."""
    text = unicodedata.normalize("NFC", text)
    text = "".join(letter for letter in text if unicodedata.category(letter)[0] != "C").strip()
    return text.encode()[:limit].decode(errors="ignore")


def file_name(sent):
    """A safe name for a file whose sender may have sent any name, or a path."""
    stem, end = os.path.splitext(clean(sent.replace("\\", "/").split("/")[-1], 1000).lstrip(". "))
    end = clean(end, 20)
    return (clean(stem, 200) or "file") + end


class File:
    def __init__(self, about):
        self.name = file_name(about["fileName"])
        self.size = int(about["size"])
        if self.size < 0:
            raise ValueError("a negative size")
        self.kind = str(about.get("fileType") or "")
        self.sha256 = str(about.get("sha256") or "").lower()
        self.preview = about.get("preview")
        self.token = secrets.token_urlsafe(16)
        self.state = "waiting"
        """Then "receiving", and "done" or "failed"."""
        self.received = 0
        self.attempts = 0


class Offer:
    """What someone wants to send, from the question to the last file."""

    def __init__(self, request, ip):
        info = request["info"]
        self.id = secrets.token_urlsafe(16)
        self.sender = clean(str(info["alias"]), 60) or "Someone"
        self.ip = ip
        self.back = (info.get("protocol") == "https", int(info.get("port") or PORT))
        self.files = {str(key): File(about) for key, about in request["files"].items()}
        if not self.files:
            raise ValueError("no files")
        self.accepted = False
        self.withdrawn = False
        self.seen = time.monotonic()
        """When the last bytes came."""

    @property
    def size(self):
        return sum(file.size for file in self.files.values())

    @property
    def received(self):
        return sum(file.received for file in self.files.values())

    def done(self):
        return [file for file in self.files.values() if file.state == "done"]

    def message(self):
        """The text, if this is a message and not a file."""
        file = next(iter(self.files.values()))
        text = file.preview
        if len(self.files) == 1 and file.kind.startswith("text") and isinstance(text, str) and len(text.encode(errors="replace")) <= MAX_MESSAGE:
            return text
        return None


class Problem(Exception):
    """An answer that is not 200."""

    def __init__(self, status, message):
        super().__init__(message)
        self.status = status


class Receiver:
    def __init__(self, data, folder, name, screen):
        self.folder = folder
        self.name = name
        self.screen = screen
        self.offer = None
        """There is one at a time."""
        self.lock = threading.RLock()
        self.announcements = 0
        """How many are still to be sent. Single ones get lost."""
        self.said = ""
        os.makedirs(folder, exist_ok=True)
        for left in os.listdir(folder):
            if left.startswith(".") and left.endswith(".part"):
                os.remove(os.path.join(folder, left))
        self.identity = identity(data)
        """The files of the certificate and its key, or `None` without encryption."""
        if self.identity:
            with open(self.identity[0], encoding="ascii") as file:
                self.fingerprint = hashlib.sha256(ssl.PEM_cert_to_DER_cert(file.read())).hexdigest().upper()
        else:
            self.fingerprint = secrets.token_hex(32)
        self.server = listen(self)
        self.port = self.server.server_address[1]
        self.pool = ThreadPoolExecutor(4)

    def start(self):
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        threading.Thread(target=self._discover, daemon=True).start()

    def rename(self, name):
        self.name = name
        self.announcements = 3

    def about(self, **more):
        return {
            "alias": self.name, "version": VERSION, "deviceModel": "Rosebush", "deviceType": "desktop", "fingerprint": self.fingerprint,
            "port": self.port, "protocol": "https" if self.identity else "http", "download": False, **more,
        }

    # Being found

    def _discover(self):
        home, group, last = None, None, 0
        while True:
            now = time.monotonic()
            if now - last >= 1:
                last = now
                self._end_stalled(now)
                here = own_address()
                if here != home or (here and not group):
                    if group:
                        group.close()
                    home, group = here, self._join(here) if here else None
                    self.announcements = 3
                if group and self.announcements:
                    self.announcements -= 1
                    self._send(home, self.about(announce=True))
            if not group:
                time.sleep(1)
                continue
            try:
                data, (ip, _) = group.recvfrom(65536)
            except socket.timeout:
                continue
            except OSError:
                group.close()
                group = None
                continue
            try:
                peer = json.loads(data)
                if peer["fingerprint"] != self.fingerprint and peer.get("announce"):
                    self.pool.submit(self._register, home, ip, int(peer["port"]), peer.get("protocol") == "https")
            except (ValueError, KeyError, TypeError, AttributeError):
                pass  # Not LocalSend

    def _join(self, here):
        group = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            # LocalSend itself may run on the same computer. Beside it, only the group's own address is free.
            group.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            group.bind((GROUP, PORT))
            group.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton(GROUP) + socket.inet_aton(here))
            group.settimeout(1)
            self.said = ""
            return group
        except OSError as error:
            group.close()
            if self.said != str(error):
                self.said = str(error)
                print(f"Other devices cannot find this one: {error}")
            return None

    def _send(self, here, about):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
            try:
                sender.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(here))
                sender.sendto(json.dumps(about).encode(), (GROUP, PORT))
            except OSError as error:
                print(f"Could not announce this device: {error}")

    def _register(self, here, ip, port, encrypted):
        """Answers an announcement."""
        try:
            self._post(ip, port, encrypted, "register", self.about())
        except (OSError, http.client.HTTPException, ValueError):
            self._send(here, self.about(announce=False))

    def _post(self, ip, port, encrypted, path, body=None):
        if encrypted:
            # Everyone's certificate is their own. LocalSend wants to see ours, or it ignores us.
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
            context.check_hostname = False
            context.verify_mode = ssl.CERT_NONE
            if self.identity:
                context.load_cert_chain(*self.identity)
            connection = http.client.HTTPSConnection(ip, port, timeout=5, context=context)
        else:
            connection = http.client.HTTPConnection(ip, port, timeout=5)
        try:
            connection.request("POST", API + path, None if body is None else json.dumps(body), {"Content-Type": "application/json"})
            connection.getresponse().read()
        finally:
            connection.close()

    # Receiving

    def stop(self):
        """Someone here has had enough."""
        with self.lock:
            offer = self.offer
            if not offer or not offer.accepted:
                return
            self._end(offer, "Cancelled")

        def tell():
            try:
                self._post(offer.ip, offer.back[1], offer.back[0], "cancel?sessionId=" + offer.id)
            except (OSError, http.client.HTTPException, ValueError):
                pass  # Its next upload fails anyway.

        self.pool.submit(tell)

    def _end(self, offer, reason=""):
        with self.lock:
            if self.offer is not offer:
                return
            self.offer = None
        self.screen.finish(offer, reason)

    def _end_stalled(self, now):
        with self.lock:
            offer = self.offer
            if offer and offer.accepted and now - offer.seen > STALLED:
                self._end(offer, "The connection was lost")

    def prepare(self, request, ip, gone):
        """Returns the answer to an offer, or `None` if there is nothing to send. `gone` says whether the sender hung up."""
        try:
            offer = Offer(request, ip)
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            raise Problem(400, f"Invalid body: {error}") from None
        with self.lock:
            if self.offer:
                raise Problem(409, "Blocked by another session")
            text = offer.message()
            if text is None:
                self.offer = offer
        if text is not None:
            self.screen.message(offer.sender, text)
            return None
        try:
            if offer.size + SPARE > shutil.disk_usage(self.folder).free:
                self.screen.withdraw(offer, "There is not enough space")
                raise Problem(500, "Not enough space")
            if not self._wait_for_answer(offer, gone):
                raise Problem(403, "Rejected")
            with self.lock:
                offer.accepted, offer.seen = True, time.monotonic()
        finally:
            if not offer.accepted:
                with self.lock:
                    self.offer = None
        self.screen.progress()
        return {"sessionId": offer.id, "files": {key: file.token for key, file in offer.files.items()}}

    def _wait_for_answer(self, offer, gone):
        answers = queue.Queue()
        self.screen.ask(offer, answers.put)
        patience = time.monotonic() + ANSWER_WITHIN
        while True:
            try:
                return answers.get(timeout=0.5)
            except queue.Empty:
                pass
            if offer.withdrawn or gone():
                self.screen.withdraw(offer, "Cancelled by the sender")
                return False
            if time.monotonic() > patience:
                self.screen.withdraw(offer, "Nobody answered")
                return False

    def upload(self, query, ip, blocks):
        with self.lock:
            offer = self.offer
            file = offer.files.get(query.get("fileId")) if offer and offer.accepted and (offer.id, offer.ip) == (query.get("sessionId"), ip) else None
            if not file or file.token != query.get("token") or file.state != "waiting":
                raise Problem(403, "Invalid token or IP address")
            file.state, file.received = "receiving", 0
            file.attempts += 1
        state = "failed"
        part = os.path.join(self.folder, f".{file.token}.part")
        try:
            checksum = hashlib.sha256()
            with open(part, "wb") as target:
                for block in blocks:
                    if self.offer is not offer:
                        raise Problem(403, "Cancelled")
                    file.received += len(block)
                    if file.received > file.size:
                        raise Problem(400, "Longer than announced")
                    target.write(block)
                    checksum.update(block)
                    offer.seen = time.monotonic()
                    self.screen.progress()
            if file.received != file.size:
                raise Problem(400, "Shorter than announced")
            if file.sha256 and file.sha256 != checksum.hexdigest():
                state = "waiting" if file.attempts < ATTEMPTS else "failed"
                raise Problem(422, "Checksum mismatch")
            with self.lock:
                if self.offer is not offer:
                    raise Problem(403, "Cancelled")
                file.name = free_name(self.folder, file.name)
                os.replace(part, os.path.join(self.folder, file.name))
            state = "done"
        finally:
            if state != "done" and os.path.exists(part):
                os.remove(part)
            with self.lock:
                file.state = state
                over = all(file.state in ("done", "failed") for file in offer.files.values())
            if over:
                failed = len(offer.files) - len(offer.done())
                self._end(offer, f"{failed} of {len(offer.files)} did not arrive" if failed else "")

    def cancel(self, query, ip):
        with self.lock:
            offer = self.offer
            if not offer or offer.ip != ip:
                return
            if not offer.accepted:
                # The sender has no number for it yet.
                offer.withdrawn = True
            elif offer.id == query.get("sessionId"):
                self._end(offer, "Cancelled by the sender")


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = PATIENCE
    receiver = None
    context = None

    def setup(self):
        if self.context:
            # Here and not in the server, where a slow handshake would hold up everyone.
            self.request.settimeout(PATIENCE)
            self.request = self.context.wrap_socket(self.request, server_side=True)
        super().setup()

    def finish(self):
        try:
            super().finish()
        finally:
            if self.context:
                self.request.close()

    def log_message(self, *_):
        pass

    def do_GET(self):
        self._answer(200, self.receiver.about()) if urlsplit(self.path).path == API + "info" else self._answer(404, {"message": "Not found"})

    def do_POST(self):
        address = urlsplit(self.path)
        query, ip = dict(parse_qsl(address.query)), self.client_address[0]
        try:
            if address.path == API + "register":
                self._json()
                self._answer(200, self.receiver.about())
            elif address.path == API + "prepare-upload":
                answer = self.receiver.prepare(self._json(), ip, self._gone)
                self._answer(204 if answer is None else 200, answer)
            elif address.path == API + "upload":
                self.receiver.upload(query, ip, self._blocks())
                self._answer(200)
            elif address.path == API + "cancel":
                self.receiver.cancel(query, ip)
                self._answer(200)
            else:
                raise Problem(404, "Not found")
        except Problem as problem:
            # Some of the body may still be on its way.
            self.close_connection = True
            self._answer(problem.status, {"message": str(problem)})

    def _answer(self, status, body=None):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        if status != 204:
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
        if self.close_connection:
            self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)

    def _json(self):
        data = b""
        for block in self._blocks():
            data += block
            if len(data) > MAX_REQUEST:
                raise Problem(400, "Too long")
        try:
            return json.loads(data)
        except ValueError:
            raise Problem(400, "Invalid body") from None

    def _blocks(self):
        """The body in pieces. LocalSend sends files without saying the length first."""
        try:
            if "chunked" in self.headers.get("Transfer-Encoding", "").lower():
                while left := int(self.rfile.readline(100).split(b";")[0], 16):
                    yield from self._read(left)
                    self.rfile.readline(3)
                while self.rfile.readline(1000).strip():
                    pass
            else:
                yield from self._read(int(self.headers.get("Content-Length") or 0))
        except ValueError:
            raise Problem(400, "Invalid body") from None

    def _read(self, left):
        while left > 0:
            block = self.rfile.read(min(left, 256 * 1024))
            if not block:
                raise ConnectionError("The sender hung up")
            left -= len(block)
            yield block

    def _gone(self):
        """Whether the sender hung up. While it waits for an answer, it has nothing to say."""
        self.connection.settimeout(0)
        try:
            return not self.connection.recv(1)
        except (BlockingIOError, ssl.SSLWantReadError):
            return False
        except OSError:
            return True
        finally:
            self.connection.settimeout(PATIENCE)


class Server(http.server.ThreadingHTTPServer):
    # Otherwise it could share the port with a LocalSend on the same computer, and each would get half of the requests.
    allow_reuse_port = False

    def server_bind(self):
        # Without the name of this computer, which can take long to find out.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]

    def handle_error(self, request, client_address):
        """Connections that break are nothing special. `upload` has cleaned up."""
        if not isinstance(sys.exc_info()[1], OSError):
            super().handle_error(request, client_address)


def listen(receiver):
    context = None
    if receiver.identity:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(*receiver.identity)
    handler = type("Handler", (Handler,), {"receiver": receiver, "context": context})
    # The usual port may belong to a LocalSend on the same computer. Announcements say which one it is.
    for port in range(PORT, PORT + 10):
        try:
            return Server(("", port), handler)
        except OSError as error:
            problem = error
    raise problem


def identity(data):
    """The certificate is who this device is, so it stays the same."""
    certificate, key = os.path.join(data, "certificate.pem"), os.path.join(data, "key.pem")
    if not os.path.exists(certificate):
        command = ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "36500", "-subj", "/CN=LocalSend User",
                   "-addext", "subjectAltName=DNS:localsend", "-keyout", key, "-out", certificate + ".part"]
        try:
            subprocess.run(command, check=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
        except (OSError, subprocess.SubprocessError) as error:
            print(f"Transfers are not encrypted, because openssl did not make a certificate: {error}")
            return None
        os.chmod(key, 0o600)
        os.replace(certificate + ".part", certificate)
    return certificate, key


def own_address():
    """The address in the local network, or `None` without one. This sends nothing."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.connect((GROUP, PORT))
            return probe.getsockname()[0]
        except OSError:
            return None


def free_name(folder, name):
    stem, end = os.path.splitext(name)
    number = 1
    while os.path.exists(os.path.join(folder, name)):
        number += 1
        name = f"{stem} ({number}){end}"
    return name
