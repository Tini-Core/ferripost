//! Launch the native shell with rich synthetic data or a fresh onboarding wizard.
//! cargo run -p ferripost-app --example visual-review [-- inbox|paper|reply|compose|templates|open-placeholder|template-settings|waiting|tasks|calendar|ferris|settings|accounts-settings|ferris-settings|calendar-settings|privacy-settings|onboarding]
#![forbid(unsafe_code)]
pub mod app;
pub mod calendar_ui;
pub mod chrome;
pub mod composer;
mod corners;
pub mod ferris_sprite;
pub mod icons;
pub mod keyboard;
pub mod lists;
mod native_cover;
mod one_line;
pub mod overlays;
pub mod reader;
pub mod select;
pub mod settings_ui;
mod shell;
pub mod text_edit;
mod theme;
mod type_scale;
mod ui_kit;
pub mod views;

use app::runtime::{AppDataDirs, AppRuntime};
use chrono::Local;
use ferripost_db::vault::MemoryVault;
use gpui::{
    AppContext, Bounds, Pixels, Size, TitlebarOptions, WindowBounds, WindowOptions, point, px, size,
};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

gpui::actions!(ferripost, [Quit]);

fn seed_review_data(db: &ferripost_db::DbHandle) {
    let now_ms = Local::now().timestamp_millis();
    let today = Local::now().date_naive();
    let tz_offset_ms = Local::now().offset().local_minus_utc() as i64 * 1000;
    let day_start_utc_ms = today
        .and_hms_opt(0, 0, 0)
        .map(|dt| dt.and_utc().timestamp_millis() - tz_offset_ms)
        .unwrap_or(now_ms);

    db.write(|tx| {
        tx.execute_batch(
            r#"
            INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,color,created_at)
            VALUES(1,'Studio','studio@example.invalid','imap','password','example.invalid',993,'example.invalid',465,'#f5c6aa',0);
            INSERT INTO folders(id,account_id,path,special_use) VALUES(1,1,'INBOX','\Inbox');
            INSERT INTO folders(id,account_id,path,special_use) VALUES(2,1,'Sent','\Sent');
            INSERT INTO settings(key,value) VALUES('sig.1','{"blocks":["name","title","studio","rule","website"],"values":{"name":"Clara Weber","title":"Editorial Lead","studio":"Linden Studio","website":"https://linden.example"},"img":false}');
            INSERT INTO settings(key,value) VALUES('meetings.jitsiServer','https://meet.example.invalid');
            INSERT INTO settings(key,value) VALUES('pgp.keyLookup','off')
              ON CONFLICT(key) DO UPDATE SET value='off';
            "#,
        )?;

        for (i, (sender, addr, subject, snippet)) in [
            (
                "Linden Studio",
                "clara@linden.example",
                "Proofs for the winter issue",
                "The new cover and opening spread are ready to review.",
            ),
            (
                "Field Notes",
                "editor@fieldnotes.example",
                "Your Friday reading list",
                "Three stories about cities after dark.",
            ),
            (
                "Orchard Press",
                "print@orchard.example",
                "Print schedule",
                "We have reserved Tuesday for the first run.",
            ),
            (
                "West Hall",
                "events@westhall.example",
                "Workshop details",
                "The room opens at nine.",
            ),
            (
                "Northwind",
                "billing@northwind.example",
                "Invoice for December",
                "Thanks for working with us this year.",
            ),
        ]
        .iter()
        .enumerate()
        {
            let id = i as i64 + 1;
            let date_ms = now_ms - id * 3_600_000;
            tx.execute(
                "INSERT INTO messages(id,account_id,folder_id,uid,thread_key,subject,from_name,from_addr,to_json,date,snippet,body_state,seen)
                 VALUES(?1,1,1,?1,?2,?3,?4,?5,'[{\"name\":\"Studio\",\"address\":\"studio@example.invalid\"}]',?6,?7,'full',?8)",
                rusqlite::params![
                    id,
                    format!("thread-{id}"),
                    subject,
                    sender,
                    addr,
                    date_ms,
                    snippet,
                    if i < 2 { 0 } else { 1 }
                ],
            )?;
            let html = (i == 0).then_some(
                concat!(
                    "<h2>Winter issue</h2><p>The new cover and opening spread are ready to review.</p>",
                    "<p>Could you check the captions by <strong>Thursday</strong>?</p>",
                    "<table width=\"600\" cellpadding=\"12\" style=\"background:#f4ece0\">",
                    "<tr><td>Cover</td><td>Final</td></tr><tr><td>Opening spread</td><td>Captions open</td></tr>",
                    "<tr><td>Interview</td><td>With the author</td></tr></table>",
                    "<p>The proofs are at <a href=\"https://files.example/winter\">https://linden.example/proofs</a>, ",
                    "and the plan is on <a href=\"https://linden.example/plan\">our page</a>.</p>",
                    "<h3>What is left</h3><ul><li>Captions for the opening spread</li><li>Credits</li>",
                    "<li>The index</li></ul><p>We print on Tuesday, so everything has to be in by Monday noon.</p>",
                    "<p>Thanks,<br>Linden Studio</p>",
                ),
            );
            tx.execute(
                "INSERT INTO message_bodies(message_id,text_plain,html_raw) VALUES(?1,?2,?3)",
                rusqlite::params![id, snippet, html],
            )?;
        }

        // Task suggestion on thread-1 + attachment on message 1
        tx.execute(
            "INSERT INTO ai_annotations(message_id,category,priority,summary,action_items_json,needs_reply,model,prompt_version,created_at)
             VALUES(1,'work',4,'Winter issue proofs ready for caption check','[{\"title\":\"Review winter issue captions\",\"due\":\"2026-12-22\"}]',1,'local',1,?1)",
            [now_ms],
        )?;
        tx.execute(
            "INSERT INTO attachments(message_id,part_id,filename,mime_type,size)
             VALUES(1,'0.2','winter-proofs-v2.pdf','application/pdf',482190)",
            [],
        )?;

        // Sent message + Waiting follow-up
        let sent_ms = now_ms - 4 * 86_400_000;
        tx.execute(
            "INSERT INTO messages(id,account_id,folder_id,uid,thread_key,subject,from_name,from_addr,to_json,date,snippet,body_state,seen)
             VALUES(10,1,2,10,'thread-10','Paper stock quote for Q1','Studio','studio@example.invalid','[{\"name\":\"Orchard Press\",\"address\":\"print@orchard.example\"}]',?1,'Could you send the updated quote for uncoated 120gsm stock?','full',1)",
            [sent_ms],
        )?;
        tx.execute(
            "INSERT INTO message_bodies(message_id,text_plain) VALUES(10,'Hi Orchard Press,\n\nCould you send the updated quote for uncoated 120gsm stock before Friday?\n\nBest,\nStudio')",
            [],
        )?;
        tx.execute(
            "INSERT INTO followups(message_id,thread_key,state,expects_reply,checked_at,nudge_draft)
             VALUES(10,'thread-10','waiting',1,?1,'Hi Orchard Press — just checking in on the 120gsm quote whenever you have a moment.')",
            [now_ms],
        )?;

        // Open tasks
        tx.execute(
            "INSERT INTO tasks(source_kind,source_id,account_id,title,notes,due_date,status,created_at)
             VALUES('mail',3,1,'Confirm Tuesday print slot','Aus: Print schedule',?1,'open',?2)",
            rusqlite::params![today.format("%Y-%m-%d").to_string(), now_ms - 7_200_000],
        )?;
        tx.execute(
            "INSERT INTO tasks(source_kind,source_id,account_id,title,notes,due_date,status,created_at)
             VALUES('mail',5,1,'Approve December invoice','Aus: Invoice for December',NULL,'open',?1)",
            [now_ms - 14_400_000],
        )?;

        // Populated CalDAV calendar account + events for today
        tx.execute(
            "INSERT INTO cal_accounts(id,name,server_url,home_url,username,state,auto_schedule,created_at)
             VALUES(1,'Studio Calendar','https://cal.example.invalid/dav/','https://cal.example.invalid/dav/studio/','studio@example.invalid','idle',1,?1)",
            [now_ms],
        )?;
        tx.execute(
            "INSERT INTO calendars(id,account_id,url,display_name,color,visible,read_only,components)
             VALUES(1,1,'https://cal.example.invalid/dav/work/','Editorial','#4a7c59',1,0,'VEVENT')",
            [],
        )?;
        for (idx, (uid, summary, start_h, end_h, loc, conf)) in [
            (
                "evt-1",
                "Winter issue cover review",
                10,
                11,
                Some("Studio Room B"),
                Some("https://meet.example.invalid/winter-cover"),
            ),
            (
                "evt-2",
                "Print press check-in",
                14,
                15,
                Some("Orchard Press"),
                None,
            ),
            (
                "evt-3",
                "Weekly editorial sync",
                16,
                17,
                None,
                Some("https://meet.example.invalid/editorial-sync"),
            ),
        ]
        .iter()
        .enumerate()
        {
            let start_ms = day_start_utc_ms + (*start_h as i64) * 3_600_000;
            let end_ms = day_start_utc_ms + (*end_h as i64) * 3_600_000;
            let obj_id = idx as i64 + 1;
            let conf_line = conf
                .map(|c| format!("CONFERENCE;VALUE=URI:{c}\r\n"))
                .unwrap_or_default();
            let loc_line = loc
                .map(|l| format!("LOCATION:{l}\r\n"))
                .unwrap_or_default();
            let ics = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{summary}\r\n{loc_line}{conf_line}ORGANIZER;CN=Studio:mailto:studio@example.invalid\r\nATTENDEE;CN=Clara Weber;PARTSTAT=ACCEPTED;ROLE=REQ-PARTICIPANT:mailto:clara@linden.example\r\nATTENDEE;CN=Orchard Press;PARTSTAT=NEEDS-ACTION;ROLE=OPT-PARTICIPANT:mailto:print@orchard.example\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            );
            tx.execute(
                "INSERT INTO cal_objects(id,calendar_id,href,etag,uid,component,ics,summary,location,dtstart_utc,dtend_utc,all_day,status,organizer,last_modified)
                 VALUES(?1,1,?2,'etag-1',?3,'VEVENT',?4,?5,?6,?7,?8,0,'CONFIRMED','studio@example.invalid',?9)",
                rusqlite::params![
                    obj_id,
                    format!("/dav/work/{uid}.ics"),
                    uid,
                    ics,
                    summary,
                    loc,
                    start_ms,
                    end_ms,
                    now_ms
                ],
            )?;
            tx.execute(
                "INSERT INTO cal_instances(object_id,calendar_id,start_utc,end_utc,all_day,summary,location,status)
                 VALUES(?1,1,?2,?3,0,?4,?5,'CONFIRMED')",
                rusqlite::params![obj_id, start_ms, end_ms, summary, loc],
            )?;
        }

        Ok(())
    })
    .expect("synthetic review data");
}

