#!/usr/bin/env bash
# This creates a private session bus, compositor and two outputs.
set -euo pipefail
if [[ "${1:-}" == "--private-bus" ]]; then
    shift
    session_dir="${XDG_RUNTIME_DIR%/runtime}"
    # This branch is entered only by our re-exec below. Keep activation services
    # inside the same temporary root as the compositor and desktop metadata.
    [[ "$session_dir" == /tmp/window-warp-nested.* && -d "$XDG_RUNTIME_DIR" &&
       "$XDG_CONFIG_HOME" == "$session_dir/config" &&
       "$XDG_DATA_HOME" == "$session_dir/data" &&
       "$XDG_CACHE_HOME" == "$session_dir/cache" ]] || exit 1
    export WARP_PRIVATE_DBUS_DATA_HOME="$XDG_DATA_HOME"
else
    test -d "${1:?Pass the desktop source directory}"
    session_dir="$(mktemp -d /tmp/window-warp-nested.XXXXXX)"
    export XDG_RUNTIME_DIR="$session_dir/runtime"
    export XDG_CONFIG_HOME="$session_dir/config"
    export XDG_DATA_HOME="$session_dir/data"
    export XDG_CACHE_HOME="$session_dir/cache"
    mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME"
    # dbus-daemon reads its activation search paths at startup. Start it after
    # setting XDG roots so real service autostart cannot use the user's data.
    exec dbus-run-session -- bash "$0" --private-bus "$@"
fi
root="$(cd "${1:?Pass the desktop source directory}" && pwd)"
gui_output="${5:-}"
export QT_QPA_PLATFORM=offscreen XDG_CURRENT_DESKTOP=KDE
# KWin 6.8 no longer delivers frames to clients in its QPainter mode, so owned
# windows never commit a resize. Use its default renderer there; older versions
# keep the software compositor. WARP_KWIN_COMPOSE selects a mode explicitly.
kwin_version="$(kwin_wayland --version | awk '{print $2}')"
if [[ -n "${WARP_KWIN_COMPOSE:-}" ]]; then
    export KWIN_COMPOSE="$WARP_KWIN_COMPOSE"
elif [[ "$(printf '%s\n' 6.7.90 "$kwin_version" | sort -V | head -n 1)" == 6.7.90 ]]; then
    unset KWIN_COMPOSE
elif [[ "${2:-}" == "--motion" ]]; then
    # Effects and pictures of the whole desktop need OpenGL.
    export KWIN_COMPOSE=O2
else
    export KWIN_COMPOSE=Q
fi
unset DISPLAY WAYLAND_DISPLAY
permission_checks=0
fixture_python=python3
if [[ " $* " == *" --pointer "* || " $* " == *" --pointer-denied "* ]]; then
    # Match installed-package authorization, within this private XDG data root.
    # The native keyboard fixture gets its own explicit desktop declaration too.
    permission_checks=1
    # KWin takes the first desktop entry matching the canonical executable.
    # A system Python entry can otherwise shadow our capability declaration.
    python_source="$(python3 -c 'import pathlib,sys; print(pathlib.Path(sys.executable).resolve())')"
    fixture_python="$session_dir/fixture-python"
    cp -- "$python_source" "$fixture_python"
    "$fixture_python" - "$3" "$*" <<'PY'
import os, sys
from pathlib import Path
applications = Path(os.environ["XDG_DATA_HOME"]) / "applications"
applications.mkdir(parents=True)
# Minimal runtime images may have no system applications.menu. KService needs
# a menu to index even our explicit desktop entries for interface permission.
menus = Path(os.environ["XDG_CONFIG_HOME"]) / "menus"
menus.mkdir(parents=True)
menu_name = os.environ.get("XDG_MENU_PREFIX", "") + "applications.menu"
assert Path(menu_name).name == menu_name, "Menu prefix must stay inside the private fixture directory"
(menus / menu_name).write_text('<Menu><Name>Applications</Name><DefaultAppDirs/><Include><All/></Include></Menu>\n')
for name, executable in [("window-warp", sys.argv[1]), ("warp-input-fixture", sys.executable)]:
    if name == "window-warp" and "--pointer-denied" in sys.argv[2].split():
        continue
    path = str(Path(executable).resolve())
    assert not any(c in path for c in '\n\r"\\%$`')
    (applications / (name + ".desktop")).write_text(f'[Desktop Entry]\nType=Application\nName={name}\nExec="{path}"\nX-KDE-Wayland-Interfaces=org_kde_kwin_fake_input\n')
