# Packaging Quickthorn Desktop

How to build installers for `quickthorn-desktop` locally, what the release workflow
produces, and how signing secrets fit in. Driving the app itself is covered in
[running-quickthorn.md](running-quickthorn.md); the soak release gate is in
[soak.md](soak.md).

Related: [`.github/workflows/release.yml`](../.github/workflows/release.yml),
[`apps/quickthorn-desktop/tauri.conf.json`](../apps/quickthorn-desktop/tauri.conf.json).

## Local build

Local builds are for testing only. **Publish only files built by the release
workflow**: programs built on your own computer contain its user folder path,
including your user name, in error messages from Rust and C libraries.

Work from `apps/quickthorn-desktop` (Tauri config root). Tauri starts
`beforeBuildCommand` in the folder that holds `package.json`
(`apps/quickthorn-desktop/frontend`), whichever folder you call it from.

### Prerequisites

- Rust toolchain that can build the workspace (`cargo build -p quickthorn-desktop`).
- Node.js + npm for the SolidJS frontend.
- Platform bundler deps:
  - **Linux:** WebKitGTK 4.1 (same stack as desktop CI), `patchelf` on `PATH`
    for AppImage. If AppImageLauncher intercepts linuxdeploy, set
    `APPIMAGELAUNCHER_DISABLE=1` (and often `APPIMAGE_EXTRACT_AND_RUN=1`).
    Install `gvfs` too: its GLib plugin is copied into the AppImage, and network
    shares do not open without it.
  - **Windows / macOS:** host OS tooling required by Tauri for MSI / app+dmg
    (builds for those targets only succeed on matching hosts or CI).

### Commands

```bash
cd apps/quickthorn-desktop

# Frontend (or rely on beforeBuildCommand during tauri build)
npm --prefix frontend ci
npm --prefix frontend run build

# Prefer the pinned CLI via npm when `cargo tauri` is not installed globally.
# Skip beforeBuildCommand when dist/ is already fresh:
export APPIMAGELAUNCHER_DISABLE=1   # Linux AppImage hosts
export APPIMAGE_EXTRACT_AND_RUN=1   # optional; helps some AppImage hosts

npm exec --yes --package=@tauri-apps/cli@2 -- \
  tauri build --bundles deb,appimage --ci \
  --config '{"build":{"beforeBuildCommand":""}}'
```

On Windows use `--bundles msi`; on macOS `--bundles app,dmg` (or omit
`--bundles` and let `bundle.targets` in `tauri.conf.json` drive the matrix for
the current OS).

Equivalent with a global Tauri CLI from the same directory:

```bash
cargo tauri build
```

## App icon

The app icon is the **Stem** (2026-12-29): two blue panes, and between them a white
stem with one thorn to each side. Its editable source is
[`design/identity/app-icon.svg`](../design/identity/app-icon.svg). Icons of 32
pixels and less come from `app-icon-small.svg` beside it, with a wider stem,
because thin parts vanish at that size. Both fill the whole square with bright
colour, so the icon looks as big as its neighbours on the Windows taskbar.

Linux taskbars draw icons at full canvas size, and their usual icons keep a margin.
So Linux has its own set in `icons/linux/`: the same drawings at 28 of 32 pixels, the
size Firefox has there. `tauri.linux.conf.json` replaces the icon list with that set.

Tauri's `bundle.icon` list supplies the default window icon and the Linux,
Windows, and macOS bundle/installer icons. The release workflow uses that same
configuration; it has no separate installer artwork override.

Linux also sets the native GTK window icon list explicitly at startup (32, 64,
128 and 256 pixels). This makes the taskbar icon available in direct `cargo run`
builds without installing a launcher, and lets the desktop choose a matching size.
On X11, verify a running window with
`python3 scripts/check-taskbar-icon.py WINDOW_ID` (find its ID with `xwininfo`).

Regenerate all platform assets (needs the Tauri CLI and Python with Pillow):

```bash
python scripts/build-icons.py
```

This also refreshes the checked-in Windows Store, Android, and iOS variants.
`frontend/index.html` references `public/quickthorn.svg` as its favicon; Vite copies it
into the frontend build. Historical design comparisons and spike assets are not
shipping icon sources.

