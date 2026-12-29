## Decisions

The record view indexes line offsets in chunks as the viewer already does and parses only the current record, with caps on record size and nesting depth. A record over a cap is shown raw with the limit named. Parsing uses `serde_json` from the existing dependencies. Field paths use dot notation with bracketed indexes and quoting for keys that need it.

The JSON Lines mode is offered for `.jsonl` and `.ndjson` files and can be chosen for any text file. Plain `.json` documents keep the current text view in this change.

The link command resolves one level of the link target through `quickthorn-platform` (symbolic links, junctions and mount points on Windows) without following further links. The resolved path must be a local path; otherwise the command reports that the target is outside local storage. It opens the target's parent in the opposite pane with the target selected. A missing target or a target that resolves back to the link reports broken or looping.
