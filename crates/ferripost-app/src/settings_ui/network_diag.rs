//! NetworkConnections live table (Settings › Privacy) and DiagnosticsPanel
//! (Settings › Help, expert mode).

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{ConnectionScope, ConnectionStatus};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::{MIN_FONT, link_text, switch_track};
use crate::theme::Palette;

pub fn render_network_connections_table(view: &SettingsView, p: &'static Palette) -> Div {
    let lang = view.state.language;
    let local_only = view.state.local_only;
    let rows = &view.diagnostics.network;

    let mut table = div()
        .debug_selector(|| "network-connections-table".into())
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_size(px(MIN_FONT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if local_only { p.accent } else { p.text2 }))
                .child(t(
                    lang,
                    if local_only {
                        StringKey::TechNetLocalOnlyOn
                    } else {
                        StringKey::TechNetLocalOnlyOff
                    },
                )),
        );

    for (i, conn) in rows.iter().enumerate() {
        let scope_label = match conn.scope {
            ConnectionScope::Local => t(lang, StringKey::ProfileLocal),
            ConnectionScope::External => t(lang, StringKey::ProfileExternal),
        };
        let (status_label, status_color) = match conn.status {
            ConnectionStatus::Active => ("Active", p.success),
            ConnectionStatus::Blocked => ("Blocked", p.warning),
            ConnectionStatus::ManualOnly => ("Manual", p.text3),
            ConnectionStatus::OnDemand => ("On demand", p.text2),
            ConnectionStatus::Cached => ("Cached", p.success),
            ConnectionStatus::Off => ("Off", p.text3),
        };
        table = table.child(
            div()
                .debug_selector(move || format!("net-row-{i}"))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .py_1()
                .border_b_1()
                .border_color(rgb(p.border))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .child(conn.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .text_color(rgb(p.text3))
                                .child(format!("{} · {}", conn.host, conn.detail)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(rgb(p.border))
                                .text_size(px(MIN_FONT))
                                .text_color(rgb(p.text3))
                                .child(scope_label),
                        )
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(status_color))
                                .child(status_label),
                        ),
                ),
        );
    }

    table
}

pub fn render_diagnostics_panel(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let d = &view.diagnostics;
    let enabled = view.state.diagnostics_enabled;
    let running = d.benchmark_running;

    let tile = |label: &str, value: String| {
        div()
            .flex_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(p.text3))
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .text_size(px(MIN_FONT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(value),
            )
    };

    let mut panel = div()
        .debug_selector(|| "diagnostics-panel".into())
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text2))
                        .child(t(lang, StringKey::DiagToggle)),
                )
                .child(
                    switch_track(p, view.state.theme, enabled, false)
                        .id("diag-toggle")
                        .cursor_pointer()
                        .debug_selector(|| "diag-toggle".into())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.state.diagnostics_enabled = !enabled;
                            cx.emit(SettingsAction::DiagnosticsSetEnabled { enabled: !enabled });
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(tile("DB", format!("{} KB", d.db_size_kb)))
                .child(tile("Messages", d.message_count.to_string()))
                .child(tile("Events", d.calendar_event_count.to_string()))
                .child(tile("Samples", d.sample_count.to_string())),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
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
                        .child(link_text(
                            p,
                            t(
                                lang,
                                if running {
                                    StringKey::DiagBenchRunning
                                } else {
                                    StringKey::DiagBenchRun
                                },
                            ),
                            false,
                            running,
                        )),
                )
                .child(
                    div()
                        .id("diag-export")
                        .debug_selector(|| "diag-export".into())
                        .cursor_pointer()
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(SettingsAction::DiagnosticsExport {
                                with_benchmark: true,
                            });
                        }))
                        .child(link_text(p, t(lang, StringKey::DiagExport), false, false)),
                )
                .child(
                    div()
                        .id("diag-clear")
                        .debug_selector(|| "diag-clear".into())
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.diagnostics.benchmarks.clear();
                            v.diagnostics.sample_count = 0;
                            cx.emit(SettingsAction::DiagnosticsClear);
                            cx.notify();
                        }))
                        .child(link_text(p, t(lang, StringKey::DiagClear), true, false)),
                ),
        );

    if let Some(note) = &d.status_note {
        panel = panel.child(
            div()
                .text_size(px(MIN_FONT))
                .text_color(rgb(p.text2))
                .child(note.clone()),
        );
    }

    if !d.benchmarks.is_empty() {
        let mut table = div()
            .debug_selector(|| "diag-bench-results".into())
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised));
        for row in &d.benchmarks {
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(MIN_FONT))
                    .child(div().text_color(rgb(p.text)).child(row.name.clone()))
                    .child(
                        div()
                            .text_color(rgb(if row.full_scan { p.danger } else { p.text2 }))
                            .child(format!(
                                "{:.2} ms{}",
                                row.elapsed_ms,
                                if row.full_scan { " · SCAN" } else { "" }
                            )),
                    ),
            );
        }
        panel = panel.child(table);
    }

    panel
}
