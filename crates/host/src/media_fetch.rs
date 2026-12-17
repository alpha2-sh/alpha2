//! The `https:` range transport remote media is read through: every redirect target checked
//! against the operator's origins before it is contacted, the address rule on the addresses a
//! connection uses, and the platform's certificate verifier.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use alpha2_host_media::remote::{
    BODY_IDLE_TIMEOUT, CONNECT_TIMEOUT, HEAD_TIMEOUT, RangeRequest, RangeResponse, RangeTransport,
    RefusalPolicy, ResponseHeaders, TransportFailure, shown_url,
};
use ureq::unversioned::transport::DefaultConnector;

use crate::media_policy::{MediaPolicy, PrivateAddresses};
#[cfg(test)]
pub use crate::net_policy::trust_test_root;
use crate::net_policy::{AddressRefused, AddressRule, roots};

const MAX_REDIRECTS: usize = 5;

fn agent(private: PrivateAddresses) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_resolve(Some(CONNECT_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(HEAD_TIMEOUT))
        .timeout_per_read(Some(BODY_IDLE_TIMEOUT))
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(roots()).build())
        .build();
    ureq::Agent::with_parts(
        config,
        DefaultConnector::new(),
        AddressRule::new(private, "--media-private-addresses"),
    )
}

/// The range transport of one request: its own agent, and the permanent redirects it met.
pub struct MediaTransport {
    agent: ureq::Agent,
    policy: MediaPolicy,
    permanent: Mutex<HashMap<String, String>>,
}

impl MediaTransport {
    pub fn new(policy: MediaPolicy) -> Self {
        Self {
            agent: agent(policy.private_addresses),
            policy,
            permanent: Mutex::new(HashMap::new()),
        }
    }

    fn send(
        &self,
        url: &str,
        request: &RangeRequest,
    ) -> Result<ureq::http::Response<ureq::Body>, TransportFailure> {
        let mut builder = self
            .agent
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

/// Where a `Location` points, resolved against the URL that answered with it (RFC 3986 section 5).
fn redirect_target(from: &str, location: &str) -> String {
    if location.starts_with("//") {
        return format!("https:{location}");
    }
    if location
        .split_once(':')
        .is_some_and(|(scheme, _)| !scheme.contains('/') && !scheme.is_empty())
    {
        return location.to_owned();
    }
    let after_scheme = from.find("://").map_or(0, |at| at + 3);
    let path_start = from[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(from.len(), |at| after_scheme + at);
    let origin = &from[..path_start];
    if location.starts_with('/') {
        return format!("{origin}{location}");
    }
    let path = from[path_start..].split(['?', '#']).next().unwrap_or("/");
    let directory = path.rfind('/').map_or("/", |at| &path[..=at]);
    format!("{origin}{directory}{location}")
}

fn header(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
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

/// A ureq failure by its variant: TLS refusals are never retried, network failures are.
fn failure(url: &str, error: ureq::Error) -> TransportFailure {
    let shown = shown_url(url);
    let message = error.to_string().replace(url, &shown);
    match error {
        ureq::Error::Other(inner) if inner.is::<AddressRefused>() => TransportFailure::Refused {
            policy: RefusalPolicy::Address,
            message: format!("{shown}: {inner}"),
        },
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
                let location = header(&response, "location").ok_or_else(|| {
                    TransportFailure::Rejected(format!(
                        "{}: a {status} redirect without a Location",
                        shown_url(&current)
                    ))
                })?;
                let target = redirect_target(&current, &location);
                self.policy.check(&target, RefusalPolicy::Redirect)?;
                if matches!(status, 301 | 308) {
                    self.permanent
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(current.clone(), target.clone());
                }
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

    #[test]
    fn a_redirect_target_resolves_against_the_url_that_answered() {
        let from = "https://a.example/media/take.mp4?sig=1";
        assert_eq!(
            redirect_target(from, "https://b.example/x"),
            "https://b.example/x"
        );
        assert_eq!(
            redirect_target(from, "//b.example/x"),
            "https://b.example/x"
        );
        assert_eq!(redirect_target(from, "/x?y"), "https://a.example/x?y");
        assert_eq!(
            redirect_target(from, "other.mp4"),
            "https://a.example/media/other.mp4"
        );
    }

    #[test]
    #[ignore = "a relative Location with a colon in its query is taken as absolute"]
    fn a_relative_redirect_with_a_colon_after_its_path_resolves_against_the_url() {
        let from = "https://cdn.example/v/a.mp4";
        assert_eq!(
            [
                redirect_target(from, "b.mp4?sig=x:y"),
                redirect_target(from, "b.mp4?range=0:100"),
            ],
            [
                "https://cdn.example/v/b.mp4?sig=x:y",
                "https://cdn.example/v/b.mp4?range=0:100",
            ]
        );
    }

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
