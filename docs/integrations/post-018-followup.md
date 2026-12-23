# Post-0.1.8 launcher, browser and distribution follow-up

- **Status:** 0.1.9 candidate checkpoint. Private KDE, Linux package and
  on-screen Windows tests passed on 2026-12-22, apart from the two injected-input
  limits below. The user approved the 0.1.9 release on 2026-12-23.
- **Base:** `v0.1.8` (`555b9f7`); prior follow-up checkpoint `adf1578`.
- **Working ref:** `codex/window-warp-018-followup` in the attached worktree.
- **Implementation checkpoint:** `cb8ee25`; sync-hotkey feedback and targeted
  browser discovery are in the current worktree/next checkpoint.
- **Intended integration target:** `refs/heads/main`. The target was fetched at
  `555b9f7`; fetch and reconcile again before integration. The original checkout
  contains unrelated changes and has not been altered.

## Implemented contract

The extension expands saved browsers and workspace items, and supports reviewed
per-row sync with explicit choices for ambiguous browser matches. The bridge is
restricted to loopback port 43871, and neither extension manifest requests broad
localhost host permissions. Its versioned connection authenticates the desktop,
then encrypts requests and responses with AES-GCM and a one-use, expiring
challenge. Legacy plaintext is rejected and old pairing secrets rotate once.
Older prepared development extensions require a manual reload, then a new code.
The desktop defaults to the published Firefox Add-ons listing even when no
build-time URL override is set; development-install controls remain opt-in.
Saved browsers and workspaces have compact edit-in-Window-Warp and confirmed
delete controls in the extension. Deletes require the reviewed item revision,
leave open windows alone, and clear its saved sync ownership. Editing routes to
the matching desktop editor without silently replacing an existing draft.

The workspace shortcut opens a searchable popup on tap and an ordered radial of
up to eight user-selected favorites on hold. The same safe workspace-open flow
checks other virtual desktops and preserves partial failures. A separate optional
combined shortcut captures a workspace on one press or syncs the most recently
linked browser window on two; the prior separate actions remain available. New
configurations use Win+Y for the combined shortcut and retain separate workspace
and browser actions; existing bindings are retained. Windows uses the existing single
hook; KDE uses the native physical-cycle companion. KDE's picker placement now
checks the containing output and confirms the mapped geometry; it stays on the
current virtual desktop and activity.

The browser sync shortcut requests fresh tabs from the most recently linked
extension client and window, then writes only that session/window destination.
Other connected profiles cannot complete the request early or share their tabs.
An extension without targeted-request support must be updated before this
shortcut can sync. An absent,
changed, ambiguous or competing live link requires review. Workspace hotkey
sync only saves a unique matching workspace with unchanged window placement and
fresh explicitly linked browser tabs; moved or resized windows go to review.
Ownership generations and saved-store checks reject changes during capture.
Sync shortcuts show a compact, non-focusing progress notice followed by a
success, review, or error result. If the optional notice cannot be created,
Window Warp opens its main window instead. Workspace review becomes success
only after the user saves. The isolated preview's Win+Y binding was adjusted for
the user's test; other existing installations were not migrated.
The single/double-press interval is 500 ms on Windows and KDE. Physical keyboard
verification remains a release gate.

The candidate versions are aligned at 0.1.9. The release draft groups tested
Linux distributions under KDE Plasma, and the build guide keeps the exact KWin
ABI and distribution-specific package requirements visible.

## Evidence

- 2026-12-22 KWin 6.8.4 (Plasma 6.8.4, Qt 6.12.1, Arch) on Nebula: the companion
  builds unchanged against 6.8.4 and passes its native protocol, gate, window
  picker and input-order checks. The real app passed these private two-output
  KWin runs: workspace gestures, quick popup, the combined hold, pointer, retile,
  resume, reassignment, radial, import and tray run (50 checks), companion loss
  (23), D-Bus and desktop-entry launch with tray (30), undeclared pointer access
  (23), Firefox with the live browser bridge (24), and Firefox tiling with
  overlapping chords (31). Konsole is not installed there, so the terminal runs
  were not repeated; terminal code is unchanged since 0.1.8.
