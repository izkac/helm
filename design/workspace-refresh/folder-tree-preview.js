// Local design fixtures. All actions affect only the current preview.
'use strict';

const $ = selector => document.querySelector(selector);
const $$ = selector => [...document.querySelectorAll(selector)];
const icon = (name, className = '') => `<svg class="${className}" aria-hidden="true"><use href="#i-${name}"/></svg>`;
const opposite = side => side === 'left' ? 'right' : 'left';
const paneLabel = side => side === 'left' ? 'Left pane' : 'Right pane';
const app = $('#app');
const workspace = $('#workspace');
const menu = $('#node-menu');
const settings = $('#settings-layer');

const frames = {
  F01: { layout: 'shared', note: 'Blue fill shows the followed folder. The brass outline shows the tree cursor. Click the right pane to see the shared tree follow it.' },
  F02: { layout: 'per_pane', note: 'Each column follows its own pane. Click a file pane to change the active pane. The roots stay with their respective panes.' },
  F03: { layout: 'off', temporary: true, note: 'Alt+F10 opens the temporary column when the layout is Off. Focus a tree row and press Esc or Tab to dismiss, or press Enter to open the folder and return to the pane.' },
  F04: { layout: 'off', inPane: 'left', note: 'The left tab keeps its path while its file list is replaced. Enter opens the cursor folder in the right pane. Ctrl+F8 brings back the left file list.' },
  F05: { layout: 'off', states: true, note: 'Compare the same row treatment across providers. Click the chevron on incoming to cancel the stalled sample.' },
  F06: { layout: 'shared', theme: 'night', note: 'The same shared tree in Night Quickthorn. Move the cursor up to Quickthorn to see the followed fill and cursor outline together.' },
  F07: { layout: 'per_pane', width: 166, note: '960 × 720 window. The narrower columns keep both trees visible. Filters move below the paths and the listings keep Name and Size.' },
  F08: { layout: 'shared', menu: true, note: 'The menu is anchored to the cursor row. Drag the highlighted divider or focus it and use Left and Right to resize the column.' },
  F09: { layout: 'shared', settings: true, note: 'Choose a layout to update the miniature and sample workspace. Reset to default selects Off.' },
};

function folder(name, children = [], details = {}) {
  return { name, children, ...details };
}

const drives = {
  'C:': folder('C:', [
    folder('Downloads'),
    folder('Projects', [
      folder('Quickthorn', [
        folder('apps', [folder('quickthorn-desktop'), folder('quickthorn-tui')]),
        folder('crates', [folder('quickthorn-api'), folder('quickthorn-core')]),
        folder('design', [folder('workspace-refresh')]),
        folder('docs', [folder('adr'), folder('agents')]),
        folder('openspec', [folder('changes'), folder('specs')]),
        folder('scripts'),
      ]),
      folder('Site'),
    ]),
    folder('Users'),
  ], { icon: 'drive' }),
  'D:': folder('D:', [
    folder('Backups', [
      folder('Quickthorn', [folder('quickthorn-2026-09-01'), folder('quickthorn-2026-09-03'), folder('quickthorn-2026-09-05')]),
      folder('Photos'),
    ]),
    folder('Documents'),
    folder('Media'),
  ], { icon: 'drive' }),
};

const stateSamples = {
  local: [
    folder('drafts', [], { state: 'not_loaded' }),
    folder('exports', [folder('release-001'), folder('release-002')], { state: 'truncated' }),
    folder('notes', [], { state: 'no_subfolders' }),
    folder('.config', [
      folder('backup.zip', [folder('photos')], { icon: 'archive' }),
    ], { hidden: true }),
  ],
  remote: [
    folder('builds', [], { state: 'loading' }),
    folder('cache', [], { state: 'slow' }),
    folder('incoming', [], { state: 'stalled' }),
    folder('private', [], { state: 'failed' }),
    folder('Studio SFTP', [], { state: 'unavailable' }),
  ],
};

const stateText = {
  not_loaded: 'Not loaded',
  loading: 'Loading…',
  slow: 'Taking longer…',
  stalled: 'Stalled',
  no_subfolders: 'No subfolders',
  truncated: '2,000 more subfolders',
  failed: 'Couldn’t load · Permission denied',
  unavailable: 'Unavailable · Connection closed',
};

