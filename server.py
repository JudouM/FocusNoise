import argparse
import ctypes
import hmac
import json
import math
import os
import queue
import secrets
import shutil
import socket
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
DEFAULT_WINDOW_WIDTH = 430
DEFAULT_WINDOW_HEIGHT = 600
MIN_WINDOW_WIDTH = 320
MIN_WINDOW_HEIGHT = 320
_SETTINGS_LOCK = threading.Lock()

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
    "window": None,              # {"x": int, "y": int, "width": int, "height": int, "maximized": bool} | None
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
            self._clients.pop(client_id, None)
            if len(self._clients) == 0 and self._empty_since is None:
                self._empty_since = now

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
                return (now - self._empty_since) > 1.5

            self._empty_since = None
            return False


def normalize_window_state(raw: object) -> dict | None:
    if not isinstance(raw, dict):
        return None
    parsed: dict[str, int] = {}
    for key in ("x", "y", "width", "height"):
        val = raw.get(key)
        if isinstance(val, bool) or not isinstance(val, (int, float)) or not math.isfinite(val):
            return None
        parsed[key] = int(round(val))

    x = parsed["x"]
    y = parsed["y"]
    width = parsed["width"]
    height = parsed["height"]
    if x <= -20000 or y <= -20000 or width < 100 or height < 100 or width > 10000 or height > 10000:
        return None

    return {
        "x": x,
        "y": y,
        "width": max(MIN_WINDOW_WIDTH, width),
        "height": max(MIN_WINDOW_HEIGHT, height),
        "maximized": bool(raw.get("maximized", False)),
    }


def _load_settings_unlocked() -> dict:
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
        merged["window"] = normalize_window_state(merged.get("window"))
        return merged
    except Exception:
        return dict(DEFAULT_SETTINGS)


def load_settings() -> dict:
    with _SETTINGS_LOCK:
        return _load_settings_unlocked()


def save_settings(payload: dict) -> dict:
    with _SETTINGS_LOCK:
        current = _load_settings_unlocked()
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
        if "window" in payload:
            normalized_window = normalize_window_state(payload["window"])
            if normalized_window is not None:
                current["window"] = normalized_window

        tmp_path = SETTINGS_PATH.with_suffix(".json.tmp")
        tmp_path.write_text(json.dumps(current, ensure_ascii=False, indent=2), encoding="utf-8")
        os.replace(tmp_path, SETTINGS_PATH)
        return current


