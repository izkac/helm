export interface ReconnectNoticeState {
  reason: string | null;
  dismissed: boolean;
}

export function initialReconnectNoticeState(): ReconnectNoticeState {
  return { reason: null, dismissed: false };
}

/** Apply the launch diagnostic unless the user already dismissed this notice. */
export function loadReconnectNotice(
  state: ReconnectNoticeState,
  reason: string | null,
): ReconnectNoticeState {
  if (state.dismissed) return state;
  return { reason, dismissed: false };
}

/** Hide this notice for the rest of the current process launch. */
export function dismissReconnectNotice(
  state: ReconnectNoticeState,
): ReconnectNoticeState {
  return { ...state, reason: null, dismissed: true };
}
