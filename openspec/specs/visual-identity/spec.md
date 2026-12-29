# visual-identity Specification

## Purpose
The V2-d identity decision and its artifacts: candidate mockups, the comparison method (icon size, density, motion, contrast), and the recorded pick that downstream implementation changes must honor. Decision record: design/identity/DECISION.md.
## Requirements
### Requirement: Three full-identity candidates
The exploration SHALL produce exactly three full-identity candidates — Night Quickthorn
evolved, Signal evolved, and one new direction — each rendered by a shared
data-driven generator (`design/identity/build.mjs`) onto a replica of the current
V2-b desktop shell. Each candidate SHALL demonstrate a complete role-token palette
in dark and light variants, an icon-set rendering, three density modes, and a
motion-language demo. A picker page SHALL present all candidates side by side.

#### Scenario: Generator builds all candidates
- **WHEN** the generator is run
- **THEN** it emits, per candidate, a main shell page, a density page showing
  compact/default/comfortable row grids, and a motion demo page, plus one
  `index.html` picker linking all candidates

#### Scenario: Shell replica reflects the shipped chrome
- **WHEN** a candidate's main shell page is viewed
- **THEN** it shows the current V2-b chrome (tabs, breadcrumb path bar, location
  strip, column headers, quick-filter bar, file rows, fn-bar, status bar, queue
  strip) using the shipped role-token names and current row/icon dimensions

#### Scenario: Both color variants present
- **WHEN** a candidate is inspected
- **THEN** it defines every role token for both a dark and a light variant, with
  no role left to fall through to another candidate or to the shipped theme

### Requirement: Icon-set comparison at real sizes
The exploration SHALL include one comparison surface rendering the same shell
region (file rows, fn-bar, provider chips) in Lucide, Phosphor, Tabler, and a
hybrid option (open set plus the existing hand-drawn provider glyphs), at the real
sizes used by the app (14 px row icons, 16 px chrome icons). The license of each
compared set SHALL be recorded alongside the comparison. Icon assets SHALL be
copied only under `design/identity/` — never into `apps/`.

#### Scenario: Same glyph roles across sets
- **WHEN** the comparison surface is viewed
- **THEN** every icon role the app uses today (directory, file, symlink, the seven
  provider glyphs, warning, close, empty states) appears once per compared set at
  14 px and 16 px

#### Scenario: Licensing recorded
- **WHEN** the comparison is reviewed
- **THEN** each set's license and source is written down with the comparison

### Requirement: Candidate palettes pass the shipped contrast thresholds
Every candidate palette variant SHALL be machine-checked against the same contrast
thresholds the shipped CI gate enforces (≥4.5:1 body text, ≥3:1 large text and
non-text indicators), using the same OKLCH → WCAG math, before the candidate is
presented for the pick. Candidate motion demos SHALL use only the shipped motion
budget tokens and SHALL apply no motion to file rows.

#### Scenario: Failing palette blocks the build
- **WHEN** a candidate token map has a role pair below threshold
- **THEN** the generator fails with the offending candidate, variant, role pair,
  and measured ratio, and does not emit that candidate's pages

#### Scenario: Motion stays inside the budget
- **WHEN** a candidate's motion demo page is inspected
- **THEN** all animation and transition durations resolve to the shipped
  80/160/200 ms tokens and no file-row element carries motion

### Requirement: Recorded pick as the implementation contract
The exploration SHALL end with a user pick recorded in
`design/identity/DECISION.md`, capturing the chosen identity, the chosen icon set
(or the decision to keep and grow the hand-drawn set), the rationale, and the R9
real-GPU hardware plan. The follow-up implementation change SHALL treat this
record as its input contract.

#### Scenario: Decision record complete
- **WHEN** the pick is made
- **THEN** DECISION.md names the winning candidate, the icon-set decision, the
  rationale for both, and the R9 plan (hardware to acquire and what the
  beta-tester matrix must cover)

#### Scenario: No pick, no implementation
- **WHEN** DECISION.md is absent or lacks one of its required fields
- **THEN** the `v2-d-implement-identity` change is not proposed

### Requirement: Approved workspace refresh governs the next implementation
The desktop workspace redesign SHALL treat design/workspace-refresh/PLAN.md, VISUAL-CONTRACT.md and the three approved image hashes as its implementation input. Historical V2-d exploration requirements and artifacts SHALL remain historical records; the refresh MUST NOT restart a candidate contest or replace the approved images. The implementation decision SHALL amend ADR-0072's palette and icon rules while applying the explicitly approved 27/33/39px density correction and retaining motion and semantic-token constraints.

#### Scenario: Approved direction is preserved
- **WHEN** one of the four workspace redesign changes is implemented
- **THEN** its visual decisions and evidence trace to the approved workspace images rather than an unapproved alternate.

#### Scenario: Identity amendment is recorded
- **WHEN** the foundation is finalized
- **THEN** the new decision identifies the superseded palette/icon clauses and retained constraints, with links from the completed change.

