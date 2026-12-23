"""Check the desktop animations in the real app, in a private KWin."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.error
import urllib.request

from gi.repository import Gio, GLib
from PIL import Image, ImageChops
from wayland_input import Input

binary, driver_binary, output = (str(Path(value).resolve()) for value in sys.argv[1:4])
output = Path(output)
output.mkdir(parents=True, exist_ok=True)
if os.environ.get("WAYLAND_DISPLAY") != "warp-test":
    raise RuntimeError("This fixture requires the isolated nested compositor")
PACE = float(os.environ.get("WARP_MOTION_PACE", 4))
EFFECT, TRAIL, PORTAL = "window-warp-motion", "window-warp-trail-session", "window-warp-portal-session"
report = {"passed": False, "checks": []}
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
session = None
with socket.socket() as probe:
    probe.bind(("127.0.0.1", 0))
    url = f"http://127.0.0.1:{probe.getsockname()[1]}"


def request(method, path, value=None):
    data = json.dumps(value).encode() if value is not None else None
    call = urllib.request.Request(url + path, data=data, method=method, headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(call, timeout=60) as response:
            return json.load(response).get("value")
    except urllib.error.HTTPError as error:
        raise RuntimeError(f"{method} {path}: {error.read().decode(errors='replace')}") from error


def evaluate(source):
    return request("POST", f"/session/{session}/execute/sync", {"script": source, "args": []})


def invoke(command, args=None):
    result = request("POST", f"/session/{session}/execute/async", {
        "script": "const done=arguments[arguments.length-1]; window.__TAURI__.core.invoke(arguments[0],arguments[1]).then(result=>done({result}),error=>done({error:String(error)}));",
        "args": [command, args or {}]})
    if "error" in result:
        raise RuntimeError(f"{command}: {result['error']}")
    return result.get("result")


def wait(read, description, timeout=25):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if value := read():
            return value
        time.sleep(.05)
    raise AssertionError(f"Timed out waiting for {description}")


def kwin(path, interface, method, *args):
    return subprocess.run(["qdbus", "org.kde.KWin", path, f"{interface}.{method}", *args], capture_output=True, text=True, check=True).stdout.strip()


def effect_loaded():
    return kwin("/Effects", "org.kde.kwin.Effects", "isEffectLoaded", EFFECT) == "true"


def script_loaded(name):
    return kwin("/Scripting", "org.kde.kwin.Scripting", "isScriptLoaded", name) == "true"


def shot():
    """What the compositor shows right now, both screens."""
    reader, writer = os.pipe()
    chunks = []
    def read():
        with os.fdopen(reader, "rb") as pipe:
            chunks.append(pipe.read())
    worker = threading.Thread(target=read)
    worker.start()
    fds = Gio.UnixFDList.new()
    index = fds.append(writer)
    os.close(writer)
    answer, _ = bus.call_with_unix_fd_list_sync("org.kde.KWin", "/org/kde/KWin/ScreenShot2", "org.kde.KWin.ScreenShot2", "CaptureWorkspace",
        GLib.Variant("(a{sv}h)", ({"include-cursor": GLib.Variant("b", False)}, index)), None, Gio.DBusCallFlags.NONE, 20000, fds, None)
    fds.close() if hasattr(fds, "close") else None
    del fds
    worker.join(20)
    info = answer.unpack()[0]
    # Qt's image formats from 16 to 18 store red first, the others blue first.
    order = "RGBA" if info["format"] in (16, 17, 18) else "BGRA"
    return Image.frombuffer("RGBA", (info["width"], info["height"]), chunks[0], "raw", order, info["stride"], 1).convert("RGB")


def light(image, box=None):
    """How many pixels glow in the portal's cyan."""
    red, green, blue = (image.crop(box) if box else image).split()
    glow = ImageChops.multiply(ImageChops.subtract(green, red).point(lambda v: 255 if v > 45 else 0), ImageChops.subtract(blue, red).point(lambda v: 255 if v > 45 else 0))
    return glow.histogram()[255]


