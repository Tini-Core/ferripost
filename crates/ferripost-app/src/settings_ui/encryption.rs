//! The keys and certificates in Settings › Privacy & security: own OpenPGP
//! keys per account, the keys of contacts, and S/MIME certificates.

use std::path::PathBuf;

use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, PathPromptOptions, SharedString, Stateful, Window,
    div, prelude::*, px, relative, rgb,
};
use zeroize::Zeroizing;

use super::SettingsView;
use super::events::{KeyAction, OwnPgpKeyView, SettingsAction};
use super::rows::stack;
use crate::calendar_ui::{input_div, medium_date};
use crate::reader::short_fingerprint;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;

/// Key files and certificates are small; a larger file is something else.
const MAX_KEY_FILE: u64 = 1_000_000;

/// What the key blocks of the page have open.
#[derive(Default)]
pub struct KeyPanel {
    /// The key that is removed with the next click.
    pub delete_armed: Option<String>,
    pub import: Option<KeyImport>,
    pub contacts_open: bool,
    /// The recovery code of a backup that was just saved, by fingerprint.
    pub recovery: Option<(String, Zeroizing<String>)>,
    pub certificate: Option<CertificateImport>,
    pub error: Option<String>,
}

/// A key that is being pasted, for an own account or from a contact.
#[derive(Default)]
pub struct KeyImport {
    pub account: Option<i64>,
    pub armored: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

#[derive(Default)]
pub struct CertificateImport {
    pub file: Option<(String, Zeroizing<Vec<u8>>)>,
    pub password: Zeroizing<String>,
}

impl KeyPanel {
    /// Shows how an action ended. A form stays open until its key fits.
    pub fn finished(&mut self, action: &KeyAction, error: Option<String>) {
        if error.is_none() {
            match action {
                KeyAction::ImportOwn { .. } => self.import = None,
                KeyAction::ImportContact { .. } => {
                    self.import = None;
                    self.contacts_open = true;
                }
                KeyAction::ImportCertificate { .. } => self.certificate = None,
                _ => {}
            }
        }
        self.error = error;
    }
}

fn link(id: impl Into<SharedString>, label: &str, color: u32) -> Stateful<Div> {
    let id = id.into();
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .cursor_pointer()
        .fs_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .underline()
        .whitespace_nowrap()
        .child(label.to_owned())
}

fn note(p: &Palette, text: impl Into<SharedString>) -> Div {
    div().fs_sm().text_color(rgb(p.text3)).child(text.into())
}

fn links() -> Div {
    div().flex().flex_wrap().items_center().gap(px(12.))
}

/// Starts an action for a key with a click.
fn on_key(
    key: &OwnPgpKeyView,
    action: fn(String) -> KeyAction,
    cx: &mut Context<SettingsView>,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let fingerprint = key.fingerprint.clone();
    cx.listener(move |v, _, _, cx| v.key_action(action(fingerprint.clone()), cx))
}

impl SettingsView {
    fn key_action(&mut self, action: KeyAction, cx: &mut Context<Self>) {
        self.keys.error = None;
        cx.emit(SettingsAction::Keys(action));
        cx.notify();
    }

    /// OpenPGP: own keys per account, then the keys of contacts.
    pub(super) fn pgp_keys(&self, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.state.language;
        let accounts: Vec<AnyElement> = self
            .state
            .accounts
            .iter()
            .map(|account| {
                let id = account.id as i64;
                let key = self.own_pgp_keys.iter().find(|k| k.account_id == Some(id));
                stack()
                    .debug_selector(move || format!("pgp-account-{id}"))
                    .mt(px(10.))
                    .child(
                        div()
                            .fs_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(account.email.clone()),
                    )
                    .child(match key {
                        Some(key) => self.own_key(id, key, p, cx),
                        None => self.missing_key(id, p, cx),
                    })
                    .into_any_element()
            })
            .collect();
        stack()
            .debug_selector(|| "pgp-keys-panel".into())
            .line_height(relative(1.45))
            .child(note(p, t(lang, StringKey::PgpIntro)))
            .children(accounts)
            .child(self.contact_keys(p, cx))
            .children(self.keys.error.as_ref().map(|error| {
                div()
                    .debug_selector(|| "pgp-error".into())
                    .mt(px(8.))
                    .fs_sm()
                    .text_color(rgb(p.danger))
                    .child(error.clone())
            }))
    }

