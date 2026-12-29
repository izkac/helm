# Settings/help design review

September 8, 2026. Proposal scope only.

An independent design reviewer inspected the first 16 images and all three
approved visual references. The primary agent inspected the three additional
read-state/Keymap images and all corrected outputs. The reviewer requested four
corrections and subsequently verified each as resolved:

| Finding | Correction | Verdict |
| --- | --- | --- |
| K02 moved the selected category | Panes stays fourth; fixed order is specified | Resolved |
| S05 did not show a narrow window | Regenerated a 4:3 window with reduced toolbar and full popover | Resolved |
| K06/K08 focused disabled search | Disabled styling; focus on enabled Done/Reload | Resolved |
| S03 confused pending with saved theme | Current Daylight and Pending Night Quickthorn are distinct | Resolved |

The primary agent also removed an invented shortcut and corrected the Theme
heading in S07. Exact corrections and original/final outputs are retained in
[settings-help-prompts.json](settings-help-prompts.json). The reviewer’s final
verdict was ready to share as a design proposal, limited to those four fixes.
This does not constitute user visual approval or whole-product acceptance.

Artifact checks cover 19 unique PNGs, actual raster dimensions and SHA-256 hashes,
exact final prompts embedded in each PNG, complete walkthrough links, local
Markdown links, byte-identical original references and clean whitespace diffs.
Both new OpenSpec changes pass strict validation, with proposal, design, capability
deltas and tasks present; all 38 implementation tasks remain unchecked.

No runtime code changed. Browser interaction, keyboard behavior, screen-reader
semantics, contrast and actual responsive geometry still require implementation
and testing. Design/planning e2e is notApplicable for that reason; no runtime test
result is claimed. Narrow reference backgrounds have explicit exceptions in the
[walkthrough](SETTINGS-HELP-MOCKUPS.md), not implied shell redesign approval.