def film(name, seconds, start):
    frames, began = [], time.monotonic()
    worker = threading.Thread(target=start)
    worker.start()
    while time.monotonic() - began < seconds:
        at = time.monotonic() - began
        frames.append((at, shot()))
    worker.join()
    folder = output / name
    folder.mkdir(exist_ok=True)
    for index, (at, image) in enumerate(frames):
        image.resize((image.width // 2, image.height // 2)).save(folder / f"{index:03}-{int(at * 1000):05}.png", compress_level=1)
    report.setdefault("frames", {})[name] = [[round(at, 2), light(image)] for at, image in frames]
    return frames


def main(spawn):
    wait(lambda: evaluate("return !!document.querySelector('#toggle') && !document.querySelector('#toggle').disabled"), "the editor")
    # The animations are a beta, so nothing loads until they are turned on.
    time.sleep(1)
    assert not effect_loaded() and not script_loaded(TRAIL), "The animations must start turned off"
    report["checks"].append("nothing is loaded until the animations are turned on")
    evaluate("document.querySelector('#motion').click()")
    # KWin only finds new effects 20 seconds after it started.
    wait(effect_loaded, "the effect", 50)
    wait(lambda: script_loaded(TRAIL), "the light", 10)
    report["checks"].append("the effect and the light load with the setting")

    fixture = spawn("--hold")
    def window():
        return next((w for w in invoke("get_windows") if w["pid"] == fixture.pid), None)
    wait(window, "the fixture")
    # Put it where a move crosses the screen, then keep only it and the wallpaper.
    profile = invoke("capture_workspace", {"name": "Fixture"})["profile"]
    profile.update(id="fixture", name="Fixture")
    profile["items"] = [item for item in profile["items"] if item["window"]["pid"] == fixture.pid]
    profile["items"][0]["window"]["rect"] = {"x": 80, "y": 90, "width": 560, "height": 380}
    invoke("save_workspaces", {"store": {"version": 1, "profiles": [profile]}})
    config = invoke("get_config")
    config["bindings"] = [
        {"label": "Push", "shortcut": "Ctrl+Alt+Shift+U", "action": "push-right", "enabled": True},
        {"label": "Pull", "shortcut": "Ctrl+Alt+Shift+N", "action": "pull", "enabled": True},
    ]
    invoke("save_config", {"config": config})
    invoke("set_enabled", {"enabled": True})
    push_key, pull_key = 22, 49
    # Leave only the fixture in view: the editor has cyan text of its own.
    with tempfile.NamedTemporaryFile("w", suffix=".js") as script:
        script.write("(workspace.stackingOrder || workspace.clientList()).forEach(w => { if (String(w.caption) === 'Window Warp') w.minimized = true; });")
        script.flush()
        kwin("/Scripting", "org.kde.kwin.Scripting", "loadScript", script.name, "warp-motion-test")
        kwin("/Scripting", "org.kde.kwin.Scripting", "start")
        time.sleep(.5)
        kwin("/Scripting", "org.kde.kwin.Scripting", "unloadScript", "warp-motion-test")
    time.sleep(.5 + .3 * PACE)
    dark = light(shot())

    def restore():
        report["restore"] = invoke("restore_workspace", {"id": "fixture"})
    frames = film("workspace", 1.6 * PACE, restore)
    assert report["restore"][0]["restored"], report["restore"]
    assert window()["rect"] == profile["items"][0]["window"]["rect"], window()
    assert max(light(image) for _, image in frames) > dark + 1500, "No portal was shown"
    wait(lambda: not script_loaded(PORTAL), "the portal to go", 10)
    # On Plasma 5 the trail steps aside while a portal is open.
    wait(lambda: script_loaded(TRAIL), "the trail to be back", 10)
    time.sleep(.5)
    rest = shot()
    rest.save(output / "rest.png")
    assert light(rest) <= dark + 60, "Light was left on the desktop"
    report["checks"].append("a workspace opens through a portal, which closes and goes")

    with Input() as keys:
        def tap(code):
            for key in (29, 56, 42, code):
                keys.key(key, True)
            time.sleep(.07)
            keys.release()
        def move(name, code):
            before = window()["rect"]
            started = time.monotonic()
            frames = film(name, .75 * PACE, lambda: tap(code))
            wait(lambda: window()["rect"] != before, name)
            report[name] = {"rect": window()["rect"], "seconds": round(time.monotonic() - started, 2)}
            assert max(light(image) for _, image in frames) > dark + 1500, f"No trail behind the {name}"
            time.sleep(.6)
            assert light(shot()) <= dark + 60, f"Light was left after the {name}"
        home = window()["rect"]
        # Another window sits in the way, and is clicked through the light.
        other = spawn("--workspace-single")
        def between():
            return next((w for w in invoke("get_windows") if w["pid"] == other.pid), None)
        wait(between, "the window in the way")
        spot = between()["rect"]
        def click():
            for _ in range(16):
                keys.pointer(spot["x"] + spot["width"] - 30, spot["y"] + spot["height"] // 2)
            keys.button(272, True); time.sleep(.05); keys.button(272, False)
        def focus():
            # The fixture's corner, clear of the other window.
            rect = window()["rect"]
            for _ in range(16):
                keys.pointer(rect["x"] + 20, rect["y"] + rect["height"] - 20)
            keys.button(272, True); time.sleep(.05); keys.button(272, False)
            wait(lambda: window()["active"], "the fixture in front", 5)
        focus()
        tap(push_key)
        crossing, deadline = 0, time.monotonic() + .3 * PACE
        while crossing <= 200 and time.monotonic() < deadline:
            image = shot()
            crossing = light(image, (spot["x"], spot["y"], spot["x"] + spot["width"], spot["y"] + spot["height"]))
        image.save(output / "through.png")
        # At the real speed, one picture can take longer than the whole flight.
        assert crossing > 200 or PACE < 2, "The light must cross the window in the way"
        click()
        wait(lambda: between()["active"], "the click to reach the window under the light", 1.5)
        other.terminate(); other.wait(timeout=10)
        time.sleep(.7 * PACE)
        focus()
        tap(pull_key)
        wait(lambda: window()["rect"] == home, "the fixture back home")
        time.sleep(.7 * PACE)
        assert window()["active"], "The light must not take the focus"
        report["checks"].append("the light lets clicks through and never takes the focus")
        move("push", push_key)
        move("pull", pull_key)
        assert window()["rect"] == home, (window()["rect"], home)
        report["checks"].append("a pushed and pulled window stretches, leaves a trail, and lands exactly")

        # Two quick presses: the second takes over, and nothing is left behind.
        for code in (push_key, pull_key):
            tap(code)
            time.sleep(.12)
        time.sleep(.7 * PACE)
        assert window()["rect"] == home, "Quick presses must land where the last one says"
        assert light(shot()) <= dark + 60, "Light was left after quick presses"
        report["checks"].append("quick presses end in the right place")

        invoke("set_motion", {"on": False})
        assert not effect_loaded() and not script_loaded(TRAIL), "Turning animations off must unload them"
        time.sleep(.3)
        frames = film("off", 1.5, lambda: tap(push_key))
        assert max(light(image) for _, image in frames) <= dark + 60
        wait(lambda: window()["rect"] != home, "push without animations")
        tap(pull_key)
        wait(lambda: window()["rect"] == home, "pull without animations")
        report["checks"].append("with animations off, windows move and nothing is drawn")
        invoke("set_motion", {"on": True})
        assert effect_loaded() and script_loaded(TRAIL), "Turning animations on again must load them"
    folder = Path(os.environ["XDG_DATA_HOME"]) / "kwin/effects"
    assert not (folder / EFFECT).exists(), "Nothing may stay installed"


with tempfile.TemporaryDirectory(prefix="warp-motion-") as temporary, (output / "motion.log").open("w") as log:
    # KWin finds effects in its own data folder, so the app shares that one.
    environment = {**os.environ, "TAURI_WEBVIEW_AUTOMATION": "true", "TAURI_AUTOMATION": "true", "GDK_BACKEND": "wayland", "XDG_CACHE_HOME": temporary + "/cache"}
    driver = subprocess.Popen([driver_binary, f"--port={url.rsplit(':', 1)[1]}", "--host=127.0.0.1"], env=environment, stdout=log, stderr=log, start_new_session=True)
    spawned = []

    def spawn(mode):
        spawned.append(subprocess.Popen([sys.executable, str(Path(__file__).with_name("live.py")), mode], env=environment, stdout=log, stderr=log))
        return spawned[-1]

    try:
        def answering():
            try:
                return request("GET", "/status")
            except (OSError, ValueError):
                return None
        wait(answering, "WebKit driver")
        session = request("POST", "/session", {"capabilities": {"alwaysMatch": {"webkitgtk:browserOptions": {"binary": binary, "args": []}}}})["sessionId"]
        main(spawn)
        report["passed"] = True
    except Exception as error:
        report.update(error=repr(error), traceback=traceback.format_exc())
        try:
            shot().save(output / "failure.png")
        except Exception as other:
            report["failureShot"] = repr(other)
    finally:
        for process in spawned:
            process.terminate()
            process.wait(timeout=10)
        os.killpg(driver.pid, signal.SIGTERM)
        driver.wait(timeout=10)
        (output / "motion-result.json").write_text(json.dumps(report, indent=2))
        print(json.dumps(report, indent=2))
if not report["passed"]:
    sys.exit(1)
