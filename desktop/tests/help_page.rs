//! Tests for the searchable read-only help page (#175).
//!
//! The catalog and the filter are pure functions; the window test types into the
//! search box and checks the visible sections without a gateway read.

mod common;

use std::sync::{Arc, Mutex};

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};

use um_desktop::account::LoadOutcome;
use um_desktop::app::pages::help::{
    all_sections, filter_sections, help_catalog, HelpPage, HelpSection,
};
use um_desktop::app::services::Services;
use um_desktop::config::DesktopConfig;
use um_desktop::gateway::{GatewayState, GatewayStatus, InstancePaths};

fn services(dir: &TempDir) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    Arc::new(Services::new(
        paths,
        None,
        DesktopConfig::default(),
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
}

fn open_page(cx: &mut TestAppContext) -> (VisualTestContext, Entity<HelpPage>) {
    let dir = TempDir::new("help-page");
    let services = services(&dir);
    let mut page = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let entity = cx.new(|cx| HelpPage::new(cx, services.clone()));
        page = Some(entity.clone());
        Root::new(entity, window, cx)
    };
    let window = cx.open_window(size(px(1060.), px(1600.)), build);
    let handle: AnyWindowHandle = window.into();
    let window = VisualTestContext::from_window(handle, cx);
    let page = page.expect("the window ran its page builder");
    page.update(cx, |page, cx| page.start(cx));
    window.cx.run_until_parked();
    (window, page)
}

fn render(window: &mut VisualTestContext) {
    window.update(|window, cx| window.render_frame(cx));
}

fn visible(window: &mut VisualTestContext, id: &'static str) -> bool {
    window.update(|window, _| window.find(id).visible())
}

fn label(window: &mut VisualTestContext, id: &'static str) -> Option<String> {
    window.update(|window, _| window.find(id).label().map(str::to_string))
}

#[test]
fn the_catalog_covers_the_required_guidance() {
    let sections = all_sections();
    let titles: Vec<&str> = sections.iter().map(|section| section.title).collect();
    for required in [
        "导航",
        "网关状态与登录状态",
        "人工接管与 Duo 推送等待",
        "启动、停止与重启网关",
        "导出用量 CSV",
        "按需登录与人工接管",
        "Duo 推送等待",
        "切换本机网关端口",
        "凭据不可用",
    ] {
        assert!(
            titles.contains(&required),
            "缺少帮助条目 {required}：{titles:?}"
        );
    }
    assert_eq!(
        help_catalog()
            .iter()
            .map(|category| category.title)
            .collect::<Vec<_>>(),
        [
            "快捷键",
            "领域术语",
            "维护动作",
            "数据与导出",
            "UM 登录与 Duo",
            "端口切换与常见故障"
        ]
    );
}

#[test]
fn the_filter_matches_title_keywords_and_body_case_insensitively() {
    let sections = all_sections();

    let duo = filter_sections("DUO", &sections);
    assert!(!duo.is_empty());
    assert!(duo.iter().all(|section| format!(
        "{} {:?} {}",
        section.title, section.keywords, section.body
    )
    .to_lowercase()
    .contains("duo")));

    let port_occupied = filter_sections("端口 占用", &sections);
    assert!(
        port_occupied
            .iter()
            .any(|section| section.title == "切换本机网关端口"),
        "{:?}",
        port_occupied
            .iter()
            .map(|section| section.title)
            .collect::<Vec<_>>()
    );

    let tray = filter_sections("图标", &sections);
    assert!(tray
        .iter()
        .any(|s| s.title == "关闭与恢复窗口" && s.body.contains("上箭头")));
    assert!(filter_sections("眼睛", &sections)
        .iter()
        .any(|s| s.body.contains("遮挡")));
    let by_body = filter_sections("exports/usage.csv", &sections);
    assert!(by_body
        .iter()
        .any(|section| section.title == "导出用量 CSV"));

    assert!(filter_sections("完全不存在的关键词", &sections).is_empty());
    assert_eq!(filter_sections("", &sections).len(), sections.len());
}

#[test]
fn the_filter_accepts_a_locally_defined_section() {
    let sections = [HelpSection {
        title: "本地条目",
        keywords: &["测试", "fixture"],
        body: "只用于验证过滤器读取正文。",
    }];
    assert_eq!(filter_sections("fixture", &sections).len(), 1);
    assert_eq!(filter_sections("正文", &sections).len(), 1);
    assert!(filter_sections("端口", &sections).is_empty());
}

#[gpui_kit::test]
fn typing_in_the_search_box_filters_sections_and_browsing_stays_available(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (mut window, page) = open_page(cx);
    render(&mut window);

    assert!(visible(&mut window, "help-category-快捷键"));
    assert!(visible(&mut window, "help-section-导航"));
    assert!(
        window.update(|window, _| window.try_find("overview-address-base").is_none()),
        "帮助页不能显示总览地址 chip"
    );

    window.update(|window, cx| window.click("help-search", cx));
    window.update(|window, cx| window.input("Duo", cx));
    window.cx.run_until_parked();
    render(&mut window);

    assert_eq!(
        window.cx.update(|cx| page.read(cx).query().to_string()),
        "Duo"
    );
    assert!(visible(&mut window, "help-section-Duo 推送等待"));
    assert!(
        window.update(|window, _| window.try_find("help-section-导航").is_none()),
        "搜索必须过滤不匹配的条目"
    );
    assert!(
        window.update(|window, _| window.try_find("help-category-快捷键").is_none()),
        "空分类必须隐藏"
    );

    window.update(|window, cx| window.press("ctrl-a", cx));
    window.update(|window, cx| window.input("没有这个条目", cx));
    window.cx.run_until_parked();
    render(&mut window);
    assert!(visible(&mut window, "help-empty"));
    assert_eq!(
        label(&mut window, "help-empty").as_deref(),
        Some("没有匹配的帮助条目")
    );
    assert_eq!(
        label(&mut window, "help-search-clear").as_deref(),
        Some("清空搜索")
    );
    window.update(|w, cx| w.click("help-search-clear", cx));
    window.cx.run_until_parked();
    render(&mut window);
    assert!(visible(&mut window, "help-section-导航"));
    assert!(window.update(|w, _| w.try_find("help-search-clear").is_none()));
}
