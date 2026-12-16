//! The virtual model table (#173).
//!
//! The delegate keeps one uniform row per model so the component list can scroll
//! through a large UM catalog without drawing every row. Selection and copy state
//! are owned by the page; the delegate only renders them and calls back.

use crate::app::theme::metric;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::list::{ListDelegate, ListItem};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Disableable as _, IconName};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, App, IntoElement, ParentElement, Styled, Window};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Name,
    Declared,
    Verified,
    First,
    Rate,
}

fn tokens(label: &str) -> Option<u64> {
    label
        .strip_suffix(" Token")?
        .trim_start_matches("≥")
        .trim()
        .replace(',', "")
        .parse()
        .ok()
}

impl Column {
    pub fn sort(self, entries: &mut [ModelTableEntry], descending: bool) {
        entries.sort_by(|a, b| {
            let (x, y) = if descending { (b, a) } else { (a, b) };
            let cmp = match self {
                Self::First => x.first.cmp(&y.first),
                Self::Rate => x.rate.cmp(&y.rate),
                Self::Name => x.name.cmp(&y.name),
                Self::Declared => tokens(&x.context).cmp(&tokens(&y.context)),
                Self::Verified => tokens(&x.probe_summary).cmp(&tokens(&y.probe_summary)),
            };
            cmp.then_with(|| a.id.cmp(&b.id))
        });
    }
}

/// One row the model table draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelTableEntry {
    pub id: String,
    pub name: String,
    pub context: String,
    pub probe_summary: String,
    pub first: Option<u64>,
    pub rate: Option<u64>,
    pub selected: bool,
    pub testing: bool,
    pub copied: bool,
}

type Callback = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// The list delegate behind the virtual model table.
pub struct ModelTableDelegate {
    entries: Vec<ModelTableEntry>,
    two_lines: bool,
    empty_label: gpui_kit::SharedString,
    on_toggle: Option<Callback>,
    on_copy: Option<Callback>,
}

impl ModelTableDelegate {
    pub fn new(
        entries: Vec<ModelTableEntry>,
        empty_label: impl Into<gpui_kit::SharedString>,
        on_toggle: Option<Callback>,
        on_copy: Option<Callback>,
    ) -> Self {
        Self {
            two_lines: entries.iter().any(|row| row.name != row.id),
            entries,
            empty_label: empty_label.into(),
            on_toggle,
            on_copy,
        }
    }

    pub fn entries(&self) -> &[ModelTableEntry] {
        &self.entries
    }

    pub fn set_entries(&mut self, entries: Vec<ModelTableEntry>) {
        // The virtual list measures one height for the entire catalog.
        self.two_lines = entries.iter().any(|row| row.name != row.id);
        self.entries = entries;
    }

    pub fn set_empty_label(&mut self, label: impl Into<gpui_kit::SharedString>) {
        self.empty_label = label.into();
    }
}

