## Implementation

- [x] 1. Reproduce the system popup and cover selection and dismissal.
- [x] 2. Add the themed single-choice list and keyboard controls.
- [x] 3. Verify in the Linux desktop and rebuild the regular app.

## Verification

- A real Linux mouse click reproduced the unthemed list before implementation. Both native tests passed after the change, including Escape, keyboard confirmation, mouse selection, saved settings and the Keymap control spacing.
- The Keymap list matched the width of its field in all six themes. Clicking outside left the value unchanged. A 60-option test beside the bottom-right corner opened upward, kept its right edge inside the window and scrolled to Home and End.
- The frontend build, 256 focused tests, 1,089 palette checks and the regular desktop build passed. Native testing ran on Linux only.
- The shared core, CLI, terminal and saved settings format are unchanged. The product loop exercised the existing settings write path from the desktop.