/// Fills the empty review database from an SQL file, so the same mailbox can be
/// drawn here and in another program.
fn seed_from_file(db: &ferripost_db::DbHandle, file: &Path) {
    let sql = std::fs::read_to_string(file).expect("review data file");
    db.write(|tx| Ok(tx.execute_batch(&sql)?))
        .expect("review data");
}

/// `FERRIPOST_REVIEW_SIZE=1440x900` draws the window in that size.
fn window_size() -> Size<Pixels> {
    std::env::var("FERRIPOST_REVIEW_SIZE")
        .ok()
        .and_then(|text| {
            let (width, height) = text.split_once('x')?;
            Some(size(px(width.parse().ok()?), px(height.parse().ok()?)))
        })
        .unwrap_or(size(px(1350.), px(820.)))
}

fn window_options(cx: &gpui::App) -> WindowOptions {
    let bounds = Bounds::centered(None, window_size(), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(shell::MIN_WIDTH), px(480.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Ferripost · Visual Review".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.), px(19.))),
        }),
        ..Default::default()
    }
}

/// The templates in the menu, in a mail with a gap, or in the settings.
fn show_templates(shell: &mut shell::Shell, scene: &str, cx: &mut gpui::Context<shell::Shell>) {
    use ferripost_db::repos::{self, MailTemplate};
    let german = shell.state.read(cx).language == ferripost_core::Language::De;
    let texts = if german {
        [
            (
                "Angebot nachfassen",
                "Unser Angebot",
                "Hallo {Vorname},\n\nam {Tag} haben wir dir unser Angebot über {Betrag} geschickt. Passt es für dich?\n\nViele Grüße",
            ),
            (
                "Danke für die Anfrage",
                "",
                "Guten Tag {Name},\n\nvielen Dank für Ihre Anfrage.",
            ),
            (
                "Rechnung",
                "Rechnung",
                "Hallo {Vorname},\n\nanbei die Rechnung vom {Datum}.",
            ),
        ]
    } else {
        [
            (
                "Follow up on an offer",
                "Our offer",
                "Hello {first name},\n\non {day} we sent you our offer of {amount}. Does it work for you?\n\nKind regards",
            ),
            (
                "Thanks for the inquiry",
                "",
                "Dear {name},\n\nthank you for your inquiry.",
            ),
            (
                "Invoice",
                "Invoice",
                "Hello {first name},\n\nhere is the invoice of {date}.",
            ),
        ]
    };
    let stored = shell.services.db().write(|tx| {
        tx.execute_batch(
            "INSERT OR REPLACE INTO contact_stats(account_id, addr, display_name, sent_count)
             VALUES(1, 'ben@example.invalid', 'Ben Carter', 3)",
        )?;
        let mut ids = Vec::new();
        for (name, subject, text) in texts {
            let template = MailTemplate {
                name: name.to_owned(),
                subject: subject.to_owned(),
                body_text: text.to_owned(),
                ..MailTemplate::default()
            };
            ids.push(MailTemplate {
                id: repos::save_template(tx, &template, 1)?,
                ..template
            });
        }
        Ok(ids)
    });
    let Some(offer) = stored.ok().and_then(|list| list.into_iter().next()) else {
        return;
    };
    shell.load_templates(cx);
    if scene == "template-settings" {
        shell.set_view(shell::ShellView::Settings, cx);
        shell.settings.update(cx, |view, cx| {
            view.show_templates(cx);
            view.open_template(offer, cx);
        });
        return;
    }
    let draft = composer::RestoredDraft {
        account_id: Some(1),
        to: vec!["ben@example.invalid".to_owned()],
        ..composer::RestoredDraft::default()
    };
    shell.open_compose(&draft, cx);
    if scene == "templates" {
        shell.pick_template(cx);
        return;
    }
    let sheet = shell.compose_sheet.clone();
    sheet.update(cx, |sheet, cx| {
        composer::templates::Templates::insert_template(sheet, &offer, cx);
    });
    // The line about encryption comes first.
    cx.spawn(async move |_, cx| {
        let pause = std::time::Duration::from_secs(2);
        cx.background_executor().timer(pause).await;
        sheet.update(cx, composer::Composer::send)
    })
    .detach();
}

