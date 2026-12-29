"use strict";

// Fixed rows stand in for the desktop's bounded active pane window.
// This page has no bridge to Quickthorn, no filesystem access, and no persistence.
const sample = [
  { name: "..", kind: "dir", parent: true },
  { name: "docs", kind: "dir" },
  { name: "src", kind: "dir" },
  { name: "quickthorn-release.zip", icon: "archive", size: 189 * 2 ** 20, displaySize: "189 MiB", marker: "?" },
  { name: "assets.7z", icon: "archive", size: 6 * 2 ** 20, displaySize: "6 MiB", state: "pending-cut" },
  { name: "quickthorn.exe", icon: "program", size: 18 * 2 ** 20, displaySize: "18 MiB", state: "cursor" },
  { name: "updater.exe", icon: "program", size: 2 * 2 ** 20, displaySize: "2 MiB" },
  { name: "scratch.tmp", displaySize: "12 KiB", size: 12288, state: "selected" },
  { name: "settings.bak", displaySize: "3 KiB", size: 3072 },
  { name: "build.tmp", displaySize: "4 KiB", size: 4096, state: "ignored", marker: "!" },
  { name: "CHANGELOG.md", displaySize: "9 KiB", size: 9216, age: 12, marker: "M" },
  { name: ".env.local", displaySize: "1 KiB", size: 1024, hidden: true, state: "hidden-row" },
  { name: "README.md", displaySize: "4 KiB", size: 4096, readonly: true },
];
const backup = [
  { name: "..", kind: "dir", parent: true },
  { name: "monthly", kind: "dir" },
  { name: "quickthorn-2026-11.zip", icon: "archive", size: 44 * 2 ** 20, displaySize: "44 MiB", state: "soft-selected" },
  { name: "snapshot.tar.gz", icon: "archive", size: 90 * 2 ** 20, displaySize: "90 MiB" },
  { name: "notes.txt", size: 2048, displaySize: "2 KiB" },
];
const initialRules = [
  { id: 1, name: "Archives", slot: "orange", extensions: "zip, 7z", names: "*.tar.gz" },
  { id: 2, name: "Large files", slot: "purple", min: "100 MiB" },
  { id: 3, name: "Programs", slot: "green", extensions: "exe, msi" },
  { id: 4, name: "Temp and backups", slot: "red", extensions: "tmp, bak" },
  { id: 5, name: "Recently changed", slot: "teal", within: "1h" },
  { id: 6, name: "Hidden files", slot: "muted", hidden: "yes", kind: "file" },
  { id: 7, name: "Folders", slot: "blue", kind: "dir" },
  { id: 8, name: "Read-only", slot: "pink", readonly: "yes", enabled: false },
];
const slots = ["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink", "muted"];
const attributes = [["hidden", "Hidden"], ["readonly", "Read-only"], ["system", "System"], ["executable", "Executable"]];
const conditions = ["names", "extensions", "kind", ...attributes.map(([key]) => key), "min", "max", "within", "older"];
const frames = {
  C01: { theme: "night-quickthorn", note: "Compare the archive, program and recent-file colours with the brass cursor and blue selection. Hover a row to compare both listing surfaces." },
  C02: { theme: "light", note: "The same rows in Daylight. Check the selected temp file, faded hidden and cut names, and the dimmed Git-ignored file." },
  C03: { theme: "light", settings: true, note: "Focus Large files and press Alt+Up. The ZIP takes the Large files colour in the preview. Save rules to see Saving… and Saved." },
  C04: { theme: "night-quickthorn", settings: true, edit: 1, note: "Change the Archives colour or conditions to update the preview. Apply to draft returns to the list. Save rules updates the sample workspace." },
  C05: { theme: "light", settings: true, edit: 5, invalid: true, note: "Fix the age range or enter 10s in Modified within to see the minimum-age message." },
  C06: { theme: "light", settings: true, empty: true, note: "Start from an empty rule list. Add suggested rules to preview the sample set before saving." },
  C07: { theme: "night-quickthorn", settings: true, empty: true, status: "broken", note: "Browsing remains available after a load error. Choose Replace with my edits to prepare a replacement draft." },
  C08: { theme: "light", settings: true, status: "conflict", note: "A newer file revision blocks Save. Reload from file replaces the draft after confirmation." },
  C09: { theme: "night-quickthorn", settings: true, status: "failed", note: "A write failure keeps the draft intact. Save rules retries the sample write." },
};

