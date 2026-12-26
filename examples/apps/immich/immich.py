"""What the photo frame needs of Immich's API (https://api.immich.app), for version 2 and newer."""

import http.client
import json
import random
import urllib.error
import urllib.parse
import urllib.request

TIMEOUT = 20
"""Seconds"""
BATCH = 1000
"""The most that Immich returns at once."""
MAX_PICTURE = 32 * 1024 * 1024
PICTURES = {b"\xff\xd8\xff": ".jpg", b"\x89PNG": ".png", b"RIFF": ".webp"}
"""The beginnings of the files that the display can read."""


class Failed(Exception):
    """In words for the screen."""


class LoggedOut(Failed):
    """Immich does not accept the token or the key any more."""


class Refused(Failed):
    """Immich does not want to do this. It also says so about photos that are gone."""


class Missing(Failed):
    """There is no such photo or album, or no picture of it."""


class _Stay(urllib.request.HTTPRedirectHandler):
    """Never follows a redirect, which would take the token to another server."""

    def redirect_request(self, *_):
        return None


_direct = urllib.request.build_opener(_Stay)


def _reason(error):
    reason = getattr(error, "reason", None) or error
    return "It took too long" if isinstance(reason, TimeoutError) else str(reason)


def find(address):
    """The whole address of the server that someone means, such as "https://photos.example.com"."""
    address = address.strip().rstrip("/")
    if address.endswith("/api"):
        address = address[: -len("/api")]
    if not address:
        raise Failed("Enter the address of the server.")
    problem = ""
    for start in [address] if "://" in address else ["https://" + address, "http://" + address]:
        if not start.startswith(("http://", "https://")):
            raise Failed("The address has to start with http:// or https://.")
        try:
            # This one may be redirected, as it carries no secrets.
            with urllib.request.urlopen(start + "/api/server/ping", timeout=TIMEOUT) as answer:
                if json.loads(answer.read(1000)).get("res") == "pong":
                    return answer.geturl()[: -len("/api/server/ping")]
        except (OSError, ValueError, AttributeError, http.client.HTTPException) as error:
            problem = f" ({_reason(error)})"
    raise Failed(f"There is no Immich server at {address}{problem}.")


