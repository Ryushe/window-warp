# Window Warp 0.1.9 — draft

Open saved workspaces from the new searchable launcher. Mark up to eight
favorites and arrange their order, then hold the workspace shortcut and release
over a favorite in the radial. If the workspace is already open on another
desktop, choose whether to go there or move its windows here.

New configurations provide separate shortcuts for workspace capture and browser
sync, plus a combined shortcut: press once for workspace capture or twice for
browser sync. Existing configurations keep their bindings; add the actions in
Shortcuts to choose your own keys. Captured workspaces are reviewed before they
are saved.

The browser extension can expand saved browsers and workspaces to show tabs and
windows, and sync from the relevant row. Saving current tabs asks you to confirm
the desktop browser window. When an unlinked browser has multiple
possible destinations, choose the one to update. The browser bridge uses a
single loopback port and the extension no longer requests broad localhost host
permissions. The connection authenticates and encrypts its requests and
responses. Reload older development extensions manually after updating, then
pair again with a new code.

When capturing a workspace in the desktop app, enable browser tab restore and
choose its profile or default, then save the workspace and select it as the
current sync destination in the extension. Firefox users can also choose a saved
session in the workspace editor. Some sandboxed browsers can save tabs as a
saved browser for opening in the extension, but cannot yet be captured as a
desktop-restorable workspace.

After opening a workspace with several saved browser tabs, check the selected
tab. Window Warp keeps the saved tab order and reports that selection could not
be verified; existing browser windows retain their current tabs when reused.

**Beta: warp animations.** Turn them on under **Settings → Appearance** to try a
portal when the app starts, a hold radial that blooms out of it, workspace windows
that fly out of one on your desktop, and a trail of light behind windows you push
or pull. They start turned off while they are being polished. Shortcuts do not
wait for them, and they stay off when your system is set to reduce motion.

The KDE shortcut popup keeps its intended size on the tested Plasma sessions.
On KDE Wayland, the favorites radial stays under the pointer instead of jumping
to the middle of the screen, and a window pushed to another screen right after
you switch to it no longer snaps back.
On KDE, each virtual desktop now keeps to itself: app shortcuts, the hold radial,
pull and workspace capture only use windows on the desktop you are on, and app
shortcuts no longer switch desktops. Windows shown on every desktop still count.
The Linux build guide includes a local Arch package recipe and distribution-
specific Debian build instructions. KWin companion packages must match the
target KWin version.

## Windows

Install or update from the Microsoft Store. Availability follows certification.
Moving windows to another desktop and switching to it now work on Windows 11 26H2.
Tested on Windows 11 26H2 with two displays.

## KDE Plasma (Linux)

- **Linux Mint 22.2, amd64:** the Debian package targets KDE Plasma 5 on
  Wayland with KWin `4:5.27.11-0ubuntu3`. It is not a universal Linux package
  and does not support Mint's Cinnamon desktop.
- **Arch Linux, x86_64:** the package supports KDE Plasma 6.8.4 on Wayland and
  was built against KWin `6.8.4-3`. Shortcuts stay paused on any other KWin
  package, including other builds of 6.8.4; rebuild Window Warp for that version.
- **Other distributions:** no tested package yet.

## Browser extensions

The [Firefox add-on listing](https://addons.mozilla.org/en-US/firefox/addon/window-warp/)
is available. The 0.1.9 add-on update must be approved and publicly available
before the desktop update is released; mixed 0.1.8 and 0.1.9 desktop/extension
versions cannot connect. Chromium development builds can be prepared from
Settings; a Chrome Web Store listing is not yet available.
