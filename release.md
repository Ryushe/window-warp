# Window Warp releases

- **Windows:** Build an MSIX package for the Microsoft Store.
- **Linux:** Build and test distribution-specific KDE Plasma packages. Debian/Ubuntu
  and the local Arch recipe have separate build paths; publish only combinations
  that have passed their own installation and runtime checks.
- **Browser extensions:** Firefox Add-ons updates are submitted automatically, as described below. Chrome
  Web Store distribution is pending.

## GitHub release layout

Group download links and compatibility details by platform in the release
description. Put the distribution names underneath **KDE Plasma (Linux)**:

```markdown
## Windows
- [Installer name](link): supported Windows versions and architecture.

## KDE Plasma (Linux)
- Debian / Ubuntu / Linux Mint: distribution version, architecture, Plasma
  version and exact compatible KWin package; link to the tested package.
- Arch Linux: distribution snapshot, architecture, Plasma version and exact
  compatible KWin package; link to the tested package.
- Other distributions: state when no tested package is available.

## Browser extensions
- Firefox and Chromium availability and setup.
```

Replace the examples with only the artifacts and environments actually tested.
Linux Mint's usual Cinnamon desktop needs a separate integration; a Debian
package built for Plasma does not establish Cinnamon support. See [BUILD.md](BUILD.md).

## Firefox Add-ons

The Firefox extension uses the existing ID `window-warp@ryushe.local` and its
own version in `desktop/browser-extension/firefox-manifest.json`. The Firefox
distribution is MIT-licensed; its license notice is
`desktop/browser-extension/FIREFOX-LICENSE`.

