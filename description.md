Porcelain sidebar alerts lose text contrast

Follow-up of themes#01 after its review in main (commit 8f230630e93ee7eda6dea72da0415fce54cd6290).

Criteria:
1. Fixed: [medium] crates/tuty-app/src/workspace/sidebar.rs:419 — Session notifications such as “Tests started” and collapsed-workspace notification counts use Tangerine text on the Porcelain sidebar at 2.63:1. The previous light theme rendered the same text at 5.50:1. The signature contrast test omits this foreground.
2. Fixed: [low] crates/tuty-app/src/settings/themes.rs:65 — Links in the built-in Markdown preview inherit the dark plum link color for both text and underline. For example, the links in docs/design.md render with plum decoration in Porcelain.
3. Fixed: [low] crates/tuty-app/src/settings.rs:1503 — The native captures show gray selection on the Appearance tab and the active theme mode. Those controls draw from shared button states that bypass the signature plum selection colors.
4. Fixed: criterion 2 not met: Verify brand roles and at least 4.5:1 contrast for normal and muted interface text, links, primary button labels and default terminal text on their rendered backgrounds, including hover and selection where applicable.