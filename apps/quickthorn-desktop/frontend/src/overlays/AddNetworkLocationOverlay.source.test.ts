import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
const component = readFileSync(new URL("./AddNetworkLocationOverlay.tsx", import.meta.url), "utf8");
describe("Connect to server production structure", () => {
  it("uses a native dialog and automatic address entry with explicit protocol", () => {
    expect(component.match(/<dialog\b/g)).toHaveLength(1);
    expect(component).toContain("Connect to server");
    expect(component).toContain("Server or shared folder");
    expect(component).toContain('class="net-examples"');
    expect(component).toContain("sftp://server");
    expect(component).not.toContain("Fill fields");
    expect(component).toContain('id="network-location-type"');
    expect(component).toContain('onInput={(event) =>');
  });
  it("shows SFTP port and starting folder directly and omits the empty Advanced disclosure", () => {
    for (const id of ["network-location-address", "network-location-type", "network-location-share", "network-location-username", "network-location-port", "network-location-remote-root", "network-location-nickname", "network-location-auto-reconnect", "network-location-password", "network-location-store-password"]) {
      expect(component).toContain(`id="${id}"`);
      expect(component).toContain(`for="${id}"`);
    }
    expect(component).not.toContain("<summary>Advanced</summary>");
    expect(component).not.toContain("Advanced");
    const sftpFields = component.slice(
      component.indexOf('class="net-pair"'),
      component.indexOf('data-testid="network-location-nickname"'),
    );
    expect(sftpFields).toContain('id="network-location-port"');
    expect(sftpFields).toContain('id="network-location-remote-root"');
    expect(sftpFields).not.toContain("<details");
    expect(component).toContain("savingShortcut()");
    expect(component).toContain("Save {secretNoun()} in keychain");
    expect(component).toContain("!snap().saveLocation");
    expect(component).toContain("browseShares()");
  });
  it("states the target pane and keeps Connect and open unavailable while the draft is invalid", () => {
    // UX-30: the pane is where the dialog was invoked; the header says so
    // instead of showing an uneditable field.
    expect(component).not.toMatch(/\sid="network-location-pane"/);
    expect(component).not.toContain(">Target pane<");
    expect(component).toContain('data-testid="network-location-pane"');
    expect(component).toContain("Open in the ${pane()} pane.");
    // The address hint lives in the input column of the address grid.
    const address = component.slice(
      component.indexOf('class="add-network-location-overlay__address"'),
      component.indexOf('class="add-network-location-overlay__type-field"'),
    );
    expect(address).toContain('id="network-location-examples"');
    expect(address).toContain("add-network-location-overlay__input-note");
    const connect = component.slice(
      component.indexOf('data-testid="network-location-connect"'),
    );
    expect(connect.slice(0, connect.indexOf("onClick="))).toContain(
      "snap().validation",
    );
  });
  it("preserves native dismissal, address/share/auth focus and live errors", () => {
    for (const text of ["dialogRef?.showModal()", "addressInputRef?.focus()", 'initialDraft.focusField === "share"', "shareInputRef?.focus()", "passwordInputRef?.focus()", "closeShellDialog(dialogRef)", "onClose={props.onClose}", "event.stopPropagation()", 'role="alert"', 'aria-live="polite"']) expect(component).toContain(text);
    expect(component).toContain('snap().hostKeyPrompt?.kind === "untrusted"');
    expect(component).toMatch(/Connection\s+refused/);
    expect(component).toContain('initialDraft.host !== ""');
    expect(component).toContain('initialDraft.username === ""');
  });
});


it("disables share browsing while the address is invalid", () => {
  const control = component.slice(component.indexOf('data-testid="network-location-browse"'));
  expect(control.slice(0, control.indexOf("onClick="))).toContain("snap().addressError");
});