const $ = (selector) => document.querySelector(selector);
const form = $("#rule-editor");
let draft, saved, selected, editing, nextId, status, pendingSave;
let noticeState;

const html = (value) => String(value ?? "").replace(/[&<>"']/g, (char) => ({
  "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
})[char]);
const icon = (name, className = "") =>
  '<svg class="' + className + '" aria-hidden="true"><use href="#' + name + '"/></svg>';
const separated = (value) => (value || "").split(",").map((part) => part.trim()).filter(Boolean);
const titleCase = (value) => value[0].toUpperCase() + value.slice(1);
const sameDraft = () => JSON.stringify(draft) === JSON.stringify(saved);
const starterRules = () => structuredClone(initialRules).map((rule) => ({ enabled: true, ...rule }));

function loadFrame() {
  const frame = frames[location.hash.slice(1)] ? location.hash.slice(1) : "C01";
  const scene = frames[frame];
  clearTimeout(pendingSave);
  $("#frame").value = frame;
  $("#theme").value = scene.theme;
  document.documentElement.dataset.theme = scene.theme;
  $("#frame-note").textContent = scene.note;
  saved = scene.empty ? [] : starterRules();
  draft = structuredClone(saved);
  if (scene.status === "conflict" || scene.status === "failed") {
    draft[1].slot = "pink";
    [draft[0], draft[1]] = [draft[1], draft[0]];
  }
  selected = draft[0]?.id;
  nextId = initialRules.length + 1;
  editing = null;
  noticeState = scene.status === "broken" || scene.status === "conflict" ? scene.status : null;
  status = scene.status === "failed" ? "failed" : "idle";
  $("#settings-search").value = "";
  updateSearch();
  renderWorkspace();
  renderSettings();
  showSettings(Boolean(scene.settings), false);
  if (scene.edit) startEdit(scene.edit, false);
  if (scene.invalid) {
    form.elements.within.value = "1h";
    form.elements.older.value = "2h";
    updateEditor();
  }
}

function showSettings(show, focus = true) {
  $("#settings-layer").hidden = !show;
  $("#app-content").inert = show;
  if (focus) (show ? $("#file-colours-nav") : $("#open-settings")).focus();
}

