"""Speaks with a Frigate server, as far as main.py needs it. Knows nothing about Rosebush.

https://docs.frigate.video/integrations/api/frigate-http-api/ describes the requests.
"""

import base64
import hashlib
import http.client
import http.cookies
import json
import os
import re
import socket
import ssl
import threading
from urllib.parse import quote, urlencode, urlsplit

TIMEOUT = 10
SCALE = 30
"""Frigate sums up motion over this many seconds."""
CODECS = "avc1.640029,avc1.64002A,avc1.640033,hvc1.1.6.L153.B0,mp4a.40.2,mp4a.40.5,flac,opus"
"""What a stream may use."""
RESTREAM = re.compile(r"rtsps?://(?:[^@/]*@)?(\[[^]]+]|[^:/?#]+)(?::(\d+))?/([^?#]+)", re.IGNORECASE)


class Problem(Exception):
    """Something that a person should read."""


class SignInNeeded(Problem):
    pass


class Untrusted(Problem):
    """The certificate is neither valid nor the one that was approved."""

    def __init__(self, fingerprint):
        super().__init__("The certificate of the server is not trusted.")
        self.fingerprint = fingerprint


def server_address(text):
    """The address that someone typed, as "https://host:port". Raises `Problem`."""
    text = text.strip().rstrip("/")
    if "://" not in text:
        # Frigate's port without encryption.
        text = ("http://" if text.endswith(":5000") else "https://") + text
    try:
        parts = urlsplit(text)
        good = parts.scheme in ("http", "https") and parts.hostname and not parts.username and (parts.port is None or parts.port)
    except ValueError:
        good = False
    if not good:
        raise Problem("This is not an address. It looks like https://192.168.1.10:8971.")
    return f"{parts.scheme}://{parts.netloc}{parts.path}"


class PinnedConnection(http.client.HTTPSConnection):
    """Accepts valid certificates, and the one that a person approved. The check comes before anything is sent."""

    def __init__(self, host, port, pin):
        super().__init__(host, port, timeout=TIMEOUT)
        self.pin = pin

    def connect(self):
        if self.pin and self._connect_to_any() == self.pin:
            return
        self.close()
        try:
            self._connect(ssl.create_default_context())
        except ssl.SSLCertVerificationError:
            fingerprint = self._connect_to_any()
            self.close()
            raise Untrusted(fingerprint) from None

    def _connect_to_any(self):
        """Returns the fingerprint, which the caller has to compare."""
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        self._connect(context)
        return hashlib.sha256(self.sock.getpeercert(True)).hexdigest()

    def _connect(self, context):
        plain = socket.create_connection((self.host, self.port), self.timeout)
        try:
            self.sock = context.wrap_socket(plain, server_hostname=self.host)
        except BaseException:
            plain.close()
            raise


