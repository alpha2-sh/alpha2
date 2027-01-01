use super::https_server::{HttpsServer, TestRequest, TestResponse, ranges};
use super::*;
use crate::media_policy::{MediaOrigins, MediaPolicy, PrivateAddresses};
use alpha2_test_support::in_own_process;

const SECRET: &str = "signature=secret";

fn asked_bytes(request: &TestRequest) -> Option<std::ops::RangeInclusive<usize>> {
    let (first, last) = request
        .header("range")?
        .strip_prefix("bytes=")?
        .split_once('-')?;
    Some(first.parse().ok()?..=last.parse().ok()?)
}

/// Serves `bytes` by range under its tag, trusted by the media transports made after it.
fn serving(bytes: Vec<u8>) -> (HttpsServer, Arc<Mutex<String>>) {
    let etag = Arc::new(Mutex::new("\"v1\"".to_owned()));
    let server = HttpsServer::start(ranges(Arc::new(bytes), Arc::clone(&etag)));
    crate::media_fetch::trust_test_root(server.root());
    (server, etag)
}

pub(super) fn listing(
    origins: &[&HttpsServer],
    private: PrivateAddresses,
) -> crate::media_policy::TestPolicy {
    crate::media_policy::set_for_test(MediaPolicy {
        origins: MediaOrigins::List(
            origins
                .iter()
                .map(|server| crate::origin::Origin::of_url(&server.origin()).expect("origin"))
                .collect(),
        ),
        private_addresses: private,
    })
}

fn conform(project: &Value, assets: &Value, hash: &str) -> Result<Value, HostError> {
    let line = json!({
        "protocolVersion": 2,
        "operation": "conform",
        "requestId": "remote-conform",
        "project": project,
        "assets": assets,
        "remoteContentHash": hash,
    })
    .to_string();
    match parse_request(&line)? {
        Request::Conform(request) => {
            crate::host::conform_media(request, VideoDecodePolicy::Software)
        }
        _ => unreachable!("a conform line parses as a conform"),
    }
}

/// Stereo 16-bit PCM at 48 kHz, `seconds` long.
pub(super) fn wav(seconds: u32) -> Vec<u8> {
    let frames = 48_000 * seconds;
    let data = frames * 4;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&48_000_u32.to_le_bytes());
    bytes.extend_from_slice(&(48_000_u32 * 4).to_le_bytes());
    bytes.extend_from_slice(&4_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for frame in 0..frames {
        let sample = i16::try_from(frame % 20_000).expect("fits").to_le_bytes();
        bytes.extend_from_slice(&sample);
        bytes.extend_from_slice(&sample);
    }
    bytes
}

fn tone_entry(conformed: &Value) -> &Value {
    conformed["catalog"]["assets"]
        .as_array()
        .expect("assets")
        .iter()
        .find(|entry| entry["source_id"] == "tone")
        .expect("the tone's entry")
}

fn video_project() -> Value {
    serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("project")
}

fn export(
    host: &mut Host,
    source: &str,
    output: &Path,
    cache: Option<&Path>,
) -> Result<Value, HostError> {
    let mut request = json!({
        "protocolVersion": 2,
        "operation": "export",
        "requestId": "remote-export",
        "project": video_project(),
        "assets": {"video-source": source},
        "startTicks": 0,
        "endTicks": 120_000,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "output": output,
    });
    if let Some(cache) = cache {
        request["renderCache"] = json!({"directory": cache, "backlog": "wait"});
    }
    host.handle(parse_request(&request.to_string())?, &mut |_| Ok(()))
}

#[test]
fn an_export_of_a_remote_source_is_byte_identical_to_the_file() {
    let _gpu = gpu_test_lock();
    let file = corpus("h264-bt709-copy.mp4");
    let (server, _) = serving(std::fs::read(&file).expect("the file"));
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let directory = scratch_directory("remote-export");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let local = export(
        &mut host,
        &file.to_string_lossy(),
        &directory.join("file.mp4"),
        None,
    )
    .expect("the file exports");
    let url = server.url(&format!("/h264-bt709-copy.mp4?{SECRET}"));
    let remote =
        export(&mut host, &url, &directory.join("remote.mp4"), None).expect("the URL exports");
    assert_eq!(
        std::fs::read(directory.join("file.mp4")).expect("output"),
        std::fs::read(directory.join("remote.mp4")).expect("output"),
        "the outputs differ"
    );
    assert_eq!(local["frames"], remote["frames"]);
    let performance = &remote["performance"];
    assert!(
        performance["remoteRequests"].as_u64() > Some(0),
        "{performance}"
    );
    assert!(
        performance["remoteBytes"].as_u64() > Some(0),
        "{performance}"
    );
    assert!(
        performance.get("remoteRetries").is_some() && performance.get("remoteReadWaitMs").is_some()
    );
    assert!(local["performance"].get("remoteBytes").is_none());
    assert!(!remote.to_string().contains(SECRET));
}

#[test]
fn conform_fetches_a_fraction_of_a_long_source() {
    let bytes = wav(300);
    let total = bytes.len();
    let (server, _) = serving(bytes);
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let conformed = conform(
        &project,
        &json!({"tone": server.url(&format!("/tone.wav?{SECRET}"))}),
        "skip",
    )
    .expect("conform");
    let tone = tone_entry(&conformed);
    assert_eq!(tone["original"]["state"], "online", "{tone}");
    assert_eq!(
        tone["original"]["fingerprint"]["byte_length"],
        json!(total),
        "{tone}"
    );
    let fetched = server.served_bytes();
    assert!(fetched < total / 4, "fetched {fetched} of {total} bytes");
}

#[test]
#[cfg(feature = "extensions")]
fn a_large_remote_provider_source_is_refused_from_the_length_its_probe_stated() {
    const LENGTH: u64 = 600 << 20;
    let mut downloaded = Vec::new();
    for (format, kind) in [
        ("svg", "image"),
        ("animated_image", "video"),
        ("exr", "image"),
    ] {
        let origin = HttpsServer::start(move |request| {
            let (first, last) = request
                .header("range")
                .and_then(|range| range.strip_prefix("bytes=")?.split_once('-'))
                .and_then(|(first, last)| {
                    Some((first.parse::<u64>().ok()?, last.parse::<u64>().ok()?))
                })
                .unwrap_or((0, 0));
            let last = last.min(LENGTH - 1);
            TestResponse {
                status: 206,
                headers: vec![
                    (
                        "Content-Range".into(),
                        format!("bytes {first}-{last}/{LENGTH}"),
                    ),
                    ("ETag".into(), "\"v1\"".into()),
                ],
                body: vec![0; usize::try_from(last + 1 - first).expect("a range")],
            }
        });
        crate::media_fetch::trust_test_root(origin.root());
        let _policy = listing(&[&origin], PrivateAddresses::Allow);
        let project = json!({
            "schema_version": 1, "id": "p", "name": "p",
            "settings": {"width": 64, "height": 48, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "sources": [{"id": "s", "locator": "asset://s", "kind": kind, "provider": {"format": format}}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                {"id": "c", "source_id": "s",
                 "timeline_range": {"start": 0, "end": 24_000},
                 "source_range": {"start": 0, "end": 24_000}}
            ]}]}
        });
        let answer = conform(&project, &json!({"s": origin.url("/film.mp4")}), "skip")
            .expect("a conform answer");
        let reason = &answer["catalog"]["assets"][0]["original"]["reason"];
        assert!(
            reason
                .as_str()
                .is_some_and(|reason| reason.contains(&format!("{LENGTH} bytes, more than the"))),
            "{format}: {reason}"
        );
        let fetched = origin.served_bytes();
        if fetched > 64 << 20 {
            downloaded.push(format!("{format}: {fetched} bytes"));
        }
    }
    assert!(downloaded.is_empty(), "fetched whole: {downloaded:?}");
}

