Open Git directly by default and persist the popup preference

Add a global “Show Git popup on click” switch under Settings → Extensions using the existing application settings store. Default it to off for fresh and existing settings without the field. Route direct Git activation through the existing popup's Open Git behavior with toggle=false, preserving workspace validation and Dashboard dismissal. Apply the preference to the Extension Bar, pinned title bar and both overflow menus. Keep the existing popup available when enabled. Update docs/extensions.md.

Acceptance criteria:
- Add Rust regression tests named with the git_click prefix for missing preferences, saving and reloading both values, preserving unrelated settings and selecting the correct activation behavior.
- Extend scripts/extension_bar_smoke.py to prove that a single click opens or focuses Git without git-bar-status by default, including from Dashboard, pinned placement and both overflow menus. Repeated clicks keep the existing Git view open.
- Exercise the Settings switch in both directions without restarting and verify the saved choice after relaunch in the isolated profile.
- Enable popup mode explicitly for the existing popup tests. Verify that Open Git still works, Git status remains visible and editing the bar does not activate Git.
- Leave other extensions, shortcuts, availability checks and Git write confirmations unchanged.

## Files

- `crates/tuty-app/src/settings.rs`
- `crates/tuty-app/src/settings/storage.rs`
- `crates/tuty-app/src/workspace/bar.rs`
- `scripts/extension_bar_smoke.py`
- `docs/extensions.md`