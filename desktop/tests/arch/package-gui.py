"""Run the packaged app in a private KWin, optionally without its companion."""
from pathlib import Path
import subprocess
import sys
import tempfile

if len(sys.argv) not in (5, 6):
    raise SystemExit('Usage: package-gui.py PACKAGE DESKTOP_SOURCE DRIVER TEST_BIN [--companion-unavailable]')
package, desktop, driver, test_bin = (Path(value).resolve(strict=True) for value in sys.argv[1:5])
missing = len(sys.argv) == 6 and sys.argv[5] == '--companion-unavailable'
if len(sys.argv) == 6 and not missing:
    raise SystemExit('Unknown GUI test option.')

with tempfile.TemporaryDirectory(prefix='window-warp-package-gui-') as temporary:
    root = Path(temporary)
    (root / 'package').mkdir()
    subprocess.run(['bsdtar', '-xf', str(package), '-C', str(root / 'package')], check=True)
    (root / 'setup.sh').write_text('''#!/usr/bin/bash
set -euo pipefail
desktop=$1
driver=$2
test_bin=$3
missing=$4
mkdir -p /run/window-warp /tmp/home
if [[ "$missing" == false ]]; then
    ln -s /tmp/package/usr/lib/window-warp/kwin/windowwarp_companion.so /run/window-warp/kwin-companion.so
fi
export HOME=/tmp/home
export PATH="$test_bin:/usr/local/bin:/usr/bin:/bin"
export QT_PLUGIN_PATH=/tmp/package/usr/lib/qt6/plugins
export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
if [[ "$missing" == true ]]; then
    exec bash "$desktop/tests/kde/nested.sh" "$desktop" --gui /tmp/package/usr/bin/window-warp "$driver" /tmp/results --companion-unavailable
fi
exec bash "$desktop/tests/kde/nested.sh" "$desktop" --gui /tmp/package/usr/bin/window-warp "$driver" /tmp/results
''')
    result = subprocess.run(['bwrap', '--unshare-all', '--ro-bind', '/', '/', '--dev', '/dev', '--proc', '/proc',
                             '--tmpfs', '/run', '--tmpfs', '/usr/lib/qt6/plugins/kwin/plugins',
                             '--bind', str(root), '/tmp', '--die-with-parent', 'bash', '/tmp/setup.sh',
                             str(desktop), str(driver), str(test_bin), str(missing).lower()])
    if result.returncode:
        for name in ['gui.log', 'nested-kwin.log']:
            log = root / 'results' / name
            if log.exists():
                print(f'\n{name}:\n{log.read_text(errors="replace")[-8000:]}', file=sys.stderr)
        raise SystemExit(result.returncode)
