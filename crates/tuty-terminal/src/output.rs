//! Carry the working directory on ordinary text, through scrollback and reflow.
//! The VTE parser can defer commands until the end of a synchronized update.
//! Retag the cursor when it actually changes, never by scanning PTY bytes.
use super::Events;
use alacritty_terminal::{
    term::{Term, cell::Hyperlink},
    vte::ansi::{self, Handler},
};

// An ESC byte terminates an OSC sequence and cannot occur in an OSC 8 ID.
pub(super) const RELATIVE_ID: &str = "\x1btuty-relative:";
pub(super) const DIRECTORY_ID: &str = "\x1btuty-directory";

pub(super) struct Output<'a> {
    term: &'a mut Term<Events>,
    directory: Option<&'a str>,
}

impl<'a> Output<'a> {
    pub fn new(term: &'a mut Term<Events>, directory: Option<&'a str>) -> Self {
        let mut output = Self { term, directory };
        output.tag();
        output
    }

    fn tag(&mut self) {
        let template = &mut self.term.grid_mut().cursor.template;
        match template.hyperlink() {
            Some(link) if link.id() != DIRECTORY_ID || Some(link.uri()) == self.directory => return,
            None if self.directory.is_none() => return,
            _ => {}
        }
        template.set_hyperlink(
            self.directory
                .map(|path| Hyperlink::new(Some(DIRECTORY_ID), path.to_owned())),
        );
    }
}

// Handler's defaults are no-ops. Forward the complete VTE surface to Alacritty
// except for commands that can replace the cursor template or its hyperlink.
macro_rules! forward {
    ($($method:ident($($arg:ident: $ty:ty),*);)*) => {
        $(fn $method(&mut self, $($arg: $ty),*) {
            Handler::$method(self.term, $($arg),*);
        })*
    };
}

impl Handler for Output<'_> {
    fn restore_cursor_position(&mut self) {
        self.term.restore_cursor_position();
        self.tag();
    }

    fn reset_state(&mut self) {
        self.term.reset_state();
        self.tag();
    }

    fn set_private_mode(&mut self, mode: ansi::PrivateMode) {
        self.term.set_private_mode(mode);
        self.tag();
    }

    fn unset_private_mode(&mut self, mode: ansi::PrivateMode) {
        self.term.unset_private_mode(mode);
        self.tag();
    }

    fn set_hyperlink(&mut self, mut link: Option<ansi::Hyperlink>) {
        // A cell has only one hyperlink slot. Keep the URI intact and tag
        // relative OSC 8 links with their origin in the internal ID.
        if let Some(link) = &mut link
            && let Some(directory) = self.directory
            && !link.uri.starts_with('/')
            && !link.uri.contains("://")
        {
            link.id = Some(format!("{RELATIVE_ID}{directory}"));
        }
        self.term.set_hyperlink(link);
        self.tag();
    }

    forward! {
        set_title(title: Option<String>);
        set_cursor_style(style: Option<ansi::CursorStyle>);
        set_cursor_shape(shape: ansi::CursorShape);
        input(c: char);
        goto(line: i32, col: usize);
        goto_line(line: i32);
        goto_col(col: usize);
        insert_blank(count: usize);
        move_up(count: usize);
        move_down(count: usize);
        identify_terminal(intermediate: Option<char>);
        device_status(status: usize);
        move_forward(count: usize);
        move_backward(count: usize);
        move_down_and_cr(count: usize);
        move_up_and_cr(count: usize);
        put_tab(count: u16);
        backspace();
        carriage_return();
        linefeed();
        bell();
        substitute();
        newline();
        set_horizontal_tabstop();
        scroll_up(count: usize);
        scroll_down(count: usize);
        insert_blank_lines(count: usize);
        delete_lines(count: usize);
        erase_chars(count: usize);
        delete_chars(count: usize);
        move_backward_tabs(count: u16);
        move_forward_tabs(count: u16);
        save_cursor_position();
        clear_line(mode: ansi::LineClearMode);
        clear_screen(mode: ansi::ClearMode);
        clear_tabs(mode: ansi::TabulationClearMode);
        set_tabs(interval: u16);
        reverse_index();
        terminal_attribute(attr: ansi::Attr);
        set_mode(mode: ansi::Mode);
        unset_mode(mode: ansi::Mode);
        report_mode(mode: ansi::Mode);
        report_private_mode(mode: ansi::PrivateMode);
        set_scrolling_region(top: usize, bottom: Option<usize>);
        set_keypad_application_mode();
        unset_keypad_application_mode();
        set_active_charset(index: ansi::CharsetIndex);
        configure_charset(index: ansi::CharsetIndex, charset: ansi::StandardCharset);
        set_color(index: usize, color: ansi::Rgb);
        dynamic_color_sequence(prefix: String, index: usize, suffix: &str);
        reset_color(index: usize);
        clipboard_store(clipboard: u8, data: &[u8]);
        clipboard_load(clipboard: u8, terminator: &str);
        decaln();
        push_title();
        pop_title();
        text_area_size_pixels();
        text_area_size_chars();
        set_mouse_cursor_icon(icon: ansi::cursor_icon::CursorIcon);
        report_keyboard_mode();
        push_keyboard_mode(mode: ansi::KeyboardModes);
        pop_keyboard_modes(count: u16);
        set_keyboard_mode(mode: ansi::KeyboardModes, behavior: ansi::KeyboardModesApplyBehavior);
        set_modify_other_keys(mode: ansi::ModifyOtherKeys);
        report_modify_other_keys();
        set_scp(path: ansi::ScpCharPath, mode: ansi::ScpUpdateMode);
    }
}
