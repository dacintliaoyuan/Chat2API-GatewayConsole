//! Reusable console components. The page tickets replace the placeholder
//! modules with their own implementations without touching this file.

pub mod access_modal;
mod action;
pub mod address_chip;
pub mod copy_button;
pub mod drawer;
pub mod kpi_card;
pub mod log_list;
pub mod model_table;
pub mod page_header;
pub(crate) mod picker;
pub mod probe_panel;
pub mod section_card;
pub mod status_card;
pub mod status_dot;
pub mod usage_chart;

pub use action::DesktopIcons;
pub(crate) use action::{
    export_button, export_job, filter_button, icon_button, info_button, refresh_button,
    search_input,
};