    fn own_key(
        &self,
        account: i64,
        key: &OwnPgpKeyView,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.state.language;
        let armed = self.keys.delete_armed.as_ref() == Some(&key.fingerprint);
        let fingerprint = short_fingerprint(Some(&key.fingerprint));
        let mut facts = vec![
            fmt(lang, StringKey::PgpKeyLine, &[("fpr", &fingerprint)]),
            t(
                lang,
                if key.backed_up {
                    StringKey::PgpBackedUp
                } else {
                    StringKey::PgpNoBackup
                },
            )
            .to_owned(),
        ];
        let expiry = key.expires.map(|day| medium_date(lang, day));
        if let Some(date) = expiry.as_ref().filter(|_| !key.expired) {
            facts.push(fmt(lang, StringKey::PgpExpiresOn, &[("date", date)]));
        }
        if key.has_pq {
            facts.push(t(lang, StringKey::PgpPqBadge).to_owned());
        }
        let expired = expiry.filter(|_| key.expired).map(|date| {
            stack()
                .debug_selector(move || format!("pgp-expired-{account}"))
                .mt(px(6.))
                .px(px(10.))
                .py(px(6.))
                .border_l(px(3.))
                .border_color(rgb(p.accent))
                .bg(rgb(p.pane))
                .child(
                    div()
                        .fs_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(fmt(lang, StringKey::PgpExpired, &[("date", &date)])),
                )
                .child(note(p, t(lang, StringKey::PgpExpiredNote)))
                .child(
                    links().mt(px(4.)).child(
                        link(
                            format!("pgp-extend-{account}"),
                            t(lang, StringKey::PgpExtend),
                            p.text,
                        )
                        .on_click(on_key(key, KeyAction::Extend, cx)),
                    ),
                )
        });
        let add_pq = (!key.has_pq).then(|| {
            link(
                format!("pgp-add-pq-{account}"),
                t(lang, StringKey::PgpPqAdd),
                p.text,
            )
            .when(key.imported, |el| {
                el.tooltip(crate::chrome::sidebar::tooltip_for(
                    t(lang, StringKey::PgpPqAddNote).to_owned(),
                    None,
                    lang,
                ))
            })
            .on_click(on_key(key, KeyAction::AddPostQuantum, cx))
        });
        let delete = if armed {
            link(
                format!("pgp-delete-{account}"),
                t(lang, StringKey::PgpDeleteConfirm),
                p.accent,
            )
            .on_click(on_key(key, KeyAction::Delete, cx))
        } else {
            let fingerprint = key.fingerprint.clone();
            link(
                format!("pgp-delete-{account}"),
                t(lang, StringKey::PgpDelete),
                p.text,
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                v.keys.delete_armed = Some(fingerprint.clone());
                cx.notify();
            }))
        };
        let recovery = self
            .keys
            .recovery
            .as_ref()
            .filter(|(of, _)| *of == key.fingerprint)
            .map(|(_, code)| {
                stack()
                    .debug_selector(|| "pgp-recovery".into())
                    .mt(px(6.))
                    .px(px(10.))
                    .py(px(8.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.pane))
                    .child(note(p, t(lang, StringKey::PgpRecoveryNote)))
                    .child(
                        div()
                            .mt(px(4.))
                            .fs_md()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child(code.as_str().to_owned()),
                    )
                    .child(
                        links().mt(px(4.)).child(
                            link(
                                "pgp-recovery-done",
                                t(lang, StringKey::PgpRecoveryDone),
                                p.text,
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.keys.recovery = None;
                                cx.notify();
                            })),
                        ),
                    )
            });
        stack()
            .child(note(p, facts.join(" · ")))
            .children(expired)
            .child(
                links()
                    .mt(px(4.))
                    .child(
                        link(
                            format!("pgp-backup-{account}"),
                            t(lang, StringKey::PgpBackup),
                            p.text,
                        )
                        .on_click(on_key(key, KeyAction::SaveBackup, cx)),
                    )
                    .child(
                        link(
                            format!("pgp-public-{account}"),
                            t(lang, StringKey::PgpExportPublic),
                            p.text,
                        )
                        .on_click(on_key(key, KeyAction::SavePublic, cx)),
                    )
                    .children(add_pq)
                    .child(delete),
            )
            .children(recovery)
    }

    fn missing_key(&self, account: i64, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.state.language;
        let form = self
            .keys
            .import
            .as_ref()
            .filter(|import| import.account == Some(account))
            .map(|import| self.key_form(import, p, cx));
        stack()
            .child(
                links()
                    .mt(px(4.))
                    .child(
                        link(
                            format!("pgp-generate-{account}"),
                            t(lang, StringKey::PgpGenerate),
                            p.text,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.key_action(KeyAction::Generate { account }, cx);
                        })),
                    )
                    .child(self.import_link(Some(account), StringKey::PgpImportOwn, p, cx))
                    .child(note(p, t(lang, StringKey::PgpNoKey)).whitespace_nowrap()),
            )
            .children(form)
    }

    /// Opens and closes the form that takes a key.
    fn import_link(
        &self,
        account: Option<i64>,
        label: StringKey,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = match account {
            Some(account) => format!("pgp-import-{account}"),
            None => "pgp-import-contact".to_owned(),
        };
        link(id, t(self.state.language, label), p.text).on_click(cx.listener(
            move |v, _, window, cx| {
                let open = v.keys.import.as_ref().is_some_and(|i| i.account == account);
                v.keys.error = None;
                v.keys.import = (!open).then(|| {
                    window.focus(&v.field("pgp-armor", cx), cx);
                    KeyImport {
                        account,
                        ..Default::default()
                    }
                });
                cx.notify();
            },
        ))
    }

    fn contact_keys(&self, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.state.language;
        let count = self.peer_pgp_keys.len().to_string();
        let list = self.keys.contacts_open.then(|| {
            stack()
                .debug_selector(|| "pgp-contacts".into())
                .mt(px(4.))
                .children(self.peer_pgp_keys.iter().map(|key| {
                    let fingerprint = short_fingerprint(Some(&key.fingerprint));
                    let source = t(lang, key.source);
                    note(p, format!("{} · {fingerprint} · {source}", key.address))
                }))
        });
        let form = self
            .keys
            .import
            .as_ref()
            .filter(|import| import.account.is_none())
            .map(|import| self.key_form(import, p, cx));
        stack()
            .mt(px(14.))
            .child(
                links()
                    .child(
                        link(
                            "pgp-contacts-toggle",
                            &fmt(lang, StringKey::PgpPeerKeys, &[("n", &count)]),
                            p.text,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.keys.contacts_open = !v.keys.contacts_open;
                            cx.notify();
                        })),
                    )
                    .child(self.import_link(None, StringKey::PgpImportPeer, p, cx)),
            )
            .children(list)
            .children(form)
    }

    /// Paste a key or pick a file.
    fn key_form(&self, import: &KeyImport, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.state.language;
        let ready = !import.armored.trim().is_empty();
        let own = import.account.is_some();
        let text = TextField::bound(
            &self.field("pgp-armor", cx),
            &import.armored,
            p,
            cx,
            |v, text, _| {
                if let Some(import) = &mut v.keys.import {
                    import.armored = Zeroizing::new(text.to_owned());
                }
            },
        )
        .placeholder(t(lang, StringKey::PgpPastePlaceholder))
        .multiline()
        .max_chars(MAX_KEY_FILE as usize);
        let password = own.then(|| {
            self.secret_field(
                "pgp-password",
                &import.password,
                StringKey::PgpPassphrasePlaceholder,
                p,
                cx,
                |v| v.keys.import.as_mut().map(|import| &mut import.password),
                Self::submit_key,
            )
        });
        div()
            .debug_selector(|| "pgp-form".into())
            .mt(px(6.))
            .max_w(px(520.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .id("pgp-armor")
                    .debug_selector(|| "pgp-armor".into())
                    .h(px(88.))
                    .overflow_y_scroll()
                    .p(px(6.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .fs_sm()
                    .child(text),
            )
            .child(links().child(
                link("pgp-file", t(lang, StringKey::PgpFileLabel), p.text3).on_click(cx.listener(
                    |v, _, _, cx| {
                        v.pick_file(cx, |v, _, bytes| {
                            let armored = String::from_utf8_lossy(&bytes).into_owned();
                            if let Some(import) = &mut v.keys.import {
                                import.armored = Zeroizing::new(armored);
                            }
                        });
                    },
                )),
            ))
            .children(password)
            .child(
                links().child(
                    link(
                        "pgp-submit",
                        t(lang, StringKey::PgpImportSubmit),
                        if ready { p.text } else { p.text3 },
                    )
                    .when(ready, |el| {
                        el.on_click(cx.listener(|v, _, _, cx| v.submit_key(cx)))
                    }),
                ),
            )
    }

    fn submit_key(&mut self, cx: &mut Context<Self>) {
        let Some(import) = &self.keys.import else {
            return;
        };
        if import.armored.trim().is_empty() {
            return;
        }
        let armored = import.armored.clone();
        let action = match import.account {
            Some(account) => KeyAction::ImportOwn {
                account,
                armored,
                password: import.password.clone(),
            },
            None => KeyAction::ImportContact { armored },
        };
        self.key_action(action, cx);
    }

    /// Lets the user pick a file and reads it, unless it is far too large.
    fn pick_file(
        &mut self,
        cx: &mut Context<Self>,
        take: impl FnOnce(&mut Self, String, Zeroizing<Vec<u8>>) + 'static,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = cx
                .background_executor()
                .spawn(async move { read_small_file(path) })
                .await;
            let _ = view.update(cx, |view, cx| {
                match read {
                    Some((name, bytes)) => take(view, name, bytes),
                    None => {
                        let text = t(view.state.language, StringKey::ComposeAttachFailed);
                        view.keys.error = Some(text.to_owned());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// S/MIME: own certificates from a CA, imported as `.p12` or `.pfx`.
    pub(super) fn smime_certificates(&self, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.state.language;
        let list: Vec<Div> = self
            .smime_certs
            .iter()
            .enumerate()
            .map(|(i, cert)| {
                let fingerprint = cert.fingerprint.clone();
                let date = medium_date(lang, cert.valid_until);
                let facts = format!(
                    "· {} · {}",
                    fmt(lang, StringKey::SmimeIssuer, &[("issuer", &cert.issuer)]),
                    fmt(lang, StringKey::SmimeValidUntil, &[("date", &date)]),
                );
                links()
                    .gap(px(8.))
                    .child(
                        div()
                            .fs_sm()
                            .text_color(rgb(p.text))
                            .child(cert.name.clone()),
                    )
                    .child(note(p, facts))
                    .child(
                        link(
                            format!("smime-remove-{i}"),
                            t(lang, StringKey::SmimeRemove),
                            p.text,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.key_action(KeyAction::DeleteCertificate(fingerprint.clone()), cx);
                        })),
                    )
            })
            .collect();
        stack()
            .debug_selector(|| "smime-certs-panel".into())
            .line_height(relative(1.45))
            .child(
                links()
                    .child(
                        div()
                            .fs_sm()
                            .text_color(rgb(p.text))
                            .child(t(lang, StringKey::SmimeCertsHead)),
                    )
                    .child(
                        link("smime-import", t(lang, StringKey::SmimeImport), p.text).on_click(
                            cx.listener(|v, _, _, cx| {
                                let open = v.keys.certificate.is_some();
                                v.keys.certificate = (!open).then(Default::default);
                                v.keys.error = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .when(list.is_empty(), |el| {
                el.child(note(p, t(lang, StringKey::SmimeNone)).mt(px(3.)))
            })
            .children(list)
            .children(
                self.keys
                    .certificate
                    .as_ref()
                    .map(|import| self.certificate_form(import, p, cx)),
            )
    }

    fn certificate_form(
        &self,
        import: &CertificateImport,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.state.language;
        let ready = import.file.is_some();
        let file = match &import.file {
            Some((name, _)) => name.as_str(),
            None => t(lang, StringKey::SmimeFileLabel),
        };
        div()
            .debug_selector(|| "smime-form".into())
            .mt(px(6.))
            .max_w(px(520.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                links().child(link("smime-file", file, p.text3).on_click(cx.listener(
                    |v, _, _, cx| {
                        v.pick_file(cx, |v, name, bytes| {
                            if let Some(import) = &mut v.keys.certificate {
                                import.file = Some((name, bytes));
                            }
                        });
                    },
                ))),
            )
            .child(self.secret_field(
                "smime-password",
                &import.password,
                StringKey::SmimePasswordPlaceholder,
                p,
                cx,
                |v| {
                    v.keys
                        .certificate
                        .as_mut()
                        .map(|import| &mut import.password)
                },
                Self::submit_certificate,
            ))
            .child(
                links().child(
                    link(
                        "smime-submit",
                        t(lang, StringKey::PgpImportSubmit),
                        if ready { p.text } else { p.text3 },
                    )
                    .when(ready, |el| {
                        el.on_click(cx.listener(|v, _, _, cx| v.submit_certificate(cx)))
                    }),
                ),
            )
            .child(note(p, t(lang, StringKey::SmimeImportNote)))
    }

    fn submit_certificate(&mut self, cx: &mut Context<Self>) {
        let Some(import) = &self.keys.certificate else {
            return;
        };
        let Some((_, data)) = &import.file else {
            return;
        };
        let action = KeyAction::ImportCertificate {
            data: data.clone(),
            password: import.password.clone(),
        };
        self.key_action(action, cx);
    }

    /// A masked field for a password. Enter runs `submit`.
    #[allow(clippy::too_many_arguments)]
    fn secret_field(
        &self,
        id: &'static str,
        value: &str,
        hint: StringKey,
        p: &'static Palette,
        cx: &mut Context<Self>,
        get: fn(&mut Self) -> Option<&mut Zeroizing<String>>,
        submit: fn(&mut Self, &mut Context<Self>),
    ) -> Stateful<Div> {
        let focus = self.field(id, cx);
        let shown = "•".repeat(value.chars().count());
        input_div(&shown, t(self.state.language, hint), p)
            .bg(rgb(p.raised))
            .id(id)
            .debug_selector(move || id.into())
            .overflow_hidden()
            .track_focus(&focus)
            .cursor_text()
            .on_click(move |_, window, cx| window.focus(&focus, cx))
            .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "enter" {
                    submit(v, cx);
                } else if get(v).is_none_or(|text| !crate::keyboard::edit_form_field(text, ev, cx))
                {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }))
    }
}

fn read_small_file(path: PathBuf) -> Option<(String, Zeroizing<Vec<u8>>)> {
    if std::fs::metadata(&path).ok()?.len() > MAX_KEY_FILE {
        return None;
    }
    let bytes = Zeroizing::new(std::fs::read(&path).ok()?);
    Some((path.file_name()?.to_string_lossy().into_owned(), bytes))
}
