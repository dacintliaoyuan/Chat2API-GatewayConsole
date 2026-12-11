//! The overview maintenance menu (#161).
//!
//! The five actions target the app instance gateway, which is the UM service
//! itself. A closed action keeps its reason; the records area says 不适用 instead
//! of rendering an empty table.

use um_desktop::maintenance::{
    action_result, delegated_status, menu, Action, GatewayPhase, Menu, MenuRow, MenuState,
};
use um_desktop::overview::Tone;

fn state(gateway: GatewayPhase, service_running: bool) -> MenuState {
    MenuState {
        gateway,
        service_running,
        manual_takeover: false,
        login_running: false,
    }
}

fn row(menu: &Menu, action: Action) -> &MenuRow {
    menu.items
        .iter()
        .find(|row| row.action == action)
        .expect("every action has a row")
}

#[test]
fn a_running_service_offers_four_actions_and_explains_the_closed_start() {
    let menu = menu(&state(GatewayPhase::Running, true));
    assert_eq!(menu.items.len(), 5);

    let start = row(&menu, Action::Start);
    assert!(!start.enabled);
    assert_eq!(start.reason, "本机网关运行中不需要启动");
    assert!(
        start.impact.contains("启动"),
        "the closed start still explains what it would do: {}",
        start.impact
    );

    for action in [Action::Verify, Action::Login, Action::Stop, Action::Restart] {
        let row = row(&menu, action);
        assert!(row.enabled, "{action:?}");
        assert!(row.reason.is_empty(), "{action:?}");
        assert!(!row.impact.is_empty(), "{action:?}");
    }

    assert_eq!(row(&menu, Action::Verify).label, "核验登录");
    assert_eq!(row(&menu, Action::Login).label, "检查并按需登录");
    assert_eq!(row(&menu, Action::Start).label, "启动");
    assert_eq!(row(&menu, Action::Stop).label, "停止");
    assert_eq!(row(&menu, Action::Restart).label, "重启");
}

#[test]
fn a_stopped_gateway_offers_start_and_explains_why_the_rest_are_closed() {
    let menu = menu(&state(GatewayPhase::Down, false));

    let start = row(&menu, Action::Start);
    assert!(start.enabled);
    assert!(start.reason.is_empty());

    for (action, reason) in [
        (Action::Verify, "网关未运行，无法核验登录"),
        (Action::Login, "网关未运行，无法按需登录"),
        (Action::Stop, "网关未运行，无需停止"),
        (Action::Restart, "网关未运行，无需重启"),
    ] {
        let row = row(&menu, action);
        assert!(!row.enabled, "{action:?}");
        assert_eq!(row.reason, reason, "{action:?}");
    }
}

#[test]
fn a_starting_gateway_closes_all_five_actions_until_it_is_ready() {
    let menu = menu(&state(GatewayPhase::Starting, false));
    for action in Action::ALL {
        let row = row(&menu, action);
        assert!(!row.enabled, "{action:?}");
        assert!(
            row.reason.contains("网关正在启动"),
            "{action:?}: {}",
            row.reason
        );
    }
}

#[test]
fn a_manual_takeover_closes_the_on_demand_login_with_the_automatic_submit_reason() {
    let mut current = state(GatewayPhase::Running, true);
    current.manual_takeover = true;
    let menu = menu(&current);

    let login = row(&menu, Action::Login);
    assert!(!login.enabled);
    assert_eq!(login.reason, "人工接管中禁止自动提交");
    assert!(
        row(&menu, Action::Verify).enabled,
        "verify is a read-only probe and stays available"
    );
}

#[test]
fn a_login_round_closes_the_on_demand_login_until_the_round_ends() {
    let mut current = state(GatewayPhase::Running, true);
    current.login_running = true;
    let menu = menu(&current);

    let login = row(&menu, Action::Login);
    assert!(!login.enabled);
    assert_eq!(login.reason, "登录进行中，等待本轮结束");
    assert!(row(&menu, Action::Verify).enabled);
}

#[test]
fn every_action_has_impact_copy_and_a_second_confirmation() {
    let menu = menu(&state(GatewayPhase::Running, true));
    for action in Action::ALL {
        let row = row(&menu, action);
        assert!(!row.impact.is_empty(), "{action:?}");
        assert!(!row.confirm.title.is_empty(), "{action:?}");
        assert!(!row.confirm.body.is_empty(), "{action:?}");
        assert!(!row.confirm.label.is_empty(), "{action:?}");
        assert_eq!(
            row.confirm.danger,
            matches!(action, Action::Stop | Action::Restart),
            "{action:?}"
        );
    }
    assert!(row(&menu, Action::Stop)
        .confirm
        .body
        .contains("中断在途请求"));
    assert!(row(&menu, Action::Restart)
        .confirm
        .body
        .contains("中断在途请求"));
    assert!(row(&menu, Action::Verify)
        .confirm
        .body
        .contains("不调用模型"));
}

#[test]
fn the_records_area_says_not_applicable_without_an_empty_table() {
    let menu = menu(&state(GatewayPhase::Running, true));
    assert_eq!(menu.records.status, "不适用（本机实例无维护记录来源）");
    assert!(menu.records.not_applicable);
    assert!(menu.records.rows.is_empty());
    assert_eq!(menu.records.tone, Tone::Neutral);
}

#[test]
fn a_failed_action_keeps_its_reason_and_is_never_folded_into_success() {
    for action in Action::ALL {
        let failed = action_result(action, Err("本机网关返回 HTTP 503".to_string()));
        assert!(
            failed.status.contains("失败"),
            "{action:?}: {}",
            failed.status
        );
        assert!(
            failed.status.contains("本机网关返回 HTTP 503"),
            "{action:?}: {}",
            failed.status
        );
        assert!(
            !failed.status.contains("已完成"),
            "{action:?}: {}",
            failed.status
        );
        assert_eq!(failed.tone, Tone::Bad, "{action:?}");

        let done = action_result(action, Ok("本机网关已停止".to_string()));
        assert!(
            done.status.contains("已完成"),
            "{action:?}: {}",
            done.status
        );
        assert!(done.status.contains("本机网关已停止"), "{action:?}");
        assert_eq!(done.tone, Tone::Good, "{action:?}");
    }
}

#[test]
fn a_delegated_action_reports_where_its_result_is_shown_instead_of_success() {
    for action in [Action::Verify, Action::Login, Action::Restart] {
        let (status, tone) = delegated_status(action);
        assert!(!status.contains("已完成"), "{action:?}: {status}");
        assert!(status.contains("结果见"), "{action:?}: {status}");
        assert_eq!(tone, Tone::Neutral, "{action:?}");
    }
}
