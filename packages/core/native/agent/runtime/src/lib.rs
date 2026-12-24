//! Agent I/O shared by the native host and the compatibility bridge.
pub mod auth;
pub mod extension;
pub mod files;
pub mod frames;
pub mod local;
pub mod responses;
pub mod socket;

use reqwest::{Client, Url};
use std::sync::LazyLock;

// reqwest pools by origin. Keep loopback independent of proxy configuration
// and attach credentials and timeouts only to individual requests.
fn client(url: &Url) -> Result<&'static Client, &'static str> {
    fn build(local: bool) -> Result<Client, &'static str> {
        let builder = Client::builder()
            .tls_backend_native()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(4);
        let builder = if local { builder.no_proxy() } else { builder };
        builder.build().map_err(|_| "Cannot initialize HTTP client")
    }

    static DIRECT: LazyLock<Result<Client, &'static str>> = LazyLock::new(|| build(false));
    static LOCAL: LazyLock<Result<Client, &'static str>> = LazyLock::new(|| build(true));
    let pool = if url.host_str() == Some("127.0.0.1") {
        &LOCAL
    } else {
        &DIRECT
    };
    pool.as_ref().map_err(|reason| *reason)
}
