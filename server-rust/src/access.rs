//! Who may use the server: the college's own addresses, and only its own pages.

use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    str::FromStr,
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{config::Config, subnets::Pool};

/// What the pages may load: everything from this server and nothing from elsewhere, so
/// that whatever would need the internet is noticed during development.
/// Styles inside the page are for the code editor and for coloured output.
const CONTENT_POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob:; font-src 'self' data:; object-src 'none'; base-uri 'none'; \
    form-action 'self'; frame-ancestors 'none'";

/// A range of addresses, such as `10.10.1.0/24`, or a single one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    first: Ipv4Addr,
    prefix: u32,
}

impl Network {
    pub fn new(first: Ipv4Addr, prefix: u32) -> Result<Self> {
        ensure!(prefix <= 32, "/{prefix} is more than /32");
        let start = Ipv4Addr::from_bits(first.to_bits() & mask(prefix));
        // Most likely a typing error. Accepting it could let in far too many.
        ensure!(
            start == first,
            "{first}/{prefix} does not start a range; {start}/{prefix} does"
        );
        Ok(Self { first, prefix })
    }

    pub fn contains(&self, address: Ipv4Addr) -> bool {
        address.to_bits() & mask(self.prefix) == self.first.to_bits()
    }

    pub fn is_everything(&self) -> bool {
        self.prefix == 0
    }
}

fn mask(prefix: u32) -> u32 {
    u32::MAX.checked_shl(32 - prefix).unwrap_or(0)
}

impl FromStr for Network {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let (first, prefix) = value.split_once('/').unwrap_or((value, "32"));
        let first = first.trim().parse().context("expected e.g. 10.10.1.0/24")?;
        Self::new(first, prefix.trim().parse().context("bad number after /")?)
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.first, self.prefix)
    }
}

/// Ranges separated by commas. There may be none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Networks(pub Vec<Network>);

impl FromStr for Networks {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, String> {
        let ranges = value.split(',').map(str::trim).filter(|v| !v.is_empty());
        let parse = |range: &str| range.parse().map_err(|error| format!("{error:#}"));
        ranges.map(parse).collect::<Result<_, _>>().map(Self)
    }
}

impl fmt::Display for Networks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for network in &self.0 {
            write!(f, ", {network}")?;
        }
        Ok(())
    }
}

/// Whether someone may connect. This computer always may, or a mistake in the setting
/// would lock out the person who has to correct it.
fn may_connect(allowed: &Networks, pools: &[Pool], address: IpAddr) -> bool {
    let IpAddr::V4(address) = address.to_canonical() else {
        return address.is_loopback();
    };
    // The programs of students, which must not run programs in turn.
    let is_program = pools.iter().any(|pool| pool.network().contains(address));
    let is_allowed = allowed.0.iter().any(|network| network.contains(address));
    address.is_loopback() || is_allowed && !is_program
}

/// Whether a request comes from a page of this server, or not from a page at all.
/// Otherwise any website that a student opens could run programs here.
fn is_own_page(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let origin = origin.to_str().ok().and_then(|o| o.split_once("://"));
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    matches!((origin, host), (Some((_, origin)), Some(host)) if origin.eq_ignore_ascii_case(host))
}

/// Comes before everything else, including Socket.IO.
pub async fn guard(
    State(config): State<Arc<Config>>,
    // Of the connection itself. A header such as X-Forwarded-For could say anything.
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let address = address.ip();
    let mut response = if !may_connect(&config.allowed_networks, &config.subnet_pools, address) {
        tracing::warn!("refused {address}, which is not in ALLOWED_NETWORKS");
        let message = format!(
            "CodeRunner can only be used from the college network.\n\
             Your address, {address}, is not part of it.\n"
        );
        (StatusCode::FORBIDDEN, message).into_response()
    } else if !is_own_page(request.headers()) {
        (StatusCode::FORBIDDEN, "Not allowed from another website.\n").into_response()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, CONTENT_POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_addresses_belong_to_a_range() {
        let contains = |range: &str, address: &str| {
            let range: Network = range.parse().unwrap();
            range.contains(address.parse().unwrap())
        };
        assert!(contains("10.10.1.0/24", "10.10.1.255"));
        assert!(!contains("10.10.1.0/24", "10.10.2.0"));
        assert!(contains("172.16.0.0/12", "172.31.255.255"));
        assert!(!contains("172.16.0.0/12", "172.32.0.0"));
        assert!(contains("10.10.1.7", "10.10.1.7"));
        assert!(!contains("10.10.1.7", "10.10.1.6"));
        assert!(contains("0.0.0.0/0", "8.8.8.8"));
    }

    #[test]
    fn reads_lists_of_ranges() {
        let networks: Networks = " 10.10.1.0/24, 10.10.8.0/22,".parse().unwrap();
        assert_eq!(networks.to_string(), ", 10.10.1.0/24, 10.10.8.0/22");
        assert_eq!("".parse(), Ok(Networks(vec![])));
        for bad in [
            "10.10.1/24",
            "10.10.1.0/33",
            "10.10.1.0/x",
            "lab",
            "::1",
            "10.0.0.0/8 10.1.1.1",
        ] {
            assert!(bad.parse::<Networks>().is_err(), "{bad}");
        }
        // A forgotten digit would otherwise let in a quarter of all addresses.
        let error = "10.10.1.0/2".parse::<Networks>().unwrap_err();
        assert!(error.contains("0.0.0.0/2"), "{error}");
    }

    #[test]
    fn lets_in_this_computer_and_the_college_but_no_programs() {
        let allowed = "10.0.0.0/8, 14.139.5.0/24".parse().unwrap();
        let pools = ["10.201", "10.202"].map(|pool| pool.parse().unwrap());
        let may = |address: &str| may_connect(&allowed, &pools, address.parse().unwrap());
        for address in [
            "127.0.0.1",
            "::1",
            "10.10.1.5",
            "14.139.5.9",
            "::ffff:10.10.1.5",
        ] {
            assert!(may(address), "{address}");
        }
        for address in [
            "8.8.8.8",
            "14.139.6.9",
            "192.168.1.5",
            "10.201.0.2",
            "10.202.240.7",
            "::ffff:8.8.8.8",
            "::ffff:10.201.0.2",
            "2001:db8::1",
        ] {
            assert!(!may(address), "{address}");
        }
        let nobody = "".parse().unwrap();
        assert!(may_connect(&nobody, &pools, "127.0.0.1".parse().unwrap()));
        assert!(!may_connect(&nobody, &pools, "10.10.1.5".parse().unwrap()));
    }

    #[test]
    fn allows_only_its_own_pages() {
        let allowed = |origin: &str, host: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().unwrap());
            if !origin.is_empty() {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            is_own_page(&headers)
        };
        assert!(allowed("", "10.10.0.5:3000"));
        assert!(allowed("http://10.10.0.5:3000", "10.10.0.5:3000"));
        assert!(allowed("https://CodeRunner.college", "coderunner.college"));
        assert!(!allowed("http://10.10.0.5:8080", "10.10.0.5:3000"));
        assert!(!allowed("https://example.com", "10.10.0.5:3000"));
        assert!(!allowed("null", "10.10.0.5:3000"));
    }
}
