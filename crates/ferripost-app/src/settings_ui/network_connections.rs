//! The network connections (Settings › Privacy), for experts.

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{ConnectionKind, ConnectionScope, ConnectionStatus, NetworkTask};
use gpui::{Div, FontWeight, div, prelude::*, px, relative, rgb};

use super::SettingsView;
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
        ConnectionKind::ServerLookup => StringKey::TechNetKindServers,
        ConnectionKind::Unsubscribe => StringKey::TechNetKindUnsubscribe,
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
    let rows = view.network.iter().enumerate().map(|(i, row)| {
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
