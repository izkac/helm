# File colours mockup walkthrough

Open [the preview](file-colors-preview.html) from disk. The frame picker opens
each reference state, the theme picker recolours it in place, and Reset frame
restores the sample. This is a proposal for desktop approval. The page uses
sample files, rules and save responses.

| ID | Screen | What to judge |
| --- | --- | --- |
| [C01](file-colors-preview.html#C01) | Listing · Night Quickthorn | Files and extensions carry the rule colours. Hover an archive, compare the brass outline on `quickthorn.exe` with the blue fill on `scratch.tmp`, and find the Cut badge and Git marker. |
| [C02](file-colors-preview.html#C02) | Listing · Daylight | The same rows use the Daylight palette. Check the hidden `.env.local`, the dimmed `build.tmp` and the inactive-pane selection on the backup ZIP. |
| [C03](file-colors-preview.html#C03) | Settings · Rules and live preview | Move Large files above Archives with Alt+Up or the move button. The 189 MiB ZIP takes the Large files colour while the smaller archive keeps its colour. Save rules to see Saving rules… followed by Rules saved. |
| [C04](file-colors-preview.html#C04) | Edit rule | Try another named swatch or condition. The preview follows the valid edit. Apply to draft returns to the list, where Save rules writes the whole rule set in the product. |
| [C05](file-colors-preview.html#C05) | Validation | Modified within is 1h and the lower age bound is 2h, so the form names the bound to change. Try `10s` for the minimum-age message. Apply stays disabled until the input can be used. |
| [C06](file-colors-preview.html#C06) | No rules | Add suggested rules creates an unsaved draft and colours the preview. Reset to default clears the draft after confirmation. |
| [C07](file-colors-preview.html#C07) | Broken file | The banner names the bad colour. Replace with my edits starts a replacement draft and leaves the write for Save rules. |
| [C08](file-colors-preview.html#C08) | File changed on disk | The draft and preview stay visible. Reload from file asks before dropping the draft and showing the latest rules. |
| [C09](file-colors-preview.html#C09) | Save failed | The footer names the read-only file and keeps the draft available for retry. |

## Decisions for approval

1. **Settings width.** Place File colours directly below Appearance. The
   proposal uses a 1120 px width cap in this section, with the current 206 px
   sidebar and 720 px height cap. The extra room lets a rule's name, summary and
   switch sit beside the active-pane preview. Below 900 px in this study,
   preview moves below the controls. The 895 px Settings width could also work
   with the stacked layout; changing the cap and breakpoint would restore that
   option.
2. **Draft flow.** Edit the rule in place with the preview beside it. Apply to
   draft and Cancel stay in the footer during editing, so they remain reachable
   while conditions scroll. Save rules writes the ordered list after the user
   returns to it. This keeps whole-list edits, including reorders, available for
   review before saving. An editor that updates the list draft on every valid
   field change would remove the Apply step and need a way to undo a partial
   edit.
3. **Rule explanation.** Put the first matching rule in the preview's Rule
   column, with a second line when selection, dimming, the cursor or opacity is
   visible. This makes the difference between “which rule won” and “why it looks
   like this” visible on the row. The same information could move into a detail
   disclosure if the extra lines make the preview too dense.
4. **Palette.** Use warm coral and clay for red and orange, olive-tinted yellow
   away from the brass cursor, and a lighter blue ink in Night Quickthorn than the
   selection fill. Daylight uses darker text colours against its pale rows.
   Adjust individual slot tokens if any pair is too hard to tell apart in the
   listing, and rerun the surface contrast check.

## Keyboard and preview

Tab reaches the Settings search, rule buttons and switches, list actions,
editor fields and footer. Arrow keys move focus between rules. Alt+Up and
Alt+Down move the focused rule and keep focus on it. The move buttons offer the
same changes for the selected rule. Space toggles a switch. Native radio keys
move between the nine named colours. Enter in a Settings search result opens
File colours and focuses the rule list. Escape clears a search, cancels an open
edit or dismisses the overlay. Dismissal with unsaved rules asks before
discarding them, then returns focus to Settings.

Names and extensions share one condition. A whole-name pattern or a suffix can
satisfy it. The other filled conditions must also match. Size uses an inclusive
lower bound and exclusive upper bound for file rows. The age lower bound is
inclusive and the upper bound is exclusive. Unknown attributes fail Yes and No.
The Windows example directs users to an extension condition such as `.exe`.

The desktop implementation will use the `FileColorPreview` result for the
active pane's current visible window and the Appearance sample when no window
is available. A valid in-progress edit previews immediately. An invalid edit
keeps the last accepted draft visible and shows a field message with a fix.
Saving stays explicit. A broken source requires replacement permission, and
a stale revision requires reloading before retrying. The preview uses a fixed
Windows listing and in-memory state to demonstrate this flow.

## Listing precedence

1. Selection text, including soft selection.
2. Git ignored dimming when enabled.
3. The first matching enabled rule's colour.
4. The entry-kind default.

Only Name and Ext use the rule slot. The parent row skips rules. Hidden-row
opacity (0.6) and pending-cut opacity (0.55 on the name, extension and icon)
still apply after the text colour is chosen. The cursor outline, selection fill,
icons, Size, Modified, Git markers and Cut badge use their existing treatments.
The preview shows the winning rule even when a row state takes precedence over
that rule's text colour.

## Proposed palette and contrast

Each row names the suffix for `--file-color-<slot>`. Ratios in each theme are
for `surface-base` / `row-hover`. The two Daylight declarations in production
should use the same values. Base Dark shares the Night Quickthorn slot values and
uses its own listing surfaces.

| Slot | Night Quickthorn value | Night Quickthorn ratio | Daylight value | Daylight ratio | Dark ratio |
| --- | --- | ---: | --- | ---: | ---: |
| Red | `#ff9da7` | 9.25 / 7.87 | `#a12c43` | 7.04 / 6.22 | 8.94 / 7.39 |
| Orange | `#ffaf82` | 10.18 / 8.66 | `#a34a24` | 5.85 / 5.16 | 9.84 / 8.13 |
| Yellow | `#e4d880` | 12.55 / 10.68 | `#695906` | 6.87 / 6.07 | 12.13 / 10.03 |
| Green | `#9cde9b` | 11.60 / 9.87 | `#2d683e` | 6.59 / 5.82 | 11.21 / 9.27 |
| Teal | `#78d6c6` | 10.64 / 9.05 | `#14675e` | 6.65 / 5.87 | 10.28 / 8.50 |
| Blue | `#94c2ff` | 9.93 / 8.45 | `#22569b` | 7.25 / 6.40 | 9.60 / 7.94 |
| Purple | `#c5adff` | 9.39 / 7.99 | `#6445a0` | 7.18 / 6.34 | 9.07 / 7.50 |
| Pink | `#f1a7d6` | 9.77 / 8.32 | `#923b73` | 6.73 / 5.94 | 9.44 / 7.81 |
| Muted | `#aebac9` | 9.28 / 7.89 | `#526476` | 6.05 / 5.34 | 8.96 / 7.41 |

Measured in Edge by rendering each CSS colour into an sRGB canvas pixel.
Linearize the three 8-bit channels using the WCAG sRGB transfer function.
Relative luminance is `0.2126 R + 0.7152 G + 0.0722 B`. Contrast is
`(lighter + 0.05) / (darker + 0.05)`. All unattenuated slots clear 4.5:1 on both
surfaces. Hidden and pending-cut rows keep the existing opacity treatment.

## Scope of the reference

The palette picker exposes named swatches only. The design omits raw colour
input, background and icon styling, colour-based sort and filter, per-folder
rules and external rule import. The sample covers Windows attributes and
enough rows to demonstrate a change in the deciding rule. Product verification
still needs the real Settings overlay, the core validator and preview query,
the Appearance fallback, native theme contrast and a save against the actual
revisioned store.

Browser checks covered all nine frames, both preview layouts, the palette
contrast, reordering, draft edits, invalid ages and simulated save and recovery.
The design-only change has no native product-loop or Forge TDD receipt.
