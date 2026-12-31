# Filter model suggestions and show runtime logos

[Issue #1436](https://github.com/yicheng47/runner/issues/1436) · Approved desktop design, 2026-12-31

## Motivation

The editable Model field accepts a model ID but continues to show the full catalog as someone types. Long catalogs make it hard to pick the right model, and the role and crew forms lack the familiar agent marks used in the launcher.

## Scope

Apply the shared Model field behavior to role creation and editing, adding and editing a crew slot, and Start Chat wherever that field is used, including shared Add role controls. Reuse existing catalog data, runtime marks and select behavior. Keep changes in the desktop app. Leave agent discovery, runtime arguments, storage and the separate launcher search alone.

The signed-off design is `runner/desktop/specs/1436-model-suggestions.pen` in the private YeelinksCo/yeelinks_design repo at `89fc7b2`. Compare the right-hand examples in Dark and Runner Light.

| Surface | Dark | Light | Expected result |
| --- | --- | --- | --- |
| Role editor | `sH2xf` | `OU6RP` | Typing `opu` narrows suggestions to matching models. The harness logo appears beside the runtime name in the closed control and each menu row. |
| Models without descriptions | `W1PxD8` | `StQD9` | Typing `deep` in the example pi catalog leaves two compact, single-line DeepSeek results. |

Model strings on the canvas illustrate presentation. Catalogs vary by machine. Show a second line only for an available, nonblank description, preserving Runner's localized default option. Never synthesize descriptions from model names or hardcode examples. Keep model rows text-only and the menu wide enough for readable IDs even when filtering removes every description.

## Implementation phases

1. Filter the editable suggestions as the user types, matching a case-insensitive substring of the value or display label in catalog order. An empty query restores all options. Preserve free text, custom IDs and existing default and inherited values. Opening a saved choice should still let someone browse alternatives. No match must leave the input intact without selecting an unrelated item. Avoid replacing the user's text on refresh, focus changes or dismissal.
2. Use the same visible entries for mouse selection, keyboard navigation, highlight and scrolling. Selecting a match applies its original model value once, including when it is far down the original list. Keep Enter from submitting the surrounding form when choosing, Escape from discarding the text, and existing composition guards intact. Keep supported efforts and overrides in sync when runtime or model changes.
3. Reuse Runner's runtime marks beside the names in runtime controls and dropdowns. Retain the trailing checkmark, descriptions, override markers and role inheritance. Keep already branded selectors from acquiring a duplicate mark. Leave model rows and unrelated selects alone.
4. Update the relevant instructions in [Roles](../guide/concepts/roles.md) and [Build a crew](../guide/guides/build-a-crew.md) and their Simplified Chinese counterparts. Keep user guidance focused on finding and choosing a model.

## Verification

- Add focused component tests for label and value matches, clearing, unmatched free text, selecting the right original value by mouse and keyboard, long-list scrolling, refresh and optional descriptions. Check runtime marks and inherited or overridden values. Run runner-app tests, workspace Clippy, formatting and guide translation checks under AGENTS.md.
- On the reviewed macOS development build, adapt [WS-CREATE-02](../tests/regression/workspace.md) to check keyboard selection, visible highlight and no accidental submission. Exercise role create/edit, crew slot add/edit and the shared Start Chat or Add role model field. Use disposable data to confirm the selected model survives reopening, and adapt the form portion of [SET-AGENT-05](../tests/regression/settings.md) to verify effort updates and inheritance.
- Compare descriptive and single-line menus and runtime marks in both themes, including a long ID, typing, clearing, no match, mouse choice and dismissal. Check that the selected runtime has one logo and a separate check in the menu. Capture evidence in `docs/tests/runs/1436-model-suggestions-mac.md`. Model selection can be verified without sending an agent turn.
