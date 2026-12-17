//! Shared dynamic loopback-port selection for desktop integration tests.

use std::net::{Ipv4Addr, TcpListener};

use um_desktop::gateway::desktop_port_reserved;

/// Windows can hand out the entire reserved 8300..=8399 range in order.
/// Allow that run, but fail with a diagnostic if candidates stay reserved.
pub const MAX_PORT_ATTEMPTS: usize = 128;

/// Returns whether a dynamically chosen port is usable by desktop tests.
pub fn is_usable_test_port(port: u16) -> bool {
    !desktop_port_reserved(port) && !(7996..=7999).contains(&port)
}

/// Selects the first usable port from a candidate sequence.
pub fn select_test_port<T>(
    candidates: impl IntoIterator<Item = (u16, T)>,
) -> Result<(u16, T), String> {
    let mut last = None;
    for (attempt, (port, value)) in candidates.into_iter().take(MAX_PORT_ATTEMPTS).enumerate() {
        last = Some((attempt + 1, port));
        if is_usable_test_port(port) {
            return Ok((port, value));
        }
    }
    match last {
        Some((attempts, port)) if attempts == MAX_PORT_ATTEMPTS => Err(format!(
            "连续 {MAX_PORT_ATTEMPTS} 次动态回环端口候选均为保留端口，最后候选为 127.0.0.1:{port}"
        )),
        Some((attempts, port)) => Err(format!(
            "动态回环端口候选耗尽（已检查 {attempts} 个，上限 {MAX_PORT_ATTEMPTS}），最后候选为 127.0.0.1:{port}"
        )),
        None => Err("动态回环端口候选为空".to_string()),
    }
}

fn bind_dynamic_loopback() -> (u16, TcpListener) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap_or_else(|error| panic!("绑定动态回环端口 127.0.0.1:0 失败：{error}"));
    let port = listener
        .local_addr()
        .unwrap_or_else(|error| panic!("读取动态回环端口 127.0.0.1:0 的本地地址失败：{error}"))
        .port();
    (port, listener)
}

fn bind_selectable_loopback() -> (u16, TcpListener) {
    let candidates = std::iter::repeat_with(bind_dynamic_loopback);
    select_test_port(candidates).unwrap_or_else(|error| panic!("{error}"))
}

/// Returns a currently free loopback port outside all reserved ranges.
pub fn free_port() -> u16 {
    let (port, listener) = bind_selectable_loopback();
    drop(listener);
    port
}

/// Returns an occupied loopback port and the listener holding it.
pub fn occupied_port() -> (u16, TcpListener) {
    bind_selectable_loopback()
}