The [Window Warp Firefox add-on](https://addons.mozilla.org/en-US/firefox/addon/window-warp/)
is published.

`.github/workflows/firefox-addon.yml` runs the JavaScript checks and tests,
assembles the Firefox extension, runs Mozilla's `web-ext lint`, keeps the ZIP as
an Actions artifact, and submits the extension to the **listed** channel. It runs
for each **stable** GitHub release, and from the Actions tab on `main` when the
extension has to be public before the desktop release. Mozilla decides when an
update becomes public; check the listing or the developer dashboard.

The workflow uses the repository's
[Actions secrets](https://github.com/Ryushe/window-warp/settings/secrets/actions)
`AMO_JWT_ISSUER` and `AMO_JWT_SECRET`, from Mozilla's
[API credentials page](https://addons.mozilla.org/en-US/developers/addon/api/key/).
Never put their values in the repository or chat. Spaces and line breaks around a
saved value are ignored.

A version that is already submitted with the same source is skipped. The source
fingerprint in the version's reviewer notes decides this, so keep it there. A
version that exists with different source, or in another channel, fails: increase
the version in **both** browser manifests whenever extension files change, which
also lets prepared development copies update. The listing's description and
privacy policy are left alone. Update the release notes for Firefox users in
`desktop/browser-extension/firefox-amo-metadata.json`.

The desktop app uses the published listing by default and offers a pairing code
in Settings. `WINDOW_WARP_FIREFOX_ADDON_URL` can override the listing URL at
build time. Quit any running copy before launching with `--developer-extensions`
to expose the Firefox and Chromium development-install controls.

The 0.1.9 desktop bridge requires the 0.1.9 Firefox extension. Before publishing
the desktop update, submit the extension update and verify Mozilla has made it
public. Version 0.1.8 and 0.1.9 cannot connect across the desktop/extension
boundary in either direction, so coordinate the rollout and communicate that
browser sync is unavailable while a user has mixed versions. Run the Firefox
workflow from `main` only when the desktop release is ready to follow. To build
the ZIP without submitting it, run the following from `desktop`, replacing the
example path with a new directory that does not exist yet:

```sh
node scripts/firefox-release.mjs prepare /path/to/new/firefox-release
npx --no-install web-ext lint --source-dir /path/to/new/firefox-release/extension --no-config-discovery
npx --no-install web-ext build --source-dir /path/to/new/firefox-release/extension --artifacts-dir /path/to/new/firefox-release/artifacts --no-config-discovery
```

## Windows MSIX

Build the current Windows release executable first, then run:

```powershell
cd desktop
npm run build -- --no-bundle
cd ..
./desktop/scripts/build-msix.ps1
```

The script uses the Windows SDK's MakeAppx and writes an **unsigned** MSIX under
`desktop/src-tauri/target/release/bundle/msix/`. Use `-WhatIf` to inspect the
output path, or `-Binary`, `-OutputDirectory`, and `-MakeAppx` to select other
inputs. It refuses to overwrite an existing package. Update the four-part
version in `desktop/packaging/msix/AppxManifest.xml` when the app version changes.
Before submission, verify the manifest's identity and publisher against Partner
Center. Local installation requires a suitably signed package and trusted
certificate; a built package alone is not installation or upgrade evidence.

Script index: `desktop/scripts/build-msix.ps1` packages a built Windows executable
for the Microsoft Store without installing or signing it.

### Microsoft Store automation

Microsoft's [Store publishing action guidance](https://learn.microsoft.com/en-us/windows/apps/publish/msstore-dev-cli/github-actions)
currently covers updates to an existing, published free app. Window Warp's
Store product ID is `9NVBS6W8RV54`. Before enabling the workflow, confirm that
the app's MSIX identity and publisher in Partner Center match
`desktop/packaging/msix/AppxManifest.xml`.

One-time account setup:

1. Associate a Microsoft Entra tenant with the Partner Center account. Register
   an Entra application and add it under Partner Center's **Account settings →
   User management → Microsoft Entra applications**, with the Manager role.
2. Create a client secret for that application. In the repository's
   [Actions secrets](https://github.com/Ryushe/window-warp/settings/secrets/actions),
   set `AZURE_AD_TENANT_ID`, `AZURE_AD_APPLICATION_CLIENT_ID`,
   `AZURE_AD_APPLICATION_SECRET`, and `SELLER_ID` to the corresponding tenant,
   application, secret value, and Partner Center seller IDs. Never put their
   values in the repository or chat. The client secret is shown only once.
3. Optionally set the repository Actions variable `WINDOW_WARP_FIREFOX_ADDON_URL`
   to override the published Firefox listing URL for Store builds.
4. After the workflow is integrated into the default branch, run **Publish
   Microsoft Store update** manually from the Actions tab. This manual run only
   verifies access and app identity; it does not create or change a submission.

For each **stable** GitHub release, `.github/workflows/microsoft-store.yml`
checks the release tag, runs the desktop checks, builds an MSIX from that commit,
and submits it using the Microsoft Store CLI. Pre-releases do not submit. The
workflow keeps the package as an Actions artifact; Microsoft certification
still determines when the update becomes available. Confirm its result in
Partner Center. A release created by another workflow using `GITHUB_TOKEN` does
not normally trigger a release-event workflow; see the Firefox section above.

The CLI replaces a pending Partner Center submission when publishing. The
workflow checks for one immediately before submission and stops if it finds
one; finish or remove that draft deliberately before rerunning the release.
This check is not atomic with publishing, so do not create a Partner Center
draft while the Store workflow is running. Microsoft documents this behavior in
its [MSIX CLI reference](https://learn.microsoft.com/en-us/windows/apps/publish/msstore-dev-cli/publish-command).
Run `desktop/tests/windows/check-msstore.ps1` to exercise the read-only checks
without credentials. GitHub can run the release workflow from a tagged commit
that contains it even before that commit is merged into `main`; do not publish
a stable tag from this branch before integration and account checks. The manual
Actions run is available after the workflow exists on the default branch.

Script index: `desktop/scripts/check-msstore.ps1` checks the Store account,
package identity, and existing submission without modifying Partner Center.

## Chrome Web Store

Google's [Chrome Web Store API](https://developer.chrome.com/docs/webstore/using-api)
can upload and submit updates after the developer account and store listing are
configured. A first listing needs its Store listing and Privacy fields completed
in the dashboard, and publishing requires two-step verification. Enable the API
in a Google Cloud project and authorize either an OAuth client or a
[service account](https://developer.chrome.com/docs/webstore/service-accounts)
for the publisher. A future stable-release workflow needs the publisher ID,
extension ID, authorized credentials, and a versioned Chromium package; Google
reviews submissions before publishing. No Chrome workflow is enabled until the
listing and credentials are available.

## Linux Debian package

Build the KWin companion against the exact target distribution's KWin SDK,
then package it with the release executable:

```sh
cd desktop
export WARP_COMPANION_STAGE=/absolute/path/to/companion-stage
export WARP_KWIN_PACKAGE_VERSION="$(dpkg-query -W -f='${Version}' kwin-common)"
bash tests/kde/build.sh
```

The 0.1.8 package targets Linux Mint 22.2 amd64 with KDE Plasma 5 on Wayland
and pins `kwin-common` to `4:5.27.11-0ubuntu3`; it is not a universal Plasma
package. See `tests/kde/README.md` for the SDK, isolated compositor,
and native GUI tests. Test installation, upgrade, and login behavior on the
target distribution before publishing.

The package's visible `window-warp.desktop` matches the Wayland application
ID and uses the uniquely named `com.windowwarp.desktop` icon. The generated
legacy entry stays available but hidden from launchers to avoid duplicates.

## Linux Arch package

The local recipe in `desktop/packaging/arch/README.md` builds a pacman package
against the installed KWin SDK. It includes a compatibility gate for KWin
updates. Treat it as experimental until its build, installation, upgrade,
restart, and native shortcut tests have passed for the exact target. It is not
an AUR release. RPM packages and desktop backends other than KWin remain future
work; do not list them as supported until built and tested.
