# Window Warp 0.1.8

Workspaces are easier to inspect and update. Expand a workspace or saved browser
to review its contents, open or edit it from its row, and select multiple items
for deletion. Workspace editing keeps drafts available, groups window controls,
and lets you review uncertain matches before replacing saved data.

The Firefox and Chromium extensions provide searchable lists of saved tabs and
workspaces. Open saved tabs in a new browser window or alongside current tabs,
rename a saved browser, and open a workspace from the extension. **Sync tabs**
updates the current destination, **Save current tabs** creates a new saved
browser or workspace, and **Sync elsewhere** updates a chosen target once after
confirmation. Live updates remain optional. If the same saved browser is added
to a workspace twice, live sync may not distinguish the copies; use **Sync
elsewhere** to select one explicitly.

Monitor directions are shown relative to the configured main monitor. The
shortcut editor groups monitor behavior controls and hides second-monitor
placement when the selected behavior does not use it.

Workspaces remain specific to the platform on which they were captured.
Transferring them between Windows and KDE is planned for later.

## Windows

Microsoft Store availability follows certification.

## KDE Plasma (Linux)

- **Linux Mint 22.2, amd64:** the Debian package targets KDE Plasma 5 on
  Wayland with KWin `4:5.27.11-0ubuntu3`. It is not a universal Linux package
  and does not provide an integration for Mint's Cinnamon desktop.
- **Arch Linux, x86_64:** the package was built against KWin `6.8.2-2`;
  rebuild it for a different KWin version.
