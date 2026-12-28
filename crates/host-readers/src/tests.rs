use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use alpha2_extensions::{
    AnimatedImageProvider, ExrProvider, ExtensionError, FramePixels, FrameShare, LottieProvider,
    NoResources, OpenSource, PdfProvider, ProbeReport, ReaderEnd, Registry, ResourceResolver,
    SharedResolver, SourceOpener as _, SvgProvider, VisualProvider, VisualSource,
};
use alpha2_host_worker::{enter, own_program, read_frame, take_region, write_frame};
use alpha2_model::{ProviderSource, Rgba};
use alpha2_time::MediaTime;

use crate::protocol::{self, HostMessage, Picture, PixelLayout, Place, ReaderMessage, tag};
use crate::{ReaderClient, ReaderCommand, ReaderPolicy};

#[global_allocator]
static ALLOCATOR: alpha2_os::LimitedAllocator = alpha2_os::LimitedAllocator;

const HELPER: &str = "ALPHA2_TEST_READER";
const SCRIPT: &str = "ALPHA2_TEST_READER_SCRIPT";
const PATIENT: Duration = Duration::from_secs(120);

#[test]
#[ignore = "the reader other tests start"]
fn run_as_reader() {
    if std::env::var_os(HELPER).is_none() {
        return;
    }
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| crate::main())
        .expect("a thread")
        .join()
        .expect("the reader");
}

fn write(output: &mut impl std::io::Write, message: &ReaderMessage) {
    let payload = serde_json::to_vec(message).expect("json");
    write_frame(output, tag::MESSAGE, &[&payload]).expect("write");
}

fn plain_report() -> ProbeReport {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"/>"#;
    Registry::with_defaults()
        .probe(svg)
        .expect("an svg")
        .expect("a report")
        .1
}

#[test]
#[ignore = "a reader that breaks the protocol, which tests start"]
fn run_as_scripted_reader() {
    let Ok(script) = std::env::var(SCRIPT) else {
        return;
    };
    let limit = std::env::args().next_back().expect("a limit");
    let (mut input, mut output) = enter("scripted reader");
    output.write_all(&protocol::MAGIC).expect("magic");
    let version = if script == "version" {
        "0.0.0"
    } else {
        env!("CARGO_PKG_VERSION")
    };
    let hello = ReaderMessage::Hello {
        wire: protocol::READER_WIRE_VERSION,
        version: version.to_owned(),
        memory_limit: limit.parse().expect("a number"),
    };
    write(&mut output, &hello);
    loop {
        let frame = read_frame(&mut input, protocol::MAX_MESSAGE_BYTES)
            .unwrap_or_else(|_| alpha2_os::exit_without_handlers(0));
        if frame.tag == tag::REGION {
            assert!(take_region(&mut input, &frame.payload).is_some());
            continue;
        }
        if frame.tag == tag::SHUTDOWN {
            alpha2_os::exit_without_handlers(0);
        }
        if frame.tag != tag::MESSAGE {
            continue;
        }
        match protocol::parse_host(&frame.payload).expect("a message") {
            HostMessage::Open { sequence, .. } => write(
                &mut output,
                &ReaderMessage::Opened {
                    sequence,
                    report: plain_report(),
                    resident: 0,
                },
            ),
            HostMessage::Render { sequence, .. } => {
                for message in scripted_answer(&script, sequence, &hello) {
                    write(&mut output, &message);
                }
                write_frame(&mut output, tag::BYTES, &[&[7; 8]]).expect("pixels");
            }
            HostMessage::Reset { sequence } => {
                write(&mut output, &ReaderMessage::Closed { sequence, live: 0 });
            }
            _ => alpha2_os::exit_without_handlers(9),
        }
    }
}

