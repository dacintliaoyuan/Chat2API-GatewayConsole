//! Reusable console components. The page tickets replace the placeholder
//! modules with their own implementations without touching this file.

pub mod access_modal;
pub mod address_chip;
pub mod copy_button;
pub mod drawer;
pub mod kpi_card;
pub mod log_list;
pub mod model_table;
pub mod page_header;
pub mod probe_panel;
pub mod section_card;
pub mod status_card;
pub mod status_dot;
pub mod usage_chart;

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    IconName,
};
use gpui_kit::{ElementId, SharedString};

/// Give icon actions a stable hit area and the same spoken and visible hint.
pub(crate) fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    name: impl Into<SharedString>,
) -> Button {
    let name = name.into();
    Button::new(id)
        .compact()
        .ghost()
        .icon(icon)
        .accessibility_label(name.clone())
        .tooltip(name)
}