fn main() {
    ferripost_mail::loopback_tls::install_hybrid_tls_provider();
    let dir = tempfile::tempdir().expect("temporary profile");
    app::performance::process_start();
    let dirs = AppDataDirs::at(dir.path().to_owned());
    app::performance::begin_launch(&dirs.diagnostics());
    let runtime = AppRuntime::boot(dirs, Arc::new(MemoryVault::default()), vec![], true)
        .expect("isolated services");
    // The scenes can ask an AI server on this machine, nothing else runs.
    let tokio = app::background::build_tokio_runtime().expect("runtime");
    runtime.services.set_tokio(tokio.handle().clone());
    let arg = std::env::args().nth(1);
    if arg.as_deref() != Some("onboarding") {
        match std::env::var_os("FERRIPOST_REVIEW_DATA") {
            Some(file) => seed_from_file(runtime.services.db(), Path::new(&file)),
            None => seed_review_data(runtime.services.db()),
        }
    }
    // More SQL on top, such as another account or a language.
    if let Some(file) = std::env::var_os("FERRIPOST_REVIEW_EXTRA") {
        seed_from_file(runtime.services.db(), Path::new(&file));
    }
    gpui_platform::application()
        .with_assets(chrome::turned_text::TurnedText)
        .run(move |cx| {
            app::performance::start(runtime.dirs.diagnostics(), true, cx);
            type_scale::load_fonts(cx);
            cx.set_menus(app::menus::app_menus());
            cx.bind_keys(app::menus::key_bindings());
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            if arg.as_deref() == Some("locked") {
                let opened = cx.open_window(window_options(cx), |_, cx| {
                    let env = views::ComposerEnv::new(
                        theme::Theme::Ferripost,
                        theme::Mode::Light,
                        ferripost_core::Language::En,
                    );
                    let nothing = |cx: &mut gpui::App| cx.new(|_| gpui::EmptyView);
                    cx.new(|cx| views::AppLockGate::new(env, true, nothing, cx))
                });
                return show_window(opened, cx);
            }
            let opened = cx.open_window(window_options(cx), move |window, cx| {
                let crashed = arg.as_deref() == Some("crashed");
                let services = &runtime.services;
                services.crashed.store(crashed, Ordering::Relaxed);
                let view = cx
                    .new(|cx| shell::Shell::with_services(cx, runtime.services, runtime.scheduler));
                let launched = app::performance::process_start();
                view.read(cx).paint_watch.launched(launched);
                match arg.as_deref() {
                    Some("paper") => {
                        view.update(cx, |v, cx| {
                            v.settings.update(cx, |s, cx| {
                                s.state.theme = theme::Theme::Paper;
                                cx.notify();
                            });
                        });
                    }
                    Some("reply") => {
                        view.update(cx, |v, cx| {
                            v.open_inline_reply_for_thread(
                                "thread-1",
                                composer::ReplyMode::Reply,
                                cx,
                            );
                        });
                    }
                    Some("disk-full") => {
                        view.update(cx, |v, cx| v.show_disk_full(cx));
                    }
                    Some("no-connection") => {
                        view.update(cx, |v, cx| v.report_failed_sync(&[1], cx));
                    }
                    Some("offline-mail") => {
                        let lost = "{\"to\":[\"ada@example.invalid\"],\"subject\":\"Plan\"}";
                        let mail = ferripost_mail::outbox::OutboxPayload::read(lost)
                            .unwrap_or_else(|rescued| *rescued);
                        view.update(cx, |v, cx| {
                            let queued = v.queue_mail(1, mail, None, |_| Ok(()), cx);
                            debug_assert!(queued.is_ok());
                            v.show_mailbox(crate::lists::Mbox::Sent, cx);
                            v.mails_wait_for_connection(1, &[1], true, cx);
                        });
                    }
                    Some(scene @ ("unusual-recipient" | "mistyped-address")) => {
                        let to: &[&str] = if scene == "unusual-recipient" {
                            &[
                                "ben@example.invalid",
                                "ida@example.invalid",
                                "events@westhall.example",
                            ]
                        } else {
                            &["print@orchrad.example"]
                        };
                        let draft = composer::RestoredDraft {
                            account_id: Some(1),
                            to: to.iter().map(|a| (*a).to_owned()).collect(),
                            subject: "Margins for the winter issue".to_owned(),
                            text_body: "Hi both,\n\nhere are our internal numbers.".to_owned(),
                            ..composer::RestoredDraft::default()
                        };
                        view.update(cx, |v, cx| {
                            v.open_compose(&draft, cx);
                            let sheet = v.compose_sheet.clone();
                            // The line about encryption comes first.
                            cx.spawn(async move |_, cx| {
                                let pause = std::time::Duration::from_secs(2);
                                cx.background_executor().timer(pause).await;
                                sheet.update(cx, composer::Composer::send)
                            })
                            .detach();
                        });
                    }
                    Some(scene @ ("templates" | "open-placeholder" | "template-settings")) => {
                        view.update(cx, |v, cx| show_templates(v, scene, cx));
                    }
                    Some("compose") => {
                        view.update(cx, |v, cx| v.new_compose(cx));
                    }
                    Some("waiting") => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Waiting, cx));
                    }
                    Some("tasks") => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Tasks, cx));
                    }
                    Some("calendar") => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Calendar, cx));
                    }
                    Some("ferris") => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Ferris, cx));
                    }
                    Some("accounts-settings") => {
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            v.state.expert = true;
                            v.page = settings_ui::rows::SettingsPageId::Accounts;
                            v.state.toggle_signature_editing(1);
                            cx.notify();
                        });
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                    }
                    Some("shared-mailboxes") => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            v.page = settings_ui::rows::SettingsPageId::Accounts;
                            let Some(mut account) = v.state.accounts.first().cloned() else {
                                return;
                            };
                            // No server is asked.
                            account.shared_offer = settings_ui::SharedOffer::ByAddress;
                            v.search_shared(&account, cx);
                            let found = ["info@linden.example", "Bewerbungen"].map(|name| {
                                let root = ferripost_db::repos::SharedRoot {
                                    path: format!("Shared/{name}"),
                                    delimiter: "/".to_owned(),
                                };
                                settings_ui::MailboxChoice::found(name.to_owned(), root)
                            });
                            v.shared_found(account.id, Ok(found.into()), cx);
                        });
                    }
                    Some(scene @ ("away" | "away-on" | "away-clash")) => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            use ferripost_mail::away::{AwayState, Clash};
                            v.page = settings_ui::rows::SettingsPageId::Accounts;
                            let Some(account) = v.state.accounts.first().map(|a| a.id) else {
                                return;
                            };
                            // No server is asked.
                            v.show_away(account);
                            let mut state = AwayState {
                                reply: None,
                                on: false,
                                rules: Some("sogo".to_owned()),
                                clash: (scene == "away-clash").then_some(Clash::Reply),
                            };
                            v.away_answered(account, Ok(state.clone()), cx);
                            if scene == "away-on" {
                                state.on = true;
                                let today = chrono::Local::now().date_naive();
                                state.reply = Some(ferripost_mail::away::AwayReply {
                                    first_day: today,
                                    last_day: today + chrono::Days::new(7),
                                    subject: String::new(),
                                    text: String::new(),
                                });
                                v.away_answered(account, Ok(state), cx);
                            }
                        });
                    }
                    Some("ferris-settings") => {
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            v.state.expert = true;
                            v.page = settings_ui::rows::SettingsPageId::Ferris;
                            cx.notify();
                        });
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                    }
                    Some("calendar-settings") => {
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            v.page = settings_ui::rows::SettingsPageId::Calendar;
                            cx.notify();
                        });
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                    }
                    Some(scene @ ("calendar-add" | "calendar-browser")) => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            v.page = settings_ui::rows::SettingsPageId::Calendar;
                            v.open_calendar_form(window, cx);
                            if scene == "calendar-browser"
                                && let Some(form) = &mut v.caldav
                            {
                                form.waits_for_browser(Ok(gpui::Task::ready(())));
                            }
                        });
                    }
                    Some("privacy-settings") => {
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            v.state.expert = true;
                            v.page = settings_ui::rows::SettingsPageId::Privacy;
                            cx.notify();
                        });
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                    }
                    Some("performance") => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                        view.read(cx).settings.clone().update(cx, |v, cx| {
                            v.state.expert = true;
                            v.page = settings_ui::rows::SettingsPageId::Help;
                            cx.notify();
                        });
                    }
                    Some("settings") => {
                        view.update(cx, |v, cx| v.set_view(shell::ShellView::Settings, cx));
                    }
                    _ => {}
                }
                window.focus(&view.read(cx).focus_handle(), cx);
                match arg.as_deref() {
                    Some("add-account") => {
                        window.dispatch_action(Box::new(app::menus::OpenAddAccount), cx);
                    }
                    Some("report-problem") => {
                        window.dispatch_action(Box::new(app::menus::OpenReportProblem), cx);
                    }
                    _ => {}
                }
                view
            });
            show_window(opened, cx);
        });
}

fn show_window<V: 'static>(
    opened: gpui::Task<gpui::Result<gpui::WindowHandle<V>>>,
    cx: &mut gpui::App,
) {
    cx.spawn(async move |cx| {
        opened.await.expect("review window");
        cx.update(|cx| cx.activate(true));
    })
    .detach();
}