fn scripted_answer(script: &str, sequence: u32, hello: &ReaderMessage) -> Vec<ReaderMessage> {
    let picture = |width| Picture {
        width,
        height: 1,
        format: PixelLayout::Rgba8,
        index: 0,
        start: 0,
        end: None,
        diagnostics: Vec::new(),
    };
    let drawn = |sequence, width, place| ReaderMessage::Drawn {
        sequence,
        picture: picture(width),
        place,
        resident: 0,
    };
    let stream = Place::Stream { length: 8 };
    let region = ReaderMessage::NeedRegion { bytes: 8 };
    match script {
        "size" => vec![drawn(sequence, 3, stream)],
        "empty" => vec![drawn(sequence, 0, Place::Stream { length: 0 })],
        "canvas" => vec![drawn(sequence, u32::MAX, stream)],
        "offset" => vec![
            region,
            drawn(
                sequence,
                2,
                Place::Region {
                    offset: 1,
                    length: 8,
                },
            ),
        ],
        "memory" => vec![drawn(
            sequence,
            2,
            Place::Region {
                offset: 0,
                length: 8,
            },
        )],
        "same" => vec![drawn(sequence, 2, Place::Same)],
        "turn" => vec![region.clone(), region],
        "hello" => vec![hello.clone()],
        "sequence" => vec![drawn(sequence + 1, 2, stream)],
        "other" => vec![ReaderMessage::Closed { sequence, live: 0 }],
        _ => vec![drawn(sequence, 2, stream)],
    }
}