if os.name == "nt":
    from ctypes import wintypes

    class _POINT(ctypes.Structure):
        _fields_ = [("x", wintypes.LONG), ("y", wintypes.LONG)]

    class _RECT(ctypes.Structure):
        _fields_ = [
            ("left", wintypes.LONG),
            ("top", wintypes.LONG),
            ("right", wintypes.LONG),
            ("bottom", wintypes.LONG),
        ]

    class _MONITORINFO(ctypes.Structure):
        _fields_ = [
            ("cbSize", wintypes.DWORD),
            ("rcMonitor", _RECT),
            ("rcWork", _RECT),
            ("dwFlags", wintypes.DWORD),
        ]

    class _WINDOWPLACEMENT(ctypes.Structure):
        _fields_ = [
            ("length", wintypes.UINT),
            ("flags", wintypes.UINT),
            ("showCmd", wintypes.UINT),
            ("ptMinPosition", _POINT),
            ("ptMaxPosition", _POINT),
            ("rcNormalPosition", _RECT),
        ]

    _MONITORENUMPROC = ctypes.WINFUNCTYPE(
        wintypes.BOOL, wintypes.HMONITOR, wintypes.HDC, ctypes.POINTER(_RECT), wintypes.LPARAM
    )
    _WNDENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    _user32 = ctypes.windll.user32
    _user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    _user32.SetProcessDpiAwarenessContext.restype = ctypes.c_void_p
    _user32.SetProcessDPIAware.argtypes = []
    _user32.SetProcessDPIAware.restype = wintypes.BOOL
    _user32.EnumDisplayMonitors.argtypes = [
        wintypes.HDC,
        ctypes.POINTER(_RECT),
        _MONITORENUMPROC,
        wintypes.LPARAM,
    ]
    _user32.EnumDisplayMonitors.restype = wintypes.BOOL
    _user32.GetMonitorInfoW.argtypes = [wintypes.HMONITOR, ctypes.POINTER(_MONITORINFO)]
    _user32.GetMonitorInfoW.restype = wintypes.BOOL
    _user32.MonitorFromWindow.argtypes = [wintypes.HWND, wintypes.DWORD]
    _user32.MonitorFromWindow.restype = wintypes.HMONITOR
    _user32.EnumWindows.argtypes = [_WNDENUMPROC, wintypes.LPARAM]
    _user32.EnumWindows.restype = wintypes.BOOL
    _user32.IsWindow.argtypes = [wintypes.HWND]
    _user32.IsWindow.restype = wintypes.BOOL
    _user32.IsWindowVisible.argtypes = [wintypes.HWND]
    _user32.IsWindowVisible.restype = wintypes.BOOL
    _user32.IsIconic.argtypes = [wintypes.HWND]
    _user32.IsIconic.restype = wintypes.BOOL
    _user32.IsZoomed.argtypes = [wintypes.HWND]
    _user32.IsZoomed.restype = wintypes.BOOL
    _user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    _user32.GetClassNameW.restype = ctypes.c_int
    _user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    _user32.GetWindowTextW.restype = ctypes.c_int
    _user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(_RECT)]
    _user32.GetWindowRect.restype = wintypes.BOOL
    _user32.GetWindowPlacement.argtypes = [wintypes.HWND, ctypes.POINTER(_WINDOWPLACEMENT)]
    _user32.GetWindowPlacement.restype = wintypes.BOOL
    _user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
    _user32.ShowWindow.restype = wintypes.BOOL
    _user32.SetWindowPos.argtypes = [
        wintypes.HWND,
        wintypes.HWND,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.c_int,
        wintypes.UINT,
    ]
    _user32.SetWindowPos.restype = wintypes.BOOL
else:
    _user32 = None

_SW_SHOWMAXIMIZED = 3
_SW_RESTORE = 9
_SWP_NOZORDER = 0x0004
_SWP_NOACTIVATE = 0x0010
_MONITOR_DEFAULTTONEAREST = 2
_MONITORINFOF_PRIMARY = 1


def enable_dpi_awareness() -> None:
    if os.name != "nt" or _user32 is None:
        return
    try:
        if _user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):
            return
    except Exception:
        pass
    try:
        shcore = ctypes.windll.shcore
        shcore.SetProcessDpiAwareness.argtypes = [ctypes.c_int]
        shcore.SetProcessDpiAwareness.restype = ctypes.c_long
        if shcore.SetProcessDpiAwareness(2) == 0:
            return
    except Exception:
        pass
    try:
        _user32.SetProcessDPIAware()
    except Exception:
        pass


def get_monitor_work_areas() -> list[tuple[int, int, int, int, bool]]:
    if os.name != "nt" or _user32 is None:
        return []
    areas: list[tuple[int, int, int, int, bool]] = []
    try:
        def _cb(hmon, _hdc, _lprect, _lparam) -> bool:
            mi = _MONITORINFO()
            mi.cbSize = ctypes.sizeof(_MONITORINFO)
            if _user32.GetMonitorInfoW(hmon, ctypes.byref(mi)):
                r = mi.rcWork
                areas.append((int(r.left), int(r.top), int(r.right), int(r.bottom), bool(mi.dwFlags & _MONITORINFOF_PRIMARY)))
            return True

        _user32.EnumDisplayMonitors(None, None, _MONITORENUMPROC(_cb), 0)
    except Exception:
        return []
    return areas


