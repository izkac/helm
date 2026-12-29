import { describe, expect, it } from "vitest";

import {
  dismissReconnectNotice,
  initialReconnectNoticeState,
  loadReconnectNotice,
} from "./reconnectNoticeState";

describe("reconnect notice launch state", () => {
  it("does not reappear after dismissal during the same launch", () => {
    let state = initialReconnectNoticeState();

    state = loadReconnectNotice(state, "Saved connection \"Vault\" could not reconnect");
    expect(state.reason).toBe("Saved connection \"Vault\" could not reconnect");

    state = dismissReconnectNotice(state);
    state = loadReconnectNotice(state, "a later diagnostics read");

    expect(state).toEqual({ reason: null, dismissed: true });
  });
});
