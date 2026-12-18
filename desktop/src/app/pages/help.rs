//! The searchable read-only help page (#175).
//!
//! The catalog is static so the page needs no gateway read. The search box
//! filters titles, keywords and bodies as the operator types; categories keep the
//! guidance browsable when the query is empty. This page never shows the
//! overview address chip.

use std::sync::Arc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window,
};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};
use crate::app::services::Services;

#[cfg(windows)]
const CREDENTIAL_KEYWORDS: &[&str] = &["账号", "密码", "凭据", "清除", "损坏", "DPAPI"];
#[cfg(not(windows))]
const CREDENTIAL_KEYWORDS: &[&str] = &["账号", "密码", "凭据", "清除", "损坏"];

#[cfg(windows)]
const CREDENTIAL_BODY: &str = "从侧栏底部登录或更新 UM 账号。点密码框右侧的眼睛查看密码，切换窗口后会重新遮挡。Windows 上勾选「记住账号和密码」并验证成功后，账号和密码由 Windows 当前用户 DPAPI 保护；也可使用浏览器登录。清除已保存凭据需要二次确认。";
#[cfg(not(windows))]
const CREDENTIAL_BODY: &str = "从侧栏底部登录或更新 UM 账号。点密码框右侧的眼睛查看密码，切换窗口后会重新遮挡。勾选「记住账号和密码」并验证成功后，账号和密码将保存在本机；也可使用浏览器登录。清除已保存凭据需要二次确认。";

#[cfg(windows)]
const UNAVAILABLE_KEYWORDS: &[&str] = &["凭据", "损坏", "不可读", "重新登录", "重新录入", "DPAPI"];
#[cfg(not(windows))]
const UNAVAILABLE_KEYWORDS: &[&str] = &["凭据", "损坏", "不可读", "重新登录", "重新录入"];

#[cfg(windows)]
const UNAVAILABLE_BODY: &str = "已保存的凭据不可用（例如换到另一台电脑、更换 Windows 用户或文件损坏）时，账号卡片显示「凭据不可用」及原因，并提示重新登录。重新录入账号密码并保存即可恢复；清除已保存凭据也需要二次确认。";
#[cfg(not(windows))]
const UNAVAILABLE_BODY: &str = "已保存的凭据损坏或不可读时，账号卡片显示「凭据不可用」及原因，请重新登录并重新录入账号密码；清除已保存凭据也需要二次确认。";

/// One read-only help entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpSection {
    pub title: &'static str,
    pub keywords: &'static [&'static str],
    pub body: &'static str,
}

/// One browsable help category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpCategory {
    pub title: &'static str,
    pub sections: Vec<HelpSection>,
}

