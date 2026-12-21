Повысить контраст заголовков таблиц Markdown

In the Markdown preview of docs/design.md:30, the Area and Interaction headings have low contrast in Tuty Aubergine and Tuty Dark. The preview uses TextView at crates/tuty-editor/src/preview.rs:341. The theme mapping at crates/tuty-app/src/settings/themes.rs:47 leaves GPUI's table header colors inherited, and the contrast test at line 338 omits that pair. Use theme colors that give the rendered heading text at least 4.5:1 contrast against its header fill in all three signature themes. Add a regression named signature_theme_markdown_table_header_contrast that exercises the Markdown renderer and checks the effective foreground and fill for each theme. Run `cargo test -p tuty-app signature_theme_markdown_table_header_contrast`.

A Finding of the review after main of themes#02.

Severity: medium
Place: crates/tuty-app/src/settings/themes.rs:338

A follow-up; run it or close it. Open the built-in Markdown preview for docs/design.md and look at the Area and Interaction headings under Window and settings. The preview uses GPUI’s inherited #525252 table heading color on a dark header fill. The resulting contrast is about 2.2:1 in Aubergine and 2.5:1 in Tuty Dark. The signature contrast test omits this rendered color pair.