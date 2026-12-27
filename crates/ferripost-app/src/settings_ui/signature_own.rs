//! The own signature of an account: pasted, loaded from a file or typed.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{
    MAX_OWN_SIGNATURE_CHARS, SignatureConfig, SignatureMode, is_signature_html,
    render_signature_html,
};
use gpui::{Context, Div, ExternalPaths, Stateful, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::{AccountAction, SettingsAction};
use super::rows::link_button;
use super::signature_editor::Editor;
use crate::app::ImportedSignature;
use crate::composer::{ComposerEnv, Signature, SignatureView};
use crate::keyboard::PasteText;
use crate::text_edit::TextField;

/// The name of the image that comes from the builder.
const BUILDER_IMAGE: &str = "image1";

/// What the editor remembers while it is open.
#[derive(Default)]
pub(crate) struct SignatureEditorState {
    /// The color as typed, which may not be complete.
    pub(super) typed_accent: Option<(u64, String)>,
    /// Accounts whose HTML is open for editing.
    source_open: HashSet<u64>,
    /// Accounts whose HTML is being typed. The preview waits for a pause.
    typing: HashSet<u64>,
    /// What a paste or a file replaced.
    replaced: HashMap<u64, SignatureConfig>,
    /// The signatures in the previews. Making one reads images and HTML.
    shown: RefCell<HashMap<u64, Rc<SignatureView>>>,
}

impl SettingsView {
    /// The signature in the preview.
    pub(super) fn shown_signature(
        &self,
        account_id: u64,
        env: ComposerEnv,
        config: &SignatureConfig,
        cx: &mut Context<Self>,
    ) -> Rc<SignatureView> {
        let mut shown = self.sig_editor.shown.borrow_mut();
        let typing = self.sig_editor.typing.contains(&account_id);
        if let Some(view) = shown.get(&account_id)
            && (typing || view.signature().config() == config)
        {
            return Rc::clone(view);
        }
        let view = Rc::new(SignatureView::new(env, Signature::new(config.clone()), cx));
        shown.insert(account_id, Rc::clone(&view));
        view
    }

    /// Replaces the own signature. The one before can be brought back.
    pub(crate) fn take_own_signature(
        &mut self,
        account_id: u64,
        imported: ImportedSignature,
        cx: &mut Context<Self>,
    ) {
        let before = self.signature_configs.get(&account_id);
        if let Some(before) = before.filter(|before| !before.own.trim().is_empty()) {
            let before = before.clone();
            self.sig_editor.replaced.insert(account_id, before);
        }
        self.sig_editor.source_open.remove(&account_id);
        self.sig_editor.typing.remove(&account_id);
        let change = |config: &mut SignatureConfig| {
            config.mode = SignatureMode::Own;
            config.own = imported.source;
            config.own_images = imported.images;
        };
        self.mutate_sig(account_id, change, cx);
    }

    fn bring_back_own_signature(&mut self, account_id: u64, cx: &mut Context<Self>) {
        if let Some(before) = self.sig_editor.replaced.remove(&account_id) {
            let change = |config: &mut SignatureConfig| {
                config.own = before.own;
                config.own_images = before.own_images;
            };
            self.mutate_sig(account_id, change, cx);
        }
    }

    fn type_own_signature(&mut self, account_id: u64, text: &str, cx: &mut Context<Self>) {
        if is_signature_html(text) {
            // Otherwise the field would close with the first tag.
            self.sig_editor.source_open.insert(account_id);
            self.sig_editor.typing.insert(account_id);
            self.save_soon(format!("sig-typing-{account_id}"), cx, move |view, _| {
                view.sig_editor.typing.remove(&account_id);
            });
        }
        let text = text.to_owned();
        self.mutate_sig(account_id, |config| config.own = text, cx);
    }

    /// Continues with what the builder made, as HTML.
    fn own_from_builder(&mut self, account_id: u64, cx: &mut Context<Self>) {
        let change = |config: &mut SignatureConfig| {
            let built = SignatureConfig {
                mode: SignatureMode::Builder,
                ..config.clone()
            };
            let image = built.img.then(|| built.img_data.clone()).flatten();
            let address = image.as_ref().map(|_| format!("cid:{BUILDER_IMAGE}"));
            config.own = render_signature_html(&built, address.as_deref());
            config.own_images = image
                .map(|image| (BUILDER_IMAGE.to_owned(), image))
                .into_iter()
                .collect();
        };
        self.mutate_sig(account_id, change, cx);
    }
}

impl Editor<'_> {
    pub(super) fn own(&self, cx: &mut Context<SettingsView>) -> Stateful<Div> {
        let (p, lang, account_id) = (self.p, self.lang, self.account_id);
        let state = &self.view.sig_editor;
        let empty = self.config.own.trim().is_empty();
        let html = is_signature_html(&self.config.own);
        let open = !html || state.source_open.contains(&account_id);
        let builder_has_one = !SignatureConfig {
            mode: SignatureMode::Builder,
            ..self.config.clone()
        }
        .is_empty();

        let paste = self
            .chip(
                "own-paste",
                t(lang, StringKey::SigOwnPaste).to_owned(),
                empty,
            )
            .on_click(cx.listener(move |_, _, _, cx| emit_paste(account_id, cx)));
        let file = self
            .chip("own-file", t(lang, StringKey::SigOwnFile).to_owned(), false)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(SettingsAction::Account(AccountAction::PickSignatureFile {
                    account_id: account_id as i64,
                }));
            }));
        let from_builder = (empty && builder_has_one).then(|| {
            let label = t(lang, StringKey::SigOwnFromBuilder).to_owned();
            self.chip("own-from-builder", label, false)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.own_from_builder(account_id, cx);
                }))
        });
        let link = |id: &str, label| {
            let id = self.id(id);
            link_button(p, id.clone(), t(lang, label)).debug_selector(move || id.to_string())
        };
        let source = html.then(|| {
            let label = if open {
                StringKey::SigOwnHideSource
            } else {
                StringKey::SigOwnShowSource
            };
            link("own-source", label).on_click(cx.listener(move |view, _, _, cx| {
                let shown = &mut view.sig_editor.source_open;
                if !shown.remove(&account_id) {
                    shown.insert(account_id);
                }
                cx.notify();
            }))
        });
        let back = state.replaced.contains_key(&account_id).then(|| {
            link("own-back", StringKey::SigOwnBack).on_click(cx.listener(move |view, _, _, cx| {
                view.bring_back_own_signature(account_id, cx);
            }))
        });
        let field = open.then(|| {
            let focus = self.view.field(self.id("own-field"), cx);
            let id = self.id("own-field");
            div()
                .mt(px(10.))
                .debug_selector(move || id.to_string())
                .child(
                    TextField::bound(&focus, &self.config.own, p, cx, move |view, text, cx| {
                        view.type_own_signature(account_id, text, cx);
                    })
                    .multiline()
                    .min_height(110.)
                    .max_chars(MAX_OWN_SIGNATURE_CHARS)
                    .placeholder(t(lang, StringKey::SigOwnPlaceholder))
                    .filled(),
                )
        });
        self.card()
            .id(self.id("own"))
            .drag_over::<ExternalPaths>(|el, _, _, _| el.border_color(rgb(p.accent)))
            .on_drop(cx.listener(move |_, files: &ExternalPaths, _, cx| {
                if let Some(path) = files.paths().first() {
                    cx.emit(SettingsAction::Account(AccountAction::DropSignatureFile {
                        account_id: account_id as i64,
                        path: path.clone(),
                    }));
                }
            }))
            // Into an empty field ⌘V brings the look along, which the field
            // itself can't take.
            .when(empty, |el| {
                el.capture_action(cx.listener(move |_, _: &PasteText, _, cx| {
                    cx.stop_propagation();
                    emit_paste(account_id, cx);
                }))
            })
            .child(self.head(StringKey::SigModeOwn, t(lang, StringKey::SigOwnHint)))
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(paste)
                    .child(file)
                    .children(from_builder)
                    .children(source)
                    .children(back),
            )
            .children(field)
    }
}

fn emit_paste(account_id: u64, cx: &mut Context<SettingsView>) {
    cx.emit(SettingsAction::Account(AccountAction::PasteSignature {
        account_id: account_id as i64,
    }));
}