def clamp_window_rect(rect: dict, work_areas: list[tuple[int, int, int, int, bool]]) -> dict:
    if not work_areas:
        return dict(rect)
    x = int(rect["x"])
    y = int(rect["y"])
    width = int(rect["width"])
    height = int(rect["height"])
    min_overlap_x = min(80, width)
    min_overlap_y = 24
    for left, top, right, bottom, _is_primary in work_areas:
        ix = min(x + width, right) - max(x, left)
        iy = min(y + 40, bottom) - max(y, top)
        if ix >= min_overlap_x and iy >= min_overlap_y:
            return dict(rect)

    primary = next((wa for wa in work_areas if wa[4]), work_areas[0])
    p_left, p_top, p_right, p_bottom, _ = primary
    p_w = max(1, p_right - p_left)
    p_h = max(1, p_bottom - p_top)
    clamped_w = min(width, p_w)
    clamped_h = min(height, p_h)
    clamped_x = min(max(x, p_left), p_right - clamped_w)
    clamped_y = min(max(y, p_top), p_bottom - clamped_h)
    result = dict(rect)
    result.update({"x": clamped_x, "y": clamped_y, "width": clamped_w, "height": clamped_h})
    return result


def _win32_find_window_by_tag(tag: str) -> int | None:
    if os.name != "nt" or _user32 is None or not tag:
        return None
    marker = f"[{tag}]"
    found: list[int] = []
    try:
        def _cb(hwnd, _lparam) -> bool:
            if not _user32.IsWindowVisible(hwnd):
                return True
            cls_buf = ctypes.create_unicode_buffer(64)
            _user32.GetClassNameW(hwnd, cls_buf, len(cls_buf))
            if not cls_buf.value.startswith("Chrome_WidgetWin"):
                return True
            title_buf = ctypes.create_unicode_buffer(512)
            _user32.GetWindowTextW(hwnd, title_buf, len(title_buf))
            if marker in title_buf.value:
                found.append(int(hwnd))
                return False
            return True

        _user32.EnumWindows(_WNDENUMPROC(_cb), 0)
    except Exception:
        return None
    return found[0] if found else None


def _win32_is_window(hwnd: int) -> bool:
    if os.name != "nt" or _user32 is None or not hwnd:
        return False
    try:
        return bool(_user32.IsWindow(hwnd))
    except Exception:
        return False


def _win32_get_window_state(hwnd: int) -> tuple[bool, bool, tuple[int, int, int, int] | None]:
    if os.name != "nt" or _user32 is None or not hwnd:
        return (False, False, None)
    try:
        is_iconic = bool(_user32.IsIconic(hwnd))
        if is_iconic:
            return (True, False, None)
        is_zoomed = bool(_user32.IsZoomed(hwnd))
        if not is_zoomed:
            r = _RECT()
            if _user32.GetWindowRect(hwnd, ctypes.byref(r)):
                return (False, False, (int(r.left), int(r.top), int(r.right - r.left), int(r.bottom - r.top)))
            return (False, False, None)

        wp = _WINDOWPLACEMENT()
        wp.length = ctypes.sizeof(_WINDOWPLACEMENT)
        if not _user32.GetWindowPlacement(hwnd, ctypes.byref(wp)):
            return (False, True, None)
        nr = wp.rcNormalPosition
        dx = 0
        dy = 0
        hmon = _user32.MonitorFromWindow(hwnd, _MONITOR_DEFAULTTONEAREST)
        if hmon:
            mi = _MONITORINFO()
            mi.cbSize = ctypes.sizeof(_MONITORINFO)
            if _user32.GetMonitorInfoW(hmon, ctypes.byref(mi)):
                dx = int(mi.rcWork.left - mi.rcMonitor.left)
                dy = int(mi.rcWork.top - mi.rcMonitor.top)
        return (False, True, (int(nr.left) + dx, int(nr.top) + dy, int(nr.right - nr.left), int(nr.bottom - nr.top)))
    except Exception:
        return (False, False, None)


