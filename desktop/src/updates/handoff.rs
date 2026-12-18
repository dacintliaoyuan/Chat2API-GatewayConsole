mod boot;
mod child;
mod confirmed;
mod guard;
mod installer;
mod process;

pub use boot::{entry, Launch};
pub use confirmed::{confirmation, install_confirmed};

const INSTALL_MODE: &str = "--update-install";
