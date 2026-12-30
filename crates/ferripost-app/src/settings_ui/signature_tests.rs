//! The signature editor: designs, own lines and an own signature.

use super::*;
use crate::app::ImportedSignature;
use ferripost_core::{SignatureConfig, SignatureDesign, SignatureFont, SignatureMode};
use gpui::{Entity, TestAppContext, VisualTestContext, px};

fn editor(cx: &mut TestAppContext) -> (Entity<SettingsView>, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut v = SettingsView::new(cx);
        v.page = SettingsPageId::Accounts;
        v.state.accounts.push(AccountEntry {
            id: 7,
            name: "Jane Doe".into(),
            email: "jane@studio.example".into(),
            color: 0xf5c6aa,
            sync_state: SyncState::Synced,
            error: None,
            message_count: 142,
            signature: String::new(),
            sync_days: Some(90),
            oauth: false,
            sender_name: String::new(),
            senders: Vec::new(),
            login: None,
            shared_offer: super::SharedOffer::Search,
            opens: Vec::new(),
            away: super::AwayOffer::Server,
            away_days: None,
        });
        v.state.toggle_signature_editing(7);
        v
    });
    cx.simulate_resize(gpui::size(px(1200.), px(2200.)));
    cx.run_until_parked();
    (view, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector);
    let bounds = bounds.unwrap_or_else(|| panic!("`{selector}` is not there"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

fn config(view: &Entity<SettingsView>, cx: &VisualTestContext) -> SignatureConfig {
    view.read_with(cx, |view, _| view.signature_configs[&7].clone())
}

fn imported(source: &str) -> ImportedSignature {
    ImportedSignature {
        source: source.to_owned(),
        ..ImportedSignature::default()
    }
}

#[gpui::test]
fn a_design_a_color_and_a_font_are_chosen(cx: &mut TestAppContext) {
    let (view, cx) = editor(cx);
    click(cx, "sig-design-Columns-7");
    click(cx, "sig-accent-3-7");
    click(cx, "sig-font-Serif-7");
    let chosen = config(&view, cx);
    assert_eq!(chosen.design, SignatureDesign::Columns);
    assert_eq!(chosen.accent.as_deref(), Some("#2f6b3c"));
    assert_eq!(chosen.font, SignatureFont::Serif);
    click(cx, "sig-accent-0-7");
    assert_eq!(config(&view, cx).accent, None);
}

#[gpui::test]
fn a_color_of_ones_own_counts_once_it_is_complete(cx: &mut TestAppContext) {
    let (view, cx) = editor(cx);
    click(cx, "sig-accent-2-7");
    click(cx, "sig-accent-field-7");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("e30");
    assert_eq!(config(&view, cx).accent.as_deref(), Some("#2456a6"));
    cx.simulate_input("613");
    assert_eq!(config(&view, cx).accent.as_deref(), Some("#e30613"));
}

#[gpui::test]
fn own_lines_and_the_address_are_added(cx: &mut TestAppContext) {
    let (view, cx) = editor(cx);
    click(cx, "sig-block-text-7");
    click(cx, "sig-block-text-7");
    click(cx, "sig-block-email-7");
    click(cx, "sig-text-text-2-7");
    cx.simulate_input("Closed on Fridays");
    let chosen = config(&view, cx);
    assert_eq!(chosen.blocks, ["name", "text-1", "text-2", "email"]);
    assert_eq!(chosen.value("text-2"), "Closed on Fridays");
    assert_eq!(chosen.value("email"), "jane@studio.example");
}

#[gpui::test]
fn the_builder_and_the_own_signature_keep_what_they_have(cx: &mut TestAppContext) {
    let (view, cx) = editor(cx);
    click(cx, "sig-block-phone-7");
    click(cx, "sig-mode-Own-7");
    assert!(cx.debug_bounds("sig-own-field-7").is_some());
    click(cx, "sig-own-field-7");
    cx.simulate_input("Best, Jane");
    view.read_with(cx, |view, _| {
        assert_eq!(view.state.accounts[0].signature, "Best, Jane");
    });
    click(cx, "sig-mode-Builder-7");
    let chosen = config(&view, cx);
    assert_eq!(chosen.blocks, ["name", "phone"]);
    assert_eq!(chosen.own, "Best, Jane");
    view.read_with(cx, |view, _| {
        assert_eq!(view.state.accounts[0].signature, "Jane Doe");
    });
}

#[gpui::test]
fn html_shows_its_look_and_the_source_only_on_request(cx: &mut TestAppContext) {
    let (view, cx) = editor(cx);
    view.update(cx, |view, cx| {
        view.take_own_signature(7, imported("<b>Jane</b>"), cx);
    });
    cx.run_until_parked();
    let field = |cx: &mut VisualTestContext| {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.debug_bounds("sig-own-source-7").is_some()
    };
    assert!(field(cx));
    assert_eq!(config(&view, cx).mode, SignatureMode::Own);
    click(cx, "sig-own-source-7");
    click(cx, "sig-own-field-7");
    cx.simulate_input("<i>Doe</i>");
    assert_eq!(config(&view, cx).own, "<b>Jane</b><i>Doe</i>");
    view.read_with(cx, |view, _| {
        assert_eq!(view.state.accounts[0].signature, "JaneDoe");
    });

    // The next one replaces it, and one step leads back.
    view.update(cx, |view, cx| {
        view.take_own_signature(7, imported("Second"), cx);
    });
    cx.run_until_parked();
    assert_eq!(config(&view, cx).own, "Second");
    click(cx, "sig-own-back-7");
    assert_eq!(config(&view, cx).own, "<b>Jane</b><i>Doe</i>");
}

#[gpui::test]
fn an_own_signature_can_start_from_the_builder(cx: &mut TestAppContext) {
    let (view, cx) = editor(cx);
    view.update(cx, |view, cx| {
        let change = |config: &mut SignatureConfig| {
            config.img = true;
            config.img_data = Some("data:image/png;base64,iVBORw0KGgo=".to_owned());
        };
        view.mutate_sig(7, change, cx);
    });
    click(cx, "sig-mode-Own-7");
    click(cx, "sig-own-from-builder-7");
    let chosen = config(&view, cx);
    assert!(chosen.own.contains("Jane Doe") && chosen.own.contains("cid:image1"));
    assert_eq!(Some(&chosen.own_images["image1"]), chosen.img_data.as_ref());
}
