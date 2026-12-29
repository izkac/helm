// Writes the winget manifest of a published Quickthorn release:
//   node scripts/winget-manifest.mjs 0.9.2 <folder>
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [version, folder] = process.argv.slice(2);
if (!/^\d+\.\d+\.\d+$/.test(version ?? "") || !folder) {
  console.error("usage: node scripts/winget-manifest.mjs <version> <folder>");
  process.exit(2);
}
const repo = "https://github.com/izkac/quickthorn";
const conf = new URL("../apps/quickthorn-desktop/tauri.conf.json", import.meta.url);
const { publisher } = JSON.parse(readFileSync(conf, "utf8")).bundle;

const answer = await fetch(`https://api.github.com/repos/izkac/quickthorn/releases/tags/v${version}`);
if (!answer.ok) throw new Error(`v${version} is not published (${answer.status})`);
const release = await answer.json();
const msi = release.assets.find((asset) => asset.name.endsWith("_x64_en-US.msi"));
const sha = /^sha256:([0-9a-f]{64})$/.exec(msi?.digest ?? "")?.[1];
if (!sha) throw new Error("the release has no .msi with a SHA-256 digest");

const id = "izkac.Quickthorn";
const manifest = (type, body) => `# yaml-language-server: $schema=https://aka.ms/winget-manifest.${type}.1.28.0.schema.json

PackageIdentifier: ${id}
PackageVersion: ${version}
${body}ManifestType: ${type}
ManifestVersion: 1.28.0
`;
const files = {
  [`${id}.yaml`]: manifest("version", "DefaultLocale: en-US\n"),
  // The UpgradeCode is the same in every version. It ties an installed Quickthorn to this package.
  [`${id}.installer.yaml`]: manifest("installer", `Platform:
- Windows.Desktop
InstallerType: wix
Scope: machine
ElevationRequirement: elevationRequired
UpgradeBehavior: install
ReleaseDate: ${release.published_at.slice(0, 10)}
AppsAndFeaturesEntries:
- DisplayName: Quickthorn
  Publisher: ${publisher}
  UpgradeCode: '{6817053D-BC3B-53C7-A9D8-49ED79A4EB70}'
Installers:
- Architecture: x64
  InstallerUrl: ${msi.browser_download_url}
  InstallerSha256: ${sha.toUpperCase()}
`),
  [`${id}.locale.en-US.yaml`]: manifest("defaultLocale", `PackageLocale: en-US
Publisher: ${publisher}
PublisherUrl: https://github.com/izkac
PublisherSupportUrl: ${repo}/issues
PackageName: Quickthorn
PackageUrl: ${repo}
License: GPL-3.0-only
LicenseUrl: ${repo}/blob/v${version}/LICENSE
ShortDescription: A fast, careful two-pane file manager with undo, Git and full keyboard control.
Description: |-
  Quickthorn shows two folders side by side and lets you do everything from the keyboard, with Total Commander shortcuts.
  It can undo copies, moves, renames and deletes, shows Git and SVN changes, and compares and synchronizes folders.
  A terminal version and a command-line tool are included.
Tags:
- dual-pane
- file-manager
- git
- keyboard
- open-source
- total-commander
ReleaseNotesUrl: ${release.html_url}
`),
};
mkdirSync(folder, { recursive: true });
for (const [name, text] of Object.entries(files)) writeFileSync(join(folder, name), text);
console.log(`${Object.keys(files).length} files for ${id} ${version} in ${folder}`);
