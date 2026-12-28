//! Who can reach the service: this computer, or the network when the user opens it to other devices.
use super::{
    Failure, Shared,
    auth::Known,
    failure,
    policies::{Action, BLOCKED},
};
use axum::{
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode, header},
};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

#[derive(Clone)]
pub struct Reach {
    /// Where the service listens.
    at: SocketAddr,
}

/// Without a port.
fn name(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    }
}

fn number(name: &str) -> Option<IpAddr> {
    let own = name.strip_prefix('[').and_then(|own| own.strip_suffix(']'));
    own.unwrap_or(name).parse().ok()
}

impl Reach {
    pub fn new(at: SocketAddr) -> Self {
        Self { at }
    }

    fn open(&self) -> bool {
        !self.at.ip().is_loopback()
    }

    /// For the programs of this computer.
    pub fn local(&self) -> String {
        let own = match self.at.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
            ip => ip,
        };
        SocketAddr::new(own, self.at.port()).to_string()
    }

    /// Every address the service answers at, the one of this computer first.
    pub fn urls(&self) -> Vec<String> {
        let mut urls = vec![format!("http://{}", self.local())];
        if !self.at.ip().is_unspecified() {
            return urls;
        }
        for ip in networks().filter(|ip| ip.is_ipv4() == self.at.is_ipv4()) {
            let url = format!("http://{}", SocketAddr::new(ip, self.at.port()));
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        urls
    }

    /// Whether a request is meant for this service. A page of another site can make its own name lead
    /// here, but not a number or a name of the local network.
    fn meant(&self, host: &str) -> bool {
        if host == self.local() {
            return true;
        }
        let name = name(host).to_ascii_lowercase();
        self.open() && (number(&name).is_some() || name == "localhost" || name.ends_with(".local"))
    }

    /// Whether the request is for this service and comes from no other site.
    pub fn allows(&self, headers: &HeaderMap) -> bool {
        let Some(host) = headers
            .get(header::HOST)
            .and_then(|own| own.to_str().ok())
            .filter(|own| self.meant(own))
        else {
            return false;
        };
        let origin = format!("http://{host}");
        let mut origins = headers.get_all(header::ORIGIN).iter();
        origins.all(|own| own.as_bytes() == origin.as_bytes())
            && headers
                .get("sec-fetch-site")
                .is_none_or(|own| own == "none" || own == "same-origin")
    }
}

/// The addresses this computer has on its networks. Without them, it is still found at its own.
pub fn networks() -> impl Iterator<Item = IpAddr> {
    let found = nix::ifaddrs::getifaddrs().into_iter().flatten();
    let found = found.filter_map(|own| own.address).filter_map(|own| {
        let four = own.as_sockaddr_in().map(|own| IpAddr::from(own.ip()));
        four.or_else(|| own.as_sockaddr_in6().map(|own| own.ip().into()))
    });
    found.filter(|ip| {
        let linked = matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local());
        !ip.is_loopback() && !linked
    })
}

/// Refuses other devices when a policy turns remote access off.
pub fn refused<T>(host: &Shared, request: &Request<T>, known: Option<Known>) -> Option<Failure> {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>();
    let near = peer.is_none_or(|ConnectInfo(at)| at.ip().to_canonical().is_loopback());
    if near && known != Some(Known::Paired) {
        return None;
    }
    denied(host)
}

pub fn denied(host: &Shared) -> Option<Failure> {
    let off = host.setup.policies.denies(Action::Remote, "*");
    off.then(|| {
        let text = format!("{BLOCKED}: remote access is turned off");
        failure(StatusCode::FORBIDDEN, "ForbiddenError", &text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(host: &str, origin: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, host.parse().unwrap());
        if let Some(origin) = origin {
            headers.insert(header::ORIGIN, origin.parse().unwrap());
        }
        headers
    }

    #[test]
    fn a_closed_service_only_answers_at_its_own_address() {
        let reach = Reach::new("127.0.0.1:80".parse().unwrap());
        assert!(reach.allows(&asked("127.0.0.1:80", None)));
        assert!(reach.allows(&asked("127.0.0.1:80", Some("http://127.0.0.1:80"))));
        assert!(!reach.allows(&asked("127.0.0.1:80", Some("http://evil.test"))));
        for host in ["localhost:80", "192.168.1.2:80", "evil.test"] {
            assert!(!reach.allows(&asked(host, None)), "{host}");
        }
        assert_eq!(reach.urls(), ["http://127.0.0.1:80"]);
    }

    #[test]
    fn an_open_one_answers_devices_but_no_foreign_name() {
        let reach = Reach::new("0.0.0.0:80".parse().unwrap());
        assert_eq!(reach.local(), "127.0.0.1:80");
        for host in ["127.0.0.1:80", "192.168.1.2:80", "[::1]:9", "mac.local:80"] {
            assert!(reach.allows(&asked(host, None)), "{host}");
        }
        for host in ["evil.test:80", "local", "192.168.1.2.evil.test"] {
            assert!(!reach.allows(&asked(host, None)), "{host}");
        }
        let other = asked("192.168.1.2:80", Some("http://192.168.1.3:80"));
        assert!(!reach.allows(&other));
        assert_eq!(reach.urls()[0], "http://127.0.0.1:80");
    }
}