- The same runs found and now cover three KDE defects. KWin leaves an already
  queued configure with the old position when a move keeps the window's size,
  so the client's reply undid the radial placement (`control.js`) and pushes or
  other same-size moves made just after a focus change (`warp.js`). Restoring
  saved browser tabs also failed for windows captured with a desktop entry;
  `browser_launch` in `workspaces.rs` now resolves the browser's executable.
- `linux_gestures` had one test that still assumed the older double-press
  interval. It failed on Linux only and would have stopped CI and both Linux
  package builds; it now follows `SYNC_DOUBLE_WINDOW`.
- A clean Arch container build against KWin 6.8.4-3 found two recipe gaps, now
  fixed in `packaging/arch/PKGBUILD`: KWin 6.8's CMake package needs
  `vulkan-headers`, and the KWin version is read from the installed package
  because a container can refuse to run `kwin_wayland`.
- The candidate packages then passed on their exact targets, installed in private
  containers. Arch x86_64 with KWin 6.8.4-3: quick popup, workspace gestures,
  companion loss (23 checks) and the combined run (50). Ubuntu 24.04 userland with
  KWin `4:5.27.11-0ubuntu3` for the Linux Mint 22.2 package: live window and
  virtual-desktop scripts, quick popup, gestures, companion loss (23) and the
  combined run (50). Both packages also passed install, 0.1.8 upgrade and removal,
  and each build ran 219 Linux Rust tests with one ignored.
- On 2026-12-22, 551 JavaScript tests and 245 Windows Rust tests passed, with
  12 Rust tests ignored. Physical keys and a signed MSIX upgrade were not run
  for this checkpoint.
- Animations were added after the packages above were built, so those packages do
  not have them. On KWin 6.8.4 every private KDE group passed with them, along
  with the new `--opening` and `--motion` runs. On Windows, `flies_real_windows`
  moved real windows on a hidden desktop: shortcuts took about 12 to 20 ms, and
  47 ms the first time.
- Test packages with animations then passed on the same exact targets on
  2026-12-23, each with 221 Linux Rust tests: quick popup, gestures with
  `--desktops`, companion loss, the combined run and `--motion`, plus the live
  and virtual-desktop scripts on Plasma 5.27. On Plasma 5.27 the light first
  failed to load, because Qt 5 reserves the name `long`, and the trail followed
  windows out of a portal, because Plasma 5 hides KWin's own windows from
  scripts. Both are fixed.
- On 2026-12-23 the animations became a beta that starts turned off, so 0.1.9
  looks and behaves like the earlier candidate until someone turns them on. All
  packages were rebuilt from that source and passed on 2026-12-23: the Arch
  package on KWin 6.8.4-3 (quick popup, gestures with `--desktops`, `--opening`,
  `--motion`, companion loss, combined run) and the Mint package on KWin 5.27.11
  (the same groups, live and virtual-desktop scripts). Both also passed upgrade
  from 0.1.8 and removal. 553 JavaScript and 245 Windows Rust tests passed.
- Mozilla refused the saved API key in November because the secret was stored with
  a stray line break. The Firefox workflow and `firefox-release.mjs` now trim both
  values, a read-only check returned HTTP 200, and the workflow submits again.
- GitHub's Linux check failed once on a browser-extension test that waited a fixed
  number of turns for WebCrypto. Those tests now wait up to ten seconds instead.
- Installing the Arch package while a container runs another KWin leaves the
  companion off until `kwin-companion-manager reconcile` or a restart, because
  the manager sees that compositor in `/proc`.
- The same runs found that `focus-editor` could pick the sync notice while the
  editor was not mapped yet, which left the notice focused after Win+Y on KDE.
  `control.js` now waits for the editor itself.
