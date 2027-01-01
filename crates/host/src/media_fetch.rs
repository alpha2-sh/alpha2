//! The `https:` range transport remote media is read through: every redirect target checked
//! against the operator's origins before it is contacted, the address rule on the addresses a
//! connection uses, and the platform's certificate verifier.

use std::collections::HashMap;
use std::io::Read as _;
use std::sync::{Mutex, PoisonError};

use alpha2_host_media::remote::{
    BODY_IDLE_TIMEOUT, CONNECT_TIMEOUT, HEAD_TIMEOUT, RangeRequest, RangeResponse, RangeTransport,
    RefusalPolicy, ResponseHeaders, TransportFailure, shown_url,
};

use crate::media_policy::{MediaPolicy, PrivateAddresses};
#[cfg(test)]
pub use crate::net_policy::trust_test_root;
use crate::net_policy::{AddressRefused, Network, NoRoute, ProxyChoice, roots};

const MAX_REDIRECTS: usize = 5;
const MAX_REDIRECT_BODY_BYTES: u64 = 64 * 1024;

fn network(private: PrivateAddresses) -> Network {
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_resolve(Some(CONNECT_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(HEAD_TIMEOUT))
        .timeout_per_read(Some(BODY_IDLE_TIMEOUT))
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(roots()).build());
    Network::new(
        config,
        ProxyChoice::from_environment(),
        private,
        "--media-private-addresses",
    )
}

/// The range transport of one request: its own connections, and the permanent redirects it met.
pub struct MediaTransport {
    network: Network,
    policy: MediaPolicy,
    permanent: Mutex<HashMap<String, String>>,
}

impl MediaTransport {
    pub fn new(policy: MediaPolicy) -> Self {
        Self {
            network: network(policy.private_addresses),
            policy,
            permanent: Mutex::new(HashMap::new()),
        }
    }

    fn send(
        &self,
        url: &str,
        request: &RangeRequest,
    ) -> Result<ureq::http::Response<ureq::Body>, TransportFailure> {
        let agent = self
            .network
            .agent_for(url)
            .map_err(|no_route| match no_route {
                NoRoute::Address(refused) => address_refused(url, &refused),
                NoRoute::Proxy(why) => TransportFailure::NoRoute(why),
            })?;
        let mut builder = agent
            .get(url)
            .header("Range", request.range_header())
            .header("Accept-Encoding", "identity");
        if let Some(precondition) = &request.precondition {
            let (name, value) = precondition.header();
            builder = builder.header(name, value);
        }
        builder.call().map_err(|error| failure(url, error))
    }
}