## Artifact matrix

Tauri writes under Cargo’s release target dir, then `bundle/`. With the default
workspace `target/` at the repo root:

| Kind | Relative path under `target/` |
| ---- | ----------------------------- |
| Binary | `release/quickthorn-desktop` |
| Debian | `release/bundle/deb/Quickthorn_<version>_amd64.deb` |
| AppImage | `release/bundle/appimage/Quickthorn_<version>_amd64.AppImage` |
| Windows MSI | `release/bundle/msi/…` (Windows hosts / CI) |
| macOS app | `release/bundle/macos/Quickthorn.app` (macOS hosts / CI) |
| macOS dmg | `release/bundle/dmg/…` (macOS hosts / CI) |

`bundle.targets` includes `appimage`, `deb`, `msi`, `app`, `dmg`. A given host
only produces the formats for its OS. If `CARGO_TARGET_DIR` is redirected, the
same layout lives under that directory instead of workspace `target/`.

## Administrator retry

Release builds include `quickthorn-elevate`, `quickthorn-cli` and `quickthorn-tui` beside the
desktop executable. Build those binaries in release mode without development
fixtures before bundling. The release workflow supplies `package-msi.json`
on Windows and `package-deb.json` on Linux. A desktop-only developer build
does not exercise the installed helper.

- Install the MSI per machine under Program Files. The workflow checks
  `ALLUSERS=1` and the component directory for each executable. Verify the
  installed files and parent directory deny writes to ordinary users.
- The Debian package installs the executables in `/usr/bin` as root, mode
  0755, and `org.quickthorn.elevated-retry.policy` in
  `/usr/share/polkit-1/actions` as root, mode 0644. The action binds
  `/usr/bin/quickthorn-elevate` to `auth_admin` for every request. No cached
  authorization or persistent service is used. Inspect the package with
  `dpkg-deb --contents` and test with an interactive polkit agent.

AppImage, portable executables and macOS do not offer administrator retry.
Do not place a helper in a user-writable directory to enable it.

## Release workflow

[`.github/workflows/release.yml`](../.github/workflows/release.yml):

| Trigger | Behavior |
| ------- | -------- |
| Push tag `v*.*.*` | Matrix build (Ubuntu 22.04 / windows / macos) → **draft** GitHub Release with installer artifacts |
| `workflow_dispatch` | Same matrix build → upload **workflow** artifacts only (no GitHub Release) |

