use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
#[cfg(test)]
use std::sync::{Mutex, PoisonError};

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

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

/// Whether an address is reached over the public internet: for IPv4 every one outside the IANA
/// special-purpose blocks, for IPv6 only global unicast (`2000::/3`) outside them.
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
        || (a == 192 && b == 88 && c == 99)
        || address.is_documentation()
        || (a == 198 && (b == 18 || b == 19))
        || address.is_multicast()
        || a >= 240)
}

fn is_global_v6(address: Ipv6Addr) -> bool {
    let [first, second, ..] = address.segments();
    (first & 0xe000) == 0x2000
        && !(first == 0x2001 && (second < 0x0200 || second == 0x0db8))
        && first != 0x2002
        && !(first == 0x3fff && second < 0x1000)
}

#[derive(Debug)]
struct AddressRule {
    private: PrivateAddresses,
    flag: &'static str,
}

impl AddressRule {
    const fn new(private: PrivateAddresses, flag: &'static str) -> Self {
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

/// The proxy of every `https:` fetch: `https_proxy`, `HTTPS_PROXY`, `all_proxy` or `ALL_PROXY`,
/// the first that is not empty, except for the hosts of `no_proxy` or `NO_PROXY`.
#[derive(Clone, Debug)]
pub enum ProxyChoice {
    None,
    Used(ureq::Proxy),
    Unusable(&'static str),
}

impl ProxyChoice {
    pub fn from_environment() -> Self {
        Self::from_variables(|name| std::env::var_os(name))
    }

    fn from_variables(variable: impl Fn(&str) -> Option<OsString>) -> Self {
        let first_of = |names: [&'static str; 2]| {
            names.into_iter().find_map(|name| {
                variable(name)
                    .filter(|value| !value.is_empty())
                    .map(|value| (name, value))
            })
        };
        let Some((name, value)) = first_of(["https_proxy", "HTTPS_PROXY"])
            .or_else(|| first_of(["all_proxy", "ALL_PROXY"]))
        else {
            return Self::None;
        };
        let exempt = first_of(["no_proxy", "NO_PROXY"])
            .map(|(_, hosts)| hosts.to_string_lossy().into_owned())
            .unwrap_or_default();
        value
            .to_str()
            .and_then(|address| http_proxy(address.trim(), &exempt))
            .map_or(Self::Unusable(name), Self::Used)
    }

    pub const fn name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Used(_) => "used",
            Self::Unusable(_) => "unusable",
        }
    }
}

fn http_proxy(address: &str, exempt: &str) -> Option<ureq::Proxy> {
    let named = ureq::Proxy::new(address).ok()?;
    if !matches!(
        named.protocol(),
        ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https
    ) {
        return None;
    }
    let mut proxy = ureq::Proxy::builder(named.protocol())
        .host(named.host())
        .port(named.port());
    if let Some(username) = named.username() {
        proxy = proxy.username(username);
    }
    if let Some(password) = named.password() {
        proxy = proxy.password(password);
    }
    exempt
        .split(',')
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .fold(proxy, ureq::ProxyBuilder::no_proxy)
        .build()
        .ok()
}

#[derive(Debug)]
pub enum NoRoute {
    Address(AddressRefused),
    Proxy(String),
}

pub struct Network {
    agent: ureq::Agent,
    proxy: ProxyChoice,
    private: PrivateAddresses,
    flag: &'static str,
}

impl Network {
    pub fn new(
        config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>,
        proxy: ProxyChoice,
        private: PrivateAddresses,
        flag: &'static str,
    ) -> Self {
        let used = match &proxy {
            ProxyChoice::Used(proxy) => Some(proxy.clone()),
            ProxyChoice::None | ProxyChoice::Unusable(_) => None,
        };
        Self {
            agent: ureq::Agent::with_parts(
                config.proxy(used).build(),
                DefaultConnector::new(),
                AddressRule::new(private, flag),
            ),
            proxy,
            private,
            flag,
        }
    }

