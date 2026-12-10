//! Run-log row presentation for the log page (#172).
//!
//! The page owns the live/history/login-round state machines; this component
//! renders one row of each kind. Every row is read-only text with a stable id so a
//! window test can click it to expand the already-sanitized detail.

use chrono::{DateTime, Local};
use gpui_kit::component::Theme;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, ClickEvent, Div, Hsla, ParentElement, SharedString, Stateful, Styled,
    Window,
};

use crate::log_history::HistoryRow;
use crate::login_rounds::LoginRoundRow;
use crate::logstream::{format_log_time, StreamLine};
use crate::overview::Tone;

/// One collapsed live row.
pub const LIVE_ROW_HEIGHT: f32 = 36.;
/// One live row with its expanded detail.
pub const LIVE_DETAIL_HEIGHT: f32 = 148.;
/// The height the expanded detail occupies.
const LIVE_DETAIL_BODY: f32 = LIVE_DETAIL_HEIGHT - LIVE_ROW_HEIGHT;

/// The semantic colour for a log level.
pub fn level_color(level: &str, theme: &Theme) -> Hsla {
    match level.to_ascii_lowercase().as_str() {
        "error" => theme.danger,
        "warn" | "warning" => theme.warning,
        "info" => theme.info,
        "debug" => theme.muted_foreground,
        _ => theme.foreground,
    }
}

/// The semantic colour for a status tone.
pub fn tone_color(tone: Tone, theme: &Theme) -> Hsla {
    match tone {
        Tone::Good => theme.success,
        Tone::Warn => theme.warning,
        Tone::Bad => theme.danger,
        Tone::Neutral => theme.muted_foreground,
    }
}

/// The row height of one live line, including its expanded detail.
pub fn live_row_height(expanded: bool) -> f32 {
    if expanded {
        LIVE_DETAIL_HEIGHT
    } else {
        LIVE_ROW_HEIGHT
    }
}

fn level_label(level: &str) -> &'static str {
    crate::log_history::level_label(level)
}

fn row_shell(id: SharedString, height: Option<f32>) -> Stateful<Div> {
    let row = div()
        .id(id)
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .cursor_pointer();
    match height {
        Some(height) => row.h(px(height)),
        None => row,
    }
}

fn summary_row(
    time: String,
    level: String,
    level_color: Hsla,
    source: String,
    text: String,
    mono: SharedString,
    theme: &Theme,
) -> Div {
    div()
        .flex()
        .flex_row()
        .w_full()
        .min_w_0()
        .h(px(LIVE_ROW_HEIGHT))
        .items_center()
        .gap_3()
        .px_3()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .w(px(84.))
                .flex_shrink_0()
                .font_family(mono.clone())
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(time),
        )
        .child(
            div()
                .w(px(44.))
                .flex_shrink_0()
                .text_xs()
                .text_color(level_color)
                .child(level),
        )
        .child(
            div()
                .w(px(56.))
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(source),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(mono)
                .text_xs()
                .text_color(theme.foreground)
                .child(text),
        )
}

fn detail_body(id: SharedString, detail: String, mono: SharedString, theme: &Theme) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .aria_label("日志详情")
        .h(px(LIVE_DETAIL_BODY))
        .w_full()
        .min_w_0()
        .overflow_y_scroll()
        .px_3()
        .pb_2()
        .font_family(mono)
        .text_xs()
        .text_color(theme.foreground)
        .child(detail)
        .into_any_element()
}

/// Renders one live tail row. The caller supplies the click handler because it
/// owns the expanded-row state.
pub fn render_live_row<F>(
    line: &StreamLine,
    now: DateTime<Local>,
    expanded: bool,
    mono: SharedString,
    theme: &Theme,
    on_click: F,
) -> AnyElement
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let time = format_log_time(line.entry.at, now);
    let level = level_label(&line.entry.level);
    let label = SharedString::from(format!("{} {} {}", time.label, level, line.entry.text));
    let offset = line.id.offset;
    let mut row = row_shell(
        format!("logs-live-row-{offset}").into(),
        Some(live_row_height(expanded)),
    )
    .on_click(on_click)
    .child(summary_row(
        time.label,
        level.to_string(),
        level_color(&line.entry.level, theme),
        "本机".to_string(),
        line.entry.text.clone(),
        mono.clone(),
        theme,
    ));
    if expanded {
        row = row.child(detail_body(
            format!("logs-live-detail-{offset}").into(),
            line.detail.clone(),
            mono,
            theme,
        ));
    }
    row.test_support().aria_label(label).into_any_element()
}

/// Renders one history row.
pub fn render_history_row<F>(
    row: &HistoryRow,
    now: DateTime<Local>,
    expanded: bool,
    mono: SharedString,
    theme: &Theme,
    on_click: F,
) -> AnyElement
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let time = format_log_time(row.at, now);
    let label = SharedString::from(format!(
        "{} {} {} {}",
        time.label, row.level, row.source, row.text
    ));
    let mut shell = row_shell(format!("logs-history-row-{}", row.key).into(), None)
        .on_click(on_click)
        .child(summary_row(
            time.label,
            row.level.clone(),
            level_color(&row.level, theme),
            row.source.clone(),
            row.text.clone(),
            mono.clone(),
            theme,
        ));
    if expanded {
        shell = shell.child(
            div()
                .id(format!("logs-history-detail-{}", row.key))
                .test_support()
                .aria_label("日志详情")
                .w_full()
                .min_w_0()
                .px_3()
                .pb_3()
                .font_family(mono)
                .text_xs()
                .text_color(theme.foreground)
                .child(row.detail.clone()),
        );
    }
    shell.test_support().aria_label(label).into_any_element()
}

/// Renders one read-only UM login-round row.
pub fn render_round_row<F>(
    row: &LoginRoundRow,
    expanded: bool,
    mono: SharedString,
    theme: &Theme,
    on_click: F,
) -> AnyElement
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let state_color = tone_color(row.state_tone, theme);
    let label = SharedString::from(format!(
        "第 {} 轮 {} {} {} {}",
        row.round, row.state, row.trigger, row.outcome, row.reason
    ));
    let mut shell = row_shell(format!("logs-rounds-row-{}", row.key).into(), None)
        .on_click(on_click)
        .child(
            div()
                .flex()
                .flex_row()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .w(px(156.))
                        .flex_shrink_0()
                        .font_family(mono.clone())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(row.at.clone()),
                )
                .child(
                    div()
                        .w(px(64.))
                        .flex_shrink_0()
                        .text_xs()
                        .child(format!("第 {} 轮", row.round)),
                )
                .child(
                    div()
                        .w(px(56.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(state_color)
                        .child(row.state.clone()),
                )
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(row.trigger.clone()),
                )
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .child(row.outcome.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(row.reason.clone()),
                ),
        );
    if expanded {
        shell = shell.child(
            div()
                .id(format!("logs-rounds-detail-{}", row.key))
                .test_support()
                .aria_label("登录轮次详情")
                .w_full()
                .min_w_0()
                .px_3()
                .pb_3()
                .font_family(mono)
                .text_xs()
                .text_color(theme.foreground)
                .child(row.detail.clone()),
        );
    }
    shell.test_support().aria_label(label).into_any_element()
}
