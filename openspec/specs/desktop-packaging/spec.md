# desktop-packaging Specification

## Purpose
TBD - created by archiving change phase-7-packaging. Update Purpose after archive.
## Requirements
### Requirement: Desktop bundle is active with MVP installer targets
`apps/quickthorn-desktop/tauri.conf.json` SHALL enable bundling (`bundle.active`
true) and SHALL declare installer targets covering Linux AppImage and deb,
Windows MSI, and macOS application plus dmg. The configured targets SHALL be
sufficient for `cargo tauri build` (or the release workflow's equivalent) to
attempt production of those artifact kinds on the matching OS.

#### Scenario: Bundle config lists the MVP matrix
- **WHEN** a reader inspects `apps/quickthorn-desktop/tauri.conf.json`
- **THEN** bundling is active and the target set includes AppImage, deb, MSI,
  and macOS app/dmg (or Tauri's equivalent target names for those formats)

### Requirement: Icon set is complete for bundlers
The desktop app SHALL ship icon assets under `apps/quickthorn-desktop/icons/` that
satisfy Tauri's bundler requirements for Linux, Windows, and macOS (including
formats such as `.icns` / sized PNGs as required by the configured Tauri
version), derived from the canonical product artwork already in the tree.
The canonical artwork SHALL be the selected Stem mark at
`design/identity/app-icon.svg`, with its heavier drawing in
`design/identity/app-icon-small.svg` for icons of 32 pixels and less. Every shipped app-icon size and native icon
container SHALL derive from these sources, including the frontend favicon.
Linux window and launcher icons SHALL draw the mark at 28/32 of the canvas with a
transparent margin, so it matches its taskbar neighbours; Windows icons SHALL fill
the canvas.

#### Scenario: Selected app mark reaches every packaging surface
- **WHEN** desktop application and installer artifacts are built
- **THEN** the window icon, Linux launcher icons, Windows executable and installer
  icons, and macOS application icon use the Stem
- **AND** the frontend browser favicon uses the same canonical artwork

#### Scenario: Linux icon is the same size as its neighbours
- **WHEN** Quickthorn runs or is installed on Linux
- **THEN** its window and launcher icons leave a clear margin of 1/16 of the canvas
  on each side

#### Scenario: Bundler does not fail for missing icons
- **WHEN** a release or local `tauri build` runs on a supported OS with
  bundling enabled
- **THEN** the build does not fail solely due to missing or incomplete icon
  files in the configured `bundle.icon` list

### Requirement: Local packaging path is documented
`docs/packaging.md` SHALL document how to produce installers locally (prereqs,
`cargo tauri build` or equivalent from the documented working directory), which
artifacts appear where, and that unsigned builds are expected until signing
secrets are configured.

#### Scenario: Contributor can find the local build steps
- **WHEN** a contributor opens `docs/packaging.md`
- **THEN** they can follow the documented steps to attempt a local installer
  build without reading the GitHub workflow source