def _win32_apply_window_state(hwnd: int, state: dict) -> bool:
    if os.name != "nt" or _user32 is None or not hwnd:
        return False
    try:
        clamped = clamp_window_rect(state, get_monitor_work_areas())
        if _user32.IsZoomed(hwnd) or _user32.IsIconic(hwnd):
            _user32.ShowWindow(hwnd, _SW_RESTORE)
        ok = bool(
            _user32.SetWindowPos(
                hwnd,
                None,
                clamped["x"],
                clamped["y"],
                clamped["width"],
                clamped["height"],
                _SWP_NOZORDER | _SWP_NOACTIVATE,
            )
        )
        if clamped.get("maximized"):
            _user32.ShowWindow(hwnd, _SW_SHOWMAXIMIZED)
        return ok
    except Exception:
        return False


class WindowTracker:
    """Finds, restores, monitors, and persists the FocusNoise app window bounds."""

    def __init__(
        self,
        load_fn=load_settings,
        save_fn=save_settings,
        debounce_sec: float = 0.4,
        poll_interval_sec: float = 0.5,
    ) -> None:
        self._load_fn = load_fn
        self._save_fn = save_fn
        self._debounce_sec = debounce_sec
        self._poll_interval_sec = poll_interval_sec
        self._lock = threading.Lock()
        self._stop_event = threading.Event()
        self._thread: threading.Thread | None = None
        self._hwnd: int | None = None
        self._restored_hwnds: set[int] = set()
        self._last_normal_rect: tuple[int, int, int, int] | None = None
        self._latest_state: dict | None = None
        self._saved_state: dict | None = None
        self._last_change_ts = 0.0

    def _capture_locked(self, hwnd: int) -> None:
        is_iconic, is_zoomed, normal_rect = _win32_get_window_state(hwnd)
        if is_iconic:
            return
        candidate: dict | None = None
        if not is_zoomed:
            if normal_rect is None:
                return
            x, y, w, h = normal_rect
            candidate = normalize_window_state({"x": x, "y": y, "width": w, "height": h, "maximized": False})
            if candidate is None:
                return
            self._last_normal_rect = (candidate["x"], candidate["y"], candidate["width"], candidate["height"])
        else:
            rect = self._last_normal_rect or normal_rect
            if rect is None:
                return
            x, y, w, h = rect
            candidate = normalize_window_state({"x": x, "y": y, "width": w, "height": h, "maximized": True})
            if candidate is None:
                return
            if self._last_normal_rect is None:
                self._last_normal_rect = (candidate["x"], candidate["y"], candidate["width"], candidate["height"])

        if candidate != self._latest_state:
            self._latest_state = candidate
            self._last_change_ts = time.monotonic()

    def attach_by_tag(self, tag: str, timeout_sec: float = 1.5) -> bool:
        deadline = time.monotonic() + max(0.0, timeout_sec)
        hwnd: int | None = None
        while True:
            hwnd = _win32_find_window_by_tag(tag)
            if hwnd is not None:
                break
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.05)

        with self._lock:
            self._hwnd = hwnd
            if hwnd not in self._restored_hwnds:
                saved = normalize_window_state(self._load_fn().get("window"))
                if saved is not None:
                    _win32_apply_window_state(hwnd, saved)
                    self._last_normal_rect = (saved["x"], saved["y"], saved["width"], saved["height"])
                    self._saved_state = dict(saved)
                    self._latest_state = dict(saved)
                    self._last_change_ts = time.monotonic()
                else:
                    self._capture_locked(hwnd)
                self._restored_hwnds.add(hwnd)
        return True

    def _save_state(self, state: dict) -> None:
        self._save_fn({"window": dict(state)})
        with self._lock:
            self._saved_state = dict(state)

    def poll_once(self) -> None:
        to_save: dict | None = None
        with self._lock:
            hwnd = self._hwnd
            if hwnd is None:
                return
            if not _win32_is_window(hwnd):
                self._hwnd = None
                if self._latest_state is not None and self._latest_state != self._saved_state:
                    to_save = dict(self._latest_state)
            else:
                self._capture_locked(hwnd)
                if (
                    self._latest_state is not None
                    and self._latest_state != self._saved_state
                    and (time.monotonic() - self._last_change_ts) >= self._debounce_sec
                ):
                    to_save = dict(self._latest_state)

        if to_save is not None:
            self._save_state(to_save)

    def capture_and_flush(self) -> None:
        to_save: dict | None = None
        with self._lock:
            hwnd = self._hwnd
            if hwnd is not None:
                if _win32_is_window(hwnd):
                    self._capture_locked(hwnd)
                else:
                    self._hwnd = None
            if self._latest_state is not None and self._latest_state != self._saved_state:
                to_save = dict(self._latest_state)

        if to_save is not None:
            self._save_state(to_save)

    def start_monitoring(self) -> None:
        if os.name != "nt" or self._thread is not None:
            return
        self._stop_event.clear()

        def _loop() -> None:
            while not self._stop_event.wait(self._poll_interval_sec):
                try:
                    self.poll_once()
                except Exception:
                    pass

        self._thread = threading.Thread(target=_loop, daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop_event.set()
        if self._thread is not None:
            self._thread.join(timeout=1.0)
            self._thread = None
        try:
            self.capture_and_flush()
        except Exception:
            pass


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


class _ReusableFocusNoiseHTTPServer(FocusNoiseHTTPServer):
    allow_reuse_address = True


def _is_port_listening(host: str, port: int, timeout: float = 0.15) -> bool:
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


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


def make_handler(
    tracker: ClientTracker,
    broker: EventBroker,
    token: str,
    window_tracker: WindowTracker | None = None,
):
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

            if path == "/api/window/register":
                tag = body.get("tag")
                if not isinstance(tag, str) or not (1 <= len(tag) <= 64) or not all(c.isalnum() or c in "-_" for c in tag):
                    self._send_json(HTTPStatus.BAD_REQUEST, {"ok": False, "error": "Invalid tag"})
                    return
                attached = window_tracker.attach_by_tag(tag) if window_tracker is not None else False
                self._send_json(HTTPStatus.OK, {"ok": True, "attached": attached})
                return

            if path == "/api/shutdown":
                if window_tracker is not None:
                    window_tracker.capture_and_flush()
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


def launch_app_window(url: str, window_state: dict | None = None) -> None:
    normalized = normalize_window_state(window_state)
    if normalized is not None:
        clamped = clamp_window_rect(normalized, get_monitor_work_areas())
        app_args = [
            f"--app={url}",
            f"--window-size={clamped['width']},{clamped['height']}",
            f"--window-position={clamped['x']},{clamped['y']}",
        ]
    else:
        app_args = [
            f"--app={url}",
            f"--window-size={DEFAULT_WINDOW_WIDTH},{DEFAULT_WINDOW_HEIGHT}",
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
        if not _is_port_listening("127.0.0.1", DEFAULT_PORT):
            try:
                return _ReusableFocusNoiseHTTPServer(("127.0.0.1", DEFAULT_PORT), handler)
            except OSError:
                pass
        return FocusNoiseHTTPServer(("127.0.0.1", 0), handler)


def main() -> None:
    enable_dpi_awareness()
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
    window_tracker = WindowTracker()
    token = secrets.token_hex(24)
    handler = make_handler(tracker, broker, token, window_tracker)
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
        window_tracker.start_monitoring()
        initial_window = load_settings().get("window")
        threading.Timer(0.15, launch_app_window, args=(url, initial_window)).start()

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        window_tracker.stop()
        broker.close()
        cleanup_remote_info(token)
        server.server_close()


if __name__ == "__main__":
    main()