class Client:
    def __init__(self, server, secret, is_key):
        self.server, self.secret, self.is_key = server, secret, is_key
        self._version = None

    def _open(self, path, body=None, method=None):
        headers = {"Accept": "*/*", "User-Agent": "Rosebush photo frame"}
        if self.secret:
            headers.update({"x-api-key": self.secret} if self.is_key else {"Authorization": "Bearer " + self.secret})
        if body is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(body).encode()
        try:
            return _direct.open(urllib.request.Request(self.server + "/api" + path, body, headers, method=method), timeout=TIMEOUT)
        except urllib.error.HTTPError as error:
            with error:
                try:
                    message = json.loads(error.read(10_000))["message"]
                    message = "; ".join(map(str, message)) if isinstance(message, list) else str(message)
                except (OSError, ValueError, KeyError, TypeError, http.client.HTTPException):
                    message = error.reason
            kind = {400: Refused, 401: LoggedOut, 404: Missing}.get(error.code, Failed)
            raise kind(f"Immich says: {message} ({error.code})") from None
        except (OSError, ValueError, http.client.HTTPException) as error:
            raise Failed(f"Immich does not answer: {_reason(error)}") from None

    def _ask(self, path, body=None, method=None):
        with self._open(path, body, method) as answer:
            try:
                return json.loads(answer.read() or b"null")
            except (OSError, ValueError, http.client.HTTPException) as error:
                raise Failed(f"Immich's answer makes no sense: {_reason(error)}") from None

    def version(self):
        """Such as (4, 0)."""
        if self._version is None:
            version = self._ask("/server/version")
            self._version = (version["major"], version["minor"])
        return self._version

    def log_out(self):
        """Ends the session. A key stays valid until someone deletes it in Immich."""
        if not self.is_key:
            self._ask("/auth/logout", method="POST")

    def albums(self):
        """All albums that this person can see, as (id, name, number of photos and videos)."""
        found = self._ask("/albums")
        if self.version() < (3, 0):
            # Up to then, the first list has only the person's own.
            found += self._ask("/albums?shared=true")
        albums = {album["id"]: (album["id"], album["albumName"] or "Untitled", album["assetCount"]) for album in found}
        return sorted(albums.values(), key=lambda album: album[1].lower())

    def pick(self, album, videos):
        """Up to `BATCH` photos by chance as a list of ids, from an album or from everything. With `videos`, those as well."""
        kinds = ["IMAGE", "VIDEO"] if videos else ["IMAGE"]
        if album and self.version() < (3, 0):
            # The search would leave out what others have put into a shared album.
            found = self._ask("/albums/" + urllib.parse.quote(album, safe=""))["assets"]
        elif self.version() < (3, 2):
            wanted = {"size": BATCH, "visibility": "timeline"}
            if album:
                wanted["albumIds"] = [album]
            if not videos:
                wanted["type"] = "IMAGE"
            found = self._ask("/search/random", wanted)
        else:
            chosen = {"type": {"in": kinds}, "visibility": {"in": ["timeline", "archive"] if album else ["timeline"]}}
            if album:
                chosen["albumIds"] = {"any": [album]}
            found = self._ask("/search/random", {"size": BATCH, "filter": chosen})
        photos = [photo["id"] for photo in found if photo["type"] in kinds and not photo.get("isTrashed")]
        random.shuffle(photos)
        return photos

    def picture(self, photo):
        """The preview of a photo, or a frame of a video, as (contents, ending of the file)."""
        try:
            with self._open(f"/assets/{urllib.parse.quote(photo, safe='')}/thumbnail?size=preview") as answer:
                contents = answer.read(MAX_PICTURE)
        except Refused as error:
            raise Missing(str(error)) from None
        except (OSError, http.client.HTTPException) as error:
            raise Failed(f"Immich does not answer: {_reason(error)}") from None
        ending = next((ending for start, ending in PICTURES.items() if contents.startswith(start)), None)
        if not ending:
            raise Missing("The display cannot read this picture")
        return contents, ending


def log_in(server, email="", password="", key=""):
    """Returns a client and the person's name. With a `key`, nothing else is needed."""
    server = find(server)
    try:
        if key:
            client = Client(server, key.strip(), True)
            try:
                person = client._ask("/users/me")
            except LoggedOut:
                raise
            except Failed:
                # A key can be limited to photos. Then only they can tell whether it is right.
                client._ask("/search/random", {"size": 1})
                person = {}
        else:
            person = Client(server, "", False)._ask("/auth/login", {"email": email.strip(), "password": password})
            client = Client(server, person["accessToken"], False)
    except LoggedOut:
        raise Failed("Immich does not know this key." if key else "The email address or the password is wrong.") from None
    return client, person.get("name") or person.get("email") or person.get("userEmail") or "API key"


class Playlist:
    """Photos in random order. None comes again before nearly all others had their turn."""

    KEEP = 100
    """How far back someone can go."""

    def __init__(self, client, album, videos):
        self._client, self._album, self._videos = client, album, videos
        self._photos = []
        self._at = -1
        self._seen = set()

    def peek(self, step=1):
        """The photo after this one, or before it with -1. `None` if there is none."""
        if self._at + step >= len(self._photos):
            self._fill()
        place = self._at + step
        return self._photos[place] if 0 <= place < len(self._photos) else None

    def move(self, step=1):
        if self.peek(step) is not None:
            self._at += step

    def drop(self, step=1):
        """Forgets the photo that `peek` returned, because it cannot be shown."""
        place = self._at + step
        del self._photos[place]
        if step < 0:
            self._at -= 1

    def _fill(self):
        found = self._client.pick(self._album, self._videos)
        fresh = [photo for photo in found if photo not in self._seen]
        # Finding the very last ones of a big library by chance would take for ever.
        if len(fresh) <= len(found) // 50:
            self._seen.clear()
            fresh = found
            if len(fresh) > 1 and self._photos and fresh[0] == self._photos[-1]:
                fresh.append(fresh.pop(0))
        self._seen.update(fresh)
        gone = max(0, self._at - self.KEEP)
        self._photos = self._photos[gone:] + fresh
        self._at -= gone