let frame, layout, active, paths, temporary, inPane, treeWidths, viewStates, openMenu;

function showFrame(target) {
  const scene = frames[target] ?? frames.F01;
  frame = target in frames ? target : 'F01';
  $('#frame').value = frame;
  app.dataset.frame = frame;
  document.documentElement.dataset.theme = scene.theme ?? 'day';
  $('#frame-note').textContent = scene.note;
  $('#feedback').textContent = '';
  layout = scene.layout;
  active = 'left';
  paths = { left: 'C:/Projects/Quickthorn', right: 'D:/Backups/Quickthorn' };
  temporary = Boolean(scene.temporary);
  inPane = scene.inPane;
  treeWidths = new Map();
  viewStates = new Map();
  render();
  showSettings(Boolean(scene.settings));
  if (scene.menu) showMenu($('[data-view=shared] .cursor'), false);
}

function buildView(id, side, heading) {
  const sample = stateSamples[id];
  const followed = sample ? (id === 'local' ? '.config/backup.zip/photos' : '') : paths[side];
  let state = viewStates.get(id);
  if (state?.followed !== followed) {
    const root = followed.split('/')[0];
    const cursor = (
      !state && side === 'left' && ['F01', 'F03', 'F04', 'F06', 'F08'].includes(frame)
    ) ? 'C:/Projects/Quickthorn/docs' : followed || 'builds';
    const expanded = new Set(followed.split('/').slice(0, -1).map((_, index, parts) => parts.slice(0, index + 1).join('/')));
    // The sample begins with Quickthorn open so the cursor can be on docs.
    if (cursor.startsWith(followed + '/')) expanded.add(followed);
    if (id === 'local') expanded.add('exports');
    state = { followed, cursor, expanded, changed: new Map() };
    viewStates.set(id, state);
    if (!sample && followed === root) state.expanded.add(root);
  }
  const nodes = sample ?? [drives[followed.split('/')[0]]];
  return { id, side, heading, nodes, sample: Boolean(sample), state };
}

function populateBranch(tree, view, nodes, parent = '', level = 1) {
  for (const node of nodes) {
    const path = parent ? `${parent}/${node.name}` : node.name;
    let state = view.state.changed.get(path) ?? node.state ?? (node.hidden ? 'hidden' : node.icon === 'archive' ? 'archive' : '');
    if (state === 'truncated' && !view.state.expanded.has(path)) state = 'collapsed';
    const item = $('#treeitem-template').content.firstElementChild.cloneNode(true);
    const row = item.firstElementChild;
    const expander = row.querySelector('.expander');
    const name = row.querySelector('.node-name');
    const status = row.querySelector('.node-status');
    const canExpand = !['no_subfolders', 'unavailable'].includes(state);
    const loading = ['loading', 'slow', 'stalled'].includes(state);
    const expanded = canExpand && (view.state.expanded.has(path) || loading);

    item.folder = { node, view, path };
    item.dataset.state = state;
    item.setAttribute('aria-level', level);
    row.style.setProperty('--level', level);
    if (canExpand) {
      item.setAttribute('aria-expanded', expanded);
      expander.innerHTML = icon('chevron');
      expander.title = loading ? 'Collapse to cancel' : expanded ? 'Collapse' : 'Expand';
    } else {
      item.removeAttribute('aria-expanded');
    }
    if (path === view.state.followed) item.setAttribute('aria-current', 'location');
    if (path === view.state.cursor) markCursor(item, true);

    const glyph = node.icon ?? 'folder';
    expander.insertAdjacentHTML('afterend', icon(glyph, `node-glyph ${glyph}`));
    name.textContent = glyph === 'drive' ? node.name + '\\' : node.name;
    name.title = path;
    name.id = `${view.id}-name-${tree.closest('.tree')?.querySelectorAll('[role=treeitem]').length ?? 0}`;
    item.setAttribute('aria-labelledby', name.id);

    if (state in stateText || state === 'archive' || state === 'hidden') {
      status.id = name.id.replace('-name-', '-state-');
      item.setAttribute('aria-describedby', status.id);
      const stateIcon = { slow: 'clock', stalled: 'alert', failed: 'alert', unavailable: 'disconnect' }[state];
      if (stateIcon) status.innerHTML = icon(stateIcon);
      if (state === 'loading') status.innerHTML = '<span class="spinner" aria-hidden="true"></span>';
      status.append(stateText[state] ?? (state === 'archive' ? 'Mounted archive' : 'Hidden folder'));
    }
    tree.append(item);
    if (state === 'stalled' || state === 'truncated') {
      const detail = document.createElement('div');
      detail.className = 'tree-detail';
      if (state === 'stalled') {
        detail.textContent = 'Collapse to cancel';
        detail.id = `${status.id}-detail`;
        item.setAttribute('aria-describedby', `${status.id} ${detail.id}`);
      } else {
        detail.innerHTML = '<button class="text-button" type="button" tabindex="-1" data-open-remainder>Open in pane</button>';
        detail.firstElementChild.setAttribute('aria-label', 'Open in pane to see all subfolders');
        item.setAttribute('aria-keyshortcuts', 'Enter');
      }
      item.append(detail);
    }
    if (expanded && node.children.length) {
      const group = document.createElement('div');
      group.setAttribute('role', 'group');
      item.append(group);
      populateBranch(group, view, node.children, path, level + 1);
    }
  }
}