/// Every help entry, grouped for browsing.
pub fn help_catalog() -> Vec<HelpCategory> {
    vec![
        HelpCategory {
            title: "快捷键",
            sections: vec![
                HelpSection {
                    title: "导航",
                    keywords: &["侧栏", "页面", "Tab", "Shift+Tab", "方向键"],
                    body: "用侧栏切换六个页面。Tab / Shift+Tab 在控件之间移动焦点，方向键在分段按钮和图表内移动选择。",
                },
                HelpSection {
                    title: "关闭与恢复窗口",
                    keywords: &["Esc", "托盘", "隐藏", "恢复"],
                    body: "关闭主窗后网关继续运行。点任务栏右下角或上箭头菜单里的程序图标恢复窗口。右键选择「退出并停止网关」可退出。",
                },
            ],
        },
        HelpCategory {
            title: "领域术语",
            sections: vec![
                HelpSection {
                    title: "网关状态与登录状态",
                    keywords: &["网关状态", "登录状态", "认证", "上游"],
                    body: "网关状态描述本实例的模型 API 进程；登录状态描述 UM 上游认证。两者分别显示，读取失败会保留原因。",
                },
                HelpSection {
                    title: "人工接管与 Duo 推送等待",
                    keywords: &["人工接管", "Duo", "按需登录", "可见窗口"],
                    body: "人工接管表示自动流程遇到只能由本人完成的步骤，需要显式打开可见登录窗口。Duo 推送等待是同一轮登录的等待，不是失败，也不会另开一轮。",
                },
                HelpSection {
                    title: "端口审计与自动刷新",
                    keywords: &["端口审计", "自动刷新", "控制台主题"],
                    body: "端口审计按需检查已知回环端口，不常驻设置页。控制台自动刷新按 5 / 15 / 30 / 60 秒或关闭运行，手动刷新不改变该间隔。",
                },
            ],
        },
        HelpCategory {
            title: "维护动作",
            sections: vec![
                HelpSection {
                    title: "启动、停止与重启网关",
                    keywords: &["维护", "启动", "停止", "重启", "核验登录"],
                    body: "总览页的维护菜单提供启动、停止、重启和核验登录。停止与重启等破坏性动作需要二次确认，并会保留失败原因。",
                },
                HelpSection {
                    title: "读取失败与重试",
                    keywords: &["失败", "重试", "原因", "上次结果"],
                    body: "读取失败时页面保留原因并标出仍显示的上次结果，可点重试。合法的空结果与失败分开显示。",
                },
                HelpSection {
                    title: "开机自启",
                    keywords: &["自启", "开机", "启动", "设置"],
                    body: "应用不会自动注册开机自启；需要时可在「设置 → 常规」手动开启「随 Windows 登录自启」。",
                },
            ],
        },
        HelpCategory {
            title: "数据与导出",
            sections: vec![
                HelpSection {
                    title: "导出用量 CSV",
                    keywords: &["导出", "CSV", "用量", "exports"],
                    body: "在设置的「数据与隐私」中点下载图标，选择当前范围的用量 CSV。默认写入实例目录的 exports/usage.csv，可修改导出目录。",
                },
                HelpSection {
                    title: "本实例数据路径",
                    keywords: &["数据路径", "数据根", "配置文件", "日志", "portable.flag", "便携"],
                    body: "安装版的数据根为 %LOCALAPPDATA%\\UM2API；程序同目录存在 portable.flag 时，便携版使用程序同目录的 data/。设置页列出本实例的数据与配置路径。运行日志、用量账本和登录历史都在数据根下，不会写入其他实例，也不会扫描、迁移或删除旧 Chat2API 数据。",
                },
            ],
        },
        HelpCategory {
            title: "UM 登录与 Duo",
            sections: vec![
                HelpSection {
                    title: "录入与更新账号密码",
                    keywords: CREDENTIAL_KEYWORDS,
                    body: CREDENTIAL_BODY,
                },
                HelpSection {
                    title: "按需登录与人工接管",
                    keywords: &["按需登录", "人工接管", "可见登录", "Duo", "账号冲突"],
                    body: "「按需登录」先核验当前凭据，只有被拒绝时才打开可见登录窗口。「人工接管」直接打开可见窗口，不复用旧轮。表单账号与已保存账号不一致时会暂停自动补填，需要确认后再保存。",
                },
                HelpSection {
                    title: "Duo 推送等待",
                    keywords: &["Duo", "推送", "等待", "批准"],
                    body: "UMPASS 认证后 Duo 要求本人批准推送时，控制台显示平静的等待文案「正在完成 Duo 验证」，不使用错误色，也不会把它当作人工接管。",
                },
            ],
        },
        HelpCategory {
            title: "端口切换与常见故障",
            sections: vec![
                HelpSection {
                    title: "切换本机网关端口",
                    keywords: &["端口", "切换", "占用", "排空", "回退"],
                    body: "修改端口先检查目标端口占用，再等待在途模型请求自然结束并热切。端口被占用时显示原因并保留原端口；新端口启动失败会回退原端口并说明原因。",
                },
                HelpSection {
                    title: "网关未运行或认证未就绪",
                    keywords: &["网关未运行", "连接被拒绝", "认证未就绪", "401", "403"],
                    body: "模型 API 地址可复制，但连接被拒绝表示本机网关未运行；401 / 403 表示认证未就绪。先确认网关状态与登录状态，再重试客户端接入自测。",
                },
                HelpSection {
                    title: "凭据不可用",
                    keywords: UNAVAILABLE_KEYWORDS,
                    body: UNAVAILABLE_BODY,
                },
            ],
        },
    ]
}

