//! Domain reads for the overview UM service card.
//!
//! The card reads the app instance's gateway `/admin/um/services`; a failed read
//! keeps its reason and never invents a PID. The gateway is the UM service itself,
//! so the card has no second start action: a stopped gateway uses the gateway
//! start entry instead.

use std::cell::RefCell;
use std::collections::VecDeque;

use serde_json::{json, Value};

struct FakeApi {
    gets: RefCell<VecDeque<Result<Value, String>>>,
    get_urls: RefCell<Vec<String>>,
}

impl FakeApi {
    fn with(gets: Vec<Result<Value, String>>) -> Self {
        Self {
            gets: RefCell::new(VecDeque::from(gets)),
            get_urls: RefCell::new(Vec::new()),
        }
    }
}

impl um_desktop::um_service::ServiceApi for FakeApi {
    fn get_json(&self, url: &str, _token: &str) -> Result<Value, String> {
        self.get_urls.borrow_mut().push(url.to_string());
        self.gets
            .borrow_mut()
            .pop_front()
            .expect("a queued GET result")
    }
}

fn running_payload(port: u16, pid: u32) -> Value {
    json!({
        "services": [{
            "key": "chat2api",
            "displayName": "UM 网关",
            "port": port,
            "state": "Running",
            "healthy": true,
            "detail": "本机网关正在运行",
            "processIds": [pid],
        }],
        "checkedAt": 1_700_000_000_000i64,
        "cached": false,
        "cacheAgeSeconds": Value::Null,
    })
}

fn stopped_payload(port: u16) -> Value {
    json!({
        "services": [{
            "key": "chat2api",
            "displayName": "UM 网关",
            "port": port,
            "state": "Stopped",
            "healthy": false,
            "detail": "本机网关已停止",
            "processIds": [],
        }],
        "checkedAt": 1_700_000_000_000i64,
        "cached": false,
        "cacheAgeSeconds": Value::Null,
    })
}

#[test]
fn the_card_reads_the_gateway_um_services_route() {
    let api = FakeApi::with(vec![Ok(running_payload(7999, 4321))]);
    let view = um_desktop::um_service::read(&api, "http://127.0.0.1:7999", "control-token");

    assert_eq!(
        api.get_urls.borrow().as_slice(),
        ["http://127.0.0.1:7999/admin/um/services"]
    );
    assert_eq!(view.state, "运行中");
}
