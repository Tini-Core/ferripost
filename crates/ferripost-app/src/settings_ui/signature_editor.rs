//! The signature builder of an account (Settings › Accounts): blocks to switch
//! on, their arrangement, and what the mail will look like.

use crate::chrome::sidebar::tooltip_for;
use crate::composer::{ComposerEnv, signature_view::SHEET};
use crate::corners::Corners as _;
use crate::text_edit::TextField;
use crate::theme::{Palette, parse_hex_color};
use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{
    ALL_SIGNATURE_BLOCKS, Language, SIGNATURE_ACCENTS, SIGNATURE_BG_SWATCHES, SIGNATURE_MUTED,
    SIGNATURE_STRONG, SignatureConfig, SignatureDesign, SignatureFont, SignatureImagePos,
    SignatureImageShape, SignatureMode, is_hex_color, is_text_block,
};
use gpui::{
    Context, Div, ExternalPaths, FontWeight, SharedString, Stateful, div, prelude::*, px, relative,
    rgb,
};

use super::SettingsView;
use super::events::{AccountAction, SettingsAction};
use super::rows::{segment, segmented_track};

const PADDING_STEP: u32 = 4;
const MAX_PADDING: u32 = 16;

fn block_label(lang: Language, kind: &str) -> &'static str {
    let key = match kind {
        "title" => StringKey::SigBlockTitle,
        "studio" => StringKey::SigBlockStudio,
        "phone" => StringKey::SigBlockPhone,
        "mobile" => StringKey::SigBlockMobile,
        "email" => StringKey::SigBlockEmail,
        "website" => StringKey::SigBlockWebsite,
        "address" => StringKey::SigBlockAddress,
        "claim" => StringKey::SigBlockClaim,
        "rule" => StringKey::SigBlockRule,
        "img" => StringKey::SigBlockImg,
        _ if is_text_block(kind) => StringKey::SigBlockText,
        _ => StringKey::SigBlockName,
    };
    t(lang, key)
}

/// The name of a background and its color. `None` is transparent.
fn swatch_label(lang: Language, hex: Option<&str>) -> String {
    let Some(hex) = hex else {
        return t(lang, StringKey::SigImgBackgroundTransparent).to_owned();
    };
    let known = SIGNATURE_BG_SWATCHES
        .iter()
        .flatten()
        .position(|swatch| swatch.eq_ignore_ascii_case(hex));
    let key = match known {
        Some(0) => StringKey::SigSwatchPaper,
        Some(4) => StringKey::SigSwatchInk,
        Some(_) => StringKey::SigSwatchPastel,
        None => StringKey::SigSwatchCustom,
    };
    fmt(lang, key, &[("hex", &hex.to_uppercase())])
}

/// Everything the parts of the editor need to know.
pub(super) struct Editor<'a> {
    pub(super) view: &'a SettingsView,
    pub(super) account_id: u64,
    pub(super) config: SignatureConfig,
    pub(super) lang: Language,
    pub(super) p: &'static Palette,
}

