## Implementation

- [x] 1. Preserve existing settings, update API, CLI and accent resolution.
- [x] 2. Implement all three approved workspaces and live theme controls.
- [x] 3. Update terminal mapping, native colors and docs.
- [x] 4. Verify palette contrast, settings round trips and desktop presentation.

## Verification

- The CLI saved and reopened Modern, custom accents and the dark-device choice in a private settings file. Dry runs left it untouched. A legacy Soft profile loaded as Modern without a write, then saved as Modern while preserving its theme and accent.
- The desktop suite passed all 5,637 frontend tests. The final focused run passed 243 tests. The build, 1,089 contrast checks, row motion, icon size and text-fit checks passed.
- Five native Linux desktop tests passed. They exercised live changes, restart, CLI changes, System, tab focus, Quick View and the cursor alongside marked files. Porcelain, Carbon and Harbor retained Standard's listing height at 22, 27 and 33 pixel row heights. A separate visual check at 1280 × 800 measured 550 pixels for the file list in each workspace.
- The terminal theme and settings tests passed. A real terminal session verified the three Modern surfaces, a custom accent after restart and the fallback without 24-bit color.
- Six native window tests passed, including frame colors for all six palettes. Desktop checks ran on Linux. Windows and macOS were not exercised on hardware.