#[test]
fn a_url_is_refused_under_the_default_policy_before_any_connection() {
    let (server, _) = serving(wav(1));
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let error = conform(&project, &json!({"tone": server.url("/tone.wav")}), "skip")
        .expect_err("no origin is listed by default");
    assert_eq!(error.code, "MEDIA_REFUSED");
    assert_eq!(
        error.details.as_ref().expect("details")["policy"],
        "origins"
    );
    assert_eq!(server.connections(), 0);
}

#[test]
fn a_redirect_to_an_unlisted_origin_is_refused_before_it_is_contacted() {
    let (elsewhere, _) = serving(wav(1));
    let target = elsewhere.url(&format!("/tone.wav?{SECRET}"));
    let listed = HttpsServer::start(move |_: &TestRequest| {
        TestResponse::status(302).header("Location", &target)
    });
    crate::media_fetch::trust_test_root(listed.root());
    let _policy = listing(&[&listed], PrivateAddresses::Allow);
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let error = conform(&project, &json!({"tone": listed.url("/tone.wav")}), "skip")
        .expect_err("the redirect leaves the listed origins");
    assert_eq!(error.code, "MEDIA_REFUSED", "{}", error.message);
    let details = error.details.as_ref().expect("details");
    assert_eq!(details["policy"], "redirect");
    assert_eq!(details["source"], "tone");
    assert_eq!(elsewhere.connections(), 0);
    assert!(!error.message.contains(SECRET), "{}", error.message);
}

#[test]
fn a_redirect_target_with_letters_or_a_space_is_followed_escaped() {
    let picture =
        Arc::new(std::fs::read(corpus("cross_topology_parity.png")).expect("the picture"));
    for (target, asked) in [
        (
            "/ok/a.png?n=\u{d55c}\u{ae00}\u{be44}",
            "/ok/a.png?n=%ED%95%9C%EA%B8%80%EB%B9%84",
        ),
        ("/ok/a b.png", "/ok/a%20b.png"),
        ("/ok/a%2Fb.png?n=%20", "/ok/a%2Fb.png?n=%20"),
        ("/ok/a.png?n=[1]&m=x:y", "/ok/a.png?n=[1]&m=x:y"),
    ] {
        let answer = ranges(
            Arc::clone(&picture),
            Arc::new(Mutex::new("\"v1\"".to_owned())),
        );
        let server = HttpsServer::start(move |request: &TestRequest| {
            if request.path.starts_with("/ok") {
                answer(request)
            } else {
                TestResponse::status(302).header("Location", target)
            }
        });
        crate::media_fetch::trust_test_root(server.root());
        let _policy = listing(&[&server], PrivateAddresses::Allow);
        let (project, assets) = pictures_project(&[("picture", &server.url("/a.png"))]);
        let conformed = conform(&project, &assets, "skip")
            .unwrap_or_else(|error| panic!("{target}: {}", error.message));
        assert_eq!(
            conformed["catalog"]["assets"][0]["original"]["state"], "online",
            "{target}"
        );
        assert_eq!(server.requests()[1].path, asked);
    }
}

#[test]
fn a_redirect_to_a_host_with_raw_letters_says_so() {
    let server = HttpsServer::start(|_: &TestRequest| {
        TestResponse::status(302).header(
            "Location",
            "https://\u{d55c}.example/a.png?signature=secret",
        )
    });
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let (project, assets) = pictures_project(&[("picture", &server.url("/a.png"))]);
    let error = conform(&project, &assets, "skip").expect_err("no such host is asked for");
    assert_eq!(error.code, "MEDIA_REJECTED", "{}", error.message);
    assert!(error.message.contains("host"), "{}", error.message);
    assert!(!error.message.contains(SECRET), "{}", error.message);
}

#[test]
fn a_loopback_address_is_refused_unless_private_addresses_are_allowed() {
    let (server, _) = serving(wav(1));
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let url = server.url("/tone.wav");
    let origin = server.origin();
    for host in ["127.0.0.1", "localhost"] {
        let named = |url: &str| url.replace("127.0.0.1", host);
        let _policy = crate::media_policy::set_for_test(MediaPolicy {
            origins: MediaOrigins::List(vec![
                crate::origin::Origin::of_url(&named(&origin)).expect("origin"),
            ]),
            private_addresses: PrivateAddresses::Refuse,
        });
        let error = conform(&project, &json!({"tone": named(&url)}), "skip")
            .expect_err("a loopback address");
        assert_eq!(error.code, "MEDIA_REFUSED", "{}", error.message);
        assert_eq!(
            error.details.as_ref().expect("details")["policy"],
            "address"
        );
        assert!(
            error.message.contains("--media-private-addresses allow"),
            "{}",
            error.message
        );
        assert_eq!(server.connections(), 0, "{host}");
    }
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let conformed = conform(&project, &json!({"tone": &url}), "skip").expect("allowed");
    assert_eq!(tone_entry(&conformed)["original"]["state"], "online");
}

#[test]
fn a_404_at_the_probe_conforms_offline_with_the_shown_url() {
    let server = HttpsServer::start(|_: &TestRequest| TestResponse::status(404));
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let conformed = conform(
        &project,
        &json!({"tone": server.url(&format!("/tone.wav?{SECRET}#t=1"))}),
        "skip",
    )
    .expect("an offline source is a conform answer");
    let tone = tone_entry(&conformed);
    assert_eq!(tone["original"]["state"], "offline", "{tone}");
    assert_eq!(tone["original"]["path"], server.url("/tone.wav"));
    assert_eq!(
        server.requests()[0].path,
        format!("/tone.wav?{SECRET}"),
        "the query is sent, the fragment is not"
    );
    assert!(!conformed.to_string().contains(SECRET));
}

#[test]
fn no_message_or_diagnostic_carries_the_query() {
    let rejecting = HttpsServer::start(|_: &TestRequest| TestResponse::status(403));
    crate::media_fetch::trust_test_root(rejecting.root());
    let untrusted = HttpsServer::start(|_: &TestRequest| TestResponse::status(403));
    let _policy = listing(&[&rejecting, &untrusted], PrivateAddresses::Allow);
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let refused = |server: &HttpsServer| {
        conform(
            &project,
            &json!({"tone": server.url(&format!("/tone.wav?{SECRET}"))}),
            "skip",
        )
        .expect_err("refused")
    };
    let rejected = refused(&rejecting);
    assert_eq!(rejected.code, "MEDIA_REJECTED");
    assert!(
        rejected.message.contains("signed URL"),
        "{}",
        rejected.message
    );
    let tls = refused(&untrusted);
    assert_eq!(tls.code, "MEDIA_TLS_FAILED", "{}", tls.message);
    assert_eq!(untrusted.requests().len(), 0, "nothing was asked of it");
    for error in [&rejected, &tls] {
        let answered = serde_json::to_string(error).expect("json");
        assert!(!answered.contains(SECRET), "{answered}");
        assert_eq!(
            error.details.as_ref().expect("details")["url"],
            json!(format!(
                "{}/tone.wav",
                if error.code == "MEDIA_TLS_FAILED" {
                    untrusted.origin()
                } else {
                    rejecting.origin()
                }
            ))
        );
    }
}