- KDE shortcuts searched every virtual desktop and switched to the match. App
  shortcuts, focus-last, the hold radial, pull and workspace capture now only use
  the current desktop's windows, as Windows app-name shortcuts already did.
  `--workspace-gestures --desktops` covers this with real key presses: the earlier
  0.1.9 build fails it by jumping from desktop 1 to 2, and the fixed build passes.
  Windows pull and focus-last can still follow a window to another desktop.
- On-screen Windows tests ran on Windows 11 26H2 (build 26300.10248) with two
  displays. They found that the desktop backend did not recognize build 26300, so
  moving or switching to a workspace on another desktop failed. Microsoft
  KB5121794 says 24H2, 25H2 and 26H2 share identical system files, so 26300 now
  uses the same backend, and `--desktop-only` passes. Passing runs: the full suite
  (54 checks), `--gestures-only`, `--quick-only`, `--ux-only`, `--chooser-only`,
  `--desktop-only`, `--position-only`, `--reuse-only`, `--hold-letter-only`,
  `--hold-editor-only`, `--workspace-only`, `--workspace-slow`, `--firefox-only`
  (21 checks), `--firefox-profile-lock` (22), `--firefox-extension-only` with and
  without `--sync-e2e` (12), and `--chromium-only` (24).
- `--fast-only` and `--hook-only` still fail on eight alternating app switches at
  80 ms or less and on the injected Win+B cases. A `v0.1.8` build failed the same
  steps with the same counts (two `--fast-only` runs and one `--hook-only` run
  compared), so these are not 0.1.9 regressions. `--computer-tap-only` needs an
  external key press and was not completed.
- 2026-11-15 sync feedback follow-up: `npm run check`, all 476 JavaScript
  tests, and 231 Windows Rust tests passed; nine Rust tests are ignored. The
  local-mock and socket tests required loopback access outside the sandbox.
- The isolated real Firefox fixture
  `sync-hotkeys-e2e/WARP-NATIVE-c35a9056-a7cc-4215-bae8-3e2cebc3921b/result.json`
  passed: a double gesture from an owned non-browser window saved a newly
  opened tab to the explicitly linked Firefox destination and displayed
  progress and success without taking focus; a single gesture displayed review
  and reported success after the owned workspace was saved. This run used the
  configured notice as an automatically created window.
- The final optional-window creation path passed the separate native fixture
  `sync-hotkeys-e2e/WARP-NATIVE-366190a3-6f99-4e7e-8197-179a544ac7cf/result.json`,
  including a compact, non-focusing browser-sync result and both gesture paths.
  It ran alongside the user's preview without using its bridge port. Independent
  review covered the optional startup fallback, notice races, focused browser
  targeting, and old-extension handling.
- Nebula's offline Linux build passed, and the private two-output KWin fixture
  passed both sync gestures, the review and error notices, and radial placement
  under the pointer on both outputs. Its result is
  `/home/ryushe/.cache/warp-sync-feedback-20261115-a1/results/workspace-gestures-result.json`.
  KWin placed the 380×86 non-focusing notice in the center of its virtual
  output rather than honoring the requested corner. Physical Windows Win+Y and
  actual KDE displays, scaling, and notice placement remain manual checks.
- Sync-hotkey follow-up: 471 JavaScript tests and 227 Windows Rust tests passed;
  nine Rust tests remain ignored. Coverage includes exact extension ownership,
  stale/relinked sessions, competing live writers, queued shortcut requests,
  success and failure feedback, and the double-press timing. Physical-key
  and KDE runtime checks have not been repeated for this follow-up. Independent
  review identified and verified fixes for stale snapshot ownership, an ABA
  relink race, competing writers, hidden modal feedback, and dropped requests.
- The follow-up extension changes link saved tabs to an explicit browser-session
  and window identity. Opening another set here changes that window's destination;
  a new window opened in the same browser profile has its own destination.
  Suggested sync can remember the user's reviewed choice, while row sync remains
  a one-time update. Live requests are serialized, opt-out is rechecked, and
  interrupted opens remain quarantined until reviewed. Adding saved tabs to a
  workspace uses the saved copy rather than silently refreshing it first.