function markCursor(item, isCursor) {
  item.classList.toggle('cursor', isCursor);
  item.tabIndex = isCursor ? 0 : -1;
}

function cursorTo(item, focus = true) {
  const tree = item.closest('[role=tree]');
  const previous = tree.querySelector('.cursor');
  if (previous) markCursor(previous, false);
  markCursor(item, true);
  item.folder.view.state.cursor = item.folder.path;
  if (focus) item.focus();
}

function renderTree(host, view) {
  const tree = $('#tree-template').content.firstElementChild.cloneNode(true);
  tree.dataset.view = view.id;
  tree.setAttribute('aria-label', view.heading);
  const scroll = document.createElement('div');
  scroll.className = 'tree-scroll';
  scroll.append(tree);
  host.append(scroll);
  populateBranch(tree, view, view.nodes);
  if (!tree.querySelector('.cursor')) cursorTo(tree.firstElementChild, false);
}

function treeColumn(view) {
  const column = document.createElement('section');
  column.className = 'tree-column';
  column.id = `column-${view.id}`;
  const dismiss = temporary && !view.sample
    ? `<button class="icon-button" data-dismiss type="button" aria-label="Close temporary folder tree">${icon('close')}</button>`
    : '';
  column.innerHTML = `<div class="column-title">${icon('tree')}<span>${view.heading}</span>${dismiss}</div>`;
  if (!view.sample) {
    column.insertAdjacentHTML('beforeend', `<div class="tree-meta">Follows ${paneLabel(view.side).toLowerCase()}</div>`);
  }
  renderTree(column, view);
  if (!view.sample) {
    const hint = temporary ? '<kbd>Enter</kbd> Open · <kbd>Esc</kbd> Close' : '<kbd>Alt+F10</kbd> Focus tree';
    column.insertAdjacentHTML('beforeend', `<div class="tree-hint">${hint}</div>`);
  }
  return column;
}

function renderColumn(id, side) {
  const heading = temporary ? 'Temporary tree' : 'Folder tree';
  const slot = document.createElement('div');
  slot.className = `tree-slot${temporary ? ' temporary' : ''}`;
  slot.dataset.column = id;
  slot.style.setProperty('--tree-width', `${columnWidth(id)}px`);
  slot.append(treeColumn(buildView(id, side, heading)));
  if (!temporary) {
    slot.insertAdjacentHTML('beforeend', `<div class="separator" role="separator" tabindex="0"
      aria-label="Resize ${id === 'shared' ? 'shared' : side} folder tree" aria-orientation="vertical"
      aria-controls="column-${id}"></div>`);
  }
  workspace.append(slot);
}