#[test]
fn verify_hashes_a_remote_original_and_skip_does_not() {
    let bytes = wav(120);
    let total = bytes.len();
    let digest = crate::assets::hex(&<sha2::Sha256 as sha2::Digest>::digest(&bytes));
    let (server, _) = serving(bytes);
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let mut project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    project["sources"][1]["fingerprint"] = json!({"content_sha256": digest});
    let url = server.url(&format!("/tone.wav?{SECRET}"));
    let skipped = conform(&project, &json!({"tone": &url}), "skip").expect("skip");
    let fingerprint = &tone_entry(&skipped)["original"]["fingerprint"];
    assert!(fingerprint.get("content_sha256").is_none(), "{fingerprint}");
    let before = server.served_bytes();
    assert!(before < total, "skip reads a part");
    let verified = conform(&project, &json!({"tone": &url}), "verify").expect("verify");
    let fingerprint = &tone_entry(&verified)["original"]["fingerprint"];
    assert_eq!(
        fingerprint["content_sha256"],
        json!(digest),
        "{fingerprint}"
    );
    assert!(
        server.served_bytes() - before >= total,
        "verify reads the whole object"
    );
}

fn run_alone(test: &str) {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            &format!("tests::remote_media::{test}"),
            "--ignored",
            "--test-threads=1",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn tone_refused_once_told() -> (HttpsServer, Arc<std::sync::atomic::AtomicBool>) {
    let refusing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answer = ranges(
        Arc::new(wav(120)),
        Arc::new(Mutex::new("\"v1\"".to_owned())),
    );
    let expired = Arc::clone(&refusing);
    let server = HttpsServer::start(move |request: &TestRequest| {
        if expired.load(std::sync::atomic::Ordering::Acquire) {
            TestResponse::status(403)
        } else {
            answer(request)
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    (server, refusing)
}

fn tone_project(seconds: i64) -> Value {
    let end = seconds * alpha2_time::TICKS_PER_SECOND;
    json!({
        "schema_version": 1, "id": "tone", "name": "Tone",
        "settings": { "width": 64, "height": 48, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "tone", "locator": "fixture://tone", "kind": "audio" }],
        "timeline": { "tracks": [{ "id": "a", "name": "A", "kind": "audio", "clips": [{
            "id": "c", "source_id": "tone",
            "timeline_range": { "start": 0, "end": end }, "source_range": { "start": 0, "end": end }
        }] }] }
    })
}

fn tone_extract(id: &str, url: &str) -> Value {
    json!({
        "protocolVersion": 2, "requestId": id, "operation": "extract",
        "project": tone_project(120), "assets": { "tone": url },
        "remoteContentHash": "skip",
        "descriptor": alpha2_engine::extract::fixtures::digest_descriptor(
            alpha2_engine::extract::fixtures::audio_input(48_000),
        ),
        "request": {
            "extractor": "alpha2.test.digest", "version": 1,
            "input": { "from": "source", "source_id": "tone",
                       "range": { "start": 0, "end": 120 * alpha2_time::TICKS_PER_SECOND } },
            "outputs": { "digest": "levels" }
        }
    })
}

#[test]
fn an_export_names_the_status_of_a_source_refused_while_it_runs() {
    let (server, refusing) = tone_refused_once_told();
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let directory = scratch_directory("remote-export-refused");
    let line = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "refused-export",
        "project": tone_project(120), "assets": { "tone": server.url("/tone.wav") },
        "remoteContentHash": "skip",
        "startTicks": 0, "endTicks": 120 * alpha2_time::TICKS_PER_SECOND,
        "frameRate": { "num": 30, "den": 1 }, "includeVideo": false,
        "output": directory.join("tone.wav"),
    });
    let Request::Export(request) = parse_request(&line.to_string()).expect("export") else {
        unreachable!("an export line parses as an export");
    };
    let _request = crate::termination::terminations().begin_request("refused-export");
    let answer = crate::audio_export::handle(&request, VideoDecodePolicy::Software, &mut |_| {
        refusing.store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    });
    let error = answer.expect_err("a refused source");
    assert_eq!(error.code, "MEDIA_REJECTED", "{}", error.message);
    assert_eq!(error.details.expect("details")["status"], 403);
}

#[test]
fn an_extraction_names_the_status_of_a_source_refused_while_it_runs() {
    in_own_process(|| {
        let (server, refusing) = tone_refused_once_told();
        let _policy = listing(&[&server], PrivateAddresses::Allow);
        let request = tone_extract("refused-extract", &server.url("/tone.wav"));
        let mut host = Host::new_cpu(
            alpha2_render::CpuRenderer::new(1),
            std::collections::HashSet::new(),
            "test".to_owned(),
        );
        let answer =
            super::extract::extract_through_ack_routes(&mut host, &request, move |step, _| {
                if step["step"] == "audio" {
                    refusing.store(true, std::sync::atomic::Ordering::Release);
                }
            });
        let error = answer.expect_err("a refused source");
        assert_eq!(error.code, "MEDIA_REJECTED", "{}", error.message);
        let details = error.details.expect("details");
        assert_eq!(details["status"], 403);
        assert_eq!(details["source"], "tone");
    });
}

/// A cancel also stops every export of no known request, as the other tests in this process run
/// theirs, so this one runs in a child process.
#[test]
fn a_conform_reading_a_remote_source_is_cancelled() {
    run_alone("a_conform_reading_a_remote_source_is_cancelled_alone");
}

#[test]
#[ignore = "run by a_conform_reading_a_remote_source_is_cancelled in a process of its own"]
fn a_conform_reading_a_remote_source_is_cancelled_alone() {
    let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tone = Arc::new(wav(30));
    let etag = Arc::new(Mutex::new("\"v1\"".to_owned()));
    let answer = ranges(Arc::clone(&tone), etag);
    let held = Arc::clone(&released);
    let server = HttpsServer::start(move |request: &TestRequest| {
        let until = Instant::now() + Duration::from_secs(20);
        while !held.load(std::sync::atomic::Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        answer(request)
    });
    crate::media_fetch::trust_test_root(server.root());
    let origin = crate::origin::Origin::of_url(&server.origin()).expect("origin");
    let url = server.url("/tone.wav");
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let conforming = std::thread::spawn(move || {
        let _request = crate::termination::terminations().begin_request("remote-conform");
        let _policy = crate::media_policy::set_for_test(MediaPolicy {
            origins: MediaOrigins::List(vec![origin]),
            private_addresses: PrivateAddresses::Allow,
        });
        let started = Instant::now();
        (conform(&project, &json!({"tone": url}), "skip"), started)
    });
    let until = Instant::now() + Duration::from_secs(10);
    while server.requests().is_empty() {
        assert!(Instant::now() < until, "the probe never reached the server");
        std::thread::sleep(Duration::from_millis(5));
    }
    let cancelled = Instant::now();
    assert_eq!(
        crate::termination::terminations().cancel_request("remote-conform"),
        "running"
    );
    let (result, _) = conforming.join().expect("conform thread");
    released.store(true, std::sync::atomic::Ordering::Release);
    let error = result.expect_err("a cancelled conform");
    assert_eq!(error.code, "CANCELLED", "{}", error.message);
    assert!(cancelled.elapsed() < Duration::from_secs(2));
}

#[test]
fn only_a_known_signature_is_left_out_of_a_render_cache_key() {
    let _gpu = gpu_test_lock();
    let (server, _) = serving(std::fs::read(corpus("h264-bt709-copy.mp4")).expect("the file"));
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let directory = scratch_directory("remote-render-cache");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let aws = |signature: &str| {
        format!(
            "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=key&X-Amz-Date={signature}&X-Amz-Expires=60&X-Amz-SignedHeaders=host&X-Amz-Signature={signature}"
        )
    };
    let mut exports = 0;
    let mut cached = |query: &str| {
        exports += 1;
        let output = directory.join(format!("{exports}.mp4"));
        let url = server.url(&format!("/take.mp4?{query}"));
        let result = export(&mut host, &url, &output, Some(&cache)).expect("export");
        let count = |name: &str| result["renderCache"][name].as_u64().expect("a count");
        (
            count("hits"),
            count("writes"),
            std::fs::read(&output).expect("output"),
        )
    };
    let (hits, drawn, first) = cached(&aws("one"));
    assert!(hits == 0 && drawn > 0, "{hits} hits, {drawn} writes");
    let (hits, writes, second) = cached(&aws("two"));
    assert_eq!((hits, writes), (drawn, 0), "another signature");
    assert_eq!(first, second);
    for query in ["signature=one", "signature=two"] {
        let (hits, writes, _) = cached(query);
        assert_eq!((hits, writes), (0, drawn), "{query}");
    }
}

#[test]
fn objects_that_differ_in_the_query_alone_are_drawn_apart() {
    let _gpu = gpu_test_lock();
    let padded = |name: &str| {
        let mut bytes = std::fs::read(corpus(name)).expect("the file");
        bytes.resize(4_096, 0);
        let etag = Arc::new(Mutex::new("\"1\"".to_owned()));
        ranges(Arc::new(bytes), etag)
    };
    let (first, second) = (padded("bt601-full.mp4"), padded("cfr-bt709-limited.mp4"));
    let server = HttpsServer::start(move |request| {
        if request.path.ends_with("id=1") {
            first(request)
        } else {
            second(request)
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let directory = scratch_directory("remote-query");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let mut drawn = |id: u32, cache: Option<&Path>| {
        let output = directory.join(format!("{id}-{}.mp4", cache.is_some()));
        let url = server.url(&format!("/take.mp4?id={id}"));
        export(&mut host, &url, &output, cache).expect("export");
        std::fs::read(&output).expect("output")
    };
    let first = drawn(1, Some(&cache));
    let expected = drawn(2, None);
    assert_ne!(first, expected);
    assert_eq!(drawn(2, Some(&cache)), expected);
}

#[test]
fn a_busy_server_is_media_busy_with_its_delay() {
    let server =
        HttpsServer::start(|_: &TestRequest| TestResponse::status(429).header("Retry-After", "45"));
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    let error = conform(&project, &json!({"tone": server.url("/tone.wav")}), "skip")
        .expect_err("a long Retry-After is busy");
    assert_eq!(error.code, "MEDIA_BUSY", "{}", error.message);
    let details = error.details.as_ref().expect("details");
    assert_eq!(details["retryAfterMs"], 45_000);
    assert_eq!(details["status"], 429);
    assert_eq!(details["source"], "tone");
    assert_eq!(server.requests().len(), 1, "not tried again");
}

#[test]
fn shared_transport_refuses_301_to_disallowed_origin_on_repeated_reads() {
    use alpha2_host_media::remote::{
        RangeRequest, RangeTransport, RefusalPolicy, TransportFailure,
    };

    let (elsewhere, _) = serving(wav(1));
    let target = elsewhere.url(&format!("/tone.wav?{SECRET}"));
    let listed = HttpsServer::start(move |_: &TestRequest| {
        TestResponse::status(301).header("Location", &target)
    });
    crate::media_fetch::trust_test_root(listed.root());
    let policy = MediaPolicy {
        origins: MediaOrigins::List(vec![
            crate::origin::Origin::of_url(&listed.origin()).expect("origin"),
        ]),
        private_addresses: PrivateAddresses::Allow,
    };
    let transport = Arc::new(crate::media_fetch::MediaTransport::new(policy));
    let request = RangeRequest {
        url: listed.url("/tone.wav"),
        first: 0,
        last: 15,
        precondition: None,
    };
    for attempt in 1..=2 {
        let Err(error) = transport.get(&request) else {
            panic!("attempt {attempt} must refuse 301 to unlisted origin");
        };
        assert!(
            matches!(
                error,
                TransportFailure::Refused {
                    policy: RefusalPolicy::Redirect,
                    ref message,
                } if !message.contains(SECRET)
            ),
            "attempt {attempt}: {error:?}"
        );
        assert_eq!(elsewhere.connections(), 0);
    }
}

fn read_whole(server: &HttpsServer, path: &str) -> (u64, usize, usize) {
    let policy = MediaPolicy {
        origins: MediaOrigins::List(vec![
            crate::origin::Origin::of_url(&server.origin()).expect("origin"),
        ]),
        private_addresses: PrivateAddresses::Allow,
    };
    let cancel = crate::termination::export_cancel();
    let session = alpha2_host_media::remote::RemoteSession::new(
        Arc::new(crate::media_fetch::MediaTransport::new(policy)),
        (*cancel).clone(),
        alpha2_host_media::remote::DEFAULT_CACHE_BYTES,
    );
    let object = session.open(&server.url(path)).expect("the object opens");
    let mut reader = object.reader();
    let (mut total, mut chunk) = (0, vec![0; 64 * 1024]);
    loop {
        match std::io::Read::read(&mut reader, &mut chunk).expect("a read") {
            0 => break,
            read => total += read as u64,
        }
    }
    (total, server.requests().len(), server.connections())
}

fn assert_connections_are_shared((total, requests, connections): (u64, usize, usize)) {
    assert_eq!(total, 64 << 20);
    assert!(requests > 8, "{requests} requests");
    assert!(
        connections <= 4,
        "{requests} requests opened {connections} connections"
    );
}

#[test]
fn the_ranges_of_one_source_share_connections() {
    let (server, _) = serving(vec![7; 64 << 20]);
    assert_connections_are_shared(read_whole(&server, "/take.mp4"));
}

fn read_whole_redirected(body: &'static [u8]) -> (u64, usize, usize) {
    let etag = Arc::new(Mutex::new("\"v1\"".to_owned()));
    let answer = ranges(Arc::new(vec![7; 64 << 20]), etag);
    let server = HttpsServer::start(move |request: &TestRequest| {
        if request.path == "/take.mp4" {
            TestResponse {
                body: body.to_vec(),
                ..TestResponse::status(302).header("Location", "/stored.mp4")
            }
        } else {
            answer(request)
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    read_whole(&server, "/take.mp4")
}

#[test]
fn ranges_behind_an_empty_redirect_share_connections() {
    assert_connections_are_shared(read_whole_redirected(b""));
}

#[test]
fn ranges_behind_a_redirect_with_a_page_share_connections() {
    assert_connections_are_shared(read_whole_redirected(b"<html><body>Moved</body></html>"));
}

#[test]
fn a_copy_of_a_url_answers_with_the_servers_refusal_as_a_render_does() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("remote-copy");
    let end = 2 * alpha2_time::TICKS_PER_SECOND;
    let project = json!({
        "schema_version": 1, "id": "copy", "name": "Copy",
        "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
        "sources": [{"id": "source", "locator": "fixture://video", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
            "id": "clip", "source_id": "source",
            "timeline_range": {"start": 0, "end": end},
            "source_range": {"start": 0, "end": end}
        }]}]}
    });
    let export = |asset: &str, strategy: &str, output: &str| {
        let codec = if strategy == "render" {
            "mpeg4-part2"
        } else {
            "h264"
        };
        let request = json!({
            "protocolVersion": 2, "operation": "export", "requestId": "remote-copy",
            "project": project,
            "assets": {"source": asset},
            "startTicks": 0, "endTicks": end,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": codec,
            "strategy": strategy,
            "memory": {"remoteCacheBytes": 4 << 20},
            "output": directory.join(output)
        });
        create_gpu_test_host(VideoDecodePolicy::Software)
            .expect("host")
            .handle(parse_request(&request.to_string())?, &mut |_| Ok(()))
    };
    let file = std::fs::read(corpus("h264-bt709-copy.mp4")).expect("the file");
    let bytes = with_a_gap_before_every_picture(file, 1 << 20);

    let asked = Arc::new(AtomicUsize::new(0));
    let refused_from = Arc::new(AtomicUsize::new(usize::MAX));
    let serve = ranges(Arc::new(bytes), Arc::new(Mutex::new("\"v1\"".to_owned())));
    let server = HttpsServer::start({
        let (asked, refused_from) = (Arc::clone(&asked), Arc::clone(&refused_from));
        move |request: &TestRequest| {
            if asked.fetch_add(1, Ordering::AcqRel) >= refused_from.load(Ordering::Acquire) {
                TestResponse::status(403)
            } else {
                serve(request)
            }
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let url = server.url("/source.mp4");

    let copied = export(&url, "require-copy", "copied.mp4").expect("the URL is copied");
    assert_eq!(copied["strategy"], "copy", "{copied}");
    let copy_starts = server
        .requests()
        .iter()
        .rposition(|request| {
            request
                .header("range")
                .is_some_and(|range| range.starts_with("bytes=0-"))
        })
        .expect("the copy opens the file again");
    let answers = [
        ("render", copy_starts - 2),
        ("require-copy", copy_starts - 2),
        ("prefer-copy", copy_starts - 2),
        ("require-copy", copy_starts + 2),
    ]
    .map(|(strategy, from)| {
        asked.store(0, Ordering::Release);
        refused_from.store(from, Ordering::Release);
        let error = export(&url, strategy, "refused.mp4").expect_err("a refused read");
        (strategy, from, error)
    });
    std::fs::remove_dir_all(&directory).ok();
    for (strategy, from, error) in answers {
        let answer = format!("{strategy}, 403 from request {from}: {error:?}");
        assert_eq!(error.code, "MEDIA_REJECTED", "{answer}");
        let failure = error.failure.as_ref().expect("a failure report");
        assert_eq!(failure["phase"], "decode", "{answer}");
    }
}

fn picture_and_tone_project(tone_start: i64) -> Value {
    let second = alpha2_time::TICKS_PER_SECOND;
    json!({
        "schema_version": 1, "id": "copy", "name": "Copy",
        "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
        "sources": [
            {"id": "video", "locator": "fixture://video", "kind": "video"},
            {"id": "tone", "locator": "fixture://tone", "kind": "audio"}
        ],
        "timeline": {"tracks": [
            {"id": "v", "name": "V", "kind": "video", "clips": [{
                "id": "clip", "source_id": "video",
                "timeline_range": {"start": 0, "end": 2 * second},
                "source_range": {"start": 0, "end": 2 * second}
            }]},
            {"id": "a", "name": "A", "kind": "audio", "clips": [{
                "id": "sound", "source_id": "tone",
                "timeline_range": {"start": 0, "end": 2 * second},
                "source_range": {"start": tone_start, "end": tone_start + 2 * second}
            }]}
        ]}
    })
}

#[test]
fn a_mixed_copy_whose_sound_cannot_be_read_fails_in_the_decode_phase() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("remote-mixed-copy");
    let second = alpha2_time::TICKS_PER_SECOND;
    let sounding = 100 * 48_000 * 4;
    let serve = ranges(
        Arc::new(wav(200)),
        Arc::new(Mutex::new("\"v1\"".to_owned())),
    );
    let server = HttpsServer::start(move |request: &TestRequest| {
        if asked_bytes(request).is_some_and(|asked| asked.contains(&(sounding + 1_000))) {
            TestResponse::status(403)
        } else {
            serve(request)
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "mixed-copy",
        "project": picture_and_tone_project(100 * second),
        "assets": {"video": corpus("h264-bt709-copy.mp4"), "tone": server.url("/tone.wav")},
        "startTicks": 0, "endTicks": 2 * second,
        "frameRate": {"num": 30, "den": 1},
        "videoCodec": "h264",
        "strategy": "require-copy",
        "output": directory.join("mixed.mp4")
    });
    let error = create_gpu_test_host(VideoDecodePolicy::Software)
        .expect("host")
        .handle(
            parse_request(&request.to_string()).expect("a request"),
            &mut |_| Ok(()),
        )
        .expect_err("the sound is refused");
    std::fs::remove_dir_all(&directory).ok();
    assert_eq!(error.code, "MEDIA_REJECTED", "{error:?}");
    let failure = error.failure.as_ref().expect("a failure report");
    assert_eq!(failure["phase"], "decode", "{failure}");
    assert_eq!(
        failure["diagnostics"]["videoPipeline"], "packet-copy",
        "{failure}"
    );
}

const GAP: usize = 32 << 20;

fn with_gaps_before_and_after_the_last_pictures(bytes: Vec<u8>) -> (Vec<u8>, usize) {
    let (chunks, end) = picture_chunks(&bytes);
    let split = chunks[chunks.len() * 17 / 20];
    (with_gaps(bytes, &[split, end], GAP), split + GAP)
}

fn with_a_gap_before_every_picture(bytes: Vec<u8>, gap: usize) -> Vec<u8> {
    let (chunks, _) = picture_chunks(&bytes);
    with_gaps(bytes, &chunks, gap)
}

fn number_at(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes")) as usize
}

fn boxes_named(bytes: &[u8], name: &[u8]) -> Vec<usize> {
    bytes
        .windows(4)
        .enumerate()
        .filter(|(_, window)| *window == name)
        .map(|(at, _)| at)
        .collect()
}

fn picture_chunks(bytes: &[u8]) -> (Vec<usize>, usize) {
    let media = boxes_named(bytes, b"mdat")[0] - 4;
    let table = boxes_named(bytes, b"stco")[0];
    let chunks = (0..number_at(bytes, table + 8))
        .map(|entry| number_at(bytes, table + 12 + 4 * entry))
        .collect();
    (chunks, media + number_at(bytes, media))
}

fn with_gaps(mut bytes: Vec<u8>, places: &[usize], gap: usize) -> Vec<u8> {
    let write = |bytes: &mut Vec<u8>, at: usize, number: usize| {
        let number = u32::try_from(number).expect("fits");
        bytes[at..at + 4].copy_from_slice(&number.to_be_bytes());
    };
    let media = boxes_named(&bytes, b"mdat")[0] - 4;
    let size = number_at(&bytes, media) + places.len() * gap;
    for table in boxes_named(&bytes, b"stco") {
        for entry in 0..number_at(&bytes, table + 8) {
            let at = table + 12 + 4 * entry;
            let offset = number_at(&bytes, at);
            let before = places.partition_point(|place| *place <= offset);
            write(&mut bytes, at, offset + before * gap);
        }
    }
    write(&mut bytes, media, size);
    let mut spread = Vec::with_capacity(bytes.len() + places.len() * gap);
    let mut from = 0;
    for place in places {
        spread.extend_from_slice(&bytes[from..*place]);
        spread.resize(spread.len() + gap, 0);
        from = *place;
    }
    spread.extend_from_slice(&bytes[from..]);
    spread
}

fn ten_second_video(host: &mut Host, directory: &Path) -> Vec<u8> {
    let video = directory.join("long.mp4");
    std::fs::write(directory.join("tone.wav"), wav(10)).expect("tone");
    host.handle(
        parse_request(
            &json!({
                "protocolVersion": 2, "operation": "export", "requestId": "long",
                "project": image_and_tone_project(10 * alpha2_time::TICKS_PER_SECOND, 48_000),
                "assets": {"image": corpus("parity-image.png"), "tone": directory.join("tone.wav")},
                "startTicks": 0, "endTicks": 10 * alpha2_time::TICKS_PER_SECOND,
                "frameRate": {"num": 30, "den": 1}, "videoCodec": "mpeg4-part2", "output": video,
            })
            .to_string(),
        )
        .expect("a request"),
        &mut |_| Ok(()),
    )
    .expect("a ten second video");
    std::fs::read(video).expect("the file")
}

fn losing_the_byte_at(gone: usize, bytes: Vec<u8>) -> HttpsServer {
    let answer = ranges(Arc::new(bytes), Arc::new(Mutex::new("\"v1\"".to_owned())));
    let server = HttpsServer::start(move |request: &TestRequest| {
        if asked_bytes(request).is_none_or(|asked| asked.contains(&gone)) {
            TestResponse::status(404)
        } else {
            answer(request)
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    server
}

fn failed(host: &mut Host, request: &Value) -> HostError {
    host.handle(
        parse_request(&request.to_string()).expect("a request"),
        &mut |_| Ok(()),
    )
    .expect_err("a source that goes away")
}

fn failed_extraction(
    host: &mut Host,
    project: &Value,
    assets: &Value,
    (start, end): (i64, i64),
) -> HostError {
    use alpha2_engine::extract::{VideoFormat, fixtures};
    let descriptor = fixtures::digest_descriptor(fixtures::video_input(VideoFormat::Luma8, 960));
    let request = json!({
        "protocolVersion": 2, "requestId": "gone-extract", "operation": "extract",
        "project": project, "assets": assets, "descriptor": descriptor,
        "request": {
            "extractor": "alpha2.test.digest", "version": 1,
            "input": {
                "from": "source", "source_id": "video-source",
                "range": {"start": start, "end": end}, "size": 64
            },
            "outputs": {"digest": "frames"}
        }
    });
    super::extract::extract_through_ack_routes(host, &request, |_, _| ())
        .expect_err("a source that goes away")
}

#[test]
fn a_source_that_goes_away_is_named_wherever_its_reading_stops() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("remote-gone");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let short = std::fs::read(corpus("h264-bt709-copy.mp4")).expect("the file");
    let long = ten_second_video(&mut host, &directory);
    let mut unnamed = Vec::new();
    for (length, bytes, start) in [("short", short, 120_000), ("long", long, 960_000)] {
        let (video, gone) = with_gaps_before_and_after_the_last_pictures(bytes);
        let server = losing_the_byte_at(gone, video);
        let _policy = listing(&[&server], PrivateAddresses::Allow);
        let assets = json!({"video-source": server.url(&format!("/video.mp4?{SECRET}"))});
        let mut project = video_project();
        project["timeline"]["tracks"][0]["clips"][0]["source_range"] =
            json!({"start": start, "end": start + 120_000});
        let conformed = conform(&project, &assets, "skip");
        assert_eq!(conformed.is_ok(), length == "long", "{conformed:?}");
        let export = json!({
            "protocolVersion": 2, "operation": "export", "requestId": "export",
            "project": project, "assets": assets,
            "startTicks": 0, "endTicks": 120_000, "frameRate": {"num": 30, "den": 1},
            "includeAudio": false, "videoCodec": "mpeg4-part2",
            "output": directory.join(format!("{length}-out.mp4")),
        });
        let still = json!({
            "protocolVersion": 2, "operation": "still", "requestId": "still",
            "project": project, "assets": assets, "stills": [{"time": 80_000}],
        });
        let errors = conformed
            .err()
            .into_iter()
            .map(|error| ("conform", error))
            .chain([
                ("export", failed(&mut host, &export)),
                ("still", failed(&mut host, &still)),
            ]);
        for (operation, error) in errors {
            let named = error
                .details
                .as_ref()
                .is_some_and(|details| details["source"] == "video-source");
            if error.code != "MEDIA_CHANGED" || !named {
                unnamed.push((length, operation, error.code, error.message));
            }
        }
    }
    assert!(unnamed.is_empty(), "no details.source: {unnamed:#?}");
}

#[test]
fn an_extraction_whose_source_goes_away_names_it() {
    run_alone("an_extraction_whose_source_goes_away_names_it_alone");
}

#[test]
#[ignore = "run by an_extraction_whose_source_goes_away_names_it in a process of its own"]
fn an_extraction_whose_source_goes_away_names_it_alone() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("remote-gone-extract");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let long = ten_second_video(&mut host, &directory);
    let (video, gone) = with_gaps_before_and_after_the_last_pictures(long);
    let server = losing_the_byte_at(gone, video);
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let assets = json!({"video-source": server.url(&format!("/video.mp4?{SECRET}"))});
    let error = failed_extraction(&mut host, &video_project(), &assets, (960_000, 1_080_000));
    assert_eq!(error.code, "MEDIA_CHANGED", "{}", error.message);
    let details = error.details.expect("details");
    assert_eq!(details["source"], "video-source", "{details}");
}

#[test]
fn conform_names_the_source_that_failed_among_two_of_one_path() {
    let file = std::fs::read(corpus("h264-bt709-copy.mp4")).expect("the file");
    let (video, gone) = with_gaps_before_and_after_the_last_pictures(file);
    let answer = ranges(Arc::new(video), Arc::new(Mutex::new("\"v1\"".to_owned())));
    let server = HttpsServer::start(move |request: &TestRequest| {
        let second = request.path.ends_with("part=second");
        if second && asked_bytes(request).is_none_or(|asked| asked.contains(&gone)) {
            TestResponse::status(404)
        } else {
            answer(request)
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let mut project = video_project();
    let second = json!({"id": "z-second", "locator": "fixture://second", "kind": "video"});
    project["sources"]
        .as_array_mut()
        .expect("sources")
        .push(second);
    let mut track = project["timeline"]["tracks"][0].clone();
    track["id"] = json!("second");
    track["clips"][0]["id"] = json!("second-clip");
    track["clips"][0]["source_id"] = json!("z-second");
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(track);
    let assets = json!({
        "video-source": server.url("/video.mp4?part=first"),
        "z-second": server.url("/video.mp4?part=second"),
    });
    let error = conform(&project, &assets, "skip").expect_err("the second source goes away");
    assert_eq!(error.code, "MEDIA_CHANGED", "{}", error.message);
    let details = error.details.expect("details");
    assert_eq!(details["source"], "z-second", "{details}");
}

#[test]
fn every_export_path_reports_its_remote_reads() {
    const COUNTERS: [&str; 4] = [
        "remoteBytes",
        "remoteRequests",
        "remoteRetries",
        "remoteReadWaitMs",
    ];
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("remote-counters");
    let file = corpus("h264-bt709-copy.mp4");
    std::fs::write(directory.join("tone.wav"), wav(4)).expect("tone");
    let (video, _) = serving(std::fs::read(&file).expect("the file"));
    let (tone, _) = serving(wav(4));
    let _policy = listing(&[&video, &tone], PrivateAddresses::Allow);
    let remote = json!({"video": video.url("/video.mp4"), "tone": tone.url("/tone.wav")});
    let local = json!({"video": file, "tone": directory.join("tone.wav")});
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let h264 = host.capability_report().encode["h264"]["status"].clone();
    let rendered = if h264 == "unavailable" {
        "mpeg4-part2"
    } else {
        "h264"
    };
    for (path, fields, width, output) in [
        (
            "default",
            json!({"videoCodec": rendered}),
            320,
            "default.mp4",
        ),
        (
            "readback",
            json!({"inputPolicy": "cpu-readback", "videoCodec": "mpeg4-part2"}),
            320,
            "readback.mp4",
        ),
        (
            "copy",
            json!({"strategy": "require-copy", "videoCodec": "h264"}),
            128,
            "copy.mp4",
        ),
        ("audio", json!({"includeVideo": false}), 320, "audio.wav"),
    ] {
        for (assets, is_remote) in [(&remote, true), (&local, false)] {
            let mut project = picture_and_tone_project(0);
            project["settings"]["width"] = json!(width);
            project["settings"]["height"] = json!(width * 3 / 4);
            let mut request = json!({
                "protocolVersion": 2, "operation": "export", "requestId": path,
                "project": project, "assets": assets,
                "startTicks": 0, "endTicks": 2 * alpha2_time::TICKS_PER_SECOND,
                "frameRate": {"num": 30, "den": 1},
                "overwrite": true,
                "output": directory.join(output),
            });
            for (name, value) in fields.as_object().expect("fields") {
                request[name] = value.clone();
            }
            let exported = match parse_request(&request.to_string()).expect("a request") {
                crate::protocol::Request::Export(request) if path == "audio" => {
                    crate::audio_export::handle(&request, VideoDecodePolicy::Software, &mut |_| {
                        Ok(())
                    })
                }
                request => host.handle(request, &mut |_| Ok(())),
            };
            let result = exported.unwrap_or_else(|error| panic!("{path}: {error:?}"));
            let performance = &result["performance"];
            for counter in COUNTERS {
                assert_eq!(
                    performance.get(counter).is_some(),
                    is_remote,
                    "{path}: {counter} in {performance}"
                );
            }
            assert!(
                !is_remote || performance["remoteBytes"].as_u64() > Some(0),
                "{path}: {performance}"
            );
        }
    }
}

fn pictures_project(sources: &[(&str, &str)]) -> (Value, Value) {
    let second = alpha2_time::TICKS_PER_SECOND;
    let mut project = image_and_tone_project(second, 48_000);
    project["sources"] = sources
        .iter()
        .map(|(id, _)| json!({"id": id, "locator": format!("fixture://{id}"), "kind": "image"}))
        .collect();
    let clips = sources
        .iter()
        .zip(0_i64..)
        .map(|((id, _), at)| {
            json!({"id": format!("clip-{id}"), "source_id": id,
                "timeline_range": {"start": at * second, "end": (at + 1) * second},
                "source_range": {"start": 0, "end": second}})
        })
        .collect::<Vec<_>>();
    project["timeline"]["tracks"] =
        json!([{"id": "video", "name": "Video", "kind": "video", "clips": clips}]);
    let assets = sources
        .iter()
        .map(|(id, url)| ((*id).to_owned(), json!(url)))
        .collect::<serde_json::Map<_, _>>();
    (project, Value::Object(assets))
}

#[derive(Default)]
struct Gate {
    open: Mutex<(usize, usize)>,
    changed: std::sync::Condvar,
}

impl Gate {
    fn hold_until_open(&self, wanted: usize) {
        let mut counts = self.open.lock().expect("counts");
        counts.0 += 1;
        counts.1 = counts.1.max(counts.0);
        self.changed.notify_all();
        let (mut counts, _) = self
            .changed
            .wait_timeout_while(counts, std::time::Duration::from_secs(10), |counts| {
                counts.1 < wanted
            })
            .expect("counts");
        counts.0 -= 1;
    }

    fn most_open(&self) -> usize {
        self.open.lock().expect("counts").1
    }
}

#[test]
fn the_sources_of_a_request_are_probed_eight_at_a_time() {
    let picture = std::fs::read(corpus("cross_topology_parity.png")).expect("the picture");
    let gate = Arc::new(Gate::default());
    let held = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let answer = ranges(Arc::new(picture), Arc::new(Mutex::new("\"v1\"".to_owned())));
    let server = {
        let (gate, held) = (Arc::clone(&gate), Arc::clone(&held));
        HttpsServer::start(move |request: &TestRequest| {
            if held.load(std::sync::atomic::Ordering::Acquire) {
                gate.hold_until_open(8);
            }
            answer(request)
        })
    };
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let named = (0..12)
        .map(|at| (format!("picture-{at}"), server.url(&format!("/{at}.png"))))
        .collect::<Vec<_>>();
    let named = named
        .iter()
        .map(|(id, url)| (id.as_str(), url.as_str()))
        .collect::<Vec<_>>();
    let (project, assets) = pictures_project(&named);
    let together = conform(&project, &assets, "skip").expect("conform");
    assert_eq!(gate.most_open(), 8);
    let mut asked = server
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect::<Vec<_>>();
    asked.sort();
    let mut once = (0..12).map(|at| format!("/{at}.png")).collect::<Vec<_>>();
    once.sort();
    assert_eq!(asked, once);
    held.store(false, std::sync::atomic::Ordering::Release);
    assert_eq!(
        conform(&project, &assets, "skip").expect("conform"),
        together
    );
}

#[test]
fn of_two_sources_that_fail_the_first_in_the_project_is_named() {
    let (answered, waiting) = std::sync::mpsc::channel();
    let (answered, waiting) = (Mutex::new(answered), Mutex::new(waiting));
    let server = HttpsServer::start(move |request: &TestRequest| {
        if request.path.starts_with("/first") {
            let _ = waiting
                .lock()
                .expect("waiting")
                .recv_timeout(std::time::Duration::from_secs(10));
        } else {
            let _ = answered.lock().expect("answered").send(());
        }
        TestResponse::status(403)
    });
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let (project, assets) = pictures_project(&[
        ("z-first", &server.url("/first.png")),
        ("a-second", &server.url("/second.png")),
    ]);
    for _ in 0..10 {
        let error = conform(&project, &assets, "skip").expect_err("both are refused");
        assert_eq!(error.code, "MEDIA_REJECTED", "{}", error.message);
        assert_eq!(error.details.expect("details")["source"], "z-first");
    }
}

#[test]
fn a_missing_object_two_sources_name_is_asked_for_once() {
    let server = HttpsServer::start(|_: &TestRequest| TestResponse::status(404));
    crate::media_fetch::trust_test_root(server.root());
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let url = server.url("/gone.png");
    let (project, assets) = pictures_project(&[("one", &url), ("two", &url)]);
    let conformed = conform(&project, &assets, "skip").expect("conform");
    for asset in conformed["catalog"]["assets"].as_array().expect("assets") {
        assert_eq!(asset["original"]["state"], "offline", "{asset}");
    }
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn a_file_four_sources_name_is_hashed_once() {
    let bytes = wav(60);
    let total = bytes.len();
    let digest = crate::assets::hex(&<sha2::Sha256 as sha2::Digest>::digest(&bytes));
    let (server, _) = serving(bytes);
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let second = alpha2_time::TICKS_PER_SECOND;
    let mut project = image_and_tone_project(second, 48_000);
    let tones = ["tone-a", "tone-b", "tone-c", "tone-d"];
    let sources = tones.map(|id| {
        json!({"id": id, "locator": format!("fixture://{id}"), "kind": "audio",
            "fingerprint": {"content_sha256": digest}})
    });
    project["sources"] = json!(sources);
    let tracks = tones.map(|id| {
        json!({"id": format!("track-{id}"), "name": id, "kind": "audio", "clips": [{
            "id": format!("clip-{id}"), "source_id": id,
            "timeline_range": {"start": 0, "end": second},
            "source_range": {"start": 0, "end": second}}]})
    });
    project["timeline"]["tracks"] = json!(tracks);
    let url = server.url("/tone.wav");
    let directory = scratch_directory("remote-hash-once");
    let request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "hash-once",
        "project": project, "assets": tones.map(|id| (id, &url)).into_iter().collect::<HashMap<_, _>>(),
        "startTicks": 0, "endTicks": second, "frameRate": {"num": 30, "den": 1},
        "includeVideo": false,
        "remoteContentHash": "verify", "memory": {"remoteCacheBytes": 4 << 20},
        "output": directory.join("tones.wav"),
    });
    let Request::Export(request) = parse_request(&request.to_string()).expect("request") else {
        unreachable!("an export line parses as an export")
    };
    crate::audio_export::handle(&request, VideoDecodePolicy::Software, &mut |_| Ok(()))
        .expect("export");
    let read = server.served_bytes();
    assert!(
        (total..total * 2).contains(&read),
        "{read} bytes were served of a file of {total}"
    );
}

pub(super) fn a_minute_refusing_the_middle_of_the_second_id() -> HttpsServer {
    let bytes = wav(60);
    let refused = 2 << 20..bytes.len() - (2 << 20);
    let answer = ranges(Arc::new(bytes), Arc::new(Mutex::new("\"v1\"".to_owned())));
    let server = HttpsServer::start(move |request: &TestRequest| {
        let middle = asked_bytes(request)
            .is_some_and(|asked| *asked.end() >= refused.start && *asked.start() < refused.end);
        if middle && request.path.ends_with("id=2") {
            TestResponse::status(403)
        } else {
            answer(request)
        }
    });
    crate::media_fetch::trust_test_root(server.root());
    server
}

pub(super) fn assert_refusal_names(error: &HostError, source: &str, operation: &str) {
    assert_eq!(error.code, "MEDIA_REJECTED", "{operation}: {error:?}");
    let details = error.details.as_ref().expect("details");
    assert_eq!(details["source"], source, "{operation}: {details}");
    assert_eq!(details["status"], 403, "{operation}");
    let answered = serde_json::to_string(error).expect("json");
    assert!(!answered.contains("id=2"), "{operation}: {answered}");
    assert!(!format!("{error:?}").contains("id=2"), "{operation}");
}

#[test]
fn of_two_urls_that_differ_in_the_query_the_one_that_failed_is_named() {
    let _gpu = gpu_test_lock();
    let server = a_minute_refusing_the_middle_of_the_second_id();
    let _policy = listing(&[&server], PrivateAddresses::Allow);
    let directory = scratch_directory("remote-two-queries");
    let end = 60 * alpha2_time::TICKS_PER_SECOND;
    let mut project = tone_project(60);
    let ids = ["alpha", "beta"];
    project["sources"] =
        json!(ids.map(|id| json!({"id": id, "locator": "fixture://tone", "kind": "audio"})));
    project["timeline"]["tracks"] = json!(ids.map(|id| json!({
        "id": format!("track-{id}"), "name": id, "kind": "audio", "clips": [{
            "id": format!("clip-{id}"), "source_id": id,
            "timeline_range": {"start": 0, "end": end}, "source_range": {"start": 0, "end": end}}]})));
    let export = |assets: &Value, with_video: bool, output: &str| {
        json!({
            "protocolVersion": 2, "operation": "export", "requestId": "export",
            "project": project, "assets": assets, "remoteContentHash": "skip",
            "startTicks": 0, "endTicks": end, "frameRate": {"num": 5, "den": 1},
            "includeVideo": with_video, "output": directory.join(output),
        })
    };
    let sound_alone = |assets: &Value| {
        let line = export(assets, false, "sound.wav").to_string();
        let Request::Export(request) = parse_request(&line).expect("export") else {
            unreachable!("an export line parses as an export");
        };
        crate::audio_export::handle(&request, VideoDecodePolicy::Software, &mut |_| Ok(()))
            .expect_err("a refused source")
    };
    let (first, second) = (server.url("/tone.wav?id=1"), server.url("/tone.wav?id=2"));
    let apart = json!({"alpha": first, "beta": second});
    conform(&project, &apart, "skip").expect("the parts a conform reads are served");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let mut video = export(&apart, true, "video.mp4");
    video["videoCodec"] = json!("mpeg4-part2");
    assert_refusal_names(&failed(&mut host, &video), "beta", "export");
    assert_refusal_names(&sound_alone(&apart), "beta", "audio export");

    let mut extract = tone_extract("two-queries", "");
    extract["project"] = project.clone();
    extract["assets"] = apart;
    extract["request"]["input"]["source_id"] = json!("beta");
    extract["request"]["input"]["range"]["end"] = json!(end);
    let error = super::extract::extract_through_ack_routes(&mut host, &extract, |_, _| ())
        .expect_err("a refused source");
    assert_refusal_names(&error, "beta", "extract");

    let together = json!({"alpha": second, "beta": second});
    assert_refusal_names(&sound_alone(&together), "alpha", "one URL");
}
