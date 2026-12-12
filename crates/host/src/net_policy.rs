use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
#[cfg(test)]
use std::sync::{Mutex, PoisonError};

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivateAddresses {
    Refuse,
    Allow,
}

#[derive(Debug)]
pub struct AddressRefused {
    pub host: String,
    pub address: IpAddr,
    pub flag: &'static str,
}

impl std::fmt::Display for AddressRefused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} resolves to {}, which is not a global address; start the host with {} allow to \
             read it",
            self.host, self.address, self.flag
        )
    }
}

impl std::error::Error for AddressRefused {}

/// Checks global unicast reachability against RFC 6890 and RFC 8215 special-purpose blocks.
pub fn is_global(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_global_v4(address),
        IpAddr::V6(address) => match address.to_ipv4_mapped() {
            Some(mapped) => is_global_v4(mapped),
            None => is_global_v6(address),
        },
    }
}

fn is_global_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(a == 0
        || address.is_loopback()
        || address.is_private()
        || (a == 100 && (64..128).contains(&b))
        || address.is_link_local()
        || (a == 192 && b == 0 && c == 0)
        || address.is_documentation()
        || (a == 198 && (b == 18 || b == 19))
        || address.is_multicast()
        || a >= 240)
}

fn is_global_v6(address: Ipv6Addr) -> bool {
    let segments = address.segments();
    let first = segments[0];
    !(address.is_unspecified()
        || address.is_loopback()
        || (first & 0xffc0) == 0xfe80
        || (first & 0xffc0) == 0xfec0
        || (first & 0xfe00) == 0xfc00
        || address.is_multicast()
        || (first == 0x2001 && segments[1] == 0x0db8)
        || (segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2..6] == [0, 0, 0, 0])
        || (segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001)
        || (segments[0] == 0x0100 && segments[1..4] == [0, 0, 0]))
}

#[derive(Debug)]
pub struct AddressRule {
    private: PrivateAddresses,
    flag: &'static str,
}

impl AddressRule {
    pub const fn new(private: PrivateAddresses, flag: &'static str) -> Self {
        Self { private, flag }
    }
}

impl Resolver for AddressRule {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let resolved = DefaultResolver::default().resolve(uri, config, timeout)?;
        let to_proxy = config.proxy().is_some_and(|proxy| proxy.uri() == uri);
        if self.private == PrivateAddresses::Allow || to_proxy {
            return Ok(resolved);
        }
        let mut kept = self.empty();
        for address in resolved.iter().filter(|address| is_global(address.ip())) {
            kept.push(*address);
        }
        if kept.is_empty() {
            return Err(ureq::Error::Other(Box::new(AddressRefused {
                host: uri.host().unwrap_or_default().to_owned(),
                address: resolved
                    .first()
                    .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), std::net::SocketAddr::ip),
                flag: self.flag,
            })));
        }
        Ok(kept)
    }
}

#[cfg(test)]
static TEST_ROOTS: Mutex<Vec<ureq::tls::Certificate<'static>>> = Mutex::new(Vec::new());

#[cfg(test)]
pub fn trust_test_root(der: &[u8]) {
    TEST_ROOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(ureq::tls::Certificate::from_der(der).to_owned());
}

pub fn roots() -> ureq::tls::RootCerts {
    #[cfg(test)]
    {
        let roots = TEST_ROOTS.lock().unwrap_or_else(PoisonError::into_inner);
        if !roots.is_empty() {
            return ureq::tls::RootCerts::new_with_certs(&roots);
        }
    }
    ureq::tls::RootCerts::PlatformVerifier
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_global_unicast_addresses_are_global() {
        for local in [
            "127.0.0.1",
            "0.0.0.0",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::127.0.0.1",
            "64:ff9b::8.8.8.8",
            "64:ff9b:1::1",
            "100::1",
        ] {
            assert!(!is_global(local.parse().unwrap()), "{local}");
        }
        for global in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_global(global.parse().unwrap()), "{global}");
        }
    }
}