function filesFor(path) {
  const [drive, ...segments] = path.split('/');
  let entry = drives[drive];
  for (const segment of segments) entry = entry?.children.find(child => child.name === segment);
  const folders = (entry?.children ?? []).map(child => [child.name, 'folder', '—']);
  if (path === 'C:/Projects/Quickthorn') {
    return [...folders, ['Cargo.lock', 'file', '87 KB'], ['Cargo.toml', 'file', '3 KB'], ['CHANGELOG.md', 'file', '36 KB'],
      ['LICENSE', 'file', '35 KB'], ['README.md', 'file', '12 KB'], ['architecture.pdf', 'file', '142 KB'],
      ['benchmarks.csv', 'file', '106 KB'], ['preview.png', 'file', '512 KB'], ['settings.toml', 'file', '10 KB']];
  }
  if (path === 'D:/Backups/Quickthorn') {
    return [...folders, ['backup-manifest.json', 'file', '4 KB'], ['quickthorn-source.tar.zst', 'archive', '1.2 GB'],
      ['notes.txt', 'file', '6 KB'], ['settings.toml', 'file', '2 KB'], ['verification.log', 'file', '18 KB']];
  }
  return [...folders, ['README.md', 'file', '4 KB']];
}

function renderPane(side) {
  const path = paths[side];
  const isLeft = side === 'left';
  const isTree = inPane === side;
  const tab = path === 'C:/Projects/Quickthorn' ? 'Projects' : path === 'D:/Backups/Quickthorn' ? 'Backup' : path.split('/').at(-1);
  const parts = path.replace(/^C:/, 'Local disk (C:)').replace(/^D:/, 'Archive SSD (D:)').split('/');
  const pane = document.createElement('section');
  pane.className = `pane${active === side ? ' active' : ''}`;
  pane.dataset.pane = side;
  pane.tabIndex = 0;
  pane.setAttribute('aria-label', `${paneLabel(side)}${active === side ? ', active' : ''}`);
  pane.innerHTML = `<div class="tabs"><span class="tab">${tab}</span>
      <span class="tab-extra">${isLeft ? 'Downloads' : 'Documents'}</span>
      ${active === side ? '<span class="active-label">Active pane</span>' : ''}</div>
    <div class="pathbar">${icon('drive')}
      <span class="path" title="${parts.join(' / ')}">${parts.join('<span class="path-sep">›</span>')}</span>
      ${isTree ? '' : `<span class="filter-sample">Filter files… ${icon('search')}</span>`}</div>`;

  if (isTree) {
    pane.insertAdjacentHTML('beforeend', `<div class="tree-mode"><strong>${icon('tree')}Folder tree</strong><span><kbd>Enter</kbd> Open in ${opposite(side)} pane</span></div>`);
    renderTree(pane, buildView('tab', side, `${paneLabel(side)} folder tree`));
    pane.insertAdjacentHTML('beforeend', '<div class="pane-footer"><span><kbd>Ctrl+F8</kbd> Show files</span></div>');
  } else {
    const files = filesFor(path);
    const selection = path === 'C:/Projects/Quickthorn';
    const rows = files.map(([name, glyph, size]) => {
      const selected = selection && ['architecture.pdf', 'benchmarks.csv'].includes(name);
      const cursor = name === 'README.md';
      const ext = name.includes('.') && glyph !== 'folder' ? name.split('.').at(-1) : '—';
      return `<tr class="${selected ? 'selected' : cursor ? 'file-cursor' : ''}"><td>${icon(glyph, glyph)}${name}</td><td>${ext}</td><td>${size}</td><td>06 Sep 2026</td></tr>`;
    }).join('');
    pane.insertAdjacentHTML('beforeend', `<div class="listing"><table aria-label="${paneLabel(side)} files">
      <thead><tr><th>Name</th><th>Ext</th><th>Size</th><th>Modified</th></tr></thead>
      <tbody><tr><td>${icon('arrow', 'up')}..</td><td></td><td></td><td></td></tr>${rows}</tbody></table></div>
      <div class="pane-footer"><span>${selection ? '2 files selected · 248 KB' : `${files.length} items`}</span>
      <span class="capacity">${path.startsWith('C:') ? '128 GB free' : '218 GB free'}<i aria-hidden="true"></i></span></div>`);
  }
  workspace.append(pane);
}