PY
    kbuildsycoca5 --noincremental >"$session_dir/desktop-cache.log" 2>&1
fi
# Exercise KWin 6's strongest supported normal output-edge resistance without
# changing the user's compositor settings. Older KWin versions ignore this key.
if [[ " $* " == *" --strong-pointer-barrier "* ]]; then
    [[ " $* " == *" --pointer "* ]] || { printf '%s\n' '--strong-pointer-barrier requires --pointer' >&2; exit 1; }
    printf '[EdgeBarrier]\nEdgeBarrier=1000\nCornerBarrier=true\n' >"$XDG_CONFIG_HOME/kwinrc"
fi
if [[ " $* " == *" --desktops "* ]]; then
    # Only the private compositor uses this configuration.
    printf '[Desktops]\nNumber=3\nRows=1\n' >>"$XDG_CONFIG_HOME/kwinrc"
fi
if [[ "${2:-}" == "--motion" ]]; then
    # Slow the desktop animations down enough to photograph them on a software
    # renderer, and allow our test to take those pictures of this compositor.
    # KWin turns animations off by itself on a software renderer.
    printf '[KDE]\nAnimationDurationFactor=%s\n' "${WARP_MOTION_PACE:-4}" >>"$XDG_CONFIG_HOME/kdeglobals"
    export KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1 KWIN_EFFECTS_FORCE_ANIMATIONS=1 QT_ASSUME_STDERR_HAS_CONSOLE=1 QT_LOGGING_RULES="kwin_scripting.debug=true;kwin_core.warning=true"
fi
# KWin's documented source-level test switch exposes fake-input to our helper.
# It applies only to this private compositor/bus/runtime, never the user's seat.
KWIN_WAYLAND_NO_PERMISSION_CHECKS=$((1-permission_checks)) kwin_wayland --virtual --output-count 2 --width 1280 --height 720 --socket warp-test --no-lockscreen --no-kactivities >"$session_dir/kwin.log" 2>&1 &
compositor_pid=$!
cleanup() {
    kill "$compositor_pid" 2>/dev/null || true
    wait "$compositor_pid" 2>/dev/null || true
    if [[ -n "$gui_output" ]]; then
        mkdir -p "$gui_output"
        cp "$session_dir/kwin.log" "$gui_output/nested-kwin.log"
    fi
    printf 'Nested session logs: %s\n' "$session_dir"
}
trap cleanup EXIT
ready=0
for attempt in $(seq 1 120); do
    if test -S "$XDG_RUNTIME_DIR/warp-test" && qdbus org.kde.KWin /Scripting org.kde.kwin.Scripting.isScriptLoaded window-warp-ready-probe >/dev/null 2>&1; then ready=1; break; fi
    if ! kill -0 "$compositor_pid" 2>/dev/null; then cat "$session_dir/kwin.log"; exit 1; fi
    sleep 0.2
done
if (( ! ready )); then printf '%s\n' 'Private KWin scripting did not become ready.' >&2; cat "$session_dir/kwin.log" >&2; exit 1; fi
export WAYLAND_DISPLAY=warp-test QT_QPA_PLATFORM=wayland
if [[ "${2:-}" == "--input-probe" ]]; then
    "$fixture_python" "$root/tests/kde/input_probe.py"
elif [[ "${2:-}" == "--window-picker" ]]; then
    "$fixture_python" "$root/tests/kde/window_picker.py"
elif [[ "${2:-}" == "--desktops" ]]; then
    "$fixture_python" "$root/tests/kde/desktops.py" "$root/src-tauri/kwin"
elif [[ "${2:-}" == "--gui" ]]; then
    shift 2
    "$fixture_python" "$root/tests/kde/gui.py" "$@"
elif [[ "${2:-}" == "--quick-gui" ]]; then
    shift 2
    "$fixture_python" "$root/tests/kde/quick_e2e.py" "$@"
elif [[ "${2:-}" == "--opening" ]]; then
    shift 2
    "$fixture_python" "$root/tests/kde/opening.py" "$@"
elif [[ "${2:-}" == "--motion" ]]; then
    shift 2
    "$fixture_python" "$root/tests/kde/motion.py" "$@"
elif [[ "${2:-}" == "--workspace-gestures" ]]; then
    shift 2
    "$fixture_python" "$root/tests/kde/workspace_gestures.py" "$@"
else
    "$fixture_python" "$root/tests/kde/live.py" "$root/src-tauri/kwin/warp.js"
fi