fn policy_of(test: &str) -> ReaderPolicy {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let mark = format!(
        "{}-{}",
        std::process::id(),
        MADE.fetch_add(1, Ordering::Relaxed)
    );
    let mut policy = ReaderPolicy::new(ReaderCommand {
        program: own_program().expect("own program"),
        args: [
            "--exact",
            &format!("tests::{test}"),
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .into_iter()
        .map(Into::into)
        .collect(),
        envs: vec![(HELPER.into(), mark.into())],
    });
    policy.call_limit = PATIENT;
    policy
}

fn policy() -> ReaderPolicy {
    policy_of("run_as_reader")
}

fn scripted(script: &str) -> ReaderPolicy {
    let mut policy = policy_of("run_as_scripted_reader");
    policy.command.envs.push((SCRIPT.into(), script.into()));
    policy
}

#[cfg(target_os = "linux")]
fn processes(policy: &ReaderPolicy) -> BTreeSet<u32> {
    let mark = policy.command.envs[0].1.to_str().expect("text");
    let entry = format!("{HELPER}={mark}\0");
    std::fs::read_dir("/proc")
        .expect("proc")
        .filter_map(|process| {
            let process = process.ok()?;
            let pid = process.file_name().to_str()?.parse::<u32>().ok()?;
            let environment = std::fs::read(process.path().join("environ")).ok()?;
            environment
                .windows(entry.len())
                .any(|window| window == entry.as_bytes())
                .then_some(pid)
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn processes(_policy: &ReaderPolicy) -> BTreeSet<u32> {
    BTreeSet::new()
}

fn corpus(name: &str) -> Arc<[u8]> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/extensions")
        .join(name);
    std::fs::read(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .into()
}

struct Fonts(AtomicUsize);

impl ResourceResolver for Fonts {
    fn bytes(&self, locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
        match locator {
            "shapes" => Ok(corpus("shapes.svg")),
            "sequence" => Ok(corpus("sequence_0007.png")),
            _ => Err(ExtensionError::MissingResource(locator.to_owned())),
        }
    }

    fn fonts(&self) -> Vec<Arc<[u8]>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fonts/Alpha2Fixture.ttf");
        vec![std::fs::read(path).expect("the font").into()]
    }
}

fn fonts() -> SharedResolver {
    Arc::new(Fonts(AtomicUsize::new(0)))
}

fn open(
    client: &ReaderClient,
    source: &ProviderSource,
    bytes: Option<Arc<[u8]>>,
    resolver: SharedResolver,
) -> Result<Box<dyn VisualSource>, ExtensionError> {
    client.open(OpenSource {
        source,
        bytes,
        resolver,
        share: &FrameShare::default(),
        fit: None,
    })
}

fn open_svg(
    client: &ReaderClient,
    document: &[u8],
) -> Result<Box<dyn VisualSource>, ExtensionError> {
    open(
        client,
        &ProviderSource::Svg,
        Some(document.into()),
        Arc::new(NoResources),
    )
}

fn draw(source: &mut dyn VisualSource) -> Result<Arc<[u8]>, ExtensionError> {
    match source.render(MediaTime::ZERO, (32, 32))?.pixels {
        FramePixels::Rgba8(pixels) => Ok(pixels),
        other => panic!("{other:?}"),
    }
}

fn square(color: &str) -> Vec<u8> {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="9" height="9" fill="{color}"/></svg>"#
    )
    .into_bytes()
}

fn end_of(error: ExtensionError) -> (ReaderEnd, String) {
    match error {
        ExtensionError::Reader { end, message } => (end, message),
        other => panic!("{other}"),
    }
}

type Case = (&'static str, ProviderSource, Option<Arc<[u8]>>);

fn all_sources() -> Vec<Case> {
    let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
    let pdf = |page| ProviderSource::Pdf {
        page,
        background: white,
    };
    let lottie = |name: Option<&str>| ProviderSource::Lottie {
        animation: name.map(ToOwned::to_owned),
    };
    let linked = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><image href="shapes" width="30" height="20"/><image href="sequence" x="8" width="30" height="20"/><image href="gone" width="3" height="2"/></svg>"#;
    vec![
        (
            "shapes.svg",
            ProviderSource::Svg,
            Some(corpus("shapes.svg")),
        ),
        ("label.svg", ProviderSource::Svg, Some(corpus("label.svg"))),
        (
            "linked",
            ProviderSource::Svg,
            Some(linked.as_slice().into()),
        ),
        ("image.pdf", pdf(1), Some(corpus("image.pdf"))),
        ("pages.pdf", pdf(2), Some(corpus("pages.pdf"))),
        ("moving.json", lottie(None), Some(corpus("moving.json"))),
        ("pair.lottie", lottie(None), Some(corpus("pair.lottie"))),
        (
            "latex",
            ProviderSource::Latex {
                latex: r"\frac{a}{b^2}".to_owned(),
                font_size: 33.3,
                color: Rgba::new(0.1, 0.7, 0.3, 0.9),
                display: true,
            },
            None,
        ),
        (
            "half.exr",
            ProviderSource::Exr { primaries: None },
            Some(corpus("half.exr")),
        ),
        (
            "animation.gif",
            ProviderSource::AnimatedImage,
            Some(corpus("animation.gif")),
        ),
    ]
}

#[test]
fn a_source_reads_the_same_through_a_reader_and_in_process() {
    let client = ReaderClient::new(policy());
    let registry = Registry::with_defaults();
    for (name, source, bytes) in all_sources() {
        let mut here = registry
            .open(&source, bytes.clone(), fonts())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let mut there = open(&client, &source, bytes.clone(), fonts())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(there.report(), here.report(), "{name}");
        let last = here.report().timing.duration().map_or(0, MediaTime::ticks);
        for fit in [(64, 48), (0, 0), (31, 77)] {
            for ticks in [0, last / 3, last / 3 + 1, last] {
                let time = MediaTime::from_ticks(ticks);
                assert_eq!(
                    there.render(time, fit),
                    here.render(time, fit),
                    "{name} at {ticks} in {fit:?}"
                );
            }
        }
        if let Some(bytes) = bytes {
            let probed = registry
                .probe(&bytes)
                .map(|found| found.map(|(_, report)| report));
            assert_eq!(client.probe(&bytes), probed, "{name}");
        }
    }
    assert_eq!(client.probe(&Arc::from(b"nothing".as_slice())), None);
}

#[test]
fn a_refused_file_is_refused_the_same_and_costs_no_reader() {
    let policy = policy();
    let client = ReaderClient::new(policy.clone());
    let registry = Registry::with_defaults();
    let mut seen = BTreeSet::new();
    for (source, bytes) in [
        (ProviderSource::Svg, b"<svg".as_slice()),
        (ProviderSource::Svg, b"GIF89a"),
        (ProviderSource::Lottie { animation: None }, b"{}"),
    ] {
        let bytes: Arc<[u8]> = bytes.into();
        let here = registry.open(&source, Some(bytes.clone()), fonts()).err();
        assert!(here.is_some());
        assert_eq!(open(&client, &source, Some(bytes), fonts()).err(), here);
        seen.extend(processes(&policy));
        assert_eq!(client.idle_count(), 1);
    }
    assert_eq!(seen.len(), usize::from(cfg!(target_os = "linux")));
}

#[test]
fn fonts_cross_once_for_one_reader() {
    let client = ReaderClient::new(policy());
    let resolver = Arc::new(Fonts(AtomicUsize::new(0)));
    let label = corpus("label.svg");
    let mut pictures = Vec::new();
    for _ in 0..2 {
        let mut source = open(
            &client,
            &ProviderSource::Svg,
            Some(Arc::clone(&label)),
            Arc::clone(&resolver) as SharedResolver,
        )
        .expect("open");
        assert_eq!(source.report().diagnostics, Vec::new());
        pictures.push(draw(&mut *source).expect("draw"));
    }
    assert_eq!(resolver.0.load(Ordering::Relaxed), 2);
    assert_eq!(pictures[0], pictures[1]);
}

#[test]
fn a_still_picture_gives_its_reader_back() {
    let policy = policy();
    let client = ReaderClient::new(policy.clone());
    let mut seen = BTreeSet::new();
    let mut held = Vec::new();
    for index in 0..50 {
        let mut source = open_svg(&client, &square(&format!("#{index:02}ff00"))).expect("open");
        let first = draw(&mut *source).expect("draw");
        assert_eq!(client.idle_count(), 1);
        assert_eq!(draw(&mut *source).expect("draw"), first);
        seen.extend(processes(&policy));
        held.push(source);
    }
    assert_eq!(seen.len(), usize::from(cfg!(target_os = "linux")));
    client.shutdown();
    assert_eq!(processes(&policy), BTreeSet::new());
}

#[test]
fn a_still_picture_of_one_size_keeps_no_file() {
    let client = ReaderClient::new(policy());
    let document: Arc<[u8]> = square("red").into();
    let mut source = client
        .open(OpenSource {
            source: &ProviderSource::Svg,
            bytes: Some(Arc::clone(&document)),
            resolver: Arc::new(NoResources),
            share: &FrameShare::default(),
            fit: Some((32, 32)),
        })
        .expect("open");
    assert_eq!(Arc::strong_count(&document), 2);
    let picture = draw(&mut *source).expect("draw");
    assert_eq!(Arc::strong_count(&document), 1);
    assert_eq!(source.resident_bytes(), picture.len());
    assert_eq!(draw(&mut *source).expect("draw"), picture);
}

#[test]
fn more_open_animations_than_readers_all_draw() {
    let policy = policy();
    let client = ReaderClient::new(policy.clone());
    let lottie = ProviderSource::Lottie { animation: None };
    let bytes = corpus("moving.json");
    let mut here = Registry::with_defaults()
        .open(&lottie, Some(Arc::clone(&bytes)), fonts())
        .expect("open");
    let mut open = (0..40)
        .map(|_| open(&client, &lottie, Some(Arc::clone(&bytes)), fonts()).expect("open"))
        .collect::<Vec<_>>();
    let duration = here.report().timing.duration().expect("a duration").ticks();
    for round in 0..3 {
        let time = MediaTime::from_ticks(duration * round / 3);
        let expected = here.render(time, (48, 48)).expect("draw");
        for source in &mut open {
            assert_eq!(source.render(time, (48, 48)).expect("draw"), expected);
        }
        assert!(processes(&policy).len() <= ReaderClient::MAX_READERS);
    }
    drop(open);
    client.shutdown();
    assert_eq!(processes(&policy), BTreeSet::new());
}

#[test]
fn callers_wait_for_a_reader_while_all_work() {
    let policy = policy();
    let client = ReaderClient::new(policy.clone());
    let most = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for index in 0..ReaderClient::MAX_READERS * 2 {
            let (client, policy, most) = (&client, &policy, &most);
            scope.spawn(move || {
                let mut source =
                    open_svg(client, &square(&format!("#0000{index:02}"))).expect("open");
                draw(&mut *source).expect("draw");
                most.fetch_max(processes(policy).len(), Ordering::Relaxed);
            });
        }
    });
    assert!(most.load(Ordering::Relaxed) <= ReaderClient::MAX_READERS);
}

#[test]
fn a_reader_of_another_version_is_refused() {
    let client = ReaderClient::new(scripted("version"));
    assert!(!client.is_replaced());
    let (end, message) = end_of(open_svg(&client, &square("red")).err().expect("refused"));
    assert_eq!(end, ReaderEnd::NotStarted);
    assert!(message.contains("another version"), "{message}");
    assert!(client.is_replaced());
}

#[test]
fn a_reader_that_does_not_start_says_so() {
    let mut policy = policy();
    policy.command.program = PathBuf::from("no-such-program");
    let client = ReaderClient::new(policy);
    let (end, message) = end_of(open_svg(&client, &square("red")).err().expect("refused"));
    assert_eq!(end, ReaderEnd::NotStarted);
    assert!(message.contains("no-such-program"), "{message}");
    assert!(!client.is_replaced());
}

#[test]
fn an_answer_that_lies_ends_the_reader() {
    for script in [
        "size", "empty", "canvas", "offset", "memory", "same", "turn", "hello", "sequence", "other",
    ] {
        let policy = scripted(script);
        let client = ReaderClient::new(policy.clone());
        let mut source = open_svg(&client, &square("red")).expect("open");
        let (end, message) = end_of(draw(&mut *source).expect_err(script));
        let broken = ReaderEnd::Crashed {
            signal: None,
            exit: None,
        };
        assert_eq!(end, broken, "{script}: {message}");
        assert!(
            message.contains("broke the protocol"),
            "{script}: {message}"
        );
        assert_eq!(processes(&policy), BTreeSet::new(), "{script}");
        assert_eq!(client.idle_count(), 0, "{script}");
    }
}

#[test]
fn a_picture_crosses_without_shared_memory() {
    let client = ReaderClient::new(scripted("stream"));
    let mut source = open_svg(&client, &square("red")).expect("open");
    assert_eq!(*draw(&mut *source).expect("draw"), [7; 8]);
}

#[test]
fn a_cancel_ends_the_wait_for_a_reader() {
    let client = ReaderClient::new(policy());
    let _cancel = alpha2_extensions::watch_cancel(Arc::new(|| true));
    assert_eq!(
        open_svg(&client, &square("red")).err(),
        Some(ExtensionError::Cancelled)
    );
}

#[test]
fn a_font_is_checked_in_a_reader() {
    let client = ReaderClient::new(policy());
    let font = fonts().fonts().remove(0);
    assert_eq!(client.check_font(&font), Ok(None));
    let refusal = client
        .check_font(&font[..font.len() / 2].into())
        .expect("an answer")
        .expect("a refusal");
    let here =
        alpha2_text::check_font_file("", &font[..font.len() / 2].into()).expect_err("a refusal");
    assert_eq!((refusal.face, refusal.reason), (here.0, here.1.to_string()));
}

struct InReader {
    provider: &'static dyn VisualProvider,
    client: ReaderClient,
}

impl VisualProvider for InReader {
    fn name(&self) -> &'static str {
        self.provider.name()
    }

    fn probe(&self, bytes: &[u8]) -> Option<Result<ProbeReport, ExtensionError>> {
        let _claimed = self.provider.probe(bytes)?;
        self.client.probe(&bytes.into())
    }

    fn open(
        &self,
        bytes: Arc<[u8]>,
        source: &ProviderSource,
        _resolver: &dyn ResourceResolver,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        open(&self.client, source, Some(bytes), Arc::new(NoResources))
    }
}

