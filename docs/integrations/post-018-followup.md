# Post-0.1.8 browser and distribution follow-up

- **Status:** feature checkpoint; not release-ready.
- **Base:** `v0.1.8` (`555b9f7`), the version reported by the user.
- **Working ref:** `codex/window-warp-018-followup` in the attached worktree.
- **Intended integration target:** `refs/heads/main`; fetch and reconcile before
  integration. The original checkout is heavily modified and predates parts of
  the release; it was left intact. The Arch recipe and its tests were copied
  from that checkout and adjusted to this source version.

## Implemented contract

The extension can inspect saved tabs and workspace windows on demand. Each
eligible row can request a one-time sync with a revision-checked confirmation.
Unlinked sync suggests destinations only with two distinct matching web URLs;
multiple candidates remain selectable. The bridge uses loopback port 43871,
retains token and extension-origin checks, and does not fall back to another
port. The extension rejects pairing codes for other ports. Migration rotates
old pairing tokens. Both extension manifests no longer request host permissions
and are at version 0.1.9.

New configurations have separate workspace capture and saved-browser sync
shortcuts; existing configurations can add the new action in Shortcuts. The
browser action opens a choice of saved browsers and syncs only an identified
open browser; an unidentifiable browser can be synced from the extension. The
existing Super+O shortcut opens the workspace list. A Linux-only window setting
keeps the shortcut editor popup at its intended size on the tested KDE session.

The build guide and release layout distinguish Windows from KDE distributions.
The Arch recipe is experimental pending installation and upgrade evidence.

## Evidence

- `npm run check` and all 377 Node tests passed with loopback access.
- The full Windows Rust suite passed 187 tests (9 native/manual tests ignored),
  including 56 browser bridge tests and 12 shortcut configuration tests.
- Firefox and Edge each passed a disposable headless CORS probe with no host
  permissions. Firefox extension lint had zero findings.
- A Windows Firefox fixture passed with a real disposable profile, including
  the actual popup's current and row sync actions and direct sync to workspace
  and standalone saved browsers. Receipt: `native-output/WARP-NATIVE-7f8b0732-15ce-4d4e-8af6-aaadf98e3a13/result.json`
  under this task's visualization directory.
- The Windows Chromium fixture passed 22 checks with a disposable Edge
  profile, including the real popup's row-level sync and the browser shortcut.
  Receipt: `native-output/WARP-NATIVE-ef3861ae-e461-4621-b04d-e0542c0434ec/result.json`.
- On Nebula's KWin 6.8.2, an isolated nested session reproduced the 0.1.8
  popup at 440x720 on a 1280x720 screen. The changed app passed the popup,
  keyboard, conflict, discovery, and browser-sync shortcut checks at 440x430.
  Receipt: `/home/ryushe/.cache/window-warp-kde.XHmSEONF/quick-shortcut-retry/quick-result.json`.
- The final Arch package built on Nebula against KWin `6.8.2-2` and passed
  162 Rust tests (one ignored), the disposable pacman install/upgrade/removal
  lifecycle, the private companion gate, and the packaged popup/shortcut test.
  SHA-256: `1a9730779c075d001a98dc96629af5b8c8c534a3c7af8723cd679c719d4f86df`.
  It was not installed on the host.
- An offline Ubuntu 24.04 build using KWin `4:5.27.11-0ubuntu3` passed 162
  Rust tests (one ignored), package metadata validation, and the packaged popup
  and shortcut tests in a private Plasma 5 session. SHA-256:
  `13fb7305b07d9e38b566c62452d071b425f67e185bae0be88a71156b8177c8df`.
  It was not installed on the host. The Hoster cleanup sidecar retained one
  live, unregistered scope and stopped none.

## Remaining work and activation

- Review the complete diff independently before integration.
- A dedicated workspace launcher popup, optional favorite-workspace hold radial,
  and optional single/double-press sync binding remain design and implementation
  work. Verify physical Win-key behavior and KDE mixed scaling.
- Build, install, upgrade, and test distribution packages on each supported KDE
  target; RPM and non-KWin desktop backends remain unavailable.
- The published `v0.1.8` GitHub release description was updated and publicly
  verified: Mint and Arch downloads are grouped under KDE Plasma (Linux).
  No new release or artifact was published.
- No application, browser extension, or package has been installed by this task.
