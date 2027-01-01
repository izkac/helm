## Decisions

The Linux webview cannot style the system option popup. Use a shared popover anchored to the real select. The field keeps keyboard focus and the selected value. Paint the highlighted row separately from the saved choice.

## Risks

Guard against clipping in scrollable dialogs, accidental writes on Escape and a menu left behind when its field disappears. Keep native controls for forced colors, list boxes and webviews without popover support.
