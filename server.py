import argparse
import hmac
import json
import os
import queue
import secrets
import shutil
import subprocess
import threading
import time
import urllib.parse
import webbrowser
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

APP_DIR = Path(__file__).resolve().parent
WEB_DIR = APP_DIR / "web"
SETTINGS_PATH = APP_DIR / "settings.json"
REMOTE_INFO_PATH = APP_DIR / "remote.json"
DEFAULT_PORT = 47821

STATIC_FILES = {
    "/": ("index.html", "text/html; charset=utf-8"),
    "/index.html": ("index.html", "text/html; charset=utf-8"),
    "/style.css": ("style.css", "text/css; charset=utf-8"),
    "/app.js": ("app.js", "application/javascript; charset=utf-8"),
    "/noise-worklet.js": ("noise-worklet.js", "application/javascript; charset=utf-8"),
}

DEFAULT_SETTINGS = {
    "preset": "brown",           # "brown" | "pink" | "warm" | "rain"
    "volume": 0.45,
    "toneHz": 6500,
    "timerMinutes": 0,           # 0 = off
    "fadeOutOnTimer": True,
}


class ClientTracker:
    """Tracks active UI clients via heartbeats so the local server shuts down cleanly."""

    def __init__(self, startup_grace_sec: float = 30.0, heartbeat_timeout_sec: float = 15.0) -> None:
        self._lock = threading.Lock()
        self._clients: dict[str, float] = {}
        self._had_client = False
        self._start_time = time.monotonic()
        self._startup_grace_sec = startup_grace_sec
        self._heartbeat_timeout_sec = heartbeat_timeout_sec
        self._empty_since: float | None = None

    def ping(self, client_id: str) -> None:
        if not client_id:
            return
        now = time.monotonic()
        with self._lock:
            self._clients[client_id] = now
            self._had_client = True
            self._empty_since = None

    def mark_closing(self, client_id: str) -> None:
        if not client_id:
            return
        now = time.monotonic()
        with self._lock:
            if client_id in self._clients:
                self._clients[client_id] = now - (self._heartbeat_timeout_sec - 3.0)

    def should_shutdown(self) -> bool:
        now = time.monotonic()
        with self._lock:
            expired = [
                cid
                for cid, ts in self._clients.items()
                if (now - ts) > self._heartbeat_timeout_sec
            ]
            for cid in expired:
                del self._clients[cid]

            if not self._had_client:
                return (now - self._start_time) > self._startup_grace_sec

            if len(self._clients) == 0:
                if self._empty_since is None:
                    self._empty_since = now
                    return False
                return (now - self._empty_since) > 2.5

            self._empty_since = None
            return False


