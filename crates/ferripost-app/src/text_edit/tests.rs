use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use super::*;
use crate::theme::{Mode, Theme};

/// A form with one field, the way views use it.
struct Form {
    value: String,
    focus: FocusHandle,
    multiline: bool,
    keys: Vec<String>,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = cx.entity();
        let palette = Theme::Ferripost.palette(Mode::Light);
        let mut field = TextField::new("field", &self.value, palette)
            .placeholder("Name")
            .focus_handle(&self.focus)
            .max_chars(40)
            .on_change(move |text, _, cx| {
                form.update(cx, |form, cx| {
                    form.value = text.to_owned();
                    cx.notify();
                });
            });
        if self.multiline {
            field = field.multiline();
        }
        div()
            .w(px(200.))
            .on_key_down(cx.listener(|form, event: &KeyDownEvent, _, _| {
                form.keys.push(event.keystroke.key.clone());
            }))
            .child(div().debug_selector(|| "field".into()).child(field))
    }
}

fn form(multiline: bool, cx: &mut TestAppContext) -> (Entity<Form>, &mut VisualTestContext) {
    let (form, cx) = cx.add_window_view(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Form {
            value: String::new(),
            focus,
            multiline,
            keys: Vec::new(),
        }
    });
    cx.run_until_parked();
    (form, cx)
}

#[track_caller]
fn assert_value(form: &Entity<Form>, cx: &VisualTestContext, expected: &str) {
    form.read_with(cx, |form, _| assert_eq!(form.value, expected));
}

#[gpui::test]
fn text_is_inserted_at_the_cursor(cx: &mut TestAppContext) {
    let (form, cx) = form(false, cx);
    cx.simulate_input("Grüe");
    cx.simulate_keystrokes("left");
    cx.simulate_input("ß");
    assert_value(&form, cx, "Grüße");
    cx.simulate_keystrokes("end backspace backspace");
    assert_value(&form, cx, "Grü");
    // Letters stay with the field, Enter goes to the form around it.
    cx.simulate_keystrokes("enter");
    assert_value(&form, cx, "Grü");
    form.read_with(cx, |form, _| {
        assert_eq!(form.keys.last(), Some(&"enter".into()))
    });
}

#[gpui::test]
fn words_and_lines_are_deleted_and_restored(cx: &mut TestAppContext) {
    let (form, cx) = form(false, cx);
    cx.simulate_input("one two three");
    cx.simulate_keystrokes("alt-backspace");
    assert_value(&form, cx, "one two ");
    cx.simulate_keystrokes("cmd-backspace");
    assert_value(&form, cx, "");
    cx.simulate_keystrokes("cmd-z cmd-z");
    assert_value(&form, cx, "one two three");
    // Typed letters come back word by word.
    cx.simulate_keystrokes("cmd-z");
    assert_value(&form, cx, "one two");
    cx.simulate_keystrokes("cmd-shift-z");
    assert_value(&form, cx, "one two three");
}

#[gpui::test]
fn emoji_are_one_character(cx: &mut TestAppContext) {
    let (form, cx) = form(false, cx);
    cx.simulate_input("a👨‍👩‍👧b");
    cx.simulate_keystrokes("left backspace");
    assert_value(&form, cx, "ab");
}

#[gpui::test]
fn the_length_is_limited(cx: &mut TestAppContext) {
    let (form, cx) = form(false, cx);
    cx.simulate_input(&"x".repeat(60));
    form.read_with(cx, |form, _| assert_eq!(form.value.len(), 40));
}

#[gpui::test]
fn the_mouse_places_the_cursor_and_selects(cx: &mut TestAppContext) {
    let (form, cx) = form(false, cx);
    cx.simulate_input("hello");
    let field = cx.debug_bounds("field").expect("a field");
    let left = field.origin + point(px(0.), field.size.height / 2.);
    let right = left + point(px(150.), px(0.));
    cx.simulate_click(left, Modifiers::default());
    cx.simulate_input("1");
    assert_value(&form, cx, "1hello");
    cx.simulate_mouse_down(right, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(left, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(left, MouseButton::Left, Modifiers::default());
    cx.simulate_input("2");
    assert_value(&form, cx, "2");
}

#[gpui::test]
fn a_new_value_from_outside_replaces_the_text(cx: &mut TestAppContext) {
    let (form, cx) = form(false, cx);
    cx.simulate_input("old");
    form.update(cx, |form, cx| {
        form.value = "new".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_input("er");
    assert_value(&form, cx, "newer");
}

#[gpui::test]
fn lines_wrap_and_the_cursor_moves_between_them(cx: &mut TestAppContext) {
    let (form, cx) = form(true, cx);
    let one_line = cx.debug_bounds("field").expect("a field").size.height;
    cx.simulate_input("aaaa bbbb cccc dddd eeee ffff gggg");
    let wrapped = cx.debug_bounds("field").expect("a field").size.height;
    assert!(wrapped > one_line, "{wrapped:?} > {one_line:?}");
    cx.simulate_keystrokes("cmd-up");
    cx.simulate_keystrokes("enter");
    form.read_with(cx, |form, _| assert!(form.value.starts_with("\naaaa")));
    cx.simulate_keystrokes("up");
    cx.simulate_input("x");
    assert_value(&form, cx, "x\naaaa bbbb cccc dddd eeee ffff gggg");
}

/// The steps of an input method that turns `´` and `e` into `é`.
#[gpui::test]
fn an_input_method_composes_text(cx: &mut TestAppContext) {
    struct Host(TextCore);
    impl TextHost for Host {
        fn text_core(&self) -> &TextCore {
            &self.0
        }
        fn text_core_mut(&mut self) -> &mut TextCore {
            &mut self.0
        }
        fn text_changed(&mut self, _: &mut Window, _: &mut Context<Self>) {}
        fn look(&self, font: gpui::Font, size: Pixels, _: bool) -> TextLook {
            let color = gpui::black();
            let mut runs = vec![StyledRun {
                range: 0..self.0.text().len(),
                font_size: size,
                style: plain_run(font, color),
            }];
            mark_composition(&self.0, &mut runs);
            TextLook {
                runs,
                placeholder: color,
                cursor: color,
                selection: color,
            }
        }
    }
    impl gpui::Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            text_area(self, cx)
        }
    }

    let (host, cx) = cx.add_window_view(|_, cx| Host(TextCore::new(cx.focus_handle(), true)));
    let mut input = HostInput(host.clone());
    cx.update(|window, cx| {
        input.replace_text_in_range(None, "😀 caf", window, cx);
        input.replace_and_mark_text_in_range(None, "´", Some(1..1), window, cx);
        // UTF-16: the emoji counts twice.
        assert_eq!(input.marked_text_range(window, cx), Some(6..7));
        input.replace_and_mark_text_in_range(None, "é", Some(1..1), window, cx);
        assert_eq!(host.read(cx).0.text(), "😀 café");
        input.replace_text_in_range(None, "é", window, cx);
        assert_eq!(input.marked_text_range(window, cx), None);
        assert_eq!(host.read(cx).0.text(), "😀 café");
        let mut adjusted = None;
        let part = input.text_for_range(0..2, &mut adjusted, window, cx);
        assert_eq!(part.as_deref(), Some("😀"));
        // The press-and-hold menu for accents replaces a letter that is there.
        input.replace_text_in_range(Some(3..4), "ç", window, cx);
        assert_eq!(host.read(cx).0.text(), "😀 çafé");
    });
}
