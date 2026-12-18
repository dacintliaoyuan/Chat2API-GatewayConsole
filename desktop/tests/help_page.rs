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

fn section<'a>(sections: &'a [HelpSection], title: &str) -> &'a HelpSection {
    sections
        .iter()
        .find(|section| section.title == title)
        .unwrap_or_else(|| panic!("缺少帮助条目 {title}"))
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
        "开机自启",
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
fn credential_help_matches_platform_protection_and_relogin_copy() {
    let sections = all_sections();
    let credentials = section(&sections, "录入与更新账号密码");
    let unavailable = section(&sections, "凭据不可用");

    assert!(
        !sections
            .iter()
            .any(|section| section.body.contains("本机明文保存")),
        "帮助页不应保留旧明文文案"
    );
    assert!(credentials.body.contains("验证成功后"));
    assert!(unavailable.body.contains("提示重新登录"));
    assert!(!credentials.body.contains("绝对安全"));

    #[cfg(windows)]
    {
        assert_eq!(
            credentials.body,
            "从侧栏底部登录或更新 UM 账号。点密码框右侧的眼睛查看密码，切换窗口后会重新遮挡。Windows 上勾选「记住账号和密码」并验证成功后，账号和密码由 Windows 当前用户 DPAPI 保护；也可使用浏览器登录。清除已保存凭据需要二次确认。"
        );
        assert!(credentials.body.contains("Windows 当前用户 DPAPI 保护"));
        assert!(!credentials.body.contains("明文"));
        assert_eq!(
            unavailable.body,
            "已保存的凭据不可用（例如换到另一台电脑、更换 Windows 用户或文件损坏）时，账号卡片显示「凭据不可用」及原因，并提示重新登录。重新录入账号密码并保存即可恢复；清除已保存凭据也需要二次确认。"
        );
        assert!(filter_sections("DPAPI", &sections)
            .iter()
            .any(|section| section.title == "录入与更新账号密码"));
        assert!(filter_sections("重新登录", &sections)
            .iter()
            .any(|section| section.title == "凭据不可用"));
    }

    #[cfg(not(windows))]
    {
        assert!(!credentials.body.contains("DPAPI"));
        assert!(!unavailable.body.contains("DPAPI"));
        assert!(filter_sections("DPAPI", &sections).is_empty());
    }
}

#[test]
fn help_catalog_documents_new_data_root_and_optional_autostart() {
    let sections = all_sections();
    let data_path = section(&sections, "本实例数据路径");
    assert_eq!(
        data_path.body,
        "安装版的数据根为 %LOCALAPPDATA%\\UM2API；程序同目录存在 portable.flag 时，便携版使用程序同目录的 data/。设置页列出本实例的数据与配置路径。运行日志、用量账本和登录历史都在数据根下，不会写入其他实例，也不会扫描、迁移或删除旧 Chat2API 数据。"
    );
    assert!(!data_path.body.contains("%LOCALAPPDATA%\\Chat2API"));
    assert!(filter_sections("portable.flag", &sections)
        .iter()
        .any(|section| section.title == "本实例数据路径"));
    assert!(filter_sections("Chat2API", &sections)
        .iter()
        .any(|section| section.title == "本实例数据路径"));

    let autostart = section(&sections, "开机自启");
    assert_eq!(
        autostart.body,
        "应用不会自动注册开机自启；需要时可在「设置 → 常规」手动开启「随 Windows 登录自启」。"
    );
    assert!(filter_sections("自启", &sections)
        .iter()
        .any(|section| section.title == "开机自启"));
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
