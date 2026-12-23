"""Check the opening animation and its setting in the real app, in a private KWin."""
import base64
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

binary, driver_binary, output = (str(Path(value).resolve()) for value in sys.argv[1:4])
output = Path(output)
output.mkdir(parents=True, exist_ok=True)
if os.environ.get("WAYLAND_DISPLAY") != "warp-test":
    raise RuntimeError("This fixture requires the isolated nested compositor")
report = {"passed": False, "checks": []}
STATE = "document.documentElement.dataset.opening || ''"


def request(method, path, value=None):
    data = json.dumps(value).encode() if value is not None else None
    call = urllib.request.Request(url + path, data=data, method=method, headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(call, timeout=30) as response:
            return json.load(response).get("value")
    except urllib.error.HTTPError as error:
        raise RuntimeError(f"{method} {path}: {error.read().decode(errors='replace')}") from error


def wait(read, description, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if value := read():
            return value
        time.sleep(.02)
    raise AssertionError(f"Timed out waiting for {description}")


class App:
    """One launch of the app. Settings persist between launches."""
    def __enter__(self):
        self.path = "/session/" + request("POST", "/session", {"capabilities": {"alwaysMatch": {
            "webkitgtk:browserOptions": {"binary": binary, "args": []}}}})["sessionId"]
        return self

    def __exit__(self, *_):
        request("DELETE", self.path)
        time.sleep(1)

    def run(self, source, *args):
        return request("POST", self.path + "/execute/sync", {"script": source, "args": list(args)})

    def state(self):
        return self.run(f"return {STATE}")

    def picture(self, name):
        (output / f"{name}.png").write_bytes(base64.b64decode(request("GET", self.path + "/screenshot")))

    def ready(self):
        wait(lambda: self.run("return !!document.querySelector('#toggle') && !document.querySelector('#toggle').disabled"), "the editor")


def every_window(app, expected):
    """The other windows follow the setting at once."""
    main_window = request("GET", app.path + "/window")
    for page in ("quick.html", "radial.html", "workspace-launcher.html"):
        for handle in request("GET", app.path + "/window/handles"):
            request("POST", app.path + "/window", {"handle": handle})
            if page in request("GET", app.path + "/url"):
                wait(lambda: app.run("return document.documentElement.dataset.motion") == expected, f"{page} to follow the setting", 5)
                break
        else:
            raise AssertionError(f"No {page} window")
        request("POST", app.path + "/window", {"handle": main_window})


def plain(app):
    app.ready()
    assert app.run("return [document.documentElement.dataset.motion, document.querySelector('#motion').checked]") == ["off", False]
    assert app.state() == ""
    assert app.run("return getComputedStyle(document.querySelector('#opening')).display") == "none"
    assert app.run("return document.querySelector('#play-opening').disabled")


def main():
    with App() as app:
        plain(app)
        app.picture("plain")
        report["checks"].append("the animations start turned off, and the app opens straight away")
        app.run("document.querySelector('#motion').click()")
        assert app.run("return document.documentElement.dataset.motion") == "on"
        every_window(app, "on")
        report["checks"].append("turning animations on reaches every window at once")

    with App() as app:
        wait(lambda: app.run("return document.readyState === 'complete'"), "the page")
        seen = set()
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            seen.add(app.state())
            if "" in seen and len(seen) > 1:
                break
        assert "" in seen, f"The opening never ended: {seen}"
        report["launchStates"] = sorted(seen)
        assert seen & {"starting", "covered", "arriving"}, "The opening did not play at launch"
        app.ready()
        assert app.run("return getComputedStyle(document.querySelector('#opening')).display") == "none"
        report["checks"].append("the opening plays at launch, then removes itself")

        app.run("""window.frames = []; (function next(now) { frames.push([now, %s]); if (frames.length < 2000) requestAnimationFrame(next); })(performance.now());
            document.querySelector('#play-opening').click();""" % STATE)
        def reached(name):
            # A picture can take longer than the next state lasts.
            return app.run("return frames.some(frame => frame[1] === arguments[0])", name)
        wait(lambda: reached("covered"), "covered")
        app.picture("covered")
        wait(lambda: reached("arriving") or app.state() == "", "arriving")
        # Without a graphics chip the opening gives up and shows the app.
        report["gaveUp"] = not reached("arriving")
        if not report["gaveUp"]:
            app.picture("arriving")
        wait(lambda: app.state() == "", "the replay to end")
        app.picture("after")
        report["replay"] = app.run("""const played = frames.filter(f => f[1]), gaps = played.slice(1).map((f, i) => f[0] - played[i][0]).sort((a, b) => a - b);
            return {frames: played.length, seconds: (played.at(-1)[0] - played[0][0]) / 1000, medianMs: gaps[gaps.length >> 1], worstMs: gaps.at(-1)};""")
        assert report["replay"]["seconds"] < 6, report["replay"]
        report["checks"].append("Settings can replay the opening")

        app.run("document.querySelector('#play-opening').click()")
        wait(lambda: app.state() == "covered", "a second replay")
        started = time.monotonic()
        app.run("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'a'}))")
        wait(lambda: app.state() == "", "the hurried ending", 3)
        report["hurriedSeconds"] = round(time.monotonic() - started, 2)
        report["checks"].append("a key hurries the opening to its end")

        app.run("document.querySelector('#motion').click()")
        assert app.run("return document.documentElement.dataset.motion") == "off"
        every_window(app, "off")
        report["checks"].append("turning animations off reaches every window at once")

    with App() as app:
        plain(app)
        report["checks"].append("animations stay off after a restart, and the app opens straight away")


with socket.socket() as probe:
    probe.bind(("127.0.0.1", 0))
    url = f"http://127.0.0.1:{probe.getsockname()[1]}"
with tempfile.TemporaryDirectory(prefix="warp-opening-") as temporary, (output / "opening.log").open("w") as log:
    environment = {**os.environ, "TAURI_WEBVIEW_AUTOMATION": "true", "TAURI_AUTOMATION": "true", "GDK_BACKEND": "wayland",
                   "XDG_CONFIG_HOME": temporary + "/config", "XDG_DATA_HOME": temporary + "/data", "XDG_CACHE_HOME": temporary + "/cache"}
    driver = subprocess.Popen([driver_binary, f"--port={url.rsplit(':', 1)[1]}", "--host=127.0.0.1"], env=environment, stdout=log, stderr=log, start_new_session=True)
    try:
        def answering():
            try:
                return request("GET", "/status")
            except (OSError, ValueError):
                return None
        wait(answering, "WebKit driver")
        main()
        report["passed"] = True
    except Exception as error:
        report.update(error=repr(error), traceback=traceback.format_exc())
    finally:
        os.killpg(driver.pid, signal.SIGTERM)
        driver.wait(timeout=10)
        (output / "opening-result.json").write_text(json.dumps(report, indent=2))
        print(json.dumps(report, indent=2))
if not report["passed"]:
    sys.exit(1)
