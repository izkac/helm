# Product command call-site explanation

This Markdown is explanatory only and is not a security control. The authoritative, mechanically checked inventory is `core-command-boundary.inventory.json`, generated and verified from every production `.ts`/`.tsx` TypeScript AST by `scripts/core-command-boundary-audit.mjs`.

All browser-side entries below import `dispatch`/`execute` from
`coreCommandGateway.ts`, or receive one of those functions as an injected testable
collaborator. Queries remain in `api.ts`.

| Class | Current sites | Gateway unit |
|---|---|---|
| Keyboard and confirmed/name follow-ups | `keys/resolver.ts`, `keys/confirmDelete.ts`, `main.tsx` | one-off |
| Tabs and pane/row pointer/double click | `main.tsx`, plans in `panel/tabActions.ts`, `panel/pointerRoute.ts` | one-off per product command |
| Palette | `overlays/palette.ts`, `main.tsx` | one-off |
| Locations/navigation/history/hotlist | `overlays/locations.ts`, `history.ts`, `hotlist.ts`, `main.tsx` | one-off |
| Viewer/find/quick view/multi-rename | overlay controllers/components and `main.tsx` | one-off |
| Connections | `overlays/connections.ts`, `ConnectionsOverlay.tsx`, `main.tsx` | one-off |
| Settings/keymap/appearance/theme/intro | settings helpers/components, `intro/IntroOverlay.tsx`, `main.tsx` | one-off |
| Folder tree pointer and context menu | `panel/FolderTree.tsx` uses the shell's gateway for focus and view-addressed node actions | one-off |
| Folder tree layout | `overlays/FolderTreeSettingRow.tsx` dispatches `SetFolderTreeLayout` through the Settings row's injected gateway | one-off |
| Queue/jobs | `queue/store.ts`, `main.tsx` | one-off |
| Shipped browser autoruns | `main.tsx` autorun paths | one-off |
| Pane chrome sort/filter/breadcrumb/Escape | `panel/paneChromeController.ts` and later component wiring | addressed atomic |
| In-app drag and drop | `main.tsx` → gateway-owned copy/move route | `CoreCommandGateway.transfer` atomic |

Context-changing overlap classes are: standalone `tab.activate`; active `tab.close`
replacement; `panel.switch`; Navigate/location/overlay; keyboard/palette. Each has an
adversarial representative in `coreCommandGateway.test.ts`.

## Native queue autorun safe split

`src/queue_loop.rs` cannot participate in the browser Promise queue because it runs on
a native thread in queue-only product-loop processes. It uses the existing thin Rust
bridge gate (`bridge::dispatch`), never `handle_command` directly. Its complete command
set is `SubmitJob` and `ResolveConflict`: core tests and the API variant shapes establish
that native commands cannot change active pane, active tab, or path. The autorun does not run in an
interactive browser scenario, so it cannot overlap an addressed browser action. This is
a deliberately documented safe split, not a claim of shared JS atomicity.
