## ADDED Requirements

### Requirement: Folder outlines are an additive bounded observation
Folder search arguments SHALL accept an optional outline request that defaults to off and is omitted when off. The folder search reply SHALL carry the outline only when it was requested. Outline positions, sections and first-highlight position SHALL be typed, and the reply SHALL stay within the existing result bound. The outline revision SHALL change when favorites, folded groups or any other input to the result changes, and a page request naming an outdated revision SHALL be refused with the existing typed conflict. The Recent and Suggested section kinds SHALL be removed from the quick-menu reply. API documentation, schema snapshots, generated desktop types, CLI and terminal consumers SHALL be updated together.

#### Scenario: Folding outdates a page
- **WHEN** a frontend holds a page of the outline, a group is folded, and the frontend requests the next page with the old revision
- **THEN** the request is refused as a conflict rather than returning positions from a different outline

#### Scenario: Old request keeps its meaning
- **WHEN** a request written before outlines existed is decoded
- **THEN** it is accepted, no outline is returned and its results are unchanged
