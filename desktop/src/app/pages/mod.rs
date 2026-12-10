//! The six console pages and their navigation groups.

use gpui_kit::component::v_flex;
use gpui_kit::component::IconName;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, IntoElement, ParentElement, Styled};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};

pub mod help;
pub mod logs;
pub mod models;
pub mod overview;
pub mod requests;
pub mod settings;

pub use help::HelpPage;
pub use logs::LogsPage;
pub use models::ModelsPage;
pub use overview::OverviewPage;
pub use requests::RequestsPage;
pub use settings::SettingsPage;

/// The two sidebar groups: observe the gateway, then configure it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavGroup {
    Observe,
    Configure,
}

impl NavGroup {
    pub const ALL: [NavGroup; 2] = [NavGroup::Observe, NavGroup::Configure];
}

/// The six console pages in sidebar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Overview,
    Requests,
    Logs,
    Models,
    Settings,
    Help,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Overview,
        Page::Requests,
        Page::Logs,
        Page::Models,
        Page::Settings,
        Page::Help,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Overview => "总览",
            Page::Requests => "请求诊断",
            Page::Logs => "运行日志",
            Page::Models => "模型目录",
            Page::Settings => "设置",
            Page::Help => "帮助",
        }
    }

    pub fn group(self) -> NavGroup {
        match self {
            Page::Overview | Page::Requests | Page::Logs | Page::Models => NavGroup::Observe,
            Page::Settings | Page::Help => NavGroup::Configure,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Page::Overview => 0,
            Page::Requests => 1,
            Page::Logs => 2,
            Page::Models => 3,
            Page::Settings => 4,
            Page::Help => 5,
        }
    }

    /// The stable key used by element ids and the navigation tests.
    pub fn key(self) -> &'static str {
        match self {
            Page::Overview => "overview",
            Page::Requests => "requests",
            Page::Logs => "logs",
            Page::Models => "models",
            Page::Settings => "settings",
            Page::Help => "help",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Page::Overview => IconName::LayoutDashboard,
            Page::Requests => IconName::ChartPie,
            Page::Logs => IconName::SquareTerminal,
            Page::Models => IconName::Bot,
            Page::Settings => IconName::Settings,
            Page::Help => IconName::Info,
        }
    }
}

/// A placeholder page body: a title, a short reason and a scrollable area.
pub fn placeholder(page: Page, description: &'static str) -> impl IntoElement {
    let key = page.key();
    v_flex()
        .id(format!("page-{key}"))
        .test_support()
        .aria_label(page.label())
        .size_full()
        .min_w_0()
        .min_h_0()
        .child(div().px_6().pt_6().pb_4().child(
            PageHeader::new(format!("page-{key}-header"), page.label()).description(description),
        ))
        .child(
            div()
                .id(format!("page-{key}-scroll"))
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .p_6()
                .child(
                    SectionCard::new(format!("page-{key}-placeholder"), "页面建设中")
                        .description(description),
                ),
        )
}