- An independent review checked the ownership, conflicting writers, recovery,
  and consent paths; identified races were corrected and covered by focused
  tests. A separate review checked popup feedback, focus, retries and expansion.
  An isolated Firefox toolbar popup on Nebula measured 360 pixels wide with no
  horizontal overflow; its three saved-browser actions and workspace footer each
  fit on one row. The fixture checked notification timing, error dismissal,
  keyboard focus, and that a changed expanded row stays expanded. A second popup
  opening picked up updated HTML, CSS and JavaScript when the asset URL changed;
  Firefox otherwise cached the stylesheet. The fixture used a stub background,
  not the end-to-end bridge. Firefox can start with a provisional
  300-pixel viewport, so a viewport-based minimum trapped the popup there; the
  desktop layout uses a 360-pixel minimum. A desktop host that forcibly limits
  the actual popup below that minimum may still clip and needs further testing.
- On Windows, the complete JavaScript suite passed 459 tests and `npm run check`
  passed. The full native suite passed 221 tests with nine opt-in tests ignored;
  all 75 bridge tests passed separately. A prior full run
  had one owned-window test fail with Windows OS error 8; it passed on rerun.
- Firefox capture from the extension currently requires a selected, verifiable
  profile. Chromium-family capture can still infer the wrong executable/profile
  if a window changes during matching. Native workspace restore may reuse a
  browser window and conservatively clears potentially affected bindings; those
  windows require a fresh destination choice. These are release limitations,
  not evidence that native restores automatically retain all window bindings.
- An independent review checked delete revision conflicts, restore admission,
  sync-owner cleanup, editor routing and draft preservation. On Windows, 75
  browser bridge tests passed. A disposable Firefox fixture exercised both item
  lists, delete cancellation, stale-revision retry and the red trash icons;
  its background was a stub. Firefox extension lint reported no errors, notices
  or warnings.
- The updated 0.1.9 Windows preview and a separate temporary Firefox profile are
  running. The preview extension uses a one-time, preview-only reload helper to
  activate its updated background; Firefox keeps the pairing but clears the
  browser-session sync destination, so it must be chosen again. The release
  source does not contain this helper. A release build and remaining release
  gates are still required. Nothing was submitted or published.
- A completed native opener operation can be replaced by a second operation for
  the same extension client before the first 500 ms status poll reads it. The
  first opener may then report that its operation is unavailable despite having
  opened. Preserve results by operation ID, or otherwise close that race, before
  treating the candidate as release-ready.

- `npm run check` and 402 JavaScript tests passed; the Firefox extension linted
  with zero errors, notices or warnings. Its unsigned ZIP is in the task
  visualization directory under `firefox-019-candidate/artifacts/`.
- The complete Windows Rust suite passed 207 tests with nine manual/opt-in tests
  ignored using `cargo test --manifest-path src-tauri/Cargo.toml --locked
  --offline -j 1 -- --test-threads=1`. The parallel run once reported Windows
  error 8 on an owned-window fixture; the lower-concurrency rerun passed.
- The isolated Windows gesture fixture passed tap, empty favorites, radial
  selection/restore, pause cancellation and both sync gestures. Receipt:
  `native-019/WARP-NATIVE-19a41c73-d1ef-4dd6-aea3-7e44fdf7bd3e/result.json`.
- Real Firefox and Edge/Chromium extension fixtures passed with disposable
  profiles and the encrypted bridge. Receipts respectively:
  `native-019/WARP-NATIVE-1fb9712f-892d-4b73-8a91-e1cb938f28d0/result.json`
  and `native-019/WARP-NATIVE-62d56aee-25a2-4154-8b42-b985db7f574f/result.json`.
  These runs preceded the final bounded socket-read change; its dedicated
  loopback regressions passed in the full Rust suite.