function renderStates() {
  const board = document.createElement('div');
  board.className = 'state-board';
  const local = treeColumn(buildView('local', 'left', 'Local folders'));
  const remote = treeColumn(buildView('remote', 'right', 'Remote folders'));
  remote.insertAdjacentHTML('beforeend', `<div class="no-tree" data-state="no_folder_tree">
    <strong>${icon('tree')}No folder tree here</strong>
    <small>Network shows connections. Open a shared folder to see its tree.</small></div>`);
  board.append(local, remote);
  workspace.append(board);
}

function columnWidth(id) {
  return treeWidths.get(id) ?? frames[frame].width ?? 218;
}

function resizeBounds() {
  const max = Math.min(330, Math.floor(workspace.clientWidth * 0.28));
  return { min: Math.min(156, max), max };
}

function updateSeparator(separator) {
  const { min, max } = resizeBounds();
  const width = Math.min(max, columnWidth(separator.parentElement.dataset.column));
  separator.setAttribute('aria-valuemin', min);
  separator.setAttribute('aria-valuemax', max);
  separator.setAttribute('aria-valuenow', width);
}

function setWidth(separator, width) {
  const { min, max } = resizeBounds();
  const slot = separator.parentElement;
  const clamped = Math.max(min, Math.min(max, width));
  treeWidths.set(slot.dataset.column, clamped);
  slot.style.setProperty('--tree-width', `${clamped}px`);
  updateSeparator(separator);
}

function render() {
  hideMenu();
  workspace.replaceChildren();
  if (frames[frame].states) {
    renderStates();
    return;
  }
  if (layout === 'shared' || temporary) renderColumn('shared', active);
  for (const side of ['left', 'right']) {
    if (layout === 'per_pane') renderColumn(side, side);
    renderPane(side);
  }
  for (const separator of $$('.separator')) updateSeparator(separator);
}

function focusTree(id) {
  $(`[data-view="${id}"] .cursor`)?.focus();
}

function returnToPane(side) {
  if (temporary) {
    temporary = false;
    render();
  }
  $(`[data-pane="${side}"]`)?.focus();
}

function openFolder(item, other = false) {
  const { view, path, node } = item.folder;
  if (item.dataset.state === 'unavailable') {
    $('#feedback').textContent = 'Couldn’t open folder. The connection is closed.';
    return;
  }
  const defaultPane = view.id === 'tab' ? opposite(view.side) : view.side;
  const target = other ? opposite(defaultPane) : defaultPane;
  if (view.sample) {
    $('#feedback').textContent = item.dataset.state === 'truncated'
      ? `The file pane would show all subfolders of ${node.name}.`
      : `${paneLabel(target)} would open ${node.name}.`;
    item.focus();
    return;
  }
  $('#feedback').textContent = `${paneLabel(target)} opened ${node.name}.`;
  paths[target] = path;
  if (view.id === 'tab' && target === view.side) inPane = null;
  const wasTemporary = temporary;
  temporary = false;
  render();
  if (wasTemporary || (view.id === 'tab' && !inPane)) returnToPane(target);
  else focusTree(view.id);
}

function toggleBranch(item, expand) {
  const { view, path, node } = item.folder;
  const state = item.dataset.state;
  const expanded = item.getAttribute('aria-expanded') === 'true';
  if (expand && expanded) {
    const child = item.querySelector('[role=group] > [role=treeitem]');
    if (child) cursorTo(child);
    return;
  }
  if (!expand && !expanded) {
    const parent = item.parentElement.closest('[role=treeitem]');
    if (parent) cursorTo(parent);
    return;
  }
  if (!item.hasAttribute('aria-expanded')) return;
  if (expand) {
    view.state.expanded.add(path);
    if (!['failed', 'truncated'].includes(node.state)) {
      view.state.changed.set(path, node.children.length ? '' : 'no_subfolders');
    }
  } else {
    view.state.expanded.delete(path);
    if (['loading', 'slow', 'stalled'].includes(state)) {
      view.state.changed.set(path, 'not_loaded');
      $('#feedback').textContent = `Cancelled loading ${node.name}.`;
    }
  }
  render();
  focusTree(view.id);
}

