// Writes the licence texts of everything Quickthorn ships into one file.
//
//   node scripts/third-party-notices.mjs           rewrite the file
//   node scripts/third-party-notices.mjs --check   fail when it is out of date
//
// It also fails when a library has a licence that is not on the GPLv3-compatible
// list below, or carries no licence text. Needs the crate sources (`cargo fetch`)
// and `npm ci` in the desktop frontend.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const output = path.join(root, 'apps/quickthorn-desktop/resources/THIRD-PARTY-NOTICES.txt');
const frontend = path.join(root, 'apps/quickthorn-desktop/frontend');
const shipped = ['quickthorn-desktop', 'quickthorn-tui', 'quickthorn-cli', 'quickthorn-elevate'];

// Checked against https://www.gnu.org/licenses/license-list.html. CDLA-Permissive-2.0
// (certificate data in webpki-roots) is not listed there; it only asks for its text.
const accepted = new Set([
  '0BSD', 'Apache-2.0', 'BSD-1-Clause', 'BSD-2-Clause', 'BSD-3-Clause', 'BSL-1.0', 'bzip2-1.0.6',
  'CC0-1.0', 'CDLA-Permissive-2.0', 'ISC', 'MIT', 'MIT-0', 'MPL-2.0', 'Unicode-3.0', 'Unlicense', 'Zlib',
]);

export function isAccepted(expression) {
  const logic = (expression ?? '')
    .replaceAll('/', ' OR ')
    .replace(/ WITH [\w.-]+/g, '')
    .replace(/[\w.-]+/g, (id) => (id === 'OR' ? '||' : id === 'AND' ? '&&' : String(accepted.has(id))));
  // Only true, false, ||, && and brackets may reach the evaluation.
  if (!/^(true|false|\|\||&&|[()\s])+$/.test(logic)) return false;
  try {
    return Boolean(Function(`return (${logic})`)());
  } catch {
    return false; // free text, not a licence expression
  }
}

// Libraries whose package leaves out its licence text: the text from their source
// repository, or from another package of the same project or licence.
const missingTexts = {
  'https://github.com/madsmtm/objc2': 'scripts/licences/objc2.txt',
  'https://github.com/wravery/webview2-rs': 'scripts/licences/webview2-rs.txt',
  'https://github.com/OpenByteDev/dlopen2': 'scripts/licences/dlopen2.txt',
  'https://github.com/dropbox/rust-alloc-no-stdlib': { crate: 'alloc-no-stdlib' },
  'https://github.com/DoumanAsh/clipboard-win': { crate: 'error-code' },
  'https://github.com/servo/stylo': { crate: 'cssparser' },
};

const licenceName = /^(.*[-_.])?(licen[sc]e|copying|unlicense|notice|copyright)([-_. ].*)?$/i;
const sourceFile = /\.(rs|c|h|py|go|js|ts|json|toml|cmake|sh)$/i;

const read = (file) => fs.readFileSync(file, 'utf8').replaceAll('\r', '').trim();
const byName = (a, b) => (a < b ? -1 : a > b ? 1 : 0);

function licenceFiles(dir) {
  return fs
    .readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && licenceName.test(entry.name) && !sourceFile.test(entry.name))
    .map((entry) => path.relative(dir, path.join(entry.parentPath, entry.name)).replaceAll('\\', '/'))
    .filter((file) => !/(^|\/)(node_modules|tests)\//.test(file))
    .sort(byName);
}

function rustLibraries() {
  const metadata = JSON.parse(
    execFileSync('cargo', ['metadata', '--locked', '--format-version', '1'], {
      cwd: root,
      maxBuffer: 1 << 29,
      stdio: ['ignore', 'pipe', 'inherit'],
    }),
  );
  const packages = new Map(metadata.packages.map((p) => [p.id, p]));
  const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
  const seen = new Set(metadata.packages.filter((p) => !p.source && shipped.includes(p.name)).map((p) => p.id));
  if (seen.size !== shipped.length) throw new Error(`expected the programs ${shipped.join(', ')}`);
  // Every system's libraries, so the result is the same wherever this runs.
  // A Set visits members added while looping, so this walks the whole tree.
  for (const id of seen) {
    for (const dep of nodes.get(id).deps) {
      if (dep.dep_kinds.some((kind) => kind.kind === null)) seen.add(dep.pkg);
    }
  }
  return [...seen].map((id) => packages.get(id)).filter((p) => p.source)
    .map((p) => ({ ...p, dir: path.dirname(p.manifest_path) }));
}

