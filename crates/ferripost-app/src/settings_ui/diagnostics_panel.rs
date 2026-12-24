//! How fast the app is (Settings › Help), for experts: the load right now,
//! the performance budgets, the slowest operations and a benchmark.

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{
    Benchmark, BudgetId, BudgetReport, BudgetResult, BudgetStatus, Language, LoadSample, Pool,
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative, rgb};

use super::SettingsView;
use super::events::{DiagnosticsAction, DiagnosticsJob, SettingsAction};
use super::rows::small_switch;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

fn duration(ms: f64) -> String {
    if ms >= 10_000. {
        format!("{:.0} s", ms / 1_000.)
    } else if ms >= 1_000. {
        format!("{:.1} s", ms / 1_000.)
    } else if ms < 10. {
        format!("{ms:.1} ms")
    } else {
        format!("{ms:.0} ms")
    }
}

fn budget_label(id: BudgetId) -> StringKey {
    match id {
        BudgetId::ColdLaunch => StringKey::DiagBudgetCold,
        BudgetId::WarmLaunch => StringKey::DiagBudgetWarm,
        BudgetId::CachedInteraction => StringKey::DiagBudgetCached,
        BudgetId::ExtraUnderLoad => StringKey::DiagBudgetDelta,
        BudgetId::MainThreadUnderLoad => StringKey::DiagBudgetLoop,
    }
}

fn pool_label(pool: Pool) -> StringKey {
    match pool {
        Pool::DbOpen => StringKey::DiagPoolMainDbOpen,
        Pool::DbMigrate => StringKey::DiagPoolMainDbMigrate,
        Pool::Services => StringKey::DiagPoolMainServicesInit,
        Pool::Window => StringKey::DiagPoolMainWindowCreateToReadyToShow,
        Pool::FolderSwitch => StringKey::DiagPoolFolderNavCached,
        Pool::ThreadOpen => StringKey::DiagPoolThreadOpenCached,
        Pool::ThreadFetch => StringKey::DiagPoolThreadOpenUncached,
        Pool::MainThread => StringKey::DiagPoolLoopWindowP99,
    }
}

/// Rows below each other, as wide as the panel.
fn table() -> Div {
    div().w_full().flex().flex_col()
}

fn cell(text: impl Into<gpui::SharedString>, width: f32) -> Div {
    div()
        .flex_none()
        .w(px(width))
        .text_right()
        .child(text.into())
}

/// The first column of a table. A long text ends with an ellipsis.
fn first_cell(text: impl Into<gpui::SharedString>) -> Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}

fn head(p: &'static Palette, cells: &[&str]) -> Div {
    line(cells[0].to_owned(), &cells[1..])
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text2))
}

fn row(p: &'static Palette, name: String, cells: &[&str]) -> Div {
    line(name, cells).border_t_1().border_color(rgb(p.border))
}

fn line(name: String, cells: &[&str]) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(12.))
        .px(px(2.))
        .py(px(4.))
        .child(first_cell(name))
        .children(cells.iter().map(|text| cell((*text).to_owned(), 64.)))
}

fn cap(p: &'static Palette, text: &str) -> Div {
    div()
        .line_height(relative(1.6))
        .italic()
        .text_color(rgb(p.text2))
        .child(text.to_owned())
}

fn live(p: &'static Palette, lang: Language, now: &LoadSample) -> Div {
    let or_dash = |text: Option<String>| text.unwrap_or_else(|| "–".to_owned());
    let tiles = [
        (
            StringKey::DiagCpu,
            or_dash(now.cpu_percent.map(|cpu| format!("{cpu:.0} %"))),
        ),
        (
            StringKey::DiagMemory,
            or_dash(now.memory_mb.map(|mb| format!("{mb:.0} MB"))),
        ),
        (
            StringKey::DiagLoop,
            or_dash(
                now.main_thread_p99_ms
                    .zip(now.main_thread_max_ms)
                    .map(|(p99, max)| format!("{} / {}", duration(p99), duration(max))),
            ),
        ),
        (
            StringKey::DiagSql,
            format!("{} · {}", now.sql_calls, duration(now.sql_ms)),
        ),
    ];
    div()
        .debug_selector(|| "diag-live".into())
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .children(tiles.map(|(label, value)| {
            div()
                .flex_1()
                .min_w(px(150.))
                .border_1()
                .border_color(rgb(p.border))
                .px(px(8.))
                .py(px(6.))
                .child(div().text_color(rgb(p.text2)).child(t(lang, label)))
                .child(
                    div()
                        .fs_md()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child(value),
                )
        }))
}