- Mozilla's public add-on API reported the existing listing at version 0.1.8;
  the new bridge requires the unpublished 0.1.9 extension. The user is testing
  a local 0.1.9 desktop preview and a separate temporary Firefox profile. The
  preview was built before the default-listing correction and explicitly enables
  developer controls; it uses copies of the installed app's data.
- For the listing correction, `node --test tests/browser-bridge.test.js` passed
  seven tests and the focused Rust `firefox_addon_url_defaults_to_the_published_listing`
  test passed. The listing is the default without an environment variable; an
  explicit nonblank build override remains supported.
- On Nebula, a pre-final source snapshot passed 174 Linux Rust tests and the
  private KDE workspace gestures with `LIBGL_ALWAYS_SOFTWARE=true`. The nested
  compositor otherwise rejected a dmabuf on the second popup mapping; that is a
  test-environment graphics limitation, not proof of the user's physical setup.
  The pre-final off-center two-output probe passed as well; rerun the focused
  gestures against the final source, including the late-release guard. The full
  encrypted Firefox KDE fixture could not run alongside the user's existing
  Window Warp instance without an isolated network namespace.
- Independent review covered launcher focus/selection races, Windows gesture
  ordering, KDE placement, and bridge authentication. The findings were fixed
  or are recorded below. No stable release, store submission, or installation
  on the user's system was made.

The prior Arch KWin `6.8.2-2` and Ubuntu KWin `4:5.27.11-0ubuntu3` packages
were built before this increment. Their successful historical fixture results
and hashes do not validate or identify a 0.1.9 package; build fresh artifacts.

## Remaining gates and next action

1. Verify physical KDE displays, mixed scaling and activities as available. The
   Arch and Ubuntu packages tested on 2026-12-22 came from uncommitted source;
   before publishing, confirm that the release commit has the same packaged files
   or rebuild them. Record hashes and exact KWin package versions.
2. Verify the new gestures and the existing recording/second Win+B flow with a
   physical Windows keyboard as required by `desktop/HOOK-HANDOFF.md`. An
   unusual mixed route in which an earlier hook hides the first key-up while a
   later non-Super press reaches only RegisterHotKey has insufficient event
   identity to reconstruct the double-press interval; physical coexistence with
   the user's other shortcut tools is still a release gate.
3. Build the unsigned Windows MSIX and test installation, upgrade, WebView2,
   startup and supported Windows versions in appropriate disposable systems.
   Verify Partner Center identity and account checks before any Store submission.
4. Before a desktop release, submit the prepared 0.1.9 Firefox ZIP and verify
   Mozilla has made it public. Do not submit or publish it before the user's
   release decision; the publicly available 0.1.8 extension is incompatible with
   the new secure bridge. The 0.1.9 extension also cannot connect to the old
   desktop, so coordinate the rollout and disclose the mixed-version gap.
5. Review the exact integration diff and reconcile `main`. Stable GitHub release
   creation can trigger a Store submission; do not tag or publish until the
   release process and its required approvals and checks are complete.

## 2026-11-21 release preparation checkpoint

The owning branch is `codex/window-warp-018-followup` in the existing task
worktree, based on `977c7a3cef4d7002c8246353f8ec27220df6286a`. The intended
integration target is `origin/main`; a read-only remote check found
`555b9f7ce244457353984d12dd9f8f62c4e48ba4` and confirmed that it is an
ancestor of the candidate. The implementation checkpoint is
`acece5b0b8e17c383c12ffb15ede851d8dc00c38`; a build from that checkpoint
matched the staged Windows executable. No integration, push, tag, store
submission, or release publication is authorized by this checkpoint.

This increment retains opener results by operation ID, asks the user to choose
an explicitly reviewed desktop browser window without exposing its title to the
extension, and limits automatic browser updates to fresh explicit links. A
workspace's existing browser profile is preserved; unconfigured targets need
browser restore and a profile or default chosen before linking. Native captures
no longer guess browser tabs from window titles. For a restored browser with
multiple saved tabs, the saved order is kept and the restore result asks the
user to check the selected tab; no title-based
post-restore tab focus is performed. On Linux, a browser without
a verified executable, including unsupported sandboxed cases, can be saved as a
tabs-only item but cannot be captured as a desktop-restorable workspace.

