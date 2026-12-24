//! The network connections (Settings › Privacy) and the measurements
//! (Settings › Help), both for experts.

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{ConnectionKind, ConnectionScope, ConnectionStatus, NetworkTask};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative, rgb};

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::link_text;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;

fn kind_label(kind: ConnectionKind) -> StringKey {
    match kind {
        ConnectionKind::Mail => StringKey::TechNetKindMail,
        ConnectionKind::OAuth => StringKey::TechNetKindOauth,
        ConnectionKind::Calendar => StringKey::TechNetKindCalendar,
        ConnectionKind::Ai => StringKey::TechNetKindAi,
        ConnectionKind::Updates => StringKey::TechNetKindUpdates,
        ConnectionKind::Embeddings => StringKey::TechNetKindEmbeddings,
        ConnectionKind::SpeechModel => StringKey::TechNetKindSpeech,
        ConnectionKind::PgpLookup => StringKey::TechNetKindKeys,
    }
}

fn status_label(status: ConnectionStatus) -> StringKey {
    match status {
        ConnectionStatus::Active => StringKey::TechNetActive,
        ConnectionStatus::Blocked => StringKey::TechNetBlocked,
        ConnectionStatus::ManualOnly => StringKey::TechNetManual,
        ConnectionStatus::OnDemand => StringKey::TechNetOnDemand,
        ConnectionStatus::Cached => StringKey::TechNetCached,
        ConnectionStatus::Off => StringKey::TechNetOff,
    }
}

fn task_label(task: NetworkTask) -> StringKey {
    match task {
        NetworkTask::Sort => StringKey::TechNetTaskTriage,
        NetworkTask::Write => StringKey::TechNetTaskDraft,
        NetworkTask::Dictate => StringKey::TechNetTaskStt,
        NetworkTask::Decide => StringKey::TechNetTaskDecision,
    }
}

/// Where the app really connects to, computed from the accounts and settings.
pub fn render_network_connections_table(view: &SettingsView, p: &'static Palette) -> Div {
    let lang = view.state.language;
    let (switch, color) = if view.state.local_only {
        (StringKey::TechNetLocalOnlyOn, p.accent)
    } else {
        (StringKey::TechNetLocalOnlyOff, p.text2)
    };
    let rows = view.diagnostics.network.iter().enumerate().map(|(i, row)| {
        let dim = matches!(
            row.status,
            ConnectionStatus::Blocked | ConnectionStatus::Off
        );
        let mut place = row.host.clone();
        for (n, task) in row.tasks.iter().enumerate() {
            place += if n == 0 { " · " } else { " / " };
            place += t(lang, task_label(*task));
        }
        let (scope, scope_color) = match row.scope {
            ConnectionScope::Local => (StringKey::TechNetLocal, p.accent),
            ConnectionScope::External => (StringKey::TechNetExternal, p.text2),
        };
        let fixed = |text: &'static str| {
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(text)
        };
        div()
            .debug_selector(move || format!("net-row-{i}"))
            .flex()
            .items_baseline()
            .gap(px(12.))
            .px(px(2.))
            .py(px(6.))
            .when(i > 0, |el| el.border_t_1().border_color(rgb(p.border)))
            .when(dim, |el| el.opacity(0.6))
            .child(fixed(t(lang, kind_label(row.kind))).w(px(118.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(4.))
                    .when(!row.label.is_empty(), |el| {
                        el.child(format!("{} ·", row.label))
                    })
                    .child(div().text_color(rgb(p.text2)).child(place)),
            )
            .child(fixed(t(lang, scope)).text_color(rgb(scope_color)))
            .child(fixed(t(lang, status_label(row.status))).w(px(112.)))
    });
    div()
        .debug_selector(|| "network-connections-table".into())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .justify_end()
                .fs_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(color))
                .child(t(lang, switch)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .fs_xs()
                .line_height(relative(1.45))
                .text_color(rgb(p.text))
                .children(rows),
        )
        .child(
            div()
                .fs_xs()
                .line_height(relative(1.6))
                .italic()
                .text_color(rgb(p.text2))
                .child(t(lang, StringKey::TechNetCap)),
        )
}

pub fn render_diagnostics_panel(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let d = &view.diagnostics;
    let running = d.benchmark_running;
    let tile = |label, value: String| {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().fs_xs().text_color(rgb(p.text2)).child(t(lang, label)))
            .child(
                div()
                    .fs_md()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(value),
            )
    };
    let run = if running {
        StringKey::DiagBenchRunning
    } else {
        StringKey::DiagBenchRun
    };
    let scans = d.benchmarks.iter().filter(|row| row.full_scan).count();
    let results = d.benchmarks.iter().map(|row| {
        div()
            .flex()
            .justify_between()
            .py(px(4.))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(t(lang, row.name))
            .child(
                div()
                    .text_color(rgb(if row.full_scan { p.danger } else { p.text2 }))
                    .child(format!("{:.2} ms", row.elapsed_ms)),
            )
    });
    div()
        .debug_selector(|| "diagnostics-panel".into())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .fs_md()
                .line_height(relative(1.5))
                .text_color(rgb(p.text2))
                .child(t(lang, StringKey::DiagCap)),
        )
        .child(
            div()
                .flex()
                .gap(px(12.))
                .child(tile(
                    StringKey::DiagDatabase,
                    format!("{:.1} MB", d.db_size_kb as f64 / 1024.),
                ))
                .child(tile(StringKey::DiagEmails, d.message_count.to_string()))
                .child(tile(
                    StringKey::DiagEvents,
                    d.calendar_event_count.to_string(),
                )),
        )
        .when(!d.benchmarks.is_empty(), |el| {
            el.child(
                div()
                    .debug_selector(|| "diag-bench-results".into())
                    .flex()
                    .flex_col()
                    .fs_xs()
                    .text_color(rgb(p.text))
                    .children(results)
                    .child(div().pt(px(6.)).text_color(rgb(p.text2)).child(fmt(
                        lang,
                        StringKey::DiagFullScans,
                        &[
                            ("n", &scans.to_string()),
                            ("total", &d.benchmarks.len().to_string()),
                        ],
                    ))),
            )
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .child(
                    div()
                        .id("diag-bench")
                        .debug_selector(|| "diag-bench".into())
                        .when(!running, |el| {
                            el.cursor_pointer().on_click(cx.listener(|v, _, _, cx| {
                                v.diagnostics.benchmark_running = true;
                                cx.emit(SettingsAction::DiagnosticsRunBenchmark);
                                cx.notify();
                            }))
                        })
                        .child(link_text(p, t(lang, run), false, running)),
                )
                .child(
                    div()
                        .id("diag-export")
                        .debug_selector(|| "diag-export".into())
                        .cursor_pointer()
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(SettingsAction::DiagnosticsExport);
                        }))
                        .child(link_text(p, t(lang, StringKey::DiagExport), false, false)),
                ),
        )
}
