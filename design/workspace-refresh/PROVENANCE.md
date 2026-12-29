# Concept image provenance

## Network extension — September 8, 2026

22 network concept images (N01–N22) were generated with the built-in
`image_gen.imagegen` tool. The images and their prompts are not part of the
public repository. [NETWORKING.md](NETWORKING.md) describes every state in words.

The set covers seven reusable surfaces and their principal states, not 22
separate workflows. It is a proposed visual design, not approved pixel targets,
runtime evidence or reusable production icon artwork. Names, fingerprints,
counts and times are synthetic. [Enumerated corrections](NETWORKING.md#enumerated-concept-corrections)
govern incidental background differences and implementation-only constraints.
No external stock photography or third-party illustration was used.

## Original workspace concepts — September 6, 2026

Generated on September 6, 2026 using the built-in imagegen tool in the Quickthorn design-proposal conversation. These are illustrative UI mockups, not real app screenshots or reusable production icon assets. The exact generation instructions are in the conversation's imagegen calls.

| Repository image | Reference input |
| --- | --- |
| daylight-workspace.png | Text brief derived from Quickthorn's current code, product instructions, and reviewed archived screenshots; no input image |
| appearance-settings.png | Generated Daylight workspace |
| night-workspace.png | Generated Daylight workspace |

Repository copies make the proposal self-contained. No external photograph, screenshot, or third-party illustration was used as a generation input. The native-looking icons in these images are generated approximations; implementation should use Quickthorn's existing licensed icon assets and system-themed file icons.

## Operations extension — September 8, 2026

Four concept images (one operation, two operations, the queue and transfer
details) were generated with the built-in `image_gen.imagegen` tool. The images
and their prompts are not part of the public repository. Code comments and task
lists still name them; [OPERATIONS.md](OPERATIONS.md) describes each state in words.

The operation surfaces illustrate structure and hierarchy. Implementation must
correct generated artifacts: maintain fixed action columns even when Pause is
absent, put percentages outside tracks, derive exact fills from real counters,
label the compact band's track “Overall” to distinguish it from file progress,
label queued work “Not started”, and remove “Checking files…” while parked on a
conflict. Preserve the approved pane selection/cursor treatment and single
capacity readout rather than copying incidental background differences. The
detail fixture includes two empty files and an intentionally oversized poster;
replace it with realistic deterministic file fixtures for runtime acceptance.

## Settings menu and Keyboard Help extension — September 8, 2026

The 19 images in [SETTINGS-HELP-MOCKUPS.md](SETTINGS-HELP-MOCKUPS.md) were generated
with the built-in `image_gen.imagegen` tool. The approved Daylight workspace,
Night workspace and Appearance settings images supplied visual references.
The two user-supplied runtime screenshots informed the problem analysis and
were not copied into the design package. Original approved assets were not edited.

[settings-help-prompts.json](settings-help-prompts.json) records exact prompts
and reference inputs.
Six images were corrected after inspection: S03 saved/pending theme distinction,
S05 narrow composition, S07 invented shortcut/heading, K02 fixed category order,
and K06/K08 disabled focus. The manifest preserves each initial prompt/source
and correction prompt/reference. Repository copies make
the proposal self-contained; no third-party stock imagery was used.

These are proposed compositions, not approved pixel targets, runtime evidence,
production icons or proof of accessibility. Counts, filenames and bindings in
illustrations are synthetic. Read [SETTINGS-HELP.md](SETTINGS-HELP.md) for the
live-registry rules, persistence semantics and visual-acceptance limits.
