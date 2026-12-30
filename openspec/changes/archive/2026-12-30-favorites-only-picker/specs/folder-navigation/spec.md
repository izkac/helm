## ADDED Requirements

### Requirement: Folder search can return one grouped outline
When a folder search asks for an outline, core SHALL return one ordered sequence of positions, each a section heading, a folder result or a pair result, together with the complete list of sections. Each section SHALL report its kind, group ID and name where it has one, its position, its entry count, its Open group as tabs eligible count and whether it is folded. The requested offset and length SHALL count outline positions, the length SHALL keep the existing maximum of 200, and the folder and pair results in the reply SHALL be exactly those the returned positions refer to. Sections SHALL number at most 258.

With source Favorites and empty text, the outline SHALL contain ungrouped favorites and pairs first, without a heading, then one section per group in saved group order. Entries SHALL keep saved order, with pairs in their saved place among folders. A folded group SHALL contribute its heading only. A group with no entries SHALL be omitted. Recent, suggested, project and open-tab folders that are not favorites SHALL NOT appear.

With any other source, the outline SHALL be that source's existing results in their existing order as one section without a heading.

A search that does not ask for an outline SHALL return exactly what it returned before. Outline queries SHALL NOT list directories, probe metadata or start network requests.

#### Scenario: Favorites only, grouped, in saved order
- **WHEN** two ungrouped favorites, a group `Work` holding a folder, a pair and a folder in that order, and five recent folders exist, and the Favorites outline is requested with empty text
- **THEN** the positions are the two ungrouped favorites, the `Work` heading, then its folder, pair and folder, and no recent folder is returned

#### Scenario: Folded group shows its heading only
- **WHEN** group `Work` with nine entries is folded and the Favorites outline is requested with empty text
- **THEN** its heading is returned as folded with a count of nine, and none of its entries take a position

#### Scenario: A page inside a large collection knows where every group is
- **WHEN** 1,000 favorites in 40 groups exist and a caller requests 100 positions from offset 600
- **THEN** the reply holds those 100 positions and only their results, all section offsets and the outline total, and no provider call occurs

#### Scenario: Existing callers are unaffected
- **WHEN** a folder search is made without asking for an outline
- **THEN** its reply is byte-for-byte what the same search returned before outlines existed

### Requirement: Outline search lists favorites first and other folders separately
With source Favorites and nonempty text, the outline SHALL contain a section of every matching favorite folder and pair, ranked together by match class and then saved order. Folded groups SHALL NOT hide matches. When folders that are not favorites also match, a second section SHALL follow holding all of them in the order the All source gives them, including project places, suggested and recent folders, open tabs and saved connections. A folder that is a favorite SHALL appear only in the first section. A section without matches SHALL be omitted. Resolving a result from either section with the query and revision that produced it SHALL succeed.

The outline SHALL name the position to highlight first. It SHALL be the first selectable position, except when no favorite matches directly and a result in the second section does; then it SHALL be the first such direct match.

#### Scenario: Unsaved folder is found below the favorites
- **WHEN** favorite `test-data` and recent folder `test` exist and the text is `test`
- **THEN** `test-data` is in the first section, `test` is in the second, and the first highlight is `test-data`

#### Scenario: Loose favorite does not take Enter from an exact match
- **WHEN** the only matching favorite matches `docs` as scattered letters and a recent folder is named `docs`
- **THEN** the favorite is still listed first, and the first highlight is the recent folder `docs`

#### Scenario: Match inside a folded group
- **WHEN** group `Servers` is folded and the text matches one of its favorites
- **THEN** that favorite is returned in the first section with its group name

#### Scenario: Unsaved result can be opened
- **WHEN** a recent folder from the second section is resolved with the query and revision that returned it
- **THEN** it resolves to that folder although the query's source is Favorites

### Requirement: The quick-menu view lists favorites and project places only
Core SHALL answer a quick-menu view of the shared folder query for a captured pane/tab without directory listing, metadata probing, network requests or store rereads. The view SHALL contain, in this order: favorites in saved order presented as one Ungrouped section followed by one section per group in saved group order, limited to the first 12 favorite rows of that flattened order; the separately labeled Project section when the captured pane has one; and a final More entry. The view SHALL NOT contain recent or suggested folders. A destination SHALL appear at most once, in the first section that lists it, using the same typed-target identity rules as the picker. Grouping SHALL precede dedupe and the cap; the first record encountered in that grouped sequence supplies its ID and metadata. Existing Browse global-first duplicate winners and F1 raw saved-record pages SHALL remain unchanged. Group sections SHALL carry the group name and SHALL be omitted when none of their favorites fall inside the cap. The view SHALL report the store revision and unique-destination favorite total/shown/omitted counts for its actual deduped projection, and SHALL carry stable favorite IDs or typed targets usable by activation and pick-only resolution with the original captured context. Store revision SHALL be observational, not an activation precondition; favorite activation SHALL resolve the current cached ID rather than impersonate a Browse search result. Usage SHALL NOT reorder favorites in this view.

#### Scenario: Cap keeps saved order and reports the rest
- **WHEN** 40 favorites exist in three groups and the quick-menu view is requested
- **THEN** exactly the first 12 favorites of the Ungrouped-then-groups saved order are returned under their section names, and the view reports 28 omitted favorites

#### Scenario: Recent and suggested folders stay out of the menu
- **WHEN** three favorites, six recent folders and four learned suggestions exist and the quick-menu view is requested
- **THEN** the view contains the three favorites and no recent or suggested folder

#### Scenario: Warm view does no I/O
- **WHEN** the quick-menu view is requested for 1,000 favorites, including disconnected remote favorites
- **THEN** no provider listing, metadata or connection call occurs and the reply contains no more than 12 favorite rows and 12 project rows

## REMOVED Requirements

### Requirement: Core provides a bounded quick-menu view of folder destinations
**Reason**: The menu no longer mixes recent and suggested folders with favorites.
**Migration**: Replaced by "The quick-menu view lists favorites and project places only".