function reloadFolder(item) {
  const { node } = item.folder;
  const state = item.dataset.state;
  $('#feedback').textContent = ['failed', 'unavailable'].includes(state)
    ? stateText[state] + '.'
    : `Reloaded ${node.name} in the sample tree.`;
  item.focus();
}

function showMenu(item, takeFocus = true) {
  cursorTo(item, false);
  openMenu = item;
  const { view } = item.folder;
  const buttons = [...menu.querySelectorAll('button')];
  buttons[0].firstElementChild.textContent = view.id === 'tab' ? `Open in ${opposite(view.side)} pane` : 'Open';
  buttons[1].firstElementChild.textContent = view.id === 'tab' ? `Open in ${view.side} pane` : 'Open in other pane';
  for (const button of buttons.slice(0, 2)) button.disabled = item.dataset.state === 'unavailable';
  menu.hidden = false;
  const row = item.firstElementChild.getBoundingClientRect();
  const bounds = app.getBoundingClientRect();
  menu.style.left = `${Math.max(4, Math.min(row.right - bounds.left + 4, bounds.width - menu.offsetWidth - 8))}px`;
  menu.style.top = `${Math.max(4, Math.min(row.top - bounds.top, bounds.height - menu.offsetHeight - 8))}px`;
  if (takeFocus) buttons.find(button => !button.disabled).focus();
}

function hideMenu(returnFocus = false) {
  const previous = openMenu;
  openMenu = null;
  menu.hidden = true;
  if (returnFocus) previous?.focus();
}

function changeLayout(value) {
  layout = value;
  temporary = false;
  $(`[name=tree-layout][value="${layout}"]`).checked = true;
  $('#layout-preview').dataset.layout = layout;
  render();
}

function showSettings(show) {
  settings.hidden = !show;
  app.querySelector('.toolbar').inert = show;
  workspace.inert = show;
  if (show) {
    hideMenu();
    $('#layout-preview').dataset.layout = layout;
    $(`[name=tree-layout][value="${layout}"]`).checked = true;
  }
}

function closeSettings() {
  showSettings(false);
  $('#show-settings').focus();
}

$('#frame').addEventListener('change', event => showFrame(event.target.value));
$('#reset-frame').addEventListener('click', () => showFrame(frame));
$('#show-settings').addEventListener('click', () => {
  showSettings(true);
  $('#close-settings').focus();
});
$('#close-settings').addEventListener('click', closeSettings);
$('#done-settings').addEventListener('click', closeSettings);
$('#reset-layout').addEventListener('click', () => changeLayout('off'));
for (const radio of $$('[name=tree-layout]')) {
  radio.addEventListener('change', () => changeLayout(radio.value));
}

workspace.addEventListener('click', event => {
  if (event.target.closest('[data-dismiss]')) {
    returnToPane(active);
    return;
  }
  const item = event.target.closest('[role=treeitem]');
  if (item) {
    cursorTo(item);
    if (event.target.closest('.expander') && item.hasAttribute('aria-expanded')) {
      toggleBranch(item, item.getAttribute('aria-expanded') === 'false');
    } else if (event.target.closest('.node-name, [data-open-remainder]')) {
      openFolder(item);
    }
    return;
  }
  const pane = event.target.closest('[data-pane]');
  if (pane && (pane.dataset.pane !== active || temporary)) {
    active = pane.dataset.pane;
    temporary = false;
    render();
    returnToPane(active);
  }
});

workspace.addEventListener('contextmenu', event => {
  const item = event.target.closest('[role=treeitem]');
  if (!item) return;
  event.preventDefault();
  showMenu(item);
});

workspace.addEventListener('pointerdown', event => {
  const separator = event.target.closest('.separator');
  if (!separator || event.button !== 0) return;
  hideMenu();
  const initialX = event.clientX;
  const initialWidth = Number(separator.getAttribute('aria-valuenow'));
  separator.classList.add('dragging');
  separator.setPointerCapture(event.pointerId);
  const resize = move => setWidth(separator, initialWidth + move.clientX - initialX);
  separator.addEventListener('pointermove', resize);
  separator.addEventListener('lostpointercapture', () => {
    separator.removeEventListener('pointermove', resize);
    separator.classList.remove('dragging');
  }, { once: true });
});