#[test]
fn a_reader_keeps_the_provider_contract() {
    use alpha2_provider_contract::visual::{VisualContract, conclude};

    let client = ReaderClient::new(policy());
    let providers: [&'static dyn VisualProvider; 5] = [
        &SvgProvider,
        &PdfProvider,
        &AnimatedImageProvider,
        &LottieProvider,
        &ExrProvider,
    ];
    let providers = providers.map(|provider| InReader {
        provider,
        client: client.clone(),
    });
    let providers = providers
        .each_ref()
        .map(|provider| provider as &dyn VisualProvider);
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(16 << 20)
            .spawn_scoped(scope, || {
                for case in &VisualContract::load().cases {
                    let reached = conclude(
                        &providers,
                        &case.bytes(),
                        &case.render_requests(),
                        &case.name,
                    );
                    assert_eq!(reached, case.conclusion(), "{}", case.name);
                }
            })
            .expect("a thread");
    });
}

#[cfg(feature = "fault-files")]
mod faults {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    use super::*;

    const SMALL_MEMORY: u64 = 96 << 20;

    fn fault_file(fault: &str) -> Vec<u8> {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><!-- A2FAULT {fault} --><rect width="9" height="9"/></svg>"#
        )
        .into_bytes()
    }

    fn fault(client: &ReaderClient, step: &str, what: &str) -> ExtensionError {
        let opened = open_svg(client, &fault_file(&format!("{step} {what}")));
        if step == "open" {
            return opened.err().expect("the fault at open");
        }
        draw(&mut *opened.expect("open")).expect_err("the fault at render")
    }

    #[test]
    fn each_way_a_reader_can_end_is_named() {
        let mut small = policy();
        small.memory_limit = SMALL_MEMORY;
        let mut short = policy();
        short.call_limit = Duration::from_millis(300);
        for step in ["open", "render"] {
            for (policy, what, says) in [
                (&small, "overflow", "crashed"),
                (&small, "abort", "crashed"),
                (&small, "exit 7", "exit code"),
                (&small, "allocate", "more memory than its limit of 96 MiB"),
                (&short, "loop", "longer than its limit of 300 ms"),
            ] {
                let client = ReaderClient::new(policy.clone());
                let (end, message) = end_of(fault(&client, step, what));
                if cfg!(unix) || !matches!(what, "overflow" | "abort") {
                    assert!(message.contains(says), "{step} {what}: {message}");
                }
                match (what, end) {
                    ("overflow" | "abort", ReaderEnd::Crashed { signal, exit }) => {
                        assert_eq!(signal.is_some(), cfg!(unix), "{step} {what}");
                        assert_eq!(exit.is_some(), cfg!(windows), "{step} {what}");
                    }
                    (
                        "exit 7",
                        ReaderEnd::Crashed {
                            signal: None,
                            exit: Some(7),
                        },
                    )
                    | (
                        "allocate",
                        ReaderEnd::MemoryLimit {
                            limit_bytes: SMALL_MEMORY,
                        },
                    )
                    | ("loop", ReaderEnd::TimeLimit { limit_ms: 300 }) => {}
                    _ => panic!("{step} {what}: {end:?}"),
                }
                assert_eq!(processes(policy), BTreeSet::new(), "{step} {what}");
                draw(&mut *open_svg(&client, &square("red")).expect("the next file"))
                    .expect("the next picture");
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_reader_the_system_kills_is_a_memory_end() {
        let policy = policy();
        let client = ReaderClient::new(policy.clone());
        let end = std::thread::scope(|scope| {
            let call = scope.spawn(|| fault(&client, "render", "loop"));
            let pid = loop {
                if let Some(pid) = processes(&policy).first() {
                    break *pid;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            std::thread::sleep(Duration::from_millis(500));
            std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status()
                .expect("kill");
            end_of(call.join().expect("the call"))
        });
        assert!(matches!(end.0, ReaderEnd::MemoryLimit { .. }), "{end:?}");
        assert!(end.1.contains("the system ran out of memory"), "{}", end.1);
    }

    #[test]
    fn a_reader_that_dies_while_it_draws_leaves_no_picture() {
        let text = String::from_utf8(corpus("moving.json").to_vec()).expect("text");
        let bytes = text
            .replacen("moving box", "A2FAULT draw1 abort ", 1)
            .into_bytes();
        let policy = policy();
        let client = ReaderClient::new(policy.clone());
        let source = ProviderSource::Lottie { animation: None };
        let mut here = Registry::with_defaults()
            .open(&source, Some(bytes.clone().into()), fonts())
            .expect("open");
        let mut there = open(&client, &source, Some(bytes.into()), fonts()).expect("open");
        let second = MediaTime::from_ticks(alpha2_time::TICKS_PER_SECOND / 10);
        let good = there.render(MediaTime::ZERO, (64, 48)).expect("the first");
        let (end, _) = end_of(there.render(second, (64, 48)).expect_err("the fault"));
        assert!(matches!(end, ReaderEnd::Crashed { .. }), "{end:?}");
        assert!(there.render(second, (64, 48)).is_err());
        assert_eq!(here.render(MediaTime::ZERO, (64, 48)), Ok(good.clone()));
        assert_ne!(
            here.render(second, (64, 48)).expect("the second").pixels,
            good.pixels
        );
        assert_eq!(processes(&policy), BTreeSet::new());
    }

    #[test]
    fn a_failed_source_fails_again_without_a_reader() {
        let policy = policy();
        let client = ReaderClient::new(policy.clone());
        let mut source = open_svg(&client, &fault_file("render abort")).expect("open");
        let first = draw(&mut *source).expect_err("the fault");
        assert_eq!(draw(&mut *source), Err(first));
        assert_eq!(processes(&policy), BTreeSet::new());
    }

    #[test]
    fn a_cancel_ends_a_reader_within_a_moment() {
        let policy = policy();
        let client = ReaderClient::new(policy.clone());
        for step in ["open", "render"] {
            let cancelled = Arc::new(AtomicBool::new(false));
            let (sent, took) = std::thread::scope(|scope| {
                let call = scope.spawn(|| {
                    let seen = Arc::clone(&cancelled);
                    let _cancel = alpha2_extensions::watch_cancel(Arc::new(move || {
                        seen.load(Ordering::Relaxed)
                    }));
                    let error = fault(&client, step, "loop");
                    (error, Instant::now())
                });
                std::thread::sleep(Duration::from_millis(300));
                let sent = Instant::now();
                cancelled.store(true, Ordering::Relaxed);
                (sent, call.join().expect("the call"))
            });
            assert_eq!(took.0, ExtensionError::Cancelled);
            assert!(took.1 - sent < Duration::from_secs(20), "{step}");
            assert_eq!(processes(&policy), BTreeSet::new());
        }
    }

    #[test]
    fn the_time_a_host_needs_for_a_file_is_not_the_readers() {
        struct Slow;

        impl ResourceResolver for Slow {
            fn bytes(&self, _locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
                std::thread::sleep(Duration::from_secs(4));
                Ok(corpus("sequence_0007.png"))
            }
        }

        let mut policy = policy();
        policy.call_limit = Duration::from_secs(3);
        let client = ReaderClient::new(policy);
        let linked = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><image href="a" width="30" height="20"/></svg>"#;
        let opened = open(
            &client,
            &ProviderSource::Svg,
            Some(linked.as_slice().into()),
            Arc::new(Slow),
        );
        assert!(opened.is_ok(), "{:?}", opened.err());
    }

    #[test]
    fn a_call_waits_for_its_reader_and_not_for_the_hosts_own_reads() {
        struct Held(Arc<AtomicUsize>);

        impl Drop for Held {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }

        struct Reads {
            waiting: Arc<AtomicUsize>,
            seen: Mutex<Vec<usize>>,
        }

        impl ResourceResolver for Reads {
            fn bytes(&self, _locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
                let waiting = self.waiting.load(Ordering::Relaxed);
                self.seen.lock().expect("seen").push(waiting);
                Ok(corpus("sequence_0007.png"))
            }
        }

        let (waiting, waits) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (held, counted) = (Arc::clone(&waiting), Arc::clone(&waits));
        let _watch = alpha2_extensions::watch_bounded_waits(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            held.fetch_add(1, Ordering::Relaxed);
            Held(Arc::clone(&held))
        });
        let client = ReaderClient::new(policy());
        let linked = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><image href="a" width="30" height="20"/></svg>"#;
        let reads = Arc::new(Reads {
            waiting: Arc::clone(&waiting),
            seen: Mutex::default(),
        });
        let mut source = open(
            &client,
            &ProviderSource::Svg,
            Some(linked.as_slice().into()),
            Arc::clone(&reads) as SharedResolver,
        )
        .expect("opens");
        draw(&mut *source).expect("draws");
        let seen = reads.seen.lock().expect("seen");
        assert!(
            !seen.is_empty() && seen.iter().all(|waiting| *waiting == 0),
            "{seen:?}"
        );
        assert!(waits.load(Ordering::Relaxed) > seen.len());
        assert_eq!(waiting.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_reader_that_grew_is_not_kept() {
        let policy = policy();
        let client = ReaderClient::new(policy.clone());
        draw(&mut *open_svg(&client, &square("red")).expect("open")).expect("draw");
        let first = processes(&policy);
        draw(&mut *open_svg(&client, &fault_file("render leak 100")).expect("open")).expect("draw");
        assert_eq!(client.idle_count(), 0);
        assert_eq!(processes(&policy), BTreeSet::new());
        draw(&mut *open_svg(&client, &square("red")).expect("open")).expect("draw");
        assert!(processes(&policy).is_disjoint(&first));
    }
}

#[cfg(target_os = "linux")]
fn private_bytes(process: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{process}/status")).expect("a status");
    let kibibytes = status
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:"))
        .and_then(|value| value.trim().trim_end_matches(" kB").parse::<u64>().ok())
        .expect("a size");
    kibibytes << 10
}

const TIMED_HOST: &str = "ALPHA2_TIMED_HOST";

fn timed_policy() -> ReaderPolicy {
    let mut policy = policy();
    if let Some(program) = std::env::var_os(TIMED_HOST) {
        policy.command.program = program.into();
        policy.command.args = vec!["source-reader".into()];
    }
    policy
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    times[times.len() / 2]
}

#[test]
#[ignore = "a measurement; ALPHA2_TIMED_HOST names the host whose reader starts"]
fn time_reader_starts() {
    let mut fresh = timed_policy();
    fresh.max_idle = 0;
    let document = square("red");
    let opened = |client: &ReaderClient| {
        let started = std::time::Instant::now();
        drop(open_svg(client, &document).expect("open"));
        started.elapsed()
    };
    let fresh = ReaderClient::new(fresh);
    let starts = (0..21).map(|_| opened(&fresh)).collect();
    println!("open in a new reader: {:?}", median(starts));
    let kept = timed_policy();
    let client = ReaderClient::new(kept.clone());
    opened(&client);
    let reuses = (0..21).map(|_| opened(&client)).collect();
    println!("open in a kept reader: {:?}", median(reuses));
    #[cfg(target_os = "linux")]
    for process in processes(&kept) {
        println!("a kept reader holds {} bytes", private_bytes(process));
    }
}

#[test]
#[ignore = "a measurement"]
fn time_animation_frames() {
    const PICTURES: i64 = 10;
    let client = ReaderClient::new(timed_policy());
    let source = ProviderSource::Lottie { animation: None };
    let bytes = corpus("moving.json");
    let mut here = Registry::with_defaults()
        .open(&source, Some(Arc::clone(&bytes)), fonts())
        .expect("open");
    let mut there = open(&client, &source, Some(bytes), fonts()).expect("open");
    let length = here.report().timing.duration().expect("a length").ticks();
    for size in [(1920, 1080), (3840, 2160)] {
        let mut taken = [Vec::new(), Vec::new()];
        for picture in (0..PICTURES).cycle().take(120) {
            let time = MediaTime::from_ticks(length * picture / PICTURES);
            for (source, taken) in [&mut here, &mut there].into_iter().zip(&mut taken) {
                let started = std::time::Instant::now();
                source.render(time, size).expect("a frame");
                taken.push(started.elapsed());
            }
        }
        let [here, there] = taken.map(median);
        println!("{size:?}: {here:?} here, {there:?} through a reader");
    }
}