impl ListDelegate for ModelTableDelegate {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &gpui_kit::App) -> usize {
        self.entries.len()
    }

    fn render_item(
        &mut self,
        ix: gpui_kit::component::IndexPath,
        _window: &mut Window,
        cx: &mut Context<gpui_kit::component::list::ListState<Self>>,
    ) -> Option<Self::Item> {
        let entry = self.entries.get(ix.row)?.clone();
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;

        let toggle = self.on_toggle.clone();
        let copy = self.on_copy.clone();
        let toggle_id = entry.id.clone();
        let copy_id = entry.id.clone();
        let name = entry.name.clone();

        Some(
            ListItem::new(format!("model-row-{}", entry.id))
                .h(if self.two_lines {
                    metric(cx, 56., 52.)
                } else {
                    metric(cx, 42., 36.)
                })
                .accessibility_label(if entry.name == entry.id {
                    format!("模型 {}", entry.id)
                } else {
                    format!("模型 {}（{}）", entry.name, entry.id)
                })
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            div().w(metric(cx, 24., 24.)).flex_shrink_0().child(
                                Checkbox::new(format!("model-select-{}", entry.id))
                                    .checked(entry.selected)
                                    .disabled(entry.testing)
                                    .accessibility_label(format!("选择模型 {name}"))
                                    .on_change(move |_, window, cx| {
                                        if let Some(toggle) = toggle.as_ref() {
                                            toggle(&toggle_id, window, cx);
                                        }
                                    }),
                            ),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_1()
                                .child(
                                    v_flex()
                                        .flex_shrink(1.)
                                        .min_w_0()
                                        .gap_1()
                                        .when(entry.name != entry.id, |cell| {
                                            cell.child(
                                                div()
                                                    .text_sm()
                                                    .truncate()
                                                    .child(entry.name.clone()),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id(format!("model-id-{}", entry.id))
                                                .test_support()
                                                .aria_label(entry.id.clone())
                                                .font_family(mono.clone())
                                                .when(entry.name == entry.id, |id| id.text_sm())
                                                .when(entry.name != entry.id, |id| {
                                                    id.text_xs().text_color(muted)
                                                })
                                                .truncate()
                                                .child(entry.id.clone()),
                                        ),
                                )
                                .child(
                                    super::icon_button(
                                        format!("model-copy-{}", entry.id),
                                        if entry.copied {
                                            IconName::Check
                                        } else {
                                            IconName::Copy
                                        },
                                        if entry.copied {
                                            "已复制模型 ID".to_string()
                                        } else {
                                            format!("复制模型 ID · {}", entry.id)
                                        },
                                    )
                                    .on_click(
                                        move |_, window, cx| {
                                            if let Some(copy) = &copy {
                                                copy(&copy_id, window, cx);
                                            }
                                        },
                                    ),
                                ),
                        )
                        .child(value_cell("context", &entry.id, "声明", entry.context, cx))
                        .child(value_cell(
                            "probe-summary",
                            &entry.id,
                            "实测",
                            entry.probe_summary,
                            cx,
                        ))
                        .child(value_cell(
                            "first",
                            &entry.id,
                            "首字",
                            entry
                                .first
                                .map(|v| format!("{v} ms"))
                                .unwrap_or_else(|| "未知".into()),
                            cx,
                        ))
                        .child(value_cell(
                            "rate",
                            &entry.id,
                            "整次",
                            entry
                                .rate
                                .map(|v| format!("{:.1} Token/s", v as f64 / 10.))
                                .unwrap_or_else(|| "未知".into()),
                            cx,
                        )),
                ),
        )
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<gpui_kit::component::list::ListState<Self>>,
    ) -> impl IntoElement {
        div()
            .id("models-table-empty")
            .test_support()
            .aria_label(self.empty_label.clone())
            .size_full()
            .p_4()
            .text_sm()
            .child(self.empty_label.clone())
    }

    fn set_selected_index(
        &mut self,
        _ix: Option<gpui_kit::component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<gpui_kit::component::list::ListState<Self>>,
    ) {
    }
}

fn value_cell(key: &str, id: &str, title: &str, value: String, cx: &App) -> impl IntoElement {
    let reading = format!("{title} {value}");
    let missing = value == "未知";
    div()
        .id(format!("model-{key}-{id}"))
        .test_support()
        .aria_label(reading.clone())
        .when(missing, |cell| {
            cell.text_color(cx.theme().muted_foreground)
                .tooltip(move |w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(reading.clone()).build(w, cx)
                })
        })
        .font_family(cx.theme().mono_font_family.clone())
        .w(if key == "first" || key == "rate" {
            metric(cx, 106., 106.)
        } else {
            metric(cx, 136., 136.)
        })
        .flex_shrink_0()
        .text_right()
        .text_xs()
        .truncate()
        .child(if missing { "—".to_string() } else { value })
}

pub fn table_header(
    cx: &App,
    active: Option<Column>,
    descending: bool,
    sort: impl Fn(Column, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let header = |key: &str, label: &'static str, column| {
        let sort = sort.clone();
        let id = format!("models-sort-{key}");
        let button = Button::new(id.clone())
            .ghost()
            .compact()
            .label(label)
            .on_click(move |_, _, cx| sort(column, cx));
        if active == Some(column) {
            let icon = if descending {
                IconName::ChevronDown
            } else {
                IconName::ChevronUp
            };
            super::text_icon_button(id, icon, button).into_any_element()
        } else {
            button.into_any_element()
        }
    };
    h_flex()
        .id("models-table-header")
        .test_support()
        .w_full()
        .px_3()
        .gap_2()
        .items_center()
        .child(div().w(metric(cx, 24., 24.)).flex_shrink_0())
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .child(header("name", "模型 / ID", Column::Name)),
        )
        .child(
            h_flex()
                .justify_end()
                .w(metric(cx, 136., 136.))
                .child(header("context", "声明上下文", Column::Declared)),
        )
        .child(
            h_flex()
                .justify_end()
                .w(metric(cx, 136., 136.))
                .child(header("floor", "实测下界", Column::Verified))
                .child(super::info_button(
                    "models-context-help",
                    "实测下界说明",
                    "实测下界仅表示已验证的 Token 数，目录声明不代表调用成功。",
                )),
        )
        .child(
            h_flex()
                .justify_end()
                .w(metric(cx, 106., 106.))
                .child(header("first", "首字", Column::First)),
        )
        .child(
            h_flex()
                .justify_end()
                .w(metric(cx, 106., 106.))
                .child(header("rate", "整次速度", Column::Rate)),
        )
}
