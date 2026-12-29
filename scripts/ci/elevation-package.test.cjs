const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const dir = 'apps/quickthorn-desktop/';
const binaries = ['quickthorn-elevate', 'quickthorn-cli', 'quickthorn-tui'];
test('Debian installs siblings and a fresh administrator challenge', () => {
  const { files } = JSON.parse(fs.readFileSync(dir+'package-deb.json')).bundle.linux.deb;
  for (const name of binaries) assert.equal(files['/usr/bin/'+name], '../../target/release/'+name);
  const policy = fs.readFileSync(dir+files['/usr/share/polkit-1/actions/org.quickthorn.elevated-retry.policy'], 'utf8');
  assert.match(policy, /<action id="org.quickthorn.elevated-retry">/);
  assert.match(policy, /<allow_active>auth_admin<\/allow_active>/);
  assert.match(policy, /org.freedesktop.policykit.exec.path">\/usr\/bin\/quickthorn-elevate</);
  assert.doesNotMatch(policy, /auth_admin_keep/);
});
test('MSI includes all sidecars and both release paths use the override', () => {
  const conf = JSON.parse(fs.readFileSync(dir+'package-msi.json'));
  for (const name of binaries) assert.ok(conf.bundle.externalBin.includes('../../target/release/'+name));
  const workflow = fs.readFileSync('.github/workflows/release.yml', 'utf8');
  assert.equal((workflow.match(/args: .*package-msi.json/g)||[]).length,2);
  assert.match(workflow,/--no-default-features/);
  assert.match(workflow, /Inspect per-machine MSI/);
  assert.ok(workflow.includes("org.quickthorn.elevated-retry.policy$" + "'"));
});