def load_settings() -> dict:
    if not SETTINGS_PATH.exists():
        return dict(DEFAULT_SETTINGS)
    try:
        data = json.loads(SETTINGS_PATH.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            return dict(DEFAULT_SETTINGS)
        merged = dict(DEFAULT_SETTINGS)
        for k, v in data.items():
            if k in DEFAULT_SETTINGS:
                merged[k] = v
        return merged
    except Exception:
        return dict(DEFAULT_SETTINGS)


def save_settings(payload: dict) -> dict:
    current = load_settings()
    if "preset" in payload and payload["preset"] in ("brown", "pink", "warm", "rain"):
        current["preset"] = payload["preset"]
    if "volume" in payload and isinstance(payload["volume"], (int, float)):
        current["volume"] = max(0.0, min(1.0, float(payload["volume"])))
    if "toneHz" in payload and isinstance(payload["toneHz"], (int, float)):
        current["toneHz"] = max(400.0, min(16000.0, float(payload["toneHz"])))
    if "timerMinutes" in payload and isinstance(payload["timerMinutes"], (int, float)):
        current["timerMinutes"] = max(0, min(240, int(payload["timerMinutes"])))
    if "fadeOutOnTimer" in payload and isinstance(payload["fadeOutOnTimer"], bool):
        current["fadeOutOnTimer"] = payload["fadeOutOnTimer"]

    tmp_path = SETTINGS_PATH.with_suffix(".json.tmp")
    tmp_path.write_text(json.dumps(current, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp_path, SETTINGS_PATH)
    return current


def normalize_command_action(raw: object) -> str | None:
    if not isinstance(raw, str):
        return None
    cleaned = raw.strip().lstrip("-/").lower()
    if cleaned in ("play/pause", "play-pause", "playpause", "toggle"):
        return "play-pause"
    return None


class EventBroker:
    """Broadcasts server-sent events to connected UI clients."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._subscribers: set[queue.Queue] = set()
        self._closed = threading.Event()

    def subscribe(self) -> queue.Queue:
        q: queue.Queue = queue.Queue()
        with self._lock:
            if self._closed.is_set():
                q.put(None)
                return q
            self._subscribers.add(q)
        return q

    def unsubscribe(self, q: queue.Queue) -> None:
        with self._lock:
            self._subscribers.discard(q)

    def broadcast(self, event_name: str, data: dict) -> int:
        with self._lock:
            if self._closed.is_set():
                return 0
            subscribers = list(self._subscribers)
        for q in subscribers:
            q.put((event_name, data))
        return len(subscribers)

    def close(self) -> None:
        with self._lock:
            self._closed.set()
            subscribers = list(self._subscribers)
            self._subscribers.clear()
        for q in subscribers:
            q.put(None)

    def is_closed(self) -> bool:
        return self._closed.is_set()


class FocusNoiseHTTPServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = os.name != "nt"


def write_remote_info(port: int, token: str) -> None:
    payload = {
        "port": port,
        "token": token,
        "pid": os.getpid(),
    }
    tmp_path = REMOTE_INFO_PATH.with_suffix(".json.tmp")
    tmp_path.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
    os.replace(tmp_path, REMOTE_INFO_PATH)


def cleanup_remote_info(token: str) -> None:
    try:
        if not REMOTE_INFO_PATH.exists():
            return
        data = json.loads(REMOTE_INFO_PATH.read_text(encoding="utf-8"))
        if isinstance(data, dict) and data.get("pid") == os.getpid() and data.get("token") == token:
            REMOTE_INFO_PATH.unlink(missing_ok=True)
    except Exception:
        pass


def make_handler(tracker: ClientTracker, broker: EventBroker, token: str):
    class FocusNoiseHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args) -> None:
            return

        def _send_json(self, status: int, data: object) -> None:
            body = json.dumps(data, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def _read_json_body(self) -> dict:
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                return {}
            if length <= 0 or length > 65536:
                return {}
            raw = self.rfile.read(length)
            try:
                data = json.loads(raw.decode("utf-8"))
                return data if isinstance(data, dict) else {}
            except Exception:
                return {}

        def do_GET(self) -> None:
            path = urllib.parse.urlparse(self.path).path

            if path in STATIC_FILES:
                rel_name, mime = STATIC_FILES[path]
                file_path = WEB_DIR / rel_name
                if not file_path.is_file():
                    self.send_error(HTTPStatus.NOT_FOUND)
                    return
                content = file_path.read_bytes()
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", mime)
                self.send_header("Content-Length", str(len(content)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(content)
                return

            if path == "/api/settings":
                self._send_json(HTTPStatus.OK, load_settings())
                return

            if path == "/api/health":
                self._send_json(HTTPStatus.OK, {"ok": True})
                return

            if path == "/api/events":
                self.close_connection = True
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", "text/event-stream; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Connection", "close")
                self.send_header("X-Accel-Buffering", "no")
                self.end_headers()

                q = broker.subscribe()
                try:
                    self.wfile.write(b": connected\n\n")
                    self.wfile.flush()
                    while not broker.is_closed():
                        try:
                            item = q.get(timeout=15.0)
                        except queue.Empty:
                            if broker.is_closed():
                                break
                            self.wfile.write(b": keepalive\n\n")
                            self.wfile.flush()
                            continue

                        if item is None:
                            break
                        event_name, payload = item
                        msg = (
                            f"event: {event_name}\n"
                            f"data: {json.dumps(payload, ensure_ascii=False)}\n\n"
                        ).encode("utf-8")
                        self.wfile.write(msg)
                        self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
                    pass
                finally:
                    broker.unsubscribe(q)
                return

            self.send_error(HTTPStatus.NOT_FOUND)

        def do_POST(self) -> None:
            path = urllib.parse.urlparse(self.path).path
            body = self._read_json_body()

            if path == "/api/settings":
                saved = save_settings(body)
                self._send_json(HTTPStatus.OK, saved)
                return

            if path == "/api/heartbeat":
                tracker.ping(str(body.get("clientId", "")))
                self._send_json(HTTPStatus.OK, {"ok": True})
                return

            if path == "/api/shutdown":
                tracker.mark_closing(str(body.get("clientId", "")))
                self._send_json(HTTPStatus.OK, {"ok": True})
                return

            if path == "/api/command":
                if self.headers.get("Origin") is not None:
                    self._send_json(HTTPStatus.FORBIDDEN, {"ok": False, "error": "Origin header forbidden"})
                    return
                req_token = self.headers.get("X-FocusNoise-Token") or ""
                if not hmac.compare_digest(req_token, token):
                    self._send_json(HTTPStatus.UNAUTHORIZED, {"ok": False, "error": "Unauthorized"})
                    return
                action = normalize_command_action(body.get("action"))
                if action is None:
                    self._send_json(HTTPStatus.BAD_REQUEST, {"ok": False, "error": "Unknown or missing action"})
                    return
                clients = broker.broadcast("command", {"action": action})
                self._send_json(HTTPStatus.OK, {"ok": True, "action": action, "clients": clients})
                return

            self.send_error(HTTPStatus.NOT_FOUND)

    return FocusNoiseHandler


def launch_app_window(url: str) -> None:
    app_args = [
        f"--app={url}",
        "--window-size=430,600",
    ]

    candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ]
    for exe in candidates:
        if os.path.isfile(exe):
            subprocess.Popen(
                [exe, *app_args],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            return

    for cmd in ("msedge", "chrome"):
        found = shutil.which(cmd)
        if found:
            subprocess.Popen(
                [found, *app_args],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            return

    webbrowser.open(url)


def create_server(requested_port: int | None, handler) -> FocusNoiseHTTPServer:
    if requested_port is not None:
        return FocusNoiseHTTPServer(("127.0.0.1", requested_port), handler)
    try:
        return FocusNoiseHTTPServer(("127.0.0.1", DEFAULT_PORT), handler)
    except OSError:
        return FocusNoiseHTTPServer(("127.0.0.1", 0), handler)


def main() -> None:
    parser = argparse.ArgumentParser(description="FocusNoise local infinite noise server")
    parser.add_argument(
        "--port",
        type=int,
        default=None,
        help="Port to bind (default: 47821, fallback to auto; 0 = auto)",
    )
    parser.add_argument("--no-browser", action="store_true", help="Do not launch browser window")
    parser.add_argument("--stay-alive", action="store_true", help="Do not auto-exit on idle")
    args = parser.parse_args()

    tracker = ClientTracker()
    broker = EventBroker()
    token = secrets.token_hex(24)
    handler = make_handler(tracker, broker, token)
    server = create_server(args.port, handler)
    actual_port = server.server_address[1]
    write_remote_info(actual_port, token)
    url = f"http://127.0.0.1:{actual_port}/"

    print(f"FocusNoise serving at {url}", flush=True)

    if not args.stay_alive:
        def watchdog() -> None:
            while True:
                time.sleep(1.0)
                if tracker.should_shutdown():
                    broker.close()
                    server.shutdown()
                    break

        threading.Thread(target=watchdog, daemon=True).start()

    if not args.no_browser:
        threading.Timer(0.15, launch_app_window, args=(url,)).start()

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        broker.close()
        cleanup_remote_info(token)
        server.server_close()


if __name__ == "__main__":
    main()