class Frigate:
    """One server and the session with it. Every thread gets a connection of its own."""

    def __init__(self, address, pin="", cookies=None, changed=lambda: None):
        self.address, self.pin, self.cookies = address, pin, dict(cookies or {})
        self.streams = {}
        """The name of the live stream of each camera that has one. `cameras` finds them."""
        self._changed = changed
        """Called when the server has renewed the session."""
        self._parts = urlsplit(address)
        self._local = threading.local()
        self._lock = threading.Lock()

    # Requests

    def _connection(self):
        connection = getattr(self._local, "connection", None)
        if connection is None:
            host, port = self._parts.hostname, self._parts.port
            if self._parts.scheme == "https":
                connection = PinnedConnection(host, port, self.pin)
            else:
                connection = http.client.HTTPConnection(host, port, timeout=TIMEOUT)
            self._local.connection = connection
        return connection

    def _drop(self):
        connection = self._local.__dict__.pop("connection", None)
        if connection:
            connection.close()

    def _exchange(self, method, target, body, headers):
        while True:
            connection = self._connection()
            used = connection.sock is not None
            try:
                connection.request(method, target, body, headers)
                response = connection.getresponse()
                return response, response.read()
            except (ConnectionError, http.client.BadStatusLine):
                self._drop()
                # The server closes connections that were idle. A new one deserves no second try.
                if not used:
                    raise
            except BaseException:
                self._drop()
                raise

    def _request(self, path, query=None, body=None):
        """Returns the status and the body."""
        target = self._parts.path + "/" + path + ("?" + urlencode(query) if query else "")
        headers = {"X-CSRF-TOKEN": "1"}
        with self._lock:
            if self.cookies:
                headers["Cookie"] = "; ".join(f"{name}={value}" for name, value in self.cookies.items())
        if body is not None:
            body = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        try:
            response, content = self._exchange("GET" if body is None else "POST", target, body, headers)
        except (socket.timeout, TimeoutError):
            raise Problem("The server did not answer in time.") from None
        except (OSError, http.client.HTTPException) as error:
            raise Problem(f"Could not reach the server: {error or type(error).__name__}") from None
        self._keep_cookies(response.headers.get_all("Set-Cookie") or [])
        return response.status, content

    def _keep_cookies(self, lines):
        with self._lock:
            before = dict(self.cookies)
            for line in lines:
                try:
                    parsed = http.cookies.SimpleCookie(line)
                except http.cookies.CookieError:
                    continue
                for name, cookie in parsed.items():
                    if cookie.value and cookie["max-age"] != "0":
                        self.cookies[name] = cookie.coded_value
                    else:
                        self.cookies.pop(name, None)
            changed = self.cookies != before
        if changed:
            self._changed()

    def _get(self, path, **query):
        status, content = self._request(path, query)
        # A redirect means that a proxy wants a new sign-in.
        if status == 401 or 300 <= status < 400:
            raise SignInNeeded("Frigate wants you to sign in.")
        if status != 200:
            raise Problem(f"The server answered with status {status}.")
        return content

    def _json(self, path, **query):
        try:
            return json.loads(self._get(path, **query))
        except ValueError:
            raise Problem("The answer is not from Frigate.") from None

    # What Frigate can do

    def login(self, user, password):
        status, _ = self._request("api/login", body={"user": user, "password": password})
        if status in (400, 401, 403):
            raise SignInNeeded("The name or the password is wrong.")
        if status == 429:
            raise Problem("Too many tries. Wait a minute.")
        if status != 200:
            raise Problem(f"The server answered with status {status}.")

    def profile(self):
        """Who is signed in. Asking also renews the session when its end is near."""
        profile = self._json("api/profile")
        if not isinstance(profile, dict) or "username" not in profile:
            raise Problem("The answer is not from Frigate.")
        return profile

    def cameras(self):
        """The cameras that this person may see, as (id, title), in Frigate's order."""
        allowed = self.profile().get("allowed_cameras") or []
        config = self._json("api/config")
        known = (config.get("go2rtc") or {}).get("streams") or {}
        cameras = [
            ((about.get("ui") or {}).get("order") or 0, id, about.get("friendly_name") or label(id))
            for id, about in config.get("cameras", {}).items()
            if about.get("enabled", True) and (not allowed or id in allowed)
        ]
        streams = {id: stream_name(id, config["cameras"][id], known) for _, id, _ in cameras}
        self.streams = {id: name for id, name in streams.items() if name}
        return [(id, title) for _, id, title in sorted(cameras)]

    def latest(self, camera, height):
        """What the camera sees now, as a JPEG."""
        return self._get(f"api/{quote(camera, safe='')}/latest.jpg", height=height)

    def stream(self, camera):
        """What the camera sees from now on, as the parts of an MP4 file without an end."""
        parts = self._parts
        if parts.scheme == "https":
            connection = PinnedConnection(parts.hostname, parts.port, self.pin)
        else:
            connection = http.client.HTTPConnection(parts.hostname, parts.port, timeout=TIMEOUT)
        try:
            connection.connect()
            with self._lock:
                cookies = "; ".join(f"{name}={value}" for name, value in self.cookies.items())
            target = f"{parts.path}/live/mse/api/ws?" + urlencode({"src": self.streams[camera]})
            yield from web_socket(connection.sock, parts.netloc, target, cookies, json.dumps({"type": "mse", "value": CODECS}))
        except OSError as error:
            raise Problem(f"The stream broke off: {error or type(error).__name__}") from None
        finally:
            connection.close()

    def reviews(self, severity, limit):
        """Alerts or detections, the latest first."""
        # Frigate only looks at the last day unless a start time is given.
        found = self._json("api/review", after=0, cameras="all", severity=severity, limit=limit)
        return [
            {
                "id": review["id"], "camera": review["camera"], "start": review["start_time"], "end": review.get("end_time"),
                "what": words(review.get("data") or {}), "thumb": review.get("thumb_path") or "",
            }
            for review in found
        ]

    def motion(self, cameras, after, before):
        """When something moved, the latest first."""
        found = []
        # One by one, because Frigate mixes the cameras that move at the same time when asked for all.
        for camera in cameras:
            samples = self._json("api/review/activity/motion", after=after, before=before, cameras=camera, scale=SCALE)
            found += motion_runs(camera, samples)
        return sorted(found, key=lambda run: run["start"], reverse=True)

    def picture(self, event):
        """A small picture of an event, or `None` if there is none."""
        if event.get("thumb"):
            # Frigate names the place in its container. Its web server has the same files without this start.
            path = event["thumb"]
            start = "/media/frigate/"
            places = [(quote(path[len(start):] if path.startswith(start) else path.lstrip("/")), {})]
        else:
            # Motion has no picture, but its recording does. That may cover only a part of the time.
            camera, length = quote(event["camera"], safe=""), event["end"] - event["start"]
            places = [(f"api/{camera}/recordings/{event['start'] + length * part}/snapshot.jpg", {"height": 180}) for part in (0.5, 0.1, 0.9)]
        for path, query in places:
            status, content = self._request(path, query)
            if status == 401 or 300 <= status < 400:
                raise SignInNeeded("Frigate wants you to sign in.")
            if status == 200 and content:
                return content
        return None