function extensionOf(name) {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function ageMinutes(value) {
  const parts = /^(\d+)\s*([mhdw])$/i.exec(value);
  return parts ? Number(parts[1]) * { m: 1, h: 60, d: 1440, w: 10080 }[parts[2].toLowerCase()] : NaN;
}

function bytes(value) {
  const parts = /^(\d+(?:\.\d+)?)\s*(B|[KMGT]i?B)$/i.exec(value);
  if (!parts) return NaN;
  const unit = parts[2].toUpperCase();
  const power = unit === "B" ? 0 : "KMGT".indexOf(unit[0]) + 1;
  return Number(parts[1]) * (unit.includes("I") ? 1024 : 1000) ** power;
}

function prepareFixtureRules(rules) {
  return rules.filter((rule) => rule.enabled).map((rule) => ({
    ...rule,
    matchers: separated(rule.names).map((pattern) => new RegExp(
      "^" + Array.from(pattern, (char) => char === "*" ? ".*" :
        char === "?" ? "." : char.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("") + "$", "i",
    )),
    suffixes: separated(rule.extensions).map((value) => value.replace(/^\./, "").toLowerCase()),
  }));
}

function fixtureMatch(rule, row) {
  const kind = row.kind || "file";
  const age = row.age ?? 3 * 1440;
  if (rule.kind && rule.kind !== kind) return false;
  if ((rule.matchers.length || rule.suffixes.length) &&
      !rule.matchers.some((matcher) => matcher.test(row.name)) &&
      !rule.suffixes.includes(extensionOf(row.name))) return false;
  for (const [key] of attributes) {
    if (!rule[key]) continue;
    const value = key === "executable" ? undefined : Boolean(row[key]);
    if (value !== (rule[key] === "yes")) return false;
  }
  if ((rule.min || rule.max) && kind !== "file") return false;
  if (rule.min && row.size < bytes(rule.min)) return false;
  if (rule.max && row.size >= bytes(rule.max)) return false;
  return (!rule.within || age < ageMinutes(rule.within)) && (!rule.older || age >= ageMinutes(rule.older));
}

function rowMarkup(file, rules, preview) {
  const rule = file.parent ? null : rules.find((item) => fixtureMatch(item, file));
  const glyph = file.parent ? "arrow" : file.icon || (file.kind === "dir" ? "folder" : "file");
  const isCut = file.state === "pending-cut";
  const cut = isCut ? '<span class="cut-marker">Cut</span>' : "";
  const name = '<td class="name-cell" title="' + html(file.name) + '">' + icon(glyph, "row-icon " + glyph + (file.parent ? " up" : "")) +
    '<span class="name-text">' + html(file.name) + "</span>" + cut + "</td>";
  const override = {
    selected: "Selection text", ignored: "Git dimming", cursor: "Cursor outline",
    "hidden-row": "Hidden · faded", "pending-cut": "Pending cut · faded",
  }[file.state];
  const winner = rule ? html(rule.name) : "—";
  const gitTitle = { "!": "Ignored", "?": "Untracked", M: "Modified" }[file.marker];
  const date = file.parent ? "" : file.age ? "05 Dec 09:00" : "02 Dec 09:12";
  const details = preview
    ? '<td class="decision">' + winner + (override ? '<small>' + override + '</small>' : '') + "</td>"
    : '<td class="extension-text">' + html(extensionOf(file.name)) + '</td><td class="metadata">' +
      (file.displaySize || "") + '</td><td class="metadata">' + date + '</td><td class="git-marker"' +
      (gitTitle ? ' title="' + gitTitle + '" aria-label="' + gitTitle + '"' : '') + '>' + (file.marker || "") + "</td>";
  return '<tr class="' + (file.state || "") + '"' + (rule ? ' data-slot="' + rule.slot + '"' : "") +
    '>' + name + details + "</tr>";
}

function tableMarkup(rows, rules, preview, label) {
  const headings = preview ? "<th>Name</th><th>Rule</th>" : "<th>Name</th><th>Ext</th><th>Size</th><th>Modified</th><th>Git</th>";
  const matchingRules = prepareFixtureRules(rules);
  return '<table aria-label="' + label + '"><thead><tr>' + headings + "</tr></thead><tbody>" +
    rows.map((row) => rowMarkup(row, matchingRules, preview)).join("") + "</tbody></table>";
}

function paneMarkup(tab, path, rows, free, active) {
  return '<section class="pane' + (active ? ' active' : '') + '" aria-label="' +
    (active ? 'Active' : 'Other') + ' pane"><div class="tabs"><span class="tab">' + tab +
    '</span><span aria-hidden="true">+</span>' + (active ? '<span class="active-label">Active pane</span>' : '') +
    '</div><div class="pathbar"><strong>' + path + '</strong><span class="filter-sample">' + icon("search") +
    'Filter</span></div><div class="listing">' + tableMarkup(rows, saved, false, tab + " listing") +
    '</div><div class="pane-footer"><span>' + (rows.length - 1) + ' items</span><span>' + free +
    '</span></div></section>';
}

function renderWorkspace() {
  $("#workspace").innerHTML =
    paneMarkup("Quickthorn", "C:\\Projects\\Quickthorn", sample, "168 GB free of 512 GB", true) +
    paneMarkup("Backups", "D:\\Backups", backup, "1.2 TB free of 2 TB", false);
}

function summary(rule) {
  const parts = [
    [rule.names, separated(rule.extensions).map((ext) => "." + ext.replace(/^\./, "")).join(", ")].filter(Boolean).join(" or "),
    ({ file: "Files", dir: "Folders", symlink: "Symbolic links" })[rule.kind],
    ...attributes.filter(([key]) => rule[key]).map(([key, label]) => label + " " + rule[key]),
    rule.min && "At least " + rule.min,
    rule.max && "Below " + rule.max,
    rule.within && "Modified within " + rule.within,
    rule.older && "Modified at least " + rule.older + " ago",
  ];
  return parts.filter(Boolean).join(" · ") || "Everything else";
}

function renderPreview(rules = draft, valid = true) {
  $("#preview-list").innerHTML = tableMarkup(sample, rules, true, "Visible rows and deciding rules");
  $("#preview-note").textContent = valid
    ? "The workspace uses your saved rules until you save this draft."
    : "Fix the highlighted fields to preview this edit. Showing the current draft.";
}

function updateRuleActions() {
  const index = draft.findIndex((rule) => rule.id === selected);
  const busy = status === "saving";
  for (const button of $("#rule-actions").querySelectorAll("button")) {
    button.disabled = busy || index < 0 ||
      (button.dataset.action === "up" && index === 0) ||
      (button.dataset.action === "down" && index === draft.length - 1);
  }
  $("#add-rule").disabled = busy || noticeState === "broken";
  $("#reset-rules").disabled = busy;
}

function renderRules() {
  $("#rule-list").innerHTML = draft.map((rule) =>
    '<li data-id="' + rule.id + '"' + (rule.id === selected ? ' class="active-rule"' : '') + '>' +
    '<button type="button" class="rule-pick" aria-pressed="' + (rule.id === selected) + '">' +
    '<i class="swatch" data-slot="' + rule.slot + '" role="img" aria-label="' + titleCase(rule.slot) + '"></i>' +
    '<span><span class="rule-name">' + html(rule.name) + '</span><span class="rule-summary">' + html(summary(rule)) + '</span></span></button>' +
    '<label class="switch"><input type="checkbox" role="switch" aria-label="Enable ' + html(rule.name) + '"' +
    (rule.enabled ? ' checked' : '') + (status === "saving" ? ' disabled' : '') +
    '><span aria-hidden="true">' + (rule.enabled ? "On" : "Off") + '</span></label></li>'
  ).join("");
  for (const id of ["rule-list", "rule-actions", "reorder-hint", "reset-rules"]) $("#" + id).hidden = !draft.length;
  $("#empty-state").hidden = Boolean(draft.length) || noticeState === "broken";
  updateRuleActions();
}

function renderNotice() {
  const notice = $("#store-notice");
  notice.hidden = !noticeState;
  if (notice.hidden) return;
  const broken = noticeState === "broken";
  const headline = broken ? "Could not read file-colors.toml" : "File changed on disk";
  const message = broken
    ? "Archives uses an unknown colour, amber. Choose Replace with my edits to start a new draft. The file is replaced only when you save."
    : "Your edits are still here. Reload the latest rules to continue from the file on disk.";
  notice.innerHTML = icon("alert") + '<div class="notice-copy"><h4>' + headline + '</h4><p>' + message +
    '</p></div><button type="button" id="recover">' + (broken ? "Replace with my edits" : "Reload from file") + "</button>";
}

function updateStatus() {
  const state = status !== "idle" ? status : noticeState || (sameDraft() ? "clean" : "unsaved");
  const copy = {
    clean: "No changes", unsaved: "Unsaved changes", saving: "Saving rules…", saved: "Rules saved",
    failed: "Could not save. The file is read-only. Your edits are still here.",
    conflict: "Unsaved changes · File changed on disk", broken: "Saving blocked · File could not be read",
    replacing: "Unsaved changes · Saving will replace the file",
  };
  const badge = state === "saved" ? icon("check") : ["failed", "broken", "conflict"].includes(state) ? icon("alert") : "";
  const footer = $("#save-status");
  footer.dataset.state = state;
  const message = editing
    ? ($("#apply-edit").disabled ? "Fix the highlighted fields before applying." : "Apply this edit to the draft before saving rules.")
    : copy[state];
  if (footer.innerHTML !== badge + message) footer.innerHTML = badge + message;
  $("#save-rules").disabled = Boolean(editing) || ["clean", "saving", "saved", "conflict", "broken"].includes(state);
  for (const id of ["done-settings", "close-settings"]) $("#" + id).disabled = state === "saving";
}

function renderSettings() {
  $("#rule-manager").hidden = Boolean(editing);
  $("#footer-actions").hidden = Boolean(editing);
  $("#editor-actions").hidden = !editing;
  form.hidden = !editing;
  renderRules();
  renderNotice();
  renderPreview();
  updateStatus();
}

function focusRule(id, toggle = false) {
  const target = $('#rule-list [data-id="' + id + '"] ' + (toggle ? ".switch input" : ".rule-pick"));
  (target || $("#add-rule")).focus();
}

function selectRule(id) {
  selected = id;
  for (const row of $("#rule-list").children) {
    const active = Number(row.dataset.id) === selected;
    row.classList.toggle("active-rule", active);
    row.querySelector(".rule-pick").setAttribute("aria-pressed", active);
  }
  updateRuleActions();
}

function updateDraft() {
  if (status !== "replacing") status = "idle";
  renderSettings();
}

function startEdit(id, focus = true) {
  const rule = draft.find((item) => item.id === id);
  const catchAll = draft.findIndex((item) => !conditions.some((key) => item[key]));
  editing = rule
    ? { id, index: draft.indexOf(rule), insert: false }
    : { id: nextId++, index: catchAll < 0 ? draft.length : catchAll, insert: true };
  $("#editor-title").textContent = rule ? "Edit rule" : "Add rule";
  form.elements.name.value = rule?.name || "";
  form.elements.enabled.checked = rule?.enabled ?? true;
  form.elements.slot.value = rule?.slot || "blue";
  for (const key of conditions) form.elements[key].value = rule?.[key] || "";
  renderSettings();
  updateEditor();
  if (focus) form.elements.name.focus();
}

function validateFixtureRule(rule) {
  const errors = {};
  if (!rule.name) errors.name = "Enter a name for this rule.";
  if (separated(rule.names).some((name) => [...name].length > 255)) {
    errors.names = "Shorten each name pattern to 255 characters or fewer.";
  }
  for (const key of ["min", "max"]) {
    if (rule[key] && !Number.isFinite(bytes(rule[key]))) errors[key] = "Use a size with units, such as 100 MiB.";
  }
  if (rule.min && rule.max && bytes(rule.min) >= bytes(rule.max)) {
    errors.max = "Enter a size above the minimum, or lower the minimum.";
  }
  for (const key of ["within", "older"]) {
    const age = ageMinutes(rule[key]);
    if (rule[key] && (!Number.isFinite(age) || age < 1 || age > 3650 * 1440)) {
      errors[key] = "Use 1 minute to 3650 days, for example 15m or 2h.";
    }
  }
  if (rule.within && rule.older && ageMinutes(rule.within) <= ageMinutes(rule.older)) {
    errors.within = "Enter a time above " + rule.older + " or shorten the older bound.";
  }
  if (!conditions.some((key) => rule[key]) && editing.index < draft.length - Number(!editing.insert)) {
    errors.condition = "Add a condition, or move this rule to the bottom to colour everything else.";
  }
  return errors;
}

function updateEditor() {
  if (!editing) return null;
  const rule = { id: editing.id, enabled: form.elements.enabled.checked, slot: form.elements.slot.value };
  for (const key of ["name", ...conditions]) {
    const value = form.elements[key].value.trim();
    if (value) rule[key] = value;
  }
  const editorErrors = validateFixtureRule(rule);
  for (const key of ["name", "names", "min", "max", "within", "older", "condition"]) {
    const message = editorErrors[key];
    $("#" + key + "-error").textContent = message || "";
    $("#" + key + "-error").hidden = !message;
    if (key !== "condition") form.elements[key].setAttribute("aria-invalid", Boolean(message));
  }
  const invalid = Boolean(Object.keys(editorErrors).length);
  $("#apply-edit").disabled = invalid;
  updateStatus();
  const candidate = [...draft];
  candidate.splice(editing.index, Number(!editing.insert), rule);
  renderPreview(invalid ? draft : candidate, !invalid);
  return invalid ? null : rule;
}

function moveRule(id, delta) {
  const index = draft.findIndex((rule) => rule.id === id);
  const next = index + delta;
  if (next < 0 || next >= draft.length || status === "saving") return;
  // A catch-all rule must remain last.
  if (!conditions.some((key) => draft[Math.max(index, next)][key])) return;
  [draft[index], draft[next]] = [draft[next], draft[index]];
  selected = id;
  updateDraft();
  focusRule(id);
}

function closeSettings() {
  if (status === "saving") return;
  if (editing) {
    const id = editing.id;
    editing = null;
    renderSettings();
    focusRule(id);
    return;
  }
  if ((!sameDraft() || status === "replacing") && !confirm("Discard the unsaved rule changes?")) return;
  draft = structuredClone(saved);
  status = "idle";
  selected = draft[0]?.id;
  renderSettings();
  showSettings(false);
}

function saveRules() {
  if ($("#save-rules").disabled) return;
  status = "saving";
  renderSettings();
  $("#save-status").setAttribute("tabindex", "-1");
  $("#save-status").focus();
  pendingSave = setTimeout(() => {
    saved = structuredClone(draft);
    status = "saved";
    renderSettings();
    renderWorkspace();
    if (document.activeElement === $("#save-status")) $("#done-settings").focus();
  }, 850);
}

function updateSearch() {
  const query = $("#settings-search").value.trim().toLowerCase();
  $("#settings-nav").hidden = Boolean(query);
  $("#search-results").hidden = !query;
  const match = ["file colours", "colour", "color", "highlight", "colour by file type", "file-colors"]
    .some((label) => label.includes(query));
  $("#search-result").hidden = !match;
  $("#search-empty").hidden = match;
}

$("#slot-options").innerHTML = slots.map((slot) => '<label class="slot-choice"><input type="radio" name="slot" value="' +
  slot + '"><span><i class="swatch" data-slot="' + slot + '" aria-hidden="true"></i>' + titleCase(slot) + '</span></label>').join("");
$("#attributes").innerHTML = attributes.map(([key, label]) => '<label class="field">' + label + '<select name="' + key +
  '"' + (key === "executable" ? ' aria-describedby="platform-hint"' : '') + '><option value="">Any</option>' +
  '<option value="yes">Yes</option><option value="no">No</option></select></label>').join("");

$("#frame").addEventListener("change", (event) => { location.hash = event.target.value; });
$("#theme").addEventListener("change", (event) => { document.documentElement.dataset.theme = event.target.value; });
$("#reset-frame").addEventListener("click", loadFrame);
window.addEventListener("hashchange", loadFrame);
$("#open-settings").addEventListener("click", () => showSettings(true));
$("#close-settings").addEventListener("click", closeSettings);
$("#done-settings").addEventListener("click", closeSettings);
$("#save-rules").addEventListener("click", saveRules);

$("#settings-search").addEventListener("input", updateSearch);
$("#settings-search").addEventListener("keydown", (event) => {
  if (["Enter", "ArrowDown"].includes(event.key) && !$("#search-result").hidden && !$("#search-results").hidden) {
    event.preventDefault();
    if (event.key === "Enter") $("#search-result").click();
    else $("#search-result").focus();
  }
});
$("#search-result").addEventListener("click", () => {
  $("#settings-search").value = "";
  updateSearch();
  focusRules();
});
function focusRules() {
  if (editing) form.elements.name.focus();
  else focusRule(selected);
}
$("#file-colours-nav").addEventListener("click", focusRules);

$("#rule-list").addEventListener("click", (event) => {
  const pick = event.target.closest(".rule-pick");
  if (pick) selectRule(Number(pick.closest("[data-id]").dataset.id));
});
$("#rule-list").addEventListener("change", (event) => {
  if (!event.target.matches(".switch input")) return;
  const id = Number(event.target.closest("[data-id]").dataset.id);
  draft.find((rule) => rule.id === id).enabled = event.target.checked;
  selected = id;
  updateDraft();
  focusRule(id, true);
});
$("#rule-list").addEventListener("keydown", (event) => {
  const row = event.target.closest("[data-id]");
  if (!row || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
  event.preventDefault();
  const delta = event.key === "ArrowUp" ? -1 : 1;
  const id = Number(row.dataset.id);
  if (event.altKey) moveRule(id, delta);
  else {
    const next = draft[draft.findIndex((rule) => rule.id === id) + delta];
    if (next) focusRule(next.id);
  }
});
$("#rule-actions").addEventListener("click", (event) => {
  const button = event.target.closest("[data-action]");
  if (!button) return;
  const rule = draft.find((item) => item.id === selected);
  const index = draft.indexOf(rule);
  switch (button.dataset.action) {
    case "edit":
      startEdit(selected);
      break;
    case "duplicate": {
      const copy = { ...rule, id: nextId++, name: rule.name + " copy" };
      if (!conditions.some((key) => copy[key])) {
        startEdit(null);
        form.elements.name.value = copy.name;
        form.elements.slot.value = copy.slot;
        form.elements.enabled.checked = copy.enabled;
        updateEditor();
      } else {
        draft.splice(index + 1, 0, copy);
        selected = copy.id;
        updateDraft();
        focusRule(selected);
      }
      break;
    }
    case "delete":
      if (!confirm('Delete "' + rule.name + '" from the draft?')) break;
      draft.splice(index, 1);
      selected = draft[Math.min(index, draft.length - 1)]?.id;
      updateDraft();
      focusRule(selected);
      break;
    case "up":
      moveRule(selected, -1);
      break;
    case "down":
      moveRule(selected, 1);
      break;
  }
});
$("#add-rule").addEventListener("click", () => startEdit(null));
$("#suggest-rules").addEventListener("click", () => {
  draft = starterRules();
  selected = draft[0].id;
  updateDraft();
  focusRule(selected);
});
$("#reset-rules").addEventListener("click", () => {
  if (!confirm("Remove all rules from the draft? Save rules to apply the reset.")) return;
  draft = [];
  selected = undefined;
  updateDraft();
  $("#suggest-rules").focus();
});
$("#store-notice").addEventListener("click", (event) => {
  if (event.target.id !== "recover") return;
  if (noticeState === "conflict") {
    if (!confirm("Reload from file and discard the unsaved changes?")) return;
    editing = null;
    saved = starterRules();
    saved[1].slot = "blue";
    draft = structuredClone(saved);
    selected = draft[0].id;
    status = "idle";
    renderWorkspace();
  } else {
    status = "replacing";
  }
  noticeState = null;
  renderSettings();
  focusRule(selected);
});

form.addEventListener("input", updateEditor);
form.addEventListener("submit", (event) => {
  event.preventDefault();
  const rule = updateEditor();
  if (!rule) return;
  draft.splice(editing.index, Number(!editing.insert), rule);
  selected = rule.id;
  editing = null;
  updateDraft();
  focusRule(selected);
});
$("#cancel-edit").addEventListener("click", closeSettings);
$("#settings").addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    event.preventDefault();
    if ($("#settings-search").value) {
      $("#settings-search").value = "";
      updateSearch();
      $("#settings-search").focus();
    } else closeSettings();
  }
  if (event.key !== "Tab") return;
  const controls = [...$("#settings").querySelectorAll("button, input, select")]
    .filter((element) => !element.disabled && !element.closest("[hidden]"));
  if (event.shiftKey && document.activeElement === controls[0]) {
    event.preventDefault();
    controls.at(-1).focus();
  } else if (!event.shiftKey && document.activeElement === controls.at(-1)) {
    event.preventDefault();
    controls[0].focus();
  }
});

loadFrame();
