## ADDED Requirements

### Requirement: Themed single-choice menus
Ordinary single-choice dropdowns SHALL show their options on a themed surface when the webview supports popovers and forced colors are off. The menu SHALL show the current selection separately from keyboard or pointer highlight, skip unavailable options and stay in the window. Multiple selects, list boxes and forced colors SHALL retain native behavior.

#### Scenario: Choosing an option
- **WHEN** a user clicks an option or confirms a highlighted choice with Enter
- **THEN** the field updates through its existing change handler exactly once if the choice changed

#### Scenario: Canceling a choice
- **WHEN** the user highlights another option and presses Escape or clicks outside the menu
- **THEN** the menu closes without writing a value and Escape leaves the containing dialog open