The normalized source archive and artifact hashes are recorded in
`warp-release-20261121-a1/candidate-receipt.json` in the task visualization
directory. Compare its checkpoint with the actual runtime files when rebuilding.

Windows validation on this source includes 507 JavaScript tests, `npm run
check`, and 241 Rust tests with nine ignored; the restore warning and
live-writer regressions passed.
The real Firefox extension, workspace and single/double sync fixture passed
on the final runtime source using a disposable profile. Its result is
`warp-release-20261121-a1/windows-candidate/firefox-e2e-result.json`. The
cross-desktop variant was not run because no adjacent test desktop was
available. The real Edge bridge fixture passed with a separate profile. The
broader Edge fixture passed all 24 checks on the final runtime source,
including reviewed workspace capture and two explicitly linked browser windows.
Its stricter run also rejects capture loading errors; the result is
`warp-release-20261121-a1/windows-candidate/edge-e2e-strict-result.json`.
Both fixtures use synthetic non-Windows-key chords, not physical Win keys.

The Windows package and Firefox/Chromium development ZIPs are local only. A
signed, isolated MSIX install/upgrade test was attempted on the authorized PC;
Windows required confirmation of a temporary test certificate. That prompt was
not answered, so the test was stopped and its owned certificate and test
identity were confirmed absent. The existing `Ryushe.WindowWarp` 0.1.8 package
remained unchanged. Re-run the isolated test only with a user-reviewed temporary
certificate or use a disposable signed Windows environment.

Nebula, reached via Hoster, became unreachable while the
Ubuntu and Arch candidate builders were running in the user services
`window-warp-ubuntu-build-20261121-a1` and
`window-warp-arch-build-20261121-a1`. Their status and outputs cannot currently
be established. Those builds used the earlier
`source-candidate-a1` snapshot and therefore do not include the final restore
and sync safety changes, even if they later complete. On reconnection, inspect and clean up only
those task-owned services, transfer the latest source, rebuild both packages,
then run the staged pacman and Debian upgrade fixtures against the verified
published 0.1.8 assets and rerun the private two-output KDE gesture fixture.
The old packages, test scripts, and builder state are in
`/home/ryushe/.cache/window-warp-release-20261121-a1` on Nebula.

Before rollout, also complete the physical Windows keyboard acceptance in
`desktop/HOOK-HANDOFF.md`, verify the KDE gestures on physical displays as
available, confirm Microsoft Partner Center identity, and submit the Firefox
0.1.9 add-on only after the user authorizes publication. It must be publicly
available before the desktop update; mixed 0.1.8 and 0.1.9 versions cannot
connect. The user explicitly requested that nothing be published yet.

### Candidate artifacts and final-source checks

The current Windows candidate is the unsigned MSIX
`warp-release-20261121-a1/windows-candidate/WindowWarp_0.1.9.0_x64.msix`
(SHA-256 `812ed86c4e466f16925e7cf218549b6c7d0f98d6f90938bab64261703c220811`).
MakeAppx unpacked it successfully, the manifest reports 0.1.9.0, and the
packaged executable matches the freshly built 0.1.9 executable. This is package
assembly evidence, not a signed installation or upgrade receipt. The unsigned
Firefox ZIP has SHA-256
`920ab3f929ef93510ae6d3f20fe74aa05623b3d3c9f60886675fb149b67c24d4`; the
Chromium development ZIP has SHA-256
`6defcb94375424fdf72d0cce07cc44ce71ab856587f7832e3010cbac04868f15`.
Their common extension assets match the current source.

The latest full Windows run passed 507 JavaScript tests, `npm run check`, and
241 Rust tests with nine ignored. The mixed-browser writer and warning-cleanup
regressions were also reviewed independently. These checks do not replace the
pending physical keyboard, signed MSIX lifecycle, Linux build and KDE tests.