    /// A proxy resolves names itself, out of reach of [`AddressRule`].
    pub fn agent_for(&self, url: &str) -> Result<&ureq::Agent, NoRoute> {
        match &self.proxy {
            ProxyChoice::None => Ok(&self.agent),
            ProxyChoice::Unusable(variable) => Err(NoRoute::Proxy(format!(
                "{variable} names no proxy this host can use; it takes http:// and https:// proxies"
            ))),
            ProxyChoice::Used(proxy) => {
                let uri = url.parse::<ureq::http::Uri>().ok();
                let named = uri
                    .as_ref()
                    .filter(|uri| !proxy.is_no_proxy(uri))
                    .and_then(|uri| uri.host());
                if self.private == PrivateAddresses::Refuse
                    && let Some(host) = named
                    && let Some(address) = named_address(host)
                    && !is_global(address)
                {
                    return Err(NoRoute::Address(AddressRefused {
                        host: host.to_owned(),
                        address,
                        flag: self.flag,
                    }));
                }
                Ok(&self.agent)
            }
        }
    }
}

/// Reads numbers as WHATWG URLs do.
fn named_address(host: &str) -> Option<IpAddr> {
    if let Some(literal) = host.strip_prefix('[').and_then(|it| it.strip_suffix(']')) {
        let without_zone = literal.split('%').next().unwrap_or_default();
        let address = without_zone.parse().unwrap_or(Ipv6Addr::UNSPECIFIED);
        return Some(IpAddr::V6(address));
    }
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let mut numbers = host
        .split('.')
        .map(ipv4_number)
        .collect::<Option<Vec<_>>>()?;
    let last = numbers.pop()?;
    if numbers.len() > 3 || numbers.iter().any(|number| *number > 255) {
        return None;
    }
    let free_bits = 32 - 8 * numbers.len();
    if u64::from(last) >> free_bits != 0 {
        return None;
    }
    let leading = numbers
        .iter()
        .zip([24, 16, 8])
        .fold(0, |address, (number, shift)| address | (number << shift));
    Some(IpAddr::V4(Ipv4Addr::from_bits(leading | last)))
}

fn ipv4_number(part: &str) -> Option<u32> {
    let (digits, radix) = match part.strip_prefix("0x") {
        Some("") => return Some(0),
        Some(digits) => (digits, 16),
        None if part.len() > 1 && part.starts_with('0') => (&part[1..], 8),
        None => (part, 10),
    };
    if digits.starts_with('+') {
        return None;
    }
    u32::from_str_radix(digits, radix).ok()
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
            "2002:7f00:1::",
            "2001:0:7f00:1::",
            "2001:20::1",
            "3fff::1",
            "4000::1",
            "::7f00:1",
            "192.88.99.1",
            "64:ff9b::7f00:1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_global(local.parse().unwrap()), "{local}");
        }
        for global in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:4700::1111",
            "2a00:1450:4001::1",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_global(global.parse().unwrap()), "{global}");
        }
    }
    fn chosen(variables: &[(&str, &str)]) -> ProxyChoice {
        ProxyChoice::from_variables(|name| {
            variables
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        })
    }

    fn used(variables: &[(&str, &str)]) -> ureq::Proxy {
        match chosen(variables) {
            ProxyChoice::Used(proxy) => proxy,
            other => panic!("expected a proxy, got {other:?}"),
        }
    }

    #[test]
    fn only_the_proxy_variables_of_https_choose_the_proxy() {
        for none in [
            &[][..],
            &[("HTTP_PROXY", "http://h:1")],
            &[("http_proxy", "http://h:1")],
            &[("HTTPS_PROXY", ""), ("ALL_PROXY", "")],
        ] {
            assert!(matches!(chosen(none), ProxyChoice::None), "{none:?}");
        }
        let both = used(&[("https_proxy", "http://a:1"), ("ALL_PROXY", "http://b:2")]);
        assert_eq!((both.host(), both.port()), ("a", 1));
        let all = used(&[("ALL_PROXY", "b:2")]);
        assert_eq!((all.host(), all.port()), ("b", 2));
        let named = used(&[("HTTPS_PROXY", "https://user:p%40ss@[::1]:8443")]);
        assert_eq!((named.host(), named.port()), ("[::1]", 8443));
        assert_eq!(
            (named.username(), named.password()),
            (Some("user"), Some("p@ss"))
        );
    }

    #[test]
    fn a_proxy_address_that_cannot_be_used_is_told_by_its_variable_alone() {
        for (variable, value) in [
            ("ALL_PROXY", "socks5://user:secret@h:1"),
            ("HTTPS_PROXY", "ftp://user:secret@h"),
            ("https_proxy", "http://user:secret@"),
        ] {
            let choice = chosen(&[(variable, value)]);
            assert_eq!(choice.name(), "unusable", "{value}");
            let network = network(choice, PrivateAddresses::Refuse);
            let Err(NoRoute::Proxy(why)) = network.agent_for("https://media.example/") else {
                panic!("{value} is used");
            };
            assert!(why.contains(variable) && !why.contains("secret"), "{why}");
        }
    }

    #[test]
    fn hosts_listed_with_spaces_bypass_the_proxy() {
        let proxy = used(&[
            ("HTTPS_PROXY", "http://h:1"),
            ("NO_PROXY", "a.example, .b.example , c.example"),
        ]);
        let bypasses = |url: &str| proxy.is_no_proxy(&url.parse().expect("a URL"));
        assert!(bypasses("https://a.example/"));
        assert!(bypasses("https://x.b.example/"));
        assert!(bypasses("https://c.example/"));
        assert!(!bypasses("https://media.example/"));
    }

    fn network(proxy: ProxyChoice, private: PrivateAddresses) -> Network {
        Network::new(
            ureq::Agent::config_builder(),
            proxy,
            private,
            "--media-private-addresses",
        )
    }

    #[test]
    fn a_host_that_names_a_refused_address_is_not_handed_to_the_proxy() {
        let proxied = |private| network(chosen(&[("HTTPS_PROXY", "http://h:1")]), private);
        let refusing = proxied(PrivateAddresses::Refuse);
        for host in [
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0x7f000001",
            "0X7F.1",
            "0177.0.0.1",
            "127.0.0.1.",
            "0",
            "169.254.169.254",
            "[::1]",
            "[::ffff:10.0.0.1]",
            "[2002:7f00:1::]",
            "[::1%1]",
            "[::1%25lo]",
            "[fe80::1%25eth0]",
            "[::ffff:127.1]",
            "localhost",
            "LOCALHOST.",
            "a.localhost",
        ] {
            let url = format!("https://{host}/clip.mp4");
            assert!(
                matches!(refusing.agent_for(&url), Err(NoRoute::Address(_))),
                "{host}"
            );
            assert!(
                proxied(PrivateAddresses::Allow).agent_for(&url).is_ok(),
                "{host}"
            );
        }
        for host in [
            "media.example",
            "8.8.8.8",
            "134744072",
            "[2606:4700::1111]",
            "localhost.example",
            "1.2.3.4.5",
            "127.0.0.1.example",
        ] {
            assert!(
                refusing.agent_for(&format!("https://{host}/")).is_ok(),
                "{host}"
            );
        }
    }

    #[test]
    fn a_name_reaches_the_proxy_and_a_refused_address_does_not() {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let proxy = chosen(&[("HTTPS_PROXY", &format!("http://{address}"))]);
        let network = network(proxy, PrivateAddresses::Refuse);
        for refused in [
            "https://127.0.0.1/",
            "https://2130706433/",
            "https://[::1]/",
            "https://a.localhost/",
        ] {
            assert!(network.agent_for(refused).is_err(), "{refused}");
        }
        let proxied = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                let mut part = [0; 1024];
                let read = stream.read(&mut part).expect("read");
                assert_ne!(read, 0, "{}", String::from_utf8_lossy(&asked));
                asked.extend_from_slice(&part[..read]);
            }
            stream
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .expect("write");
            String::from_utf8(asked).expect("text")
        });
        let agent = network
            .agent_for("https://media.example/")
            .expect("the proxy resolves the name");
        assert!(agent.get("https://media.example/").call().is_err());
        let asked = proxied.join().expect("join");
        assert!(asked.starts_with("CONNECT media.example:443"), "{asked}");
    }
}