def web_socket(plain, host, target, cookies, hello):
    """Says `hello` and then yields the binary messages, until the server ends or refuses."""
    lines = [f"GET {target} HTTP/1.1", f"Host: {host}", "Upgrade: websocket", "Connection: Upgrade", "Sec-WebSocket-Version: 13",
             f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}"] + ([f"Cookie: {cookies}"] if cookies else [])
    plain.sendall("\r\n".join([*lines, "", ""]).encode())

    def send(kind, content):
        # What a client sends has to be masked, and is short here.
        mask = os.urandom(4)
        plain.sendall(bytes([0x80 | kind, 0x80 | len(content)]) + mask + bytes(byte ^ mask[at % 4] for at, byte in enumerate(content)))

    with plain.makefile("rb") as answer:
        status = answer.readline(1000).split()
        while answer.readline(10000).strip():
            pass
        if status[1:2] == [b"401"]:
            raise SignInNeeded("Frigate wants you to sign in.")
        if status[1:2] != [b"101"]:
            raise Problem("The server has no live stream.")
        send(1, hello.encode())
        message, binary = b"", False
        while True:
            head = answer.read(2)
            if len(head) < 2:
                return
            last, kind, length = head[0] & 0x80, head[0] & 15, head[1] & 127
            if length > 125:
                length = int.from_bytes(answer.read(2 if length == 126 else 8), "big")
            if length > 1 << 25:
                raise Problem("The stream is not a video.")
            content = answer.read(length)
            if len(content) < length or kind == 8:
                return
            if kind == 9:
                send(10, content)
            elif kind < 3:
                if kind:
                    message, binary = b"", kind == 2
                message += content
                if last and binary:
                    yield message
                elif last and b'"type":"error"' in message.replace(b" ", b""):
                    raise Problem("The server cannot play this stream.")


def stream_name(id, camera, known):
    """The stream with the smaller picture, which is enough for the display. `None` if go2rtc has none of this camera."""
    def used_for(role):
        for source in (camera.get("ffmpeg") or {}).get("inputs") or []:
            # Frigate often reads a camera from go2rtc, whose name for it is in the address.
            found = RESTREAM.match(source.get("path") or "") if role in (source.get("roles") or []) else None
            if found and (found[1] in ("127.0.0.1", "localhost", "[::1]", "0.0.0.0") or found[2] == "8554") and found[3].rstrip("/") in known:
                return found[3].rstrip("/")
        return None

    # The settings can name streams that do not exist.
    configured = [name for name in ((camera.get("live") or {}).get("streams") or {}).values() if name in known]
    return used_for("detect") or (configured[-1] if configured else None) or used_for("record") or (id if id in known else None)


def label(name):
    """ "front_door" as "Front door"."""
    name = name.replace("_", " ")
    return name[:1].upper() + name[1:]


def words(data):
    names = [name[: -len("-verified")] if name.endswith("-verified") else name for name in (data.get("objects") or []) + (data.get("audio") or [])]
    return ", ".join(dict.fromkeys(label(name) for name in names))


def motion_runs(camera, samples):
    """Joins neighbouring samples with motion into events."""
    runs = []
    for start in sorted(sample["start_time"] for sample in samples if (sample.get("motion") or 0) > 0):
        if runs and start <= runs[-1]["end"] + SCALE:
            runs[-1]["end"] = start + SCALE
        else:
            runs.append({"id": f"{camera}-{start}", "camera": camera, "start": start, "end": start + SCALE, "what": "Motion", "thumb": ""})
    return runs