fn budget_row(p: &'static Palette, lang: Language, result: &BudgetResult) -> Div {
    let extra = result.id == BudgetId::ExtraUnderLoad;
    let measured = match result.measured_ms {
        None => "–".to_owned(),
        Some(ms) if extra => {
            let sign = if ms < 0. { '−' } else { '+' };
            format!("{sign}{}", duration(ms.abs()))
        }
        Some(ms) => duration(ms),
    };
    let samples = result.samples.to_string();
    let mut note = fmt(lang, StringKey::DiagBudgetSamplesShort, &[("n", &samples)]);
    if let Some(ms) = result.baseline_ms.filter(|_| extra) {
        note += ", ";
        note += &fmt(
            lang,
            StringKey::DiagBudgetBaseline,
            &[("ms", &duration(ms))],
        );
    }
    let (mark, verdict, color) = match result.status {
        BudgetStatus::Pass => ("✓", StringKey::DiagBudgetPass, p.text),
        BudgetStatus::Fail => ("✗", StringKey::DiagBudgetFail, p.danger),
        BudgetStatus::Insufficient => ("–", StringKey::DiagBudgetInsufficient, p.text3),
    };
    let label = format!(
        "{} (p{})",
        t(lang, budget_label(result.id)),
        result.percentile
    );
    div()
        .flex()
        .items_baseline()
        .gap(px(12.))
        .px(px(2.))
        .py(px(4.))
        .border_t_1()
        .border_color(rgb(p.border))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .gap(px(4.))
                .child(div().min_w_0().truncate().child(label))
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(p.text3))
                        .child(format!("· {note}")),
                ),
        )
        .child(cell(measured, 64.))
        .child(cell(duration(result.threshold_ms), 56.).text_color(rgb(p.text2)))
        .child(cell(format!("{mark} {}", t(lang, verdict)), 128.).text_color(rgb(color)))
}

fn budgets(p: &'static Palette, lang: Language, report: &BudgetReport) -> Div {
    let launch = match report.warm {
        None => t(lang, StringKey::DiagBudgetNoLaunch).to_owned(),
        Some(warm) => {
            let class = if warm {
                StringKey::DiagBudgetLaunchWarm
            } else {
                StringKey::DiagBudgetLaunchCold
            };
            fmt(
                lang,
                StringKey::DiagBudgetCurrent,
                &[
                    ("class", t(lang, class)),
                    ("launches", &report.launches.to_string()),
                ],
            )
        }
    };
    let title = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t(lang, StringKey::DiagBudgetTitle)),
        )
        .child(div().flex_1().h(px(1.)).bg(rgb(p.border)))
        .child(div().text_color(rgb(p.text2)).child(launch));
    let pools = report.pools.iter().map(|pool| {
        row(
            p,
            t(lang, pool_label(pool.pool)).to_owned(),
            &[
                &pool.count.to_string(),
                &duration(pool.p50_ms),
                &duration(pool.p95_ms),
            ],
        )
    });
    let activity = fmt(
        lang,
        StringKey::DiagBudgetActivity,
        &[
            ("idle", &report.idle_clicks.to_string()),
            ("active", &report.busy_clicks.to_string()),
            ("windows", &report.main_thread_windows.to_string()),
        ],
    );
    div()
        .debug_selector(|| "diag-budgets".into())
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(title)
        .child(cap(p, t(lang, StringKey::DiagBudgetCap)))
        .child(
            table().children(
                report
                    .results
                    .iter()
                    .map(|result| budget_row(p, lang, result)),
            ),
        )
        .child(
            table()
                .child(head(
                    p,
                    &[
                        t(lang, StringKey::DiagBudgetBreakdown),
                        t(lang, StringKey::DiagCalls),
                        "p50",
                        "p95",
                    ],
                ))
                .children(pools)
                .when(report.pools.is_empty(), |el| {
                    el.child(
                        div()
                            .text_color(rgb(p.text3))
                            .child(t(lang, StringKey::DiagBudgetBreakdownEmpty)),
                    )
                }),
        )
        .child(div().text_color(rgb(p.text3)).child(activity))
}

fn benchmark(p: &'static Palette, lang: Language, result: &Benchmark) -> Div {
    let scans = result
        .plans
        .iter()
        .filter(|plan| !plan.full_scans.is_empty())
        .count();
    let cases = result.cases.iter().map(|case| {
        let name = if case.failed {
            format!("{} — {}", case.name, t(lang, StringKey::ErrorState))
        } else {
            case.name.to_owned()
        };
        row(
            p,
            name,
            &[
                &duration(case.median_ms),
                &duration(case.max_ms),
                &case.statements.to_string(),
            ],
        )
    });
    let total = result.plans.len().to_string();
    table()
        .debug_selector(|| "diag-bench-results".into())
        .child(head(
            p,
            &[
                t(lang, StringKey::DiagBenchCase),
                t(lang, StringKey::DiagMedian),
                t(lang, StringKey::DiagMax),
                t(lang, StringKey::DiagStatements),
            ],
        ))
        .children(cases)
        .child(
            div()
                .pt(px(6.))
                .text_color(rgb(if scans > 0 { p.danger } else { p.text2 }))
                .child(fmt(
                    lang,
                    StringKey::DiagFullScans,
                    &[("n", &scans.to_string()), ("total", &total)],
                )),
        )
}