/// Filters the catalog by a case-insensitive keyword query.
///
/// Every whitespace-separated token must appear in the title, one of the
/// keywords or the body. An empty query keeps every section.
pub fn filter_sections<'a>(query: &str, sections: &'a [HelpSection]) -> Vec<&'a HelpSection> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect();
    sections
        .iter()
        .filter(|section| {
            tokens.iter().all(|token| {
                section.title.to_lowercase().contains(token)
                    || section
                        .keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(token))
                    || section.body.to_lowercase().contains(token)
            })
        })
        .collect()
}

/// Every help section, flattened for tests and the search count.
pub fn all_sections() -> Vec<HelpSection> {
    help_catalog()
        .into_iter()
        .flat_map(|category| category.sections)
        .collect()
}

pub struct HelpPage {
    page_scroll: gpui_kit::ScrollHandle,
    services: Arc<Services>,
    query: String,
    search_input: Option<Entity<InputState>>,
    search_subscription: Option<Subscription>,
}

impl HelpPage {
    pub fn new(_cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self {
            page_scroll: Default::default(),
            services,
            query: String::new(),
            search_input: None,
            search_subscription: None,
        }
    }

    pub fn start(&mut self, _cx: &mut Context<Self>) {}

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query == query {
            return;
        }
        self.query = query.to_string();
        cx.notify();
    }

    fn ensure_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索帮助"));
        let subscription =
            cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().to_string();
                    this.set_query(&query, cx);
                }
            });
        self.search_input = Some(input);
        self.search_subscription = Some(subscription);
    }
}

impl Render for HelpPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_search_input(window, cx);
        let input = self.search_input.clone();
        let query = self.query.clone();
        let muted = cx.theme().muted_foreground;

        let mut categories = Vec::new();
        for category in help_catalog() {
            let filtered = filter_sections(&query, &category.sections);
            if filtered.is_empty() && !query.trim().is_empty() {
                continue;
            }
            let mut cards = Vec::new();
            for section in filtered {
                cards.push(
                    SectionCard::new(format!("help-section-{}", section.title), section.title)
                        .child(div().text_sm().child(section.body)),
                );
            }
            categories.push(
                v_flex()
                    .id(format!("help-category-{}", category.title))
                    .test_support()
                    .aria_label(category.title)
                    .gap_3()
                    .child(div().text_sm().font_semibold().child(category.title))
                    .children(cards),
            );
        }
        let empty = categories.is_empty();

        let actions = input.map(|input| {
            div()
                .w(px(280.))
                .max_w_full()
                .child(crate::app::components::search_input(
                    "help-search",
                    "搜索帮助",
                    &input,
                    cx,
                ))
        });
        let header = PageHeader::new("page-help-header", "帮助");
        let header = match actions {
            Some(actions) => header.actions(actions),
            None => header,
        };

        v_flex()
            .id("page-help")
            .test_support()
            .aria_label("帮助")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(div().px_6().pt_6().pb_4().child(header))
            .child(
                gpui_kit::component::v_flex()
                    .relative()
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id("page-help-scroll")
                            .test_support()
                            .size_full()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.page_scroll)
                            .p_6()
                            .child(
                                v_flex()
                                    .id("help-results")
                                    .test_support()
                                    .gap_5()
                                    .children(categories)
                                    .when(empty, |this| {
                                        this.child(
                                            div()
                                                .id("help-empty")
                                                .test_support()
                                                .aria_label("没有匹配的帮助条目")
                                                .text_sm()
                                                .text_color(muted)
                                                .child("没有匹配的帮助条目，换个关键词试试。"),
                                        )
                                    }),
                            ),
                    )
                    .child(crate::app::components::scroll_rail(
                        "page-help-scroll-rail",
                        &self.page_scroll,
                    )),
            )
    }
}
