use um_desktop::shell::{ShellAction, ShellEvent, ShellState};

#[test]
fn close_request_hides_to_tray_without_quitting() {
    let mut shell = ShellState::new();
    assert!(shell.visible());
    assert!(!shell.quitting());
    assert_eq!(
        shell.apply(ShellEvent::CloseRequested),
        ShellAction::HideWindow
    );
    assert!(!shell.visible());
    assert!(!shell.quitting());
}

#[test]
fn tray_show_restores_the_hidden_window() {
    let mut shell = ShellState::new();
    shell.apply(ShellEvent::CloseRequested);
    assert_eq!(shell.apply(ShellEvent::TrayShow), ShellAction::ShowWindow);
    assert!(shell.visible());
    assert!(!shell.quitting());
}

#[test]
fn tray_quit_marks_the_app_as_quitting() {
    let mut shell = ShellState::new();
    assert_eq!(shell.apply(ShellEvent::TrayQuit), ShellAction::Quit);
    assert!(shell.quitting());
}

#[test]
fn quit_is_sticky_even_after_close_requests() {
    let mut shell = ShellState::new();
    shell.apply(ShellEvent::TrayQuit);
    assert_eq!(shell.apply(ShellEvent::CloseRequested), ShellAction::Quit);
    assert_eq!(shell.apply(ShellEvent::TrayShow), ShellAction::Quit);
}

#[test]
fn hidden_window_stays_hidden_when_close_is_requested_again() {
    let mut shell = ShellState::new();
    shell.apply(ShellEvent::CloseRequested);
    assert_eq!(
        shell.apply(ShellEvent::CloseRequested),
        ShellAction::HideWindow
    );
    assert!(!shell.visible());
}

#[test]
fn tray_loss_keeps_an_open_window_and_minimizes_an_already_hidden_one_once() {
    let mut shell = ShellState::new();
    assert_eq!(
        shell.apply(ShellEvent::TrayUnavailable),
        ShellAction::KeepWindow
    );
    assert!(shell.visible());
    shell.apply(ShellEvent::CloseRequested);
    assert_eq!(
        shell.apply(ShellEvent::TrayUnavailable),
        ShellAction::MinimizeToTaskbar
    );
    assert!(shell.visible());
    assert!(!shell.quitting());
    assert_eq!(
        shell.apply(ShellEvent::TrayUnavailable),
        ShellAction::KeepWindow
    );
    shell.apply(ShellEvent::TrayQuit);
    assert_eq!(shell.apply(ShellEvent::TrayUnavailable), ShellAction::Quit);
}

#[test]
fn first_tray_hint_is_local_and_independent_of_login_and_notifications() {
    use um_desktop::config::{self, DesktopConfig};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("desktop.json");
    for enabled in [true, false] {
        let mut initial = DesktopConfig {
            intro_dismissed: true,
            ..DesktopConfig::default()
        };
        initial.settings.notifications.0[0] = enabled;
        assert_eq!(initial.take_tray_hint(), enabled);
        config::save_to(&path, &initial).unwrap();
        let config::LoadOutcome::Loaded(mut reloaded) = config::load_from(&path) else {
            panic!("托盘偏好应可重新读取");
        };
        reloaded.settings.notifications.0[0] = true;
        assert!(
            !reloaded.take_tray_hint(),
            "关闭通知时跳过的首次提示不应延迟到下一次"
        );
        assert!(reloaded.intro_dismissed);
    }
}
