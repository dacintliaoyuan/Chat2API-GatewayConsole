//! On-demand loopback port audit (#175).
//!
//! The settings page opens this only when the operator asks for it, so the known
//! ports are probed at that moment and never in a resident refresh loop. The table
//! covers this instance's test/default pair, the local gateway/console pair, the
//! cloud pair, the retired console/display/share ports and the Vite dev server.

/// One row of the audit table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortAuditRow {
    pub port: u16,
    pub label: &'static str,
    pub state: PortState,
    pub note: String,
}

/// Whether a known port is free, occupied by another process or owned by this
/// instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortState {
    Free,
    Occupied,
    SelfInstance,
}

impl PortState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Free => "空闲",
            Self::Occupied => "已占用",
            Self::SelfInstance => "本实例",
        }
    }
}

/// The bind probe seam; production uses [`crate::gateway::port_available`] and
/// tests inject a fake.
pub trait PortProbe: Send + Sync {
    fn check(&self, port: u16) -> Result<(), String>;
}

/// The production probe: one loopback bind attempt per port.
pub struct GatewayPortProbe;

impl PortProbe for GatewayPortProbe {
    fn check(&self, port: u16) -> Result<(), String> {
        crate::gateway::port_available(port)
    }
}

/// The known ports and their labels, in the order the dialog shows them.
pub const KNOWN_PORTS: [(u16, &str); 10] = [
    (7998, "测试实例"),
    (7999, "本实例默认"),
    (8000, "本机网关"),
    (8001, "本机控制台"),
    (8002, "云端控制台"),
    (8003, "云端分享网关"),
    (8096, "旧云端控制台"),
    (8097, "旧 display"),
    (8100, "旧分享网关"),
    (5173, "Vite 开发服务"),
];

/// Builds one audit snapshot. The current instance's own port is marked as
/// [`PortState::SelfInstance`] without probing it, so the row cannot flip
/// between 「本实例」 and 「已占用」.
pub fn audit_rows(own_port: u16, probe: &dyn PortProbe) -> Vec<PortAuditRow> {
    KNOWN_PORTS
        .iter()
        .map(|(port, label)| {
            if *port == own_port {
                return PortAuditRow {
                    port: *port,
                    label,
                    state: PortState::SelfInstance,
                    note: "本实例正在使用".to_string(),
                };
            }
            match probe.check(*port) {
                Ok(()) => PortAuditRow {
                    port: *port,
                    label,
                    state: PortState::Free,
                    note: String::new(),
                },
                Err(reason) => PortAuditRow {
                    port: *port,
                    label,
                    state: PortState::Occupied,
                    note: reason,
                },
            }
        })
        .collect()
}