function npmLibraries() {
  const { packages } = JSON.parse(fs.readFileSync(path.join(frontend, 'package-lock.json'), 'utf8'));
  return Object.entries(packages)
    .filter(([location, p]) => location && !p.dev && !p.devOptional)
    .map(([location, p]) => ({
      name: location.replace(/.*node_modules\//, ''),
      version: p.version,
      license: p.license,
      dir: path.join(frontend, location),
    }));
}

function build() {
  const libraries = [...rustLibraries(), ...npmLibraries()]
    .sort((a, b) => byName(a.name, b.name) || byName(a.version, b.version));
  const texts = new Map();
  const problems = [];
  const add = (label, text) => {
    const key = text.replace(/\s+/g, ' ');
    if (!texts.has(key)) texts.set(key, { text, labels: [] });
    texts.get(key).labels.push(label);
  };
  const apache = read(path.join(libraries.find((l) => l.name === 'anyhow').dir, 'LICENSE-APACHE'));

  for (const library of libraries) {
    const label = `${library.name} ${library.version}`;
    if (!isAccepted(library.license)) problems.push(`${label}: licence "${library.license}" is not on the accepted list`);
    const files = licenceFiles(library.dir);
    let complete = false;
    for (const file of files) {
      const text = read(path.join(library.dir, file));
      add(`${label} (${file})`, text);
      // Shorter ones only name the licence, without its terms.
      if (!file.includes('/') && text.length > 600) complete = true;
    }
    if (complete) continue;

    const source = missingTexts[(library.repository ?? '').replace(/(\.git)?\/?$/, '')];
    if (source?.crate) {
      const { dir } = libraries.find((l) => l.name === source.crate);
      add(label, read(path.join(dir, 'LICENSE')));
    } else if (source) {
      add(label, read(path.join(root, source)));
    } else if (/Apache-2\.0/.test(library.license)) {
      add(label, apache);
    } else {
      problems.push(`${label}: no licence text; add its source to missingTexts`);
    }
  }
  add('Rust standard library', read(path.join(root, 'scripts/licences/rust-standard-library.txt')));
  add('Microsoft WebView2 loader (Windows)', read(path.join(root, 'scripts/licences/microsoft-webview2-sdk.txt')));
  add('musl C library (static Linux terminal app)', read(path.join(root, 'scripts/licences/musl.txt')));
  if (problems.length) throw new Error(`third-party licences:\n  ${problems.join('\n  ')}`);

  const line = '='.repeat(72);
  return [
    'Third-party software in Quickthorn',
    '',
    'Quickthorn itself is licensed under the GNU General Public License, version 3 only.',
    'It uses the libraries below under their own licences. The list covers Windows,',
    'Linux and macOS, so your copy may not contain all of them. Their source code is',
    'at the address shown, or at crates.io (Rust) and npmjs.com (JavaScript).',
    'The licence texts follow the list. Identical texts appear once.',
    '',
    'Generated by scripts/third-party-notices.mjs. Do not edit by hand.',
    '',
    ...libraries.map((l) => `${l.name} ${l.version} | ${l.license}${l.repository ? ` | ${l.repository}` : ''}`),
    ...[...texts.values()].flatMap(({ text, labels }) => ['', line, ...labels, line, '', text]),
    '',
  ].join('\n');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const notices = build();
  if (!process.argv.includes('--check')) {
    fs.writeFileSync(output, notices);
    console.log(`wrote ${path.relative(root, output)}`);
  } else if (!fs.existsSync(output) || fs.readFileSync(output, 'utf8').replaceAll('\r\n', '\n') !== notices) {
    console.error('THIRD-PARTY-NOTICES.txt is out of date. Run: node scripts/third-party-notices.mjs');
    process.exit(1);
  }
}
