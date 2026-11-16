# Post-0.1.8 launcher, browser and distribution follow-up

- **Status:** 0.1.9 candidate checkpoint; native KDE, package, physical-key and release gates remain open.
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

1. Finish the private two-output KDE geometry, late-release and encrypted browser
   fixtures, then verify physical displays, mixed scaling and activities as
   available. Rebuild and validate Arch and Ubuntu packages from the resulting
   clean identified revision; record hashes and exact KWin package versions.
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