pub fn render(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let data = &view.performance;
    let measuring = data.measuring;
    let toggle = div().flex().justify_end().child(
        div()
            .id("diag-measure")
            .debug_selector(|| "diag-measure".into())
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| {
                view.performance.measuring = !measuring;
                view.diagnostics(DiagnosticsAction::Measure(!measuring), cx);
            }))
            .child(small_switch(p, measuring))
            .child(t(lang, StringKey::DiagToggle)),
    );
    let operations = data.operations.iter().map(|operation| {
        row(
            p,
            operation.name.clone(),
            &[
                &operation.count.to_string(),
                &duration(operation.p95_ms),
                &duration(operation.max_ms),
                &duration(operation.total_ms),
            ],
        )
    });
    let slow = data
        .slow
        .iter()
        .map(|event| row(p, event.name.clone(), &[&duration(event.ms)]));
    div()
        .debug_selector(|| "diagnostics-panel".into())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .fs_xs()
        .line_height(relative(1.45))
        .text_color(rgb(p.text))
        .child(toggle)
        .child(cap(p, t(lang, StringKey::DiagCap)))
        .children(data.latest.as_ref().map(|now| live(p, lang, now)))
        .child(budgets(p, lang, &data.budgets))
        .when(!data.operations.is_empty(), |el| {
            el.child(
                table()
                    .debug_selector(|| "diag-operations".into())
                    .child(head(
                        p,
                        &[
                            t(lang, StringKey::DiagOperation),
                            t(lang, StringKey::DiagCalls),
                            "p95",
                            t(lang, StringKey::DiagMax),
                            t(lang, StringKey::DiagTotal),
                        ],
                    ))
                    .children(operations),
            )
        })
        .when(!data.slow.is_empty(), |el| {
            el.child(
                table()
                    .child(head(
                        p,
                        &[
                            t(lang, StringKey::DiagSlowest),
                            t(lang, StringKey::DiagDuration),
                        ],
                    ))
                    .children(slow),
            )
        })
        .children(
            view.benchmark
                .as_ref()
                .map(|result| benchmark(p, lang, result)),
        )
        .child(buttons(view, look, cx))
}

fn buttons(view: &SettingsView, look: Look, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let p = look.palette;
    let idle = view.diagnostics_job == DiagnosticsJob::None;
    let with_benchmark = view.export_with_benchmark;
    let label = |job, running, ready| {
        t(
            lang,
            if view.diagnostics_job == job {
                running
            } else {
                ready
            },
        )
    };
    let export = look
        .small_primary(
            "diag-export",
            label(
                DiagnosticsJob::Export,
                StringKey::DiagExporting,
                StringKey::DiagExport,
            ),
            idle,
        )
        .when(idle, |el| {
            el.on_click(cx.listener(move |view, _, _, cx| {
                view.diagnostics(DiagnosticsAction::Export { with_benchmark }, cx);
            }))
        });
    let run = look
        .small_outline(
            "diag-bench",
            label(
                DiagnosticsJob::Benchmark,
                StringKey::DiagBenchRunning,
                StringKey::DiagBenchRun,
            ),
        )
        .py(px(5.))
        .when(idle, |el| {
            el.on_click(cx.listener(|view, _, _, cx| {
                view.diagnostics_job = DiagnosticsJob::Benchmark;
                view.diagnostics(DiagnosticsAction::RunBenchmark, cx);
            }))
        })
        .when(!idle, |el| el.cursor_default().text_color(rgb(p.text3)));
    let clear = look
        .text_button("diag-clear", t(lang, StringKey::DiagClear))
        .when(idle, |el| {
            el.on_click(cx.listener(|view, _, _, cx| {
                view.diagnostics(DiagnosticsAction::Clear, cx);
            }))
        });
    let stored = fmt(
        lang,
        StringKey::DiagStored,
        &[
            ("samples", &view.performance.samples.to_string()),
            ("n", &view.performance.earlier_sessions.to_string()),
        ],
    );
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(12.))
        .child(export)
        .child(
            div()
                .id("diag-with-bench")
                .debug_selector(|| "diag-with-bench".into())
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.export_with_benchmark = !view.export_with_benchmark;
                    cx.notify();
                }))
                .child(look.check_box(with_benchmark))
                .child(t(lang, StringKey::DiagWithBenchmark)),
        )
        .child(run)
        .child(clear)
        .child(div().text_color(rgb(p.text3)).child(stored))
}

impl SettingsView {
    fn diagnostics(&mut self, action: DiagnosticsAction, cx: &mut Context<Self>) {
        cx.emit(SettingsAction::Diagnostics(action));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::duration;

    #[test]
    fn times_are_as_precise_as_they_need_to_be() {
        let texts = [0.04, 9.94, 10.2, 999.4, 1_250., 12_400.].map(duration);
        assert_eq!(
            texts,
            ["0.0 ms", "9.9 ms", "10 ms", "999 ms", "1.2 s", "12 s"]
        );
    }
}
