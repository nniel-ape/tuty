Implement Porcelain, Aubergine and near-black Tuty themes

Replace the two generic built-ins in the existing settings catalog with Tuty Porcelain (light #FFF8EE), Tuty Aubergine (dark #410B35) and Tuty Dark (dark #0A0A0A interface, black terminal). Keep Dark as startup and reset default and Porcelain as light fallback. Use Tangerine #FF621F for primary actions and focus, Soft Orange #FF854D for links and hover, and Muted Plum #35172D for selection. Use dark link text with orange decoration on Porcelain and a lighter plum selection treatment on Aubergine. Update docs/design.md.

Add focused tests named with the signature_theme prefix covering the following criteria.
- Verify exactly three built-ins, mode filtering, base colors, defaults, reset, missing-theme fallback and imported theme ordering. Replace the catalog's fixed two-entry sorting boundary.
- Verify brand roles and at least 4.5:1 contrast for normal and muted interface text, links, primary button labels and default terminal text on their rendered backgrounds, including hover and selection where applicable.
- Exercise the existing settings change path with an open terminal. Verify live interface and inherited terminal color changes across the three themes, unchanged shell identity, independent terminal override and preservation of explicit program RGB. Extend the existing workspace smoke scenario for live confirmation.
- Round-trip light and dark selections, mode and terminal override through isolated appearance storage. Verify System resolves both saved choices. Preserve imported themes and existing terminal color inheritance.
- «you check» [open: app] [check: person, visual comfort and brand fit are subjective] Compare the three themes in Settings and a working terminal. Porcelain should feel warm, Aubergine distinctly plum and Tuty Dark familiar, with comfortable hover and selection states.

## Files

- `crates/tuty-app/src/settings/themes.rs`
- `crates/tuty-app/src/settings.rs`
- `crates/tuty-app/src/settings/storage.rs`
- `crates/tuty-app/src/terminal/colors.rs`
- `crates/tuty-app/src/terminal.rs`
- `scripts/workspace_smoke.py`
- `docs/design.md`