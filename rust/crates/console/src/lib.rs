//! S5a: the 8002 console read-only core.
//!
//! Candidate mode (the default) binds only an ephemeral loopback port; production
//! mode binds only `127.0.0.1:8002`. Both serve the six frozen read faces from
//! `usagesrv.py` and refuse the non-UM read faces in the cloud role with
//! `503 capability_not_assembled`. No SQLite, ledger or log is written by a
//! read face.

pub mod actions;
pub mod body;
#[cfg(unix)]
pub mod broker_write;
pub mod cloud_ops;
pub mod config;
pub mod display;
pub mod display_grant;
pub mod display_relay;
pub mod error;
pub mod gateway_connection;
pub mod lock;
pub mod local_logs;
pub mod local_stats;
pub mod local_summary;
pub mod local_um;
pub mod local_um_auth;
pub mod metering;
pub mod model_sync;
pub mod operation_manager;
pub mod operations;
pub mod retained_actions;
pub mod runtime;
pub mod server;
pub mod service_actions;
pub mod session;
pub mod share_auth;
pub mod share_read;
pub mod share_write;
pub mod static_files;
pub mod summary;
pub mod upstream_faults;

pub use config::{ConsoleConfig, EntryKind, Role};
#[cfg(unix)]
pub use broker_write::{production_write_seams, BrokerManagementSeams};
pub use display_grant::{DisplayGrantError, DisplayGrants, DisplaySession};
pub use error::ConsoleError;
pub use local_summary::{build_local_summary, LocalSummaryCache, LocalSummaryPaths};
pub use local_um_auth::{LocalActionExecutor, UmAuthExecutor};
pub use model_sync::ModelSyncExecutor;
pub use retained_actions::RetainedActionExecutor;
pub use runtime::{
    LinuxPidFileConfig, LinuxPidFileFacts, LocalTcpFacts, ProcessProbe, RuntimeError, RuntimeFacts,
    RuntimeSnapshot, LOCAL_PROBE_TIMEOUT,
};
pub use server::{AppState, ConsoleServer, ServerError, ServerHandle};
pub use service_actions::PowerShellServiceExecutor;
pub use session::SessionState;
pub use share_read::{ShareReadSeams, ShareReadStore, UnwiredSeams};
pub use share_write::{ShareWriteSeams, ShareWriteStore, UnwiredWriteSeams};
pub use summary::{build_cloud_summary, SummaryCache};
