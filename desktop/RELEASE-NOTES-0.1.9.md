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

The KDE shortcut popup keeps its intended size on the tested Plasma sessions.
The Linux build guide includes a local Arch package recipe and distribution-
specific Debian build instructions. KWin companion packages must match the
target KWin version.

## Windows

Package availability and tested Windows versions will be added after validation.
Microsoft Store availability follows certification.

## KDE Plasma (Linux)

- **Debian / Ubuntu / Linux Mint:** distribution, architecture, KWin version,
  and download to be added for each package that passes installation and
  upgrade testing. Cinnamon is a separate desktop and is not supported.
- **Arch Linux:** architecture, KWin version, and download to be added after
  installation and upgrade testing. A different KWin version needs a matching
  companion build.
- **Other distributions:** no tested package yet.

## Browser extensions

The [Firefox add-on listing](https://addons.mozilla.org/en-US/firefox/addon/window-warp/)
is available. The 0.1.9 add-on update must be approved and publicly available
before the desktop update is released; mixed 0.1.8 and 0.1.9 desktop/extension
versions cannot connect. Chromium development builds can be prepared from
Settings; a Chrome Web Store listing is not yet available.
