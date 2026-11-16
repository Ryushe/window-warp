"""Exercise workspace gestures against the owned nested KWin and real app."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.error
import urllib.request

from wayland_input import Input

binary, driver_binary, output = (str(Path(value).resolve()) for value in sys.argv[1:4])
output = Path(output)
output.mkdir(parents=True, exist_ok=True)
if os.environ.get("WAYLAND_DISPLAY") != "warp-test":
    raise RuntimeError("This fixture requires the isolated nested compositor")
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
url = f"http://127.0.0.1:{port}"
session = None
checks = []


def request(method, path, value=None):
    data = json.dumps(value).encode() if value is not None else None
    req = urllib.request.Request(url + path, data=data, method=method, headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=30) as response:
            result = json.load(response)
    except urllib.error.HTTPError as error:
        body = error.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"WebDriver {method} {path} returned {error.code}: {body}") from error
    return result.get("value", result)


def evaluate(source):
    return request("POST", f"/session/{session}/execute/sync", {"script": source, "args": []})


def invoke(command, args=None):
    result = request("POST", f"/session/{session}/execute/async", {
        "script": "const done=arguments[arguments.length-1]; window.__TAURI__.core.invoke(arguments[0],arguments[1]).then(result=>done({result}),error=>done({error:String(error)}));",
        "args": [command, args or {}],
    })
    if "error" in result:
        raise RuntimeError(f"{command}: {result['error']}")
    return result["result"]


def visible(label):
    value = request("POST", f"/session/{session}/execute/async", {
        "script": "const done=arguments[arguments.length-1]; window.__TAURI__.window.getAllWindows().then(ws=>ws.find(w=>w.label===arguments[0]).isVisible()).then(result=>done({result}),error=>done({error:String(error)}));",
        "args": [label],
    })
    if "error" in value:
        raise RuntimeError(f"Cannot inspect {label}: {value['error']}")
    return value["result"]


def wait(read, description, timeout=25):
    deadline = time.monotonic() + timeout
    value = None
    while time.monotonic() < deadline:
        value = read()
        if value:
            return value
        time.sleep(.05)
    raise AssertionError(f"Timed out waiting for {description}: {value}")


def switch(handle):
    request("POST", f"/session/{session}/window", {"handle": handle})


def find_window(page):
    for handle in request("GET", f"/session/{session}/window/handles"):
        switch(handle)
        if page in request("GET", f"/session/{session}/url"):
            return handle
    return None


with tempfile.TemporaryDirectory(prefix="warp-workspace-gestures-") as temporary, (output / "workspace-gestures.log").open("w") as log:
    environment = os.environ.copy()
    environment.update({"TAURI_WEBVIEW_AUTOMATION": "true", "TAURI_AUTOMATION": "true", "GDK_BACKEND": "wayland",
                        "XDG_CONFIG_HOME": temporary + "/config", "XDG_DATA_HOME": temporary + "/data", "XDG_CACHE_HOME": temporary + "/cache"})
    if "--wayland-debug" in sys.argv[4:]:
        environment["WAYLAND_DEBUG"] = "client"
    driver = subprocess.Popen([driver_binary, f"--port={port}", "--host=127.0.0.1"], env=environment, stdout=log, stderr=log, start_new_session=True)
    fixture = None
    app_pid = None
    report = {"passed": False, "checks": checks}
    step = "start WebDriver and configure shortcuts"
    try:
        def ready():
            try:
                return request("GET", "/status")
            except (OSError, ValueError):
                return None

        wait(ready, "WebKit driver")
        session = request("POST", "/session", {"capabilities": {"alwaysMatch": {"webkitgtk:browserOptions": {"binary": binary, "args": []}}}})["sessionId"]
        wait(lambda: evaluate("return !!document.querySelector('#toggle') && !document.querySelector('#toggle').disabled"), "editor")
        main = request("GET", f"/session/{session}/window")
        if invoke("get_status")["enabled"]:
            invoke("set_enabled", {"enabled": False})
        config = invoke("get_config")
        config["settings"].update(holdDelayMs=500, holdTileEnabled=False)
        config["bindings"] = [
            {"label": "Open workspace", "shortcut": "Ctrl+Alt+Shift+J", "action": "open-workspaces", "enabled": True},
            {"label": "Sync workspace or browser", "shortcut": "Ctrl+Alt+Shift+K", "action": "sync-gesture", "enabled": True},
            {"label": "Pause", "shortcut": "Ctrl+Alt+Shift+P", "action": "toggle-pause", "enabled": True},
        ]
        invoke("save_config", {"config": config})
        invoke("set_enabled", {"enabled": True})
        app_pid = int(subprocess.check_output(["qdbus", "org.freedesktop.DBus", "/org/freedesktop/DBus",
            "org.freedesktop.DBus.GetConnectionUnixProcessID", "com.windowwarp.Control"], text=True).strip())
        report["appPid"] = app_pid
        step = "capture and move the owned workspace fixture"
        fixture = subprocess.Popen([sys.executable, str(Path(__file__).with_name("live.py")), "--workspace-single"], env=environment, stdout=log, stderr=log)
        owned = wait(lambda: next((w for w in invoke("get_windows") if w["pid"] == fixture.pid), None), "owned window")
        profile = invoke("capture_workspace", {"name": "Favorite fixture"})["profile"]
        profile.update(id="favorite-fixture", name="Favorite fixture")
        profile["items"] = [item for item in profile["items"] if item["window"]["pid"] == fixture.pid]
        assert len(profile["items"]) == 1, profile
        original_rect = profile["items"][0]["window"]["rect"].copy()
        moved = json.loads(json.dumps(profile))
        moved.update(id="moved-fixture", name="Moved fixture")
        moved["items"][0]["window"]["rect"]["x"] += 140
        invoke("save_workspaces", {"store": {"version": 1, "profiles": [profile, moved]}})
        moved_result = invoke("restore_workspace", {"id": "moved-fixture"})
        assert moved_result[0]["restored"], moved_result
        moved_rect = moved["items"][0]["window"]["rect"]
        wait(lambda: next((w for w in invoke("get_windows") if w["pid"] == fixture.pid and w["rect"] == moved_rect), None), "moved owned fixture")

        with Input() as keys:
            def chord(code):
                for key in (29, 56, 42, code):  # Ctrl+Alt+Shift + J or K
                    keys.key(key, True)

            def tap(code):
                chord(code)
                time.sleep(.07)
                keys.release()

            step = "tap opens and closes the workspace launcher"
            tap(36)  # Workspace list on a short press.
            wait(lambda: visible("workspace-launcher"), "workspace launcher after tap")
            launcher = wait(lambda: find_window("workspace-launcher.html"), "launcher WebView")
            wait(lambda: evaluate("return document.querySelectorAll('#launcher-list [data-action=open]').length === 2"), "workspace rows")
            evaluate("document.querySelector('#launcher-close').click(); return true")
            switch(main)
            wait(lambda: not visible("workspace-launcher"), "launcher close")
            checks.append("native tap opens the searchable workspace list")

            step = "hold without favorites defers launcher until release"
            chord(36)
            time.sleep(.7)
            assert not visible("workspace-launcher"), "Empty-favorites hold must wait for release"
            keys.release()
            wait(lambda: visible("workspace-launcher"), "empty-favorites fallback after release")
            step = "save a favorite in the launcher"
            switch(launcher)
            wait(lambda: evaluate("return !document.querySelector('#launcher-list').getAttribute('aria-busy').includes('true')"), "launcher refresh")
            evaluate("document.querySelector('[data-action=favorite][data-id=\"favorite-fixture\"]').click(); return true")
            wait(lambda: invoke("workspace_launcher_data")["favorites"] == ["favorite-fixture"], "favorite persisted")
            evaluate("document.querySelector('#launcher-close').click(); return true")
            switch(main)
            wait(lambda: not visible("workspace-launcher"), "launcher close after favoriting")
            checks.append("hold with no favorites falls back on release; the favorite control persists")

            step = "verify radial geometry follows the pointer on each output"
            monitors = invoke("get_monitors")
            assert len(monitors) >= 2, monitors
            def probe():
                return json.loads(subprocess.check_output([
                    sys.executable, str(Path(__file__).with_name("pointer_probe.py")), "--radial"
                ], text=True))
            for monitor in monitors[:2]:
                area = monitor["geometry"]
                x = area["x"] + round(area["width"] * .3)
                y = area["y"] + round(area["height"] * .35)
                # KWin can resist a single absolute movement across an output
                # edge. Repeating it advances through that compositor barrier.
                for _ in range(16):
                    keys.pointer(x, y)
                assert probe()["pointer"] == {"x": x, "y": y}, "The owned fake pointer did not reach the target"
                chord(36)
                wait(lambda: invoke("radial_view"), "favorite radial on output")
                expected = {"x": x - 130, "y": y - 130, "width": 260, "height": 260}
                def settled():
                    frame = probe()["frame"]
                    return frame if frame and all(abs(frame[key] - expected[key]) <= 1 for key in expected) else None
                wait(settled, f"radial below pointer on output {monitor['name']}")
                time.sleep(.2)
                assert settled(), f"KWin later moved the radial away from {expected}"
                keys.release()
                wait(lambda: invoke("radial_view") is None, "unselected radial closes")
            checks.append("favorite radial stays under the off-center pointer on both KWin outputs")

            step = "hold selects and restores a favorite workspace"
            keys.pointer(640, 360)
            chord(36)
            view = wait(lambda: invoke("radial_view"), "favorite radial")
            assert view["labels"] == ["Favorite fixture"], view
            keys.pointer(640, 280)
            wait(lambda: (v if (v := invoke("radial_view")) and v["selected"] == 0 else None), "radial selection")
            assert next(w for w in invoke("get_windows") if w["pid"] == fixture.pid)["rect"] == moved_rect
            keys.release()
            wait(lambda: invoke("radial_view") is None, "radial closes")
            wait(lambda: next((w for w in invoke("get_windows") if w["pid"] == fixture.pid and w["rect"] == original_rect), None), "selected workspace restores on release")
            checks.append("holding opens favorite radial and restores the selected workspace on release")

            step = "single press opens workspace capture review"
            tap(37)
            wait(lambda: evaluate("return !document.querySelector('#workspace-hotkey-choice').hidden"), "single-press workspace capture review")
            wait(lambda: (notice if (notice := invoke("current_sync_notice")) and notice["phase"] == "review" else None), "workspace review notice")
            wait(lambda: visible("sync-status"), "visible workspace review notice")
            status_frame = json.loads(subprocess.check_output([
                sys.executable, str(Path(__file__).with_name("pointer_probe.py")), "--sync-status"
            ], text=True))
            frame = status_frame["frame"]
            assert frame and 250 <= frame["width"] <= 600 and 50 <= frame["height"] <= 200, status_frame
            assert not status_frame["focused"], "The sync notice must not steal focus"
            report["syncNoticeFrame"] = frame
            checks.append("workspace review shows a compact non-focusing sync notice")
            evaluate("document.querySelector('#workspace-hotkey-cancel').click(); document.querySelector('#show-shortcuts').click(); return true")
            wait(lambda: evaluate("return document.querySelector('#workspace-hotkey-choice').hidden"), "capture review closes")
            step = "double press opens browser sync after second release"
            tap(37)
            time.sleep(.08)
            chord(37)
            time.sleep(.5)
            assert evaluate("return document.querySelector('#workspaces-page').hidden"), "Double press must wait for its second release"
            keys.release()
            wait(lambda: evaluate("return !document.querySelector('#workspaces-page').hidden && !document.querySelector('#workspace-library').hidden && document.activeElement?.id === 'saved-browsers-heading'"), "double-press browser sync")
            wait(lambda: (notice if (notice := invoke("current_sync_notice")) and notice["phase"] in ("review", "error") else None), "browser sync result notice")
            wait(lambda: visible("sync-status"), "visible browser sync result")
            checks.append("single sync opens workspace review; double sync waits for release and opens browser sync")

            step = "pause cancels a pending sync press"
            evaluate("document.querySelector('#show-shortcuts').click(); return true")
            tap(37)
            tap(25)
            wait(lambda: not invoke("get_status")["enabled"], "pause after first sync press")
            time.sleep(.45)
            assert evaluate("return document.querySelector('#workspaces-page').hidden"), "Pausing must cancel the pending single press"
            checks.append("pausing cancels a pending sync gesture")

            step = "recording cancels a held sync press"
            invoke("set_enabled", {"enabled": True})
            chord(37)
            invoke("start_shortcut_recording", {"popup": False})
            keys.release()
            time.sleep(.45)
            invoke("stop_shortcut_recording")
            assert evaluate("return document.querySelector('#workspaces-page').hidden"), "Recording must cancel the held sync gesture"
            checks.append("starting shortcut recording cancels a held sync gesture")
        report["passed"] = True
    except Exception as error:
        report["step"] = step
        report["error"] = repr(error)
        report["traceback"] = traceback.format_exc()
        report["appProcessAliveAtFailure"] = bool(app_pid and Path(f"/proc/{app_pid}").exists())
        report["driverExitCodeAtFailure"] = driver.poll()
    finally:
        if session:
            try:
                request("DELETE", f"/session/{session}")
            except Exception:
                pass
        for process in [fixture, driver]:
            if process and process.poll() is None:
                if process is driver:
                    os.killpg(driver.pid, signal.SIGTERM)
                else:
                    process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
        (output / "workspace-gestures-result.json").write_text(json.dumps(report, indent=2))
        print(json.dumps(report, indent=2))
if not report["passed"]:
    sys.exit(1)
