//! Starts `service.rs`. Its tests run on Unix alone, but Cargo builds the examples everywhere.

#[cfg(unix)]
#[path = "service.rs"]
mod service;

fn main() {
    #[cfg(unix)]
    service::main();
}
