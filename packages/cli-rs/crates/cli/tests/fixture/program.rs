//! Starts `server.rs`. Its tests run on Unix alone, but Cargo builds the examples everywhere.

#[cfg(unix)]
#[path = "server.rs"]
mod server;

fn main() {
    #[cfg(unix)]
    server::main();
}