pub fn render_signature_editor(
    view: &SettingsView,
    account_id: u64,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let stored = view.signature_configs.get(&account_id).cloned();
    let account = view.state.accounts.iter().find(|a| a.id == account_id);
    let name = account.map_or("", |account| account.name.as_str());
    let address = account.map_or("", |account| account.email.as_str());
    let editor = Editor {
        view,
        account_id,
        config: stored.unwrap_or_else(|| SignatureConfig::with_default_name(name)),
        lang: view.state.language,
        p,
    };
    let anything = editor.config.img || !editor.config.blocks.is_empty();
    div()
        .debug_selector(move || format!("sig-editor-{account_id}"))
        .w_full()
        .max_w(px(640.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .mt(px(10.))
        .child(editor.modes(cx))
        .map(|el| match editor.config.mode {
            SignatureMode::Own => el.child(editor.own(cx)).child(editor.preview(address, cx)),
            // The parts below are long, so the result stands in front of them.
            SignatureMode::Builder => el
                .child(editor.preview(address, cx))
                .child(editor.design(cx))
                .child(editor.blocks(cx))
                .when(anything, |el| el.child(editor.arrangement(cx))),
        })
        .child(
            div()
                .fs_sm()
                .italic()
                .line_height(relative(1.5))
                .text_color(rgb(p.text3))
                .child(t(editor.lang, StringKey::SigGreetingFootnote)),
        )
}

impl SettingsView {
    fn set_sig_accent(&mut self, account_id: u64, hex: Option<&str>, cx: &mut Context<Self>) {
        self.sig_editor.typed_accent = None;
        let accent = hex.map(str::to_owned);
        self.mutate_sig(account_id, |config| config.accent = accent, cx);
    }

    /// Takes a color over once it is complete.
    fn type_sig_accent(&mut self, account_id: u64, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        let hex = format!("#{}", text.trim_start_matches('#'));
        self.sig_editor.typed_accent = Some((account_id, text.to_owned()));
        if is_hex_color(&hex) {
            self.mutate_sig(account_id, |config| config.accent = Some(hex), cx);
        }
    }
}

impl Editor<'_> {
    pub(super) fn id(&self, part: &str) -> SharedString {
        format!("sig-{part}-{}", self.account_id).into()
    }

    pub(super) fn card(&self) -> Div {
        div()
            .p(px(14.))
            .corner(6.)
            .border_1()
            .border_color(rgb(self.p.border))
            .bg(rgb(self.p.raised))
    }

    pub(super) fn head(&self, title: StringKey, hint: &str) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap_x(px(8.))
            .child(
                div()
                    .fs_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(self.p.accent))
                    .child(t(self.lang, title)),
            )
            .child(
                div()
                    .fs_sm()
                    .text_color(rgb(self.p.text3))
                    .child(hint.to_owned()),
            )
    }

    /// A choice that is on or off.
    pub(super) fn chip(&self, id: &str, label: String, on: bool) -> Stateful<Div> {
        let (p, id) = (self.p, self.id(id));
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .flex_none()
            .px(px(10.))
            .py(px(4.))
            .corner(4.)
            .border_1()
            .fs_sm()
            .cursor_pointer()
            .map(|el| {
                if on {
                    el.border_color(rgb(p.accent))
                        .bg(rgb(p.accent))
                        .text_color(rgb(p.on_accent))
                } else {
                    el.border_color(rgb(p.border))
                        .text_color(rgb(p.text2))
                        .hover(|el| el.bg(rgb(p.hover)))
                }
            })
            .child(label)
    }

    /// A small square button. Its tooltip says what it does.
    fn step(
        &self,
        id: &str,
        sign: &'static str,
        tip: String,
        enabled: bool,
        cx: &mut Context<SettingsView>,
        change: impl Fn(&mut SignatureConfig) + 'static,
    ) -> Stateful<Div> {
        let (p, id, account_id) = (self.p, self.id(id), self.account_id);
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .flex_none()
            .px(px(7.))
            .py(px(2.))
            .corner(4.)
            .border_1()
            .border_color(rgb(p.border))
            .fs_sm()
            .text_color(rgb(if enabled { p.text } else { p.text3 }))
            .tooltip(tooltip_for(tip, None, self.lang))
            .when(!enabled, |el| el.opacity(0.5))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|el| el.bg(rgb(p.hover)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.mutate_sig(account_id, &change, cx);
                    }))
            })
            .child(sign)
    }

    /// The switch between the builder and an own signature. Each keeps what it
    /// has while the other one is used.
    fn modes(&self, cx: &mut Context<SettingsView>) -> Div {
        let (p, account_id, theme) = (self.p, self.account_id, self.view.state.theme);
        let modes = [
            (SignatureMode::Builder, StringKey::SigModeBuilder),
            (SignatureMode::Own, StringKey::SigModeOwn),
        ];
        let segments = modes.map(|(mode, label)| {
            let id = self.id(&format!("mode-{mode:?}"));
            div()
                .id(id.clone())
                .debug_selector(move || id.to_string())
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.mutate_sig(account_id, |config| config.mode = mode, cx);
                }))
                .child(segment(
                    p,
                    theme,
                    t(self.lang, label),
                    self.config.mode == mode,
                    false,
                ))
                .into_any_element()
        });
        div()
            .flex()
            .child(segmented_track(p, theme, segments.into()))
    }

    /// One setting of the design: its name and the choices.
    fn choices(&self, label: StringKey) -> Div {
        div()
            .mt(px(10.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .fs_sm()
                    .text_color(rgb(self.p.text2))
                    .child(t(self.lang, label)),
            )
    }

    fn design(&self, cx: &mut Context<SettingsView>) -> Div {
        let (lang, account_id) = (self.lang, self.account_id);
        let designs = [
            (SignatureDesign::Classic, StringKey::SigDesignClassic),
            (SignatureDesign::Accent, StringKey::SigDesignAccent),
            (SignatureDesign::Compact, StringKey::SigDesignCompact),
            (SignatureDesign::Columns, StringKey::SigDesignColumns),
        ];
        let designs = designs.map(|(design, label)| {
            let on = self.config.design == design;
            self.chip(&format!("design-{design:?}"), t(lang, label).to_owned(), on)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.mutate_sig(account_id, |config| config.design = design, cx);
                }))
        });
        let fonts = [
            (SignatureFont::Sans, StringKey::SigFontSans),
            (SignatureFont::Serif, StringKey::SigFontSerif),
        ];
        let fonts = fonts.map(|(font, label)| {
            let on = self.config.font == font;
            self.chip(&format!("font-{font:?}"), t(lang, label).to_owned(), on)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.mutate_sig(account_id, |config| config.font = font, cx);
                }))
        });
        let chosen = self.config.accent.as_deref();
        let accents: Vec<_> = SIGNATURE_ACCENTS
            .iter()
            .enumerate()
            .map(|(index, hex)| {
                let on = match (hex, chosen) {
                    (Some(hex), Some(chosen)) => hex.eq_ignore_ascii_case(chosen),
                    (None, None) => true,
                    _ => false,
                };
                let label = hex.unwrap_or(t(lang, StringKey::SigAccentBlack)).to_owned();
                let fill = parse_hex_color(hex.unwrap_or(SIGNATURE_STRONG));
                self.swatch(&format!("accent-{index}"), fill, on, label)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_sig_accent(account_id, *hex, cx);
                    }))
            })
            .collect();
        self.card()
            .child(self.head(StringKey::SigDesign, t(lang, StringKey::SigDesignHint)))
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(designs),
            )
            .child(
                self.choices(StringKey::SigAccent)
                    .children(accents)
                    .child(self.own_accent(cx)),
            )
            .child(self.choices(StringKey::SigFont).children(fonts))
    }

    /// Any other color, such as the one of a company.
    fn own_accent(&self, cx: &mut Context<SettingsView>) -> Div {
        let account_id = self.account_id;
        let chosen = self.config.accent.as_deref().unwrap_or(SIGNATURE_STRONG);
        let typed = self.view.sig_editor.typed_accent.as_ref();
        let typed = typed.filter(|(account, _)| *account == account_id);
        let value = typed.map_or(chosen, |(_, typed)| typed.as_str());
        let focus = self.view.field(self.id("accent-field"), cx);
        let id = self.id("accent-field");
        div()
            .w(px(92.))
            .debug_selector(move || id.to_string())
            .child(
                TextField::bound(&focus, value, self.p, cx, move |view, text, cx| {
                    view.type_sig_accent(account_id, text, cx);
                })
                .max_chars(7)
                .compact(),
            )
    }

    fn blocks(&self, cx: &mut Context<SettingsView>) -> Div {
        let (lang, account_id) = (self.lang, self.account_id);
        let marked = |on: bool, kind: &str| {
            let mark = if on { "✓" } else { "+" };
            format!("{mark} {}", block_label(lang, kind))
        };
        let chips = ALL_SIGNATURE_BLOCKS.iter().map(|kind| {
            let on = self.config.blocks.iter().any(|block| block == kind);
            self.chip(&format!("block-{kind}"), marked(on, kind), on)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.toggle_sig_block(account_id, kind, cx);
                }))
        });
        let chips: Vec<_> = chips.collect();
        let image = self
            .chip("block-img", marked(self.config.img, "img"), self.config.img)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.mutate_sig(account_id, |config| config.img = !config.img, cx);
            }));
        let label = format!("+ {}", t(lang, StringKey::SigBlockText));
        let own_line =
            self.chip("block-text", label, false)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.mutate_sig(account_id, SignatureConfig::add_text_block, cx);
                }));
        self.card()
            .child(self.head(StringKey::SigBlocks, t(lang, StringKey::SigBlocksHint)))
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(chips)
                    .child(own_line)
                    .child(image),
            )
            .when(self.config.img, |el| el.child(self.shapes(cx)))
    }

    fn shapes(&self, cx: &mut Context<SettingsView>) -> Div {
        let (lang, account_id) = (self.lang, self.account_id);
        let shapes = [
            (SignatureImageShape::Circle, StringKey::SigShapeCircle),
            (SignatureImageShape::Rounded, StringKey::SigShapeRounded),
            (SignatureImageShape::Rect, StringKey::SigShapeRect),
        ];
        div()
            .mt(px(12.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .fs_sm()
                    .text_color(rgb(self.p.text2))
                    .child(t(lang, StringKey::SigShape)),
            )
            .children(shapes.map(|(shape, label)| {
                let on = self.config.img_shape == shape;
                self.chip(&format!("shape-{shape:?}"), t(lang, label).to_owned(), on)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.mutate_sig(account_id, |config| config.img_shape = shape, cx);
                    }))
            }))
    }

    fn arrangement(&self, cx: &mut Context<SettingsView>) -> Div {
        let blocks: Vec<Div> = (0..self.config.blocks.len())
            .map(|index| self.block_row(index, cx))
            .collect();
        self.card()
            .child(self.head(StringKey::SigOrder, t(self.lang, StringKey::SigOrderHint)))
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .when(self.config.img, |el| el.child(self.image_row(cx)))
                    .children(blocks),
            )
    }

    fn row(&self, kind: &str) -> Div {
        let p = self.p;
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(9.))
            .py(px(6.))
            .corner(4.)
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.content))
            .child(
                div()
                    .flex_none()
                    .w(px(82.))
                    .fs_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(block_label(self.lang, kind)),
            )
    }

    fn block_row(&self, index: usize, cx: &mut Context<SettingsView>) -> Div {
        let kind = self.config.blocks[index].as_str();
        let label = block_label(self.lang, kind);
        let tip = |key| fmt(self.lang, key, &[("block", label)]);
        let last = index + 1 == self.config.blocks.len();
        self.row(kind)
            .child(self.block_text(kind, cx))
            .child(self.step(
                &format!("up-{index}"),
                "↑",
                tip(StringKey::SigMoveUp),
                index > 0,
                cx,
                move |config| config.blocks.swap(index, index - 1),
            ))
            .child(self.step(
                &format!("down-{index}"),
                "↓",
                tip(StringKey::SigMoveDown),
                !last,
                cx,
                move |config| config.blocks.swap(index, index + 1),
            ))
            .child(self.step(
                &format!("remove-{index}"),
                "×",
                tip(StringKey::SigRemoveBlock),
                true,
                cx,
                move |config| {
                    config.blocks.remove(index);
                },
            ))
    }

    /// The text of a block, to type into.
    fn block_text(&self, kind: &str, cx: &mut Context<SettingsView>) -> Stateful<Div> {
        let (p, account_id) = (self.p, self.account_id);
        let id = self.id(&format!("text-{kind}"));
        let place = div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .flex()
            .flex_1()
            .min_w_0()
            .fs_md()
            .text_color(rgb(p.text2));
        if kind == "rule" {
            return place.child("———");
        }
        let value = self.config.value(kind);
        let edited = self.view.sig_editing_block.as_ref();
        if edited.is_some_and(|(account, block)| *account == account_id && block == kind) {
            let block = kind.to_owned();
            return place
                .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                    view.handle_sig_block_key(event, cx);
                }))
                .child(
                    TextField::bound(&self.view.sig_field_focus, value, p, cx, {
                        move |view, text, cx| view.set_sig_value(account_id, &block, text, cx)
                    })
                    .placeholder("···"),
                );
        }
        let block = kind.to_owned();
        place
            .italic()
            .cursor_text()
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus_sig_block(account_id, block.clone(), window, cx);
            }))
            .child(if value.is_empty() {
                "···".to_owned()
            } else {
                value.to_owned()
            })
    }

    /// Where the image is, its frame and its background.
    fn image_row(&self, cx: &mut Context<SettingsView>) -> Div {
        let (p, lang, account_id) = (self.p, self.lang, self.account_id);
        let positions = [
            (SignatureImagePos::Left, "↤", StringKey::SigPosLeft),
            (SignatureImagePos::Top, "↑", StringKey::SigPosTop),
            (SignatureImagePos::Bottom, "↓", StringKey::SigPosBottom),
        ];
        let positions = positions.map(|(position, arrow, label)| {
            let on = self.config.img_pos == position;
            let label = format!("{arrow} {}", t(lang, label));
            self.chip(&format!("position-{position:?}"), label, on)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.mutate_sig(account_id, |config| config.img_pos = position, cx);
                }))
        });
        let border = self.config.img_border;
        let mark = if border { "✓" } else { "+" };
        let border = self
            .chip(
                "border",
                format!("{mark} {}", t(lang, StringKey::SigImgBorder)),
                border,
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.mutate_sig(
                    account_id,
                    |config| config.img_border = !config.img_border,
                    cx,
                );
            }));
        let padding = self.config.img_padding;
        let less = self.step(
            "padding-less",
            "−",
            t(lang, StringKey::SigImgPaddingLess).to_owned(),
            padding > 0,
            cx,
            |config| config.img_padding = config.img_padding.saturating_sub(PADDING_STEP),
        );
        let more = self.step(
            "padding-more",
            "+",
            t(lang, StringKey::SigImgPaddingMore).to_owned(),
            padding < MAX_PADDING,
            cx,
            |config| config.img_padding = (config.img_padding + PADDING_STEP).min(MAX_PADDING),
        );
        let image = block_label(lang, "img");
        let remove = self.step(
            "remove-img",
            "×",
            fmt(lang, StringKey::SigRemoveBlock, &[("block", image)]),
            true,
            cx,
            |config| config.img = false,
        );
        self.row("img")
            .items_start()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .children(positions)
                            .child(border)
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(less)
                                    .child(div().fs_sm().text_color(rgb(p.text2)).child(format!(
                                        "{} {padding}px",
                                        t(lang, StringKey::SigImgPadding)
                                    )))
                                    .child(more),
                            ),
                    )
                    .child(self.backgrounds(cx)),
            )
            .child(remove)
    }

    fn backgrounds(&self, cx: &mut Context<SettingsView>) -> Div {
        let (p, lang) = (self.p, self.lang);
        let chosen = self.config.img_background.as_deref();
        // A color of an older version stays, as one more choice.
        let custom = chosen.filter(|hex| {
            let mut known = SIGNATURE_BG_SWATCHES.iter().flatten();
            !known.any(|swatch| swatch.eq_ignore_ascii_case(hex))
        });
        let choices: Vec<Option<String>> = SIGNATURE_BG_SWATCHES
            .iter()
            .copied()
            .chain(custom.map(Some))
            .map(|hex| hex.map(str::to_owned))
            .collect();
        div()
            .mt(px(8.))
            .pt(px(8.))
            .border_t_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .fs_sm()
                    .text_color(rgb(p.text2))
                    .child(t(lang, StringKey::SigImgBackground)),
            )
            .children(
                choices
                    .into_iter()
                    .enumerate()
                    .map(|(index, hex)| self.background(index, hex, cx)),
            )
    }

    fn background(
        &self,
        index: usize,
        hex: Option<String>,
        cx: &mut Context<SettingsView>,
    ) -> Stateful<Div> {
        let account_id = self.account_id;
        let on = match (&hex, &self.config.img_background) {
            (Some(hex), Some(chosen)) => hex.eq_ignore_ascii_case(chosen),
            (None, None) => true,
            _ => false,
        };
        let fill = hex.as_deref().and_then(parse_hex_color);
        let label = swatch_label(self.lang, hex.as_deref());
        self.swatch(&format!("background-{index}"), fill, on, label)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.mutate_sig(
                    account_id,
                    |config| config.img_background.clone_from(&hex),
                    cx,
                );
            }))
    }

    /// A color to choose. Without one it is crossed out.
    fn swatch(&self, id: &str, fill: Option<u32>, on: bool, label: String) -> Stateful<Div> {
        let (p, id) = (self.p, self.id(id));
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.))
            .corner(6.)
            .border_2()
            .border_color(rgb(if on { p.accent } else { p.raised }))
            .cursor_pointer()
            .tooltip(tooltip_for(label, None, self.lang))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(16.))
                    .corner(4.)
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(fill.unwrap_or(p.content)))
                    .when(fill.is_none(), |el| {
                        el.fs_xs().text_color(rgb(p.text3)).child("╱")
                    }),
            )
    }

    fn preview(&self, address: &str, cx: &mut Context<SettingsView>) -> Div {
        let (p, lang, account_id) = (self.p, self.lang, self.account_id);
        let state = &self.view.state;
        let style = self.view.writing_styles.get(&account_id);
        let closing = style
            .and_then(|style| style.closing.as_deref())
            .unwrap_or(t(lang, StringKey::SigGreetingFallback));
        let env = ComposerEnv::new(state.theme, state.resolved_mode(), lang);
        let shown = self.view.shown_signature(account_id, env, &self.config, cx);
        let settings = cx.weak_entity();
        let content = shown.as_sent(env, move |_, cx| {
            let _ = settings.update(cx, |_, cx| {
                cx.emit(SettingsAction::Account(AccountAction::PickSignatureImage {
                    account_id: account_id as i64,
                }));
            });
        });
        let remote = shown
            .signature()
            .own_html()
            .map_or(0, |own| own.remote_images);
        let builds_image = self.config.mode == SignatureMode::Builder && self.config.img;
        // The sheet is white for everyone, whatever theme the app has.
        let paper = |hex| rgb(parse_hex_color(hex).unwrap_or_default());
        let mail = self.id("preview-mail");
        self.card()
            .debug_selector(move || format!("sig-preview-{account_id}"))
            .bg(rgb(p.content))
            .child(self.head(
                StringKey::SigPreview,
                &fmt(lang, StringKey::SigPreviewSub, &[("addr", address)]),
            ))
            .child(
                div()
                    .id(mail)
                    .mt(px(10.))
                    .px(px(18.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .corner(6.)
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(SHEET))
                    .fs_md()
                    .child(
                        div()
                            .text_color(paper(SIGNATURE_MUTED))
                            .child(t(lang, StringKey::SigPreviewBody)),
                    )
                    .child(
                        div()
                            .text_color(paper(SIGNATURE_STRONG))
                            .child(format!("{closing},")),
                    )
                    // In a block of its own, or its columns get too narrow.
                    .child(div().child(content))
                    .when(self.config.mode == SignatureMode::Builder, |el| {
                        el.drag_over::<ExternalPaths>(|el, _, _, _| el.border_color(rgb(p.accent)))
                            .on_drop(cx.listener(move |_, files: &ExternalPaths, _, cx| {
                                if let Some(path) = files.paths().first() {
                                    cx.emit(SettingsAction::Account(
                                        AccountAction::DropSignatureImage {
                                            account_id: account_id as i64,
                                            path: path.clone(),
                                        },
                                    ));
                                }
                            }))
                    }),
            )
            .when(builds_image, |el| {
                el.child(
                    div()
                        .mt(px(9.))
                        .fs_sm()
                        .text_color(rgb(p.text2))
                        .child(t(lang, StringKey::SigImgHint)),
                )
            })
            .when(remote > 0, |el| {
                let n = remote.to_string();
                el.child(
                    div()
                        .debug_selector(|| "sig-remote-images".into())
                        .mt(px(9.))
                        .fs_sm()
                        .text_color(rgb(p.warning))
                        .child(fmt(lang, StringKey::SigOwnRemoteImages, &[("n", &n)])),
                )
            })
            .child(
                div()
                    .mt(px(9.))
                    .fs_sm()
                    .line_height(relative(1.5))
                    .text_color(rgb(p.text3))
                    .child(t(lang, StringKey::SigImgFootnote)),
            )
    }
}
