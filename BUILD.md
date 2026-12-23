# Building Window Warp

See [release.md](release.md) before preparing or distributing a release. The
commands below describe build paths; a successful build does not by itself
establish support for a distribution or desktop.

## Windows

Install Node.js, Rust, the Windows C++ build tools, WebView2, and the Windows
SDK. From `desktop`, run `npm ci`, `npm run check`, `npm test`, and
`npm run build`. For the Microsoft Store MSIX, follow the Windows section of
[release.md](release.md).

## KDE Plasma on Debian, Ubuntu, and Linux Mint

Build the KWin companion against the exact KWin SDK and package version on
the intended target, following [the companion build instructions](desktop/kwin-companion/README.md).
For KWin 5, the matching distribution source and generated headers are also
required; [the KDE test guide](desktop/tests/kde/README.md) describes the SDK.
With the companion installed into a staging directory, run:

```sh
cd desktop
export WARP_COMPANION_STAGE=/absolute/path/to/companion-stage
export WARP_KWIN_PACKAGE_VERSION="$(dpkg-query -W -f='${Version}' kwin-common)"
bash tests/kde/build.sh
```

The companion uses KWin's private plugin ABI. A package built for one KWin
version cannot be assumed to work with another. The current backend requires a
supported KWin session; Linux Mint's usual Cinnamon session is a separate
desktop and is not supported by this package. See [release.md](release.md)
and the KDE test guide for packaging and native validation requirements.

## KDE Plasma on Arch Linux

The local pacman recipe and its prerequisites are in
[desktop/packaging/arch/README.md](desktop/packaging/arch/README.md). Build it
from the recipe directory with `makepkg --syncdeps --cleanbuild`; the command
may ask to install missing dependencies. It builds the companion against the
installed KWin SDK and gates loading after KWin changes. The recipe is experimental until tested on the intended system,
including installation and upgrade. It is not an AUR submission.

## Other distributions and desktops

RPM packaging and integrations for Cinnamon, GNOME, and other compositors are
not yet available. They need their own package and desktop integration tests.
Do not treat a generic Linux executable as evidence that its window-management
features work on those desktops.
