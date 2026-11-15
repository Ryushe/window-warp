"""Exercise the packaged plugin link in a private KWin and user namespace."""
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

if len(sys.argv) != 3:
    raise SystemExit('Usage: native-companion-gate.py COMPANION_SO TEST_BIN_DIRECTORY')
module, test_bin = (Path(value).resolve(strict=True) for value in sys.argv[1:])
if not module.is_file() or not test_bin.is_dir():
    raise SystemExit('Provide a built companion and the private test-bin directory.')

with tempfile.TemporaryDirectory(prefix='window-warp-native-gate-') as temporary:
    root = Path(temporary)
    (root / 'bad.json').write_text('{"KPlugin":{"Name":"Bad fixture","EnabledByDefault":false}}\n')
    (root / 'bad.cpp').write_text('''#include <QObject>
#include <fcntl.h>
#include <unistd.h>
__attribute__((constructor)) static void record_load() {
    int fd = open("/run/window-warp/incompatible-loaded", O_CREAT | O_WRONLY, 0600);
    if (fd >= 0) close(fd);
}
class BadPlugin : public QObject {
    Q_OBJECT
    Q_PLUGIN_METADATA(IID "org.kde.kwin.PluginFactoryInterface0.0.0" FILE "bad.json")
};
#include "bad.moc"
''')
    subprocess.run(['/usr/lib/qt6/moc', str(root / 'bad.cpp'), '-o', str(root / 'bad.moc')], check=True)
    flags = shlex.split(subprocess.check_output(['pkg-config', '--cflags', '--libs', 'Qt6Core'], text=True))
    subprocess.run(['g++', '-std=c++17', '-shared', '-fPIC', str(root / 'bad.cpp'), '-o', str(root / 'bad.so'), *flags], check=True)
    (root / 'setup.sh').write_text('''#!/usr/bin/bash
set -euo pipefail
work=$1
module=$2
test_bin=$3
mkdir -p /run/window-warp "$work/plugins/kwin/plugins"
mkdir -m 700 "$work/runtime" "$work/config" "$work/data" "$work/cache"
ln -s "$module" /run/window-warp/kwin-companion.so
ln -s /run/window-warp/kwin-companion.so "$work/plugins/kwin/plugins/windowwarp_companion.so"
export PATH="$test_bin:/usr/local/bin:/usr/bin:/bin"
export XDG_RUNTIME_DIR="$work/runtime" XDG_CONFIG_HOME="$work/config"
export XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" HOME="$work"
export QT_PLUGIN_PATH="$work/plugins" QT_QPA_PLATFORM=offscreen KWIN_COMPOSE=Q XDG_CURRENT_DESKTOP=KDE
unset DISPLAY WAYLAND_DISPLAY
exec dbus-run-session -- bash "$work/probe.sh" "$work" "$module"
''')
    (root / 'probe.sh').write_text('''#!/usr/bin/bash
set -euo pipefail
work=$1
module=$2
KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 kwin_wayland --virtual --output-count 2 --width 1280 --height 720 --socket warp-test --no-lockscreen --no-kactivities >"$work/kwin.log" 2>&1 &
compositor=$!
trap 'code=$?; if (( code != 0 )); then cat "$work/kwin.log"; fi; kill "$compositor" 2>/dev/null || true; wait "$compositor" 2>/dev/null || true' EXIT
ready=0
for attempt in $(seq 1 120); do
    if test -S "$XDG_RUNTIME_DIR/warp-test" && qdbus org.kde.KWin /Scripting org.kde.kwin.Scripting.isScriptLoaded window-warp-ready-probe >/dev/null 2>&1; then ready=1; break; fi
    if ! kill -0 "$compositor" 2>/dev/null; then cat "$work/kwin.log"; exit 1; fi
    sleep .2
done
if (( ! ready )); then cat "$work/kwin.log"; exit 1; fi
load() { qdbus org.kde.KWin /Plugins org.kde.KWin.Plugins.LoadPlugin windowwarp_companion; }
unload() { qdbus org.kde.KWin /Plugins org.kde.KWin.Plugins.UnloadPlugin windowwarp_companion >/dev/null; }
reply=$(load); printf 'Initial load: %s\\n' "$reply"; [[ $reply == true ]]
qdbus com.windowwarp.Companion /WindowWarpCompanion com.windowwarp.Companion.Info | rg -q '"protocol":1'
unload
rm /run/window-warp/kwin-companion.so
reply=$(load); printf 'Disabled load: %s\\n' "$reply"; [[ $reply == false ]]
ln -s "$work/bad.so" /run/window-warp/kwin-companion.so
reply=$(load); printf 'Incompatible load: %s\\n' "$reply"; [[ $reply == false ]]
[[ ! -e /run/window-warp/incompatible-loaded ]]
rm /run/window-warp/kwin-companion.so
ln -s "$module" /run/window-warp/kwin-companion.so
reply=$(load); printf 'Restored load: %s\\n' "$reply"; [[ $reply == true ]]
unload
echo 'Private KWin: active link, disabled link, incompatible metadata and restored link passed.'
''')
    subprocess.run(['bwrap', '--unshare-all', '--ro-bind', '/', '/', '--dev', '/dev', '--proc', '/proc',
                    '--tmpfs', '/run', '--tmpfs', '/usr/lib/qt6/plugins/kwin/plugins',
                    '--bind', str(root), '/tmp', '--die-with-parent',
                    'bash', '/tmp/setup.sh', '/tmp', str(module), str(test_bin)], check=True)
