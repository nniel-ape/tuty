use gpui_kit::{
    AppContext, Context, Entity, IntoElement, Render, Styled, TestAppContext, Window,
    base::Root,
    component::input::{Editor, EditorState},
    px, size,
    test::TestWindowExt,
};

struct EditorFixture(Entity<EditorState>);

impl Render for EditorFixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Editor::new(&self.0).size_full()
    }
}

#[gpui_kit::test]
fn edits_unicode_at_the_end_of_a_large_buffer(cx: &mut TestAppContext) {
    let source = "let value = 42;\n".repeat(100_000);
    cx.update(gpui_kit::init);
    let mut editor = None;
    let handle = cx.open_window(size(px(800.), px(480.)), |window, cx| {
        let state = cx.new(|cx| EditorState::new(window, cx).default_value(source.clone()));
        editor = Some(state.clone());
        let view = cx.new(|_| EditorFixture(state));
        Root::new(view, window, cx)
    });
    let editor = editor.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("input", editor.entity_id()), cx);
        window.press("cmd-down", cx);
        window.input("界😀", cx);
        let mut expected = source;
        expected.push_str("界😀");
        assert_eq!(editor.read(cx).value().as_ref(), expected);
    })
    .unwrap();
}
