## Decisions

Keep the existing `ui.theme` slots and `ui.system_dark_theme` so changing style also works while following the device. Scope presentation to Modern and keep Standard reference images intact. Core still resolves custom accents. Each Modern palette supplies its own default accent for the legacy default value `brass`.

Porcelain uses a paper workspace with cobalt pill tabs, alternating rows and an outlined cursor. Carbon has square tabs, light active tab, ruled lists, monospaced metadata and a warm cursor bar. Harbor uses inset paths, rounded panes, line-free rows and a pale cursor with dark text. Retain the current density steps and give explicit cursor and selection settings priority.

## Risks and rollback

Older applications cannot read `modern`. Before downgrading, switch Style to Standard. Check combined cursor and selection, inactive panes, previews, custom accents and reloads in the real desktop.