document.addEventListener('pointerdown', event => {
  if (!menu.hidden && !menu.contains(event.target)) hideMenu();
});

menu.addEventListener('click', event => {
  const button = event.target.closest('[data-verb]');
  if (!button || !openMenu) return;
  const item = openMenu;
  hideMenu();
  if (button.dataset.verb === 'reload') reloadFolder(item);
  else openFolder(item, button.dataset.verb === 'other');
});

menu.addEventListener('keydown', event => {
  const buttons = [...menu.querySelectorAll('button:not(:disabled)')];
  const index = buttons.indexOf(document.activeElement);
  const step = event.key === 'ArrowDown' ? 1 : -1;
  if (['ArrowDown', 'ArrowUp'].includes(event.key)) {
    event.preventDefault();
    buttons[(index + step + buttons.length) % buttons.length].focus();
  } else if (event.key === 'Escape' || event.key === 'Tab') {
    event.preventDefault();
    hideMenu(true);
  }
});

function handleTreeKey(event, item) {
  const { view } = item.folder;
  const rows = [...item.closest('[role=tree]').querySelectorAll('[role=treeitem]')];
  const index = rows.indexOf(item);
  if ((event.key === 'F10' && event.shiftKey) || event.key === 'ContextMenu') showMenu(item);
  else if (event.ctrlKey && event.key.toLowerCase() === 'r') reloadFolder(item);
  else if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') toggleBranch(item, event.key === 'ArrowRight');
  else if (event.key === 'Enter') openFolder(item, event.shiftKey);
  else if (event.key === 'Escape' || event.key === 'Tab') {
    if (view.sample) return;
    returnToPane(view.id === 'tab' ? view.side : active);
  } else {
    const next = {
      ArrowDown: index + 1, ArrowUp: index - 1, Home: 0, End: rows.length - 1,
      PageDown: index + 8, PageUp: index - 8,
    }[event.key];
    if (next === undefined) return;
    cursorTo(rows[Math.max(0, Math.min(rows.length - 1, next))]);
  }
  event.preventDefault();
}

document.addEventListener('keydown', event => {
  if (!settings.hidden) {
    if (event.key === 'Escape') {
      event.preventDefault();
      closeSettings();
    } else if (event.key === 'Tab' && settings.contains(event.target)) {
      const first = $('#close-settings');
      const last = $('#done-settings');
      if ((event.shiftKey && event.target === first) || (!event.shiftKey && event.target === last)) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus();
      }
    }
    return;
  }
  if (frames[frame].states && !event.target.closest('[role=treeitem]')) return;
  if (event.key === 'F10' && event.altKey && !frames[frame].states) {
    event.preventDefault();
    const id = layout === 'per_pane' ? active : 'shared';
    if (layout === 'off' && !temporary) {
      temporary = true;
      render();
    }
    focusTree(id);
  } else if (event.key === 'F8' && event.ctrlKey && !frames[frame].states) {
    event.preventDefault();
    if (event.shiftKey) changeLayout({ off: 'shared', shared: 'per_pane', per_pane: 'off' }[layout]);
    else {
      inPane = inPane === active ? null : active;
      render();
    }
    if (!event.shiftKey && inPane) focusTree('tab');
    else returnToPane(active);
  } else if (event.target.matches('.separator') && ['ArrowLeft', 'ArrowRight'].includes(event.key)) {
    event.preventDefault();
    const width = Number(event.target.getAttribute('aria-valuenow'));
    setWidth(event.target, width + (event.key === 'ArrowRight' ? 12 : -12));
  } else if (event.target.matches('[role=treeitem]')) handleTreeKey(event, event.target);
});

showFrame(location.hash.slice(1).toUpperCase() || 'F01');
new ResizeObserver(() => {
  for (const separator of $$('.separator')) updateSeparator(separator);
}).observe(workspace);
