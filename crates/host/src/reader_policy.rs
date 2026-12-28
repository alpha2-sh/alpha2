use std::sync::{Arc, OnceLock};
use std::time::Duration;

use alpha2_extensions::{
    ExtensionError, OpenSource, ProbeReport, ReaderEnd, Registry, SourceOpener, VisualFrame,
    VisualSource,
};
use alpha2_host_readers::{ReaderClient, ReaderCommand, ReaderPolicy};
use alpha2_model::ProviderSource;
use alpha2_time::MediaTime;

pub const SOURCE_READER: &str = "source-reader";

const LEAST_MEMORY_LIMIT: u64 = 64 << 20;

#[cfg(test)]
pub const TEST_READER: &str = "tests::reader_child::source_reader_child";

#[cfg(test)]
pub const TEST_READER_ENV: &str = "ALPHA2_TEST_SOURCE_READER";

#[cfg(test)]
pub const TEST_ISOLATION_ENV: &str = "ALPHA2_TEST_READER_ISOLATION";

#[cfg(test)]
pub const TEST_PROGRAM_ENV: &str = "ALPHA2_TEST_READER_PROGRAM";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReaderIsolation {
    Process,
    InProcess,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostReaders {
    pub isolation: ReaderIsolation,
    pub memory_limit: Option<u64>,
    pub call_limit: Duration,
    pub keeps_idle: bool,
}

impl Default for HostReaders {
    fn default() -> Self {
        Self {
            isolation: ReaderIsolation::Process,
            memory_limit: None,
            call_limit: ReaderPolicy::DEFAULT_CALL_LIMIT,
            keeps_idle: true,
        }
    }
}

impl HostReaders {
    fn set(&mut self, flag: &str, value: &str) -> Result<(), String> {
        match flag {
            "--reader-isolation" => {
                self.isolation = match value {
                    "process" => ReaderIsolation::Process,
                    "in-process" => ReaderIsolation::InProcess,
                    _ => return Err(format!("{flag} takes process or in-process, got {value}")),
                };
            }
            "--reader-memory-limit" => {
                let bytes = value
                    .parse::<u64>()
                    .ok()
                    .filter(|bytes| *bytes >= LEAST_MEMORY_LIMIT)
                    .ok_or_else(|| {
                        format!("{flag} takes bytes from {LEAST_MEMORY_LIMIT}, got {value}")
                    })?;
                self.memory_limit = Some(bytes);
            }
            _ => {
                let millis = value
                    .parse::<u64>()
                    .ok()
                    .filter(|millis| *millis > 0)
                    .ok_or_else(|| format!("{flag} takes milliseconds from 1, got {value}"))?;
                self.call_limit = Duration::from_millis(millis);
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn memory_limit(&self) -> u64 {
        self.memory_limit.unwrap_or_else(|| {
            let half = alpha2_os::memory_capacity()
                .effective_limit()
                .map_or(u64::MAX, |bytes| bytes / 2);
            half.clamp(LEAST_MEMORY_LIMIT, ReaderPolicy::DEFAULT_MEMORY_LIMIT)
        })
    }

    pub fn capabilities_json(&self) -> serde_json::Value {
        match self.isolation {
            ReaderIsolation::Process => serde_json::json!({
                "isolation": "process",
                "memoryLimitBytes": self.memory_limit(),
                "callTimeoutMs": u64::try_from(self.call_limit.as_millis()).unwrap_or(u64::MAX),
            }),
            ReaderIsolation::InProcess => serde_json::json!({
                "isolation": "in-process",
                "memoryLimitBytes": null,
                "callTimeoutMs": null,
            }),
        }
    }

    fn client(&self) -> Result<ReaderClient, String> {
        let program = reader_program()
            .map_err(|error| format!("the host cannot name its own program: {error}"))?;
        let mut policy = ReaderPolicy::new(ReaderCommand {
            program,
            args: reader_arguments(),
            envs: reader_environment(),
        });
        policy.memory_limit = self.memory_limit();
        policy.call_limit = self.call_limit;
        if !self.keeps_idle {
            policy.max_idle = 0;
        }
        Ok(ReaderClient::new(policy))
    }

    fn readers(self) -> Readers {
        Readers {
            client: match self.isolation {
                ReaderIsolation::Process => Some(self.client()),
                ReaderIsolation::InProcess => None,
            },
        }
    }
}

fn reader_program() -> std::io::Result<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(program) = std::env::var_os(TEST_PROGRAM_ENV) {
        return Ok(program.into());
    }
    alpha2_host_worker::own_program()
}

fn reader_arguments() -> Vec<std::ffi::OsString> {
    #[cfg(not(test))]
    {
        vec![SOURCE_READER.into()]
    }
    #[cfg(test)]
    {
        [
            "--exact",
            TEST_READER,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(Into::into)
        .to_vec()
    }
}

fn reader_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    #[cfg(not(test))]
    {
        Vec::new()
    }
    #[cfg(test)]
    {
        vec![(TEST_READER_ENV.into(), "1".into())]
    }
}

static POLICY: OnceLock<HostReaders> = OnceLock::new();
static READERS: OnceLock<Arc<Readers>> = OnceLock::new();

pub fn take_flags(arguments: &mut Vec<String>) -> Result<(), String> {
    let policy = flags(arguments)?;
    let _ = POLICY.set(policy);
    Ok(())
}

fn flags(arguments: &mut Vec<String>) -> Result<HostReaders, String> {
    let mut policy = HostReaders::default();
    if !matches!(
        arguments.first().map(String::as_str),
        Some("serve" | "export" | "conform")
    ) {
        return Ok(policy);
    }
    policy.keeps_idle = !arguments
        .array_windows()
        .any(|[flag, value]| flag == "--max-requests" && value == "1");
    let mut at = 1;
    while at < arguments.len() {
        let flag = arguments[at].as_str();
        if !matches!(
            flag,
            "--reader-isolation" | "--reader-memory-limit" | "--reader-call-timeout"
        ) {
            at += 1;
            continue;
        }
        let value = arguments
            .get(at + 1)
            .ok_or_else(|| format!("{flag} needs a value"))?;
        policy.set(flag, value)?;
        arguments.drain(at..at + 2);
    }
    Ok(policy)
}

#[must_use]
pub fn current() -> HostReaders {
    POLICY.get().copied().unwrap_or_else(|| {
        #[cfg(test)]
        if std::env::var(TEST_ISOLATION_ENV).is_ok_and(|mode| mode == "in-process") {
            return HostReaders {
                isolation: ReaderIsolation::InProcess,
                ..HostReaders::default()
            };
        }
        HostReaders::default()
    })
}

fn readers() -> Arc<Readers> {
    Arc::clone(READERS.get_or_init(|| Arc::new(current().readers())))
}

#[must_use]
pub fn opener() -> Arc<dyn SourceOpener> {
    readers()
}

#[must_use]
pub fn is_replaced() -> bool {
    READERS
        .get()
        .and_then(|readers| readers.client.as_ref())
        .and_then(|client| client.as_ref().ok())
        .is_some_and(ReaderClient::is_replaced)
}

#[cfg(test)]
thread_local! {
    pub static FONTS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn reads_elsewhere() -> bool {
    readers().client.is_some()
}

pub fn read_font(bytes: &Arc<[u8]>) -> Result<(), ExtensionError> {
    let readers = readers();
    let Some(client) = readers.client() else {
        return Ok(());
    };
    #[cfg(test)]
    FONTS_READ.with(|read| read.set(read.get() + 1));
    let _idle = crate::heartbeat::request_idle();
    client?.check_font(bytes).map(drop)
}

pub fn shutdown() {
    if let Some(Ok(client)) = READERS.get().and_then(|readers| readers.client.as_ref()) {
        client.shutdown();
    }
}

struct Readers {
    client: Option<Result<ReaderClient, String>>,
}

const fn is_document(source: &ProviderSource) -> bool {
    matches!(
        source,
        ProviderSource::Svg
            | ProviderSource::Pdf { .. }
            | ProviderSource::Lottie { .. }
            | ProviderSource::Latex { .. }
    )
}

impl Readers {
    fn client(&self) -> Option<Result<&ReaderClient, ExtensionError>> {
        self.client.as_ref().map(|client| {
            client.as_ref().map_err(|message| ExtensionError::Reader {
                end: ReaderEnd::NotStarted,
                message: message.clone(),
            })
        })
    }
}

impl SourceOpener for Readers {
    fn supports(&self, source: &ProviderSource) -> bool {
        Registry::with_defaults().supports(source)
    }

    fn probe(&self, bytes: &Arc<[u8]>) -> Option<Result<ProbeReport, ExtensionError>> {
        let Some(client) = self.client() else {
            return SourceOpener::probe(&Registry::with_defaults(), bytes);
        };
        SourceOpener::probe(&Registry::rasters(), bytes).or_else(|| {
            let _idle = crate::heartbeat::request_idle();
            match client {
                Ok(client) => client.probe(bytes),
                Err(error) => Some(Err(error)),
            }
        })
    }

    fn open(&self, open: OpenSource<'_>) -> Result<Box<dyn VisualSource>, ExtensionError> {
        match self.client() {
            Some(client) if is_document(open.source) => {
                let _idle = crate::heartbeat::request_idle();
                Ok(Box::new(Elsewhere(client?.open(open)?)))
            }
            _ => SourceOpener::open(&Registry::with_defaults(), open),
        }
    }

    fn limits_its_calls(&self, source: &ProviderSource) -> bool {
        self.client.is_some() && is_document(source)
    }
}

struct Elsewhere(Box<dyn VisualSource>);

impl VisualSource for Elsewhere {
    fn report(&self) -> &ProbeReport {
        self.0.report()
    }

    fn render(&mut self, time: MediaTime, fit: (u32, u32)) -> Result<VisualFrame, ExtensionError> {
        let _idle = crate::heartbeat::request_idle();
        self.0.render(time, fit)
    }

    fn needs(&self, time: MediaTime) -> Vec<String> {
        self.0.needs(time)
    }

    fn resident_bytes(&self) -> usize {
        self.0.resident_bytes()
    }

    fn reader(&self) -> Option<Box<dyn VisualSource>> {
        self.0.reader()
    }

    fn shared_bytes(&self) -> usize {
        self.0.shared_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(arguments: &[&str]) -> (Result<HostReaders, String>, Vec<String>) {
        let mut arguments = arguments
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect();
        (flags(&mut arguments), arguments)
    }

    #[test]
    fn the_flags_are_taken_from_the_commands_that_read_files() {
        let (policy, rest) = taken(&[
            "serve",
            "--reader-isolation",
            "in-process",
            "--max-requests",
            "1",
            "--reader-memory-limit",
            "100000000",
            "--reader-call-timeout",
            "250",
        ]);
        assert_eq!(
            policy,
            Ok(HostReaders {
                isolation: ReaderIsolation::InProcess,
                memory_limit: Some(100_000_000),
                call_limit: Duration::from_millis(250),
                keeps_idle: false,
            })
        );
        assert_eq!(rest, ["serve", "--max-requests", "1"]);
        let probe = ["probe-gpu-encode", "--reader-isolation", "process"];
        assert_eq!(
            taken(&probe),
            (Ok(HostReaders::default()), probe.map(Into::into).to_vec())
        );
    }

    #[test]
    fn capabilities_name_the_limits_in_force() {
        let (policy, _) = taken(&["serve", "--reader-memory-limit", "100000000"]);
        assert_eq!(
            policy.expect("a policy").capabilities_json(),
            serde_json::json!({
                "isolation": "process", "memoryLimitBytes": 100_000_000, "callTimeoutMs": 30_000,
            })
        );
        let (policy, _) = taken(&["serve", "--reader-isolation", "in-process"]);
        assert_eq!(
            policy.expect("a policy").capabilities_json(),
            serde_json::json!({
                "isolation": "in-process", "memoryLimitBytes": null, "callTimeoutMs": null,
            })
        );
    }

    #[test]
    fn a_wrong_flag_value_is_refused() {
        for arguments in [
            ["--reader-isolation", "none"],
            ["--reader-memory-limit", "1000"],
            ["--reader-memory-limit", "2G"],
            ["--reader-call-timeout", "0"],
        ] {
            let refused = taken(&["export", arguments[0], arguments[1]]).0;
            let message = refused.expect_err(arguments[1]);
            assert!(message.starts_with(arguments[0]), "{message}");
        }
        assert!(taken(&["conform", "--reader-isolation"]).0.is_err());
    }

    #[test]
    fn the_default_memory_limit_fits_the_machine() {
        let limit = HostReaders::default().memory_limit();
        assert!((LEAST_MEMORY_LIMIT..=ReaderPolicy::DEFAULT_MEMORY_LIMIT).contains(&limit));
    }
}
