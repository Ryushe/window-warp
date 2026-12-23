"""Read pointer coordinates from our private nested compositor, without moving it."""
import json
import os
from pathlib import Path
import sys
import tempfile
from PyQt5.QtCore import QCoreApplication, QObject, QTimer, pyqtSlot, Q_CLASSINFO
from PyQt5.QtDBus import QDBusConnection, QDBusMessage

runtime = Path(os.environ.get("XDG_RUNTIME_DIR", "")).resolve()
if runtime.name != "runtime" or not runtime.parent.name.startswith("window-warp-nested.") or runtime.parent.parent != Path("/tmp"):
    raise RuntimeError("Pointer probe requires our private nested compositor")
app = QCoreApplication([])
bus = QDBusConnection.sessionBus()
service = f"com.windowwarp.PointerProbe.p{os.getpid()}"
name = f"window-warp-pointer-probe-{os.getpid()}"
result = None

class Receiver(QObject):
    Q_CLASSINFO("D-Bus Interface", "com.windowwarp.PointerProbe")
    @pyqtSlot(str)
    def receive(self, value):
        global result
        result = json.loads(value)
        app.quit()

receiver = Receiver()
assert bus.registerService(service) and bus.registerObject("/Probe", receiver, QDBusConnection.ExportAllSlots)

def call(method, *args):
    message = QDBusMessage.createMethodCall("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", method)
    message.setArguments(list(args))
    reply = bus.call(message)
    if reply.type() == QDBusMessage.ErrorMessage:
        raise RuntimeError(reply.errorMessage())
    return reply.arguments()[0] if reply.arguments() else None

with tempfile.TemporaryDirectory(prefix="window-warp-pointer-probe-") as folder:
    script = Path(folder) / "pointer.js"
    if sys.argv[1:] in (["--radial"], ["--sync-status"]):
        # The nested test desktop has one owned picker. Read KWin's logical
        # compositor geometry, rather than Wayland client-local coordinates.
        caption = "Window Warp Picker" if sys.argv[1] == "--radial" else "Window Warp sync"
        script.write_text(f'''var modern = "activeWindow" in workspace;
var all = Array.prototype.slice.call(modern ? workspace.stackingOrder : workspace.clientList());
var picker = all.filter(function(w) {{ return !w.deleted && String(w.caption) === {json.dumps(caption)}; }})[0];
var frame = picker ? picker.frameGeometry : null;
callDBus("{service}", "/Probe", "com.windowwarp.PointerProbe", "receive", JSON.stringify({{
  pointer:{{x:Math.round(workspace.cursorPos.x),y:Math.round(workspace.cursorPos.y)}},
  focused: !!picker && (modern ? workspace.activeWindow : workspace.activeClient) === picker,
  frame:frame ? {{x:Math.round(frame.x),y:Math.round(frame.y),width:Math.round(frame.width),height:Math.round(frame.height)}} : null
}}));''')
    elif sys.argv[1:]:
        raise ValueError("Usage: pointer_probe.py [--radial|--sync-status]")
    else:
        script.write_text(f'callDBus("{service}", "/Probe", "com.windowwarp.PointerProbe", "receive", JSON.stringify({{x:Math.round(workspace.cursorPos.x),y:Math.round(workspace.cursorPos.y)}}));')
    assert call("loadScript", str(script), name) >= 0
    try:
        call("start")
        QTimer.singleShot(3000, app.quit)
        app.exec_()
        assert result is not None, "KWin did not answer the pointer probe"
    finally:
        call("unloadScript", name)
        bus.unregisterService(service)
print(json.dumps(result))