fn header(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn finish_short_body_to_keep_its_connection(response: ureq::http::Response<ureq::Body>) {
    let mut body = response
        .into_body()
        .into_reader()
        .take(MAX_REDIRECT_BODY_BYTES);
    let _ = std::io::copy(&mut body, &mut std::io::sink());
}

fn is_rustls(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(error) = current {
        if error.is::<rustls::Error>() {
            return true;
        }
        current = error.source();
    }
    false
}

fn address_refused(url: &str, refused: &dyn std::fmt::Display) -> TransportFailure {
    TransportFailure::Refused {
        policy: RefusalPolicy::Address,
        message: format!("{}: {refused}", shown_url(url)),
    }
}

/// A ureq failure by its variant: TLS refusals are never retried, network failures are.
fn failure(url: &str, error: ureq::Error) -> TransportFailure {
    let shown = shown_url(url);
    let message = error.to_string().replace(url, &shown);
    match error {
        ureq::Error::Other(inner) if inner.is::<AddressRefused>() => address_refused(url, &inner),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => TransportFailure::Tls(message),
        ureq::Error::Io(io) if io.get_ref().is_some_and(|inner| is_rustls(inner)) => {
            TransportFailure::Tls(message)
        }
        ureq::Error::Io(_)
        | ureq::Error::Timeout(_)
        | ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::Protocol(_)
        | ureq::Error::ConnectProxyFailed(_)
        | ureq::Error::BodyStalled => TransportFailure::Unreachable(message),
        _ => TransportFailure::Rejected(message),
    }
}

impl RangeTransport for MediaTransport {
    fn get(&self, request: &RangeRequest) -> Result<RangeResponse, TransportFailure> {
        let permanent = |url: &str| {
            self.permanent
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(url)
                .cloned()
        };
        let too_many_redirects = || {
            TransportFailure::Rejected(format!(
                "{}: more than {MAX_REDIRECTS} redirects",
                shown_url(&request.url)
            ))
        };
        let mut current = request.url.clone();
        self.policy.check(&current, RefusalPolicy::Origins)?;
        let mut hops = 0;
        while hops <= MAX_REDIRECTS {
            while let Some(moved) = permanent(&current) {
                hops += 1;
                if hops > MAX_REDIRECTS {
                    return Err(too_many_redirects());
                }
                self.policy.check(&moved, RefusalPolicy::Redirect)?;
                current = moved;
            }
            let response = self.send(&current, request)?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = response
                    .headers()
                    .get("location")
                    .ok_or("without a Location")
                    .and_then(|value| crate::url_ref::location(value.as_bytes()))
                    .map_err(|why| {
                        TransportFailure::Rejected(format!(
                            "{}: a {status} redirect {why}",
                            shown_url(&current)
                        ))
                    })?;
                let target = crate::url_ref::resolve(&current, &location);
                self.policy.check(&target, RefusalPolicy::Redirect)?;
                if matches!(status, 301 | 308) {
                    self.permanent
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(current.clone(), target.clone());
                }
                finish_short_body_to_keep_its_connection(response);
                current = target;
                hops += 1;
                continue;
            }
            let headers = ResponseHeaders {
                content_range: header(&response, "content-range"),
                content_encoding: header(&response, "content-encoding"),
                content_type: header(&response, "content-type"),
                etag: header(&response, "etag"),
                last_modified: header(&response, "last-modified"),
                retry_after: header(&response, "retry-after"),
                date: header(&response, "date"),
            };
            return Ok(RangeResponse {
                status,
                headers,
                body: Box::new(response.into_body().into_reader()),
            });
        }
        Err(too_many_redirects())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range_request(url: String) -> RangeRequest {
        RangeRequest {
            url,
            first: 0,
            last: 3,
            precondition: None,
        }
    }

    fn listed_policy(origins: &[&str]) -> MediaPolicy {
        MediaPolicy {
            origins: crate::media_policy::MediaOrigins::List(
                origins
                    .iter()
                    .map(|origin| crate::origin::Origin::of_url(origin).expect("origin"))
                    .collect(),
            ),
            private_addresses: PrivateAddresses::Allow,
        }
    }

    #[test]
    fn permanent_redirect_to_unlisted_origin_is_refused_on_repeated_calls() {
        use crate::tests::https_server::{HttpsServer, TestRequest, TestResponse};

        for status in [301_u16, 308] {
            let unlisted = HttpsServer::start(|_: &TestRequest| TestResponse {
                status: 200,
                headers: Vec::new(),
                body: b"secret".to_vec(),
            });
            trust_test_root(unlisted.root());
            let target = unlisted.url("/secret.bin");
            let listed = HttpsServer::start(move |_: &TestRequest| {
                TestResponse::status(status).header("Location", &target)
            });
            trust_test_root(listed.root());

            let transport = MediaTransport::new(listed_policy(&[&listed.origin()]));
            let request = range_request(listed.url("/clip.mp4"));

            for attempt in 1..=2 {
                let Err(err) = transport.get(&request) else {
                    panic!("attempt {attempt} for {status} must be refused");
                };
                assert!(
                    matches!(
                        err,
                        TransportFailure::Refused {
                            policy: RefusalPolicy::Redirect,
                            ..
                        }
                    ),
                    "attempt {attempt} for {status}: {err:?}"
                );
                assert_eq!(
                    unlisted.connections(),
                    0,
                    "attempt {attempt} for {status} must not dial unlisted origin"
                );
            }
            assert!(
                transport
                    .permanent
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_empty(),
                "{status} refused redirect must not be cached"
            );
        }
    }

    #[test]
    fn permanent_redirect_to_allowed_origin_is_cached_and_rechecked() {
        use crate::tests::https_server::{HttpsServer, TestRequest, TestResponse};

        let destination = HttpsServer::start(|_: &TestRequest| TestResponse {
            status: 206,
            headers: vec![("Content-Range".into(), "bytes 0-3/4".into())],
            body: b"abcd".to_vec(),
        });
        trust_test_root(destination.root());
        let target = destination.url("/clip.mp4");
        let source = HttpsServer::start(move |_: &TestRequest| {
            TestResponse::status(301).header("Location", &target)
        });
        trust_test_root(source.root());

        let transport =
            MediaTransport::new(listed_policy(&[&source.origin(), &destination.origin()]));
        let request = range_request(source.url("/old.mp4"));

        let first = transport.get(&request).expect("first call succeeds");
        assert_eq!(first.status, 206);
        assert_eq!(source.requests().len(), 1);
        assert_eq!(destination.requests().len(), 1);

        let second = transport.get(&request).expect("second call uses cache");
        assert_eq!(second.status, 206);
        assert_eq!(source.requests().len(), 1);
        assert_eq!(destination.requests().len(), 2);

        let unlisted_target = "https://unlisted.example/evil.mp4".to_owned();
        transport
            .permanent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(source.url("/tampered.mp4"), unlisted_target);
        let Err(err) = transport.get(&range_request(source.url("/tampered.mp4"))) else {
            panic!("cached unlisted target must be refused");
        };
        assert!(
            matches!(
                err,
                TransportFailure::Refused {
                    policy: RefusalPolicy::Redirect,
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(source.requests().len(), 1);
    }

    #[test]
    fn cached_permanent_redirect_cycle_fails_with_too_many_redirects() {
        let a = "https://a.example/one.mp4".to_owned();
        let b = "https://a.example/two.mp4".to_owned();
        let transport = MediaTransport::new(listed_policy(&["https://a.example"]));
        {
            let mut permanent = transport
                .permanent
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            permanent.insert(a.clone(), b.clone());
            permanent.insert(b, a.clone());
        }
        let Err(err) = transport.get(&range_request(a)) else {
            panic!("cycle must fail");
        };
        assert!(
            matches!(
                err,
                TransportFailure::Rejected(ref message) if message.contains("more than 5 redirects")
            ),
            "{err:?}"
        );
    }
}
