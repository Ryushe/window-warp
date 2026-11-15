# Arch Linux local package

This builds a local pacman package from the **current checkout**, including
uncommitted changes. It is intended for KDE Plasma on Wayland; it is not an
AUR package or an official release. The KWin companion is built against the
installed KWin SDK and included with its source and GPL license.

Install the `base-devel` package group, then from this directory run:

```sh
makepkg --syncdeps --cleanbuild
sudo pacman -U ./window-warp-0.1.8-2-x86_64.pkg.tar.zst
```

The build downloads the locked Rust dependencies, compiles the app and
companion, and runs the Rust tests. `makepkg --syncdeps` may ask to install
missing build dependencies. The desktop launcher, icon and Wayland pointer
permission are included. Start Window Warp from the application launcher.

The companion uses KWin's private ABI and is built for the exact installed KWin
package. Warp itself does not pin KWin. Pacman transaction hooks make the
companion unavailable before KWin or Warp is replaced, and reactivate it only
when the built and installed KWin packages match. If an old KWin process is
still running, activation waits for a restart; a small one-shot systemd service
checks again at boot. If a transaction stops after the pre-hook, the companion
stays disabled until a later successful KWin or Warp transaction, or a restart.

Update Arch normally. If KWin changes, restart the computer and rebuild and
reinstall Warp for the new KWin package. Until a matching companion is present,
Warp reports the problem and leaves affected shortcuts paused; saved settings
remain. A KWin update can also change its private API and require source changes
before the companion builds.

```sh
sudo pacman -Syu
```

After restarting, rebuild this local checkout against the installed KWin SDK:

```sh
makepkg --syncdeps --cleanbuild --force
sudo pacman -U ./window-warp-0.1.8-2-x86_64.pkg.tar.zst
```

Other unrelated package conflicts can still prevent a system update. This
local recipe is not an automatic AUR update service.

The package-owned `kwin-companion-manager` controls the runtime link used by
the KWin plugin path. The pre/post pacman hooks protect transactions; the
`window-warp-kwin-companion.service` one-shot restores a compatible link at
boot. Run `bash desktop/tests/arch/companion-gate.sh` and
`python3 desktop/tests/arch/pacman-lifecycle.py [built-package]` from the
repository root to test the gate and isolated package lifecycle. The latter
requires unprivileged user namespaces, `pacman`, `bsdtar`, and `zstd`; it does
not modify the host package database.