Draft Releases are intentional: humans review assets before publishing. The
Release body is written for visitors. The soak prerequisite is a step for whoever
cuts the tag ([below](#cutting-a-release-tag)); the packaging job does **not** re-run
or mechanically enforce full-profile soak.

## Optional signing secrets

Until these are configured in the GitHub repo/org secrets, draft Releases and
dispatch dry-runs ship **unsigned** installers. Gatekeeper (macOS) and
SmartScreen (Windows) warnings are expected. Missing or empty secrets must not
fail the job.

| Secret | Platform | Purpose |
| ------ | -------- | ------- |
| `APPLE_CERTIFICATE` | macOS | Base64-encoded Developer ID Application `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | macOS | Password for the `.p12` |
| `APPLE_SIGNING_IDENTITY` | macOS | codesign identity string (e.g. `Developer ID Application: …`) |
| `APPLE_ID` | macOS | Apple ID for notarization |
| `APPLE_APP_SPECIFIC_PASSWORD` | macOS | App-specific password for notarization; `release.yml` also maps it to `APPLE_PASSWORD` (what Tauri reads) |
| `APPLE_TEAM_ID` | macOS | Team ID for notarization |
| `WINDOWS_CERTIFICATE` | Windows | Base64-encoded Authenticode PFX/P12 |
| `WINDOWS_CERTIFICATE_PASSWORD` | Windows | Password for the Windows certificate |

`GITHUB_TOKEN` is provided by Actions automatically; it is not a signing secret.

### Omit-empty mechanism

GitHub Actions injects an **empty string** for unset secrets when you write
`env: APPLE_CERTIFICATE: ${{ secrets.APPLE_CERTIFICATE }}` on a step. That is
**not** the same as leaving the variable unset. `tauri-apps/tauri-action`
treats a present-but-empty cert as “try to import”, which fails (especially on
macOS). See [tauri-apps/tauri-action#809](https://github.com/tauri-apps/tauri-action/issues/809).

`release.yml` therefore:

1. Runs an **Export optional signing env** step that reads each secret into that
   step’s `env` only.
2. Appends a name to `$GITHUB_ENV` **only when** the value is non-empty
   (`[ -n "$value" ]`), using a heredoc delimiter for multiline-safe values.
3. Keeps `APPLE_*` / `WINDOWS_*` **out** of the tauri-action steps’ `env:`
   blocks (those steps only set `GITHUB_TOKEN` and `APPIMAGELAUNCHER_DISABLE`).
   Signing vars reach tauri-action solely via `GITHUB_ENV` when exported.

If a secret is missing or empty, it is never written to `GITHUB_ENV`, so
tauri-action never sees it and the unsigned path proceeds.

## Cutting a release tag

Close the [release readiness items](roadmap.md#9-release-readiness-review-2026-12-18)
first. Call a system a preview where its checks have not been run.

1. Confirm green full-profile soak on reference hardware per
   [soak.md](soak.md) (human process gate — packaging CI does not replace it).
2. Update "What's new" in the `releaseBody` of `release.yml`, then push a version tag matching `v*.*.*` (from the intended commit on `master`).
3. Wait for `release.yml` to finish; open the **draft** GitHub Release.
4. Use only the files this workflow attached, never a local build (see
   [Local build](#local-build)). Verify installer artifacts for each OS; note whether builds are still
   unsigned (secrets not configured) and say so in the release notes.
5. Publish the Release only when ready; clean up abandoned drafts deliberately.
   Publishing announces it: running desktop apps show a note within a day
   ([ADR-0228](adr/0228-quickthorn-says-when-a-newer-version-exists.md)). They read the tag, so
   keep it `v<major>.<minor>.<patch>`, and make sure the files are attached first.

Do not treat a green packaging workflow as proof that soak passed.

## winget

`node scripts/winget-manifest.mjs <version> <folder>` writes the three manifest files
for a **published** release. Copy them to `manifests/i/izkac/Quickthorn/<version>/` in a fork of
[winget-pkgs](https://github.com/microsoft/winget-pkgs), check them with
`winget validate --manifest <folder>` and `winget install --manifest <folder>`, and open
one pull request per version. The publisher in `tauri.conf.json` must stay the same,
because winget matches installed programs by name and publisher.

## Licenses and source code

Quickthorn uses the [GNU GPL version 3 only](../LICENSE). Before publishing binaries,
include the license and applicable third-party notices. Alongside the downloads,
provide free access to the complete corresponding source for that exact build,
including build scripts and any changes to dependencies. Verify the source
from a clean checkout. See [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6).

Keep the optional `unrar` feature off in distributed builds. The native UnRAR
code bundled by `unrar_sys` has restrictions beyond the Rust wrapper's
license. Quickthorn grants no linking exception for it. See [ADR-0031](adr/0031-rar-behind-default-off-unrar-feature.md).

## Third-party notices

[`THIRD-PARTY-NOTICES.txt`](../apps/quickthorn-desktop/resources/THIRD-PARTY-NOTICES.txt)
holds the licence texts of every Rust and JavaScript library Quickthorn ships.
Desktop bundles include it as a Tauri resource.

`quickthorn-tui` ships inside the Windows and Debian installers. There is no separate
single-file Linux download
([ADR-0221](adr/0221-no-static-linux-tui-download.md)).

Rewrite it after every dependency change, and commit it with that change:

```sh
cargo fetch --locked
npm --prefix apps/quickthorn-desktop/frontend ci
node scripts/third-party-notices.mjs
```

The script fails when a library has no licence text, or a licence that is not
on its GPLv3-compatible list. The release workflow runs it with `--check` and
stops when the file is out of date.

The `openspec-*` agent skills in this repository come from OpenSpec (MIT). Their
licence text is in [`scripts/licences/openspec.txt`](../scripts/licences/openspec.txt).
They are not part of any Quickthorn download.
