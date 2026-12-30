//! Starting tracing: `server.log` (rotating, always on), plus the
//! exporters `H7_TRACE` names (OTLP for Jaeger and collectors, a Chrome
//! trace file for Perfetto). `H7_LOG` sets the filter.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_errors::Code;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing::Dispatch;
use tracing_log::AsLog;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, Layer, Registry};

use crate::{LogRotation, RotatingLog};

pub const ENV_TRACE: &str = "H7_TRACE";
pub const ENV_LOG: &str = "H7_LOG";
pub const TRACE_SETUP: Code = Code::new("h7/trace_setup");
/// The thread that writes server.log.
pub const LOG_THREAD: &str = "h7-server-log";

/// Where traces go besides server.log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exporter {
    /// OTLP over HTTP: Jaeger, Tempo, an OpenTelemetry collector. `None`
    /// uses the `OTEL_EXPORTER_OTLP_*` variables, else
    /// `http://localhost:4318/v1/traces`. Plain HTTP only: an `https://`
    /// endpoint needs a local collector in front.
    Otlp { endpoint: Option<String> },
    /// A Chrome trace JSON file that ui.perfetto.dev opens.
    Perfetto { path: PathBuf },
}

#[derive(Debug, thiserror::Error)]
pub enum TraceError {
    #[error("H7_TRACE names an unknown exporter {0:?}")]
    UnknownExporter(String),
    #[error("H7_TRACE: perfetto needs a file (perfetto=<path>)")]
    PerfettoPath,
    #[error("H7_TRACE: the OTLP endpoint {0:?} is https, and H7 sends OTLP over plain HTTP only")]
    OtlpHttps(String),
    #[error("the Perfetto trace file {path:?} could not be created")]
    PerfettoFile {
        path: PathBuf,
        #[source]
        error: std::io::Error,
    },
    #[error("the log filter {filter:?} is not valid")]
    Filter {
        filter: String,
        #[source]
        error: tracing_subscriber::filter::ParseError,
    },
    #[error("server.log could not be opened")]
    Log(#[source] std::io::Error),
    #[error("the OTLP exporter could not start")]
    Otlp(#[source] opentelemetry_otlp::ExporterBuildError),
    #[error("tracing was already started")]
    AlreadySet(#[source] tracing::dispatcher::SetGlobalDefaultError),
    #[error("log records could not be routed to tracing")]
    LogBridge(#[source] tracing_log::log::SetLoggerError),
}

impl TraceError {
    pub fn code(&self) -> Code {
        TRACE_SETUP
    }

    pub fn next_step(&self) -> String {
        match self {
            TraceError::UnknownExporter(_) | TraceError::PerfettoPath => {
                "set H7_TRACE to a comma list of otlp, otlp=<url>, jaeger, perfetto=<path>"
                    .to_string()
            }
            TraceError::OtlpHttps(_) => {
                "run a local OpenTelemetry collector that forwards over https and set \
                 otlp=http://localhost:4318/v1/traces"
                    .to_string()
            }
            TraceError::PerfettoFile { path, .. } => format!(
                "check that the folder for perfetto={} exists, H7 may write it, and the \
                 path is not a symbolic link",
                path.display()
            ),
            TraceError::Filter { .. } => {
                "set H7_LOG to filter directives such as info or h7_store=debug".to_string()
            }
            TraceError::Log(_) => "check that the H7 folder exists and H7 may write it".to_string(),
            TraceError::Otlp(_) => {
                "check OTEL_EXPORTER_OTLP_ENDPOINT or the otlp=<url> in H7_TRACE".to_string()
            }
            TraceError::AlreadySet(_) | TraceError::LogBridge(_) => {
                "start tracing once, at server start, before anything installs a logger".to_string()
            }
        }
    }
}

impl Exporter {
    /// `H7_TRACE`: comma-separated `otlp`, `otlp=<url>`, `jaeger` (OTLP to
    /// Jaeger), `perfetto=<path>`. Empty: none. An `https://` OTLP endpoint
    /// is refused: this client speaks plain HTTP only, so every export to it
    /// would fail.
    pub fn parse_list(value: &str) -> Result<Vec<Exporter>, TraceError> {
        value
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| {
                let (name, arg) = match item.split_once('=') {
                    Some((name, arg)) => (name.trim(), Some(arg.trim())),
                    None => (item, None),
                };
                match (name, arg) {
                    ("otlp" | "jaeger", Some(url))
                        if url
                            .get(..8)
                            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://")) =>
                    {
                        Err(TraceError::OtlpHttps(url.to_string()))
                    }
                    ("otlp" | "jaeger", arg) => Ok(Exporter::Otlp {
                        endpoint: arg.filter(|a| !a.is_empty()).map(str::to_string),
                    }),
                    ("perfetto", Some(path)) if !path.is_empty() => Ok(Exporter::Perfetto {
                        path: PathBuf::from(path),
                    }),
                    ("perfetto", _) => Err(TraceError::PerfettoPath),
                    _ => Err(TraceError::UnknownExporter(item.to_string())),
                }
            })
            .collect()
    }
}

/// Takes out of a record what server.log must not keep. It runs on the
/// thread that writes the log, so it must not log itself.
#[derive(Clone)]
pub struct Cleaner(Arc<dyn Fn(&str) -> String + Send + Sync>);

impl Cleaner {
    pub fn new(clean: impl Fn(&str) -> String + Send + Sync + 'static) -> Cleaner {
        Cleaner(Arc::new(clean))
    }
}

impl std::fmt::Debug for Cleaner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cleaner")
    }
}

impl PartialEq for Cleaner {
    fn eq(&self, other: &Cleaner) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Cleaner {}

/// Cleans each record on its way to `inner`. The appender hands over one
/// whole record at a time.
struct CleaningWriter<W> {
    inner: W,
    cleaner: Option<Cleaner>,
}

impl<W: std::io::Write> std::io::Write for CleaningWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let Some(Cleaner(clean)) = &self.cleaner else {
            return self.inner.write(buf);
        };
        let cleaned = clean(&String::from_utf8_lossy(buf));
        self.inner.write_all(cleaned.as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// What to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceSettings {
    /// The H7 folder; `server.log` goes here.
    pub log_dir: PathBuf,
    pub rotation: LogRotation,
    /// `EnvFilter` directives. The filter is global: exporters only see
    /// spans and events it lets through.
    pub filter: String,
    pub exporters: Vec<Exporter>,
    /// For server.log only: an exporter gets the records as they are.
    pub cleaner: Option<Cleaner>,
}

impl TraceSettings {
    pub fn new(log_dir: PathBuf, rotation: LogRotation) -> TraceSettings {
        TraceSettings {
            log_dir,
            rotation,
            filter: "info".to_string(),
            exporters: Vec::new(),
            cleaner: None,
        }
    }

    /// Cleans every record of server.log.
    pub fn with_cleaner(mut self, cleaner: Cleaner) -> TraceSettings {
        self.cleaner = Some(cleaner);
        self
    }

    /// Applies `H7_TRACE` and `H7_LOG` values. A set `H7_TRACE` replaces the
    /// exporters (set but empty: none); missing leaves them. An empty or
    /// missing `H7_LOG` leaves the filter.
    pub fn with_env_values(
        mut self,
        trace: Option<&str>,
        log: Option<&str>,
    ) -> Result<TraceSettings, TraceError> {
        if let Some(trace) = trace {
            self.exporters = Exporter::parse_list(trace)?;
        }
        if let Some(log) = log.map(str::trim).filter(|l| !l.is_empty()) {
            self.filter = log.to_string();
        }
        Ok(self)
    }

    /// Applies this process's `H7_TRACE` and `H7_LOG`.
    pub fn with_env(self) -> Result<TraceSettings, TraceError> {
        let trace = std::env::var(ENV_TRACE).ok();
        let log = std::env::var(ENV_LOG).ok();
        self.with_env_values(trace.as_deref(), log.as_deref())
    }
}

/// Keeps tracing running. Dropping it flushes the OTLP exporter, then
/// server.log, then the Perfetto file. Drop it after the tokio runtime has
/// stopped: the blocking OTLP HTTP client must not be dropped inside it.
/// The server.log flush waits at most a second (`tracing-appender`), so
/// lines still queued behind a very deep backlog at exit can be lost.
pub struct TraceGuard {
    // Field order is drop order: server.log first, then the Perfetto file
    // (its writer thread closes the JSON array).
    _log: tracing_appender::non_blocking::WorkerGuard,
    _perfetto: Option<tracing_chrome::FlushGuard>,
    provider: Option<SdkTracerProvider>,
}

impl Drop for TraceGuard {
    fn drop(&mut self) {
        if let Some(provider) = self.provider.take()
            && let Err(e) = provider.shutdown()
        {
            // server.log may already be closed; stderr is all that is left.
            eprintln!("h7: not every trace was exported ({e})");
        }
    }
}

type BoxedLayer = Box<dyn Layer<Registry> + Send + Sync>;

fn filter_of(settings: &TraceSettings) -> Result<EnvFilter, TraceError> {
    EnvFilter::try_new(&settings.filter).map_err(|error| TraceError::Filter {
        filter: settings.filter.clone(),
        error,
    })
}

/// Why the Perfetto path was refused, carried inside the `io::Error` of
/// [`TraceError::PerfettoFile`] (spec 10.2: no plain-string errors).
#[derive(Debug, thiserror::Error)]
enum PerfettoRefusal {
    #[error("it is a symbolic link, which H7 does not follow")]
    Symlink,
}

/// Creates the Perfetto file (and its folder) here, so a bad path is an
/// error: `ChromeLayerBuilder::file` would panic on it. The trace holds
/// what server.log holds, so it is the owner's only, like server.log, and
/// a symbolic link at the path is refused rather than followed (another
/// user could aim `/tmp/h7.json` at one of the owner's files).
fn perfetto_file(path: &Path) -> Result<std::fs::File, TraceError> {
    let fail = |error| TraceError::PerfettoFile {
        path: path.to_path_buf(),
        error,
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut dirs = std::fs::DirBuilder::new();
        dirs.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dirs.mode(0o700);
        }
        dirs.create(parent).map_err(fail)?;
    }
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(fail(std::io::Error::other(PerfettoRefusal::Symlink)));
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW closes the gap between the check above and the open.
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(fail)?;
    // `mode` only applies to a new file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(fail)?;
    }
    Ok(file)
}

/// Sits between the `tracing-appender` worker and server.log. The worker
/// drops write errors without a word, so this reports them: one line when
/// writes start failing (disk full, a failed rotation), and one when they
/// work again, with how many lines were lost in between.
struct ReportingWriter<W> {
    inner: W,
    report: Box<dyn FnMut(String) + Send>,
    /// Lines lost since writes started failing; `None` while they work.
    lost: Option<u64>,
}

impl<W: std::io::Write> ReportingWriter<W> {
    fn new(inner: W, report: Box<dyn FnMut(String) + Send>) -> ReportingWriter<W> {
        ReportingWriter {
            inner,
            report,
            lost: None,
        }
    }

    fn failed(&mut self, error: &std::io::Error) {
        if error.kind() == std::io::ErrorKind::Interrupted {
            return;
        }
        match &mut self.lost {
            Some(lost) => *lost += 1,
            None => {
                (self.report)(format!("h7: server.log write failed: {error}"));
                self.lost = Some(1);
            }
        }
    }

    fn worked(&mut self) {
        if let Some(lost) = self.lost.take() {
            (self.report)(format!(
                "h7: server.log writes work again; {lost} lines were lost"
            ));
        }
    }
}

impl<W: std::io::Write> std::io::Write for ReportingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.inner.write(buf) {
            Ok(n) => {
                self.worked();
                Ok(n)
            }
            Err(e) => {
                self.failed(&e);
                Err(e)
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// server.log is the trace; when it cannot be written, stderr is left.
fn to_stderr(line: String) {
    eprintln!("{line}");
}

/// The subscriber for `settings`, not installed. Tests use it with
/// `tracing::dispatcher::with_default`; the server calls [`init`].
pub fn build(settings: &TraceSettings) -> Result<(Dispatch, TraceGuard), TraceError> {
    // The filter is checked before any file is touched.
    let filter = filter_of(settings)?;
    let log = RotatingLog::open(&settings.log_dir, settings.rotation).map_err(TraceError::Log)?;
    // lossy(false): when the channel is full the writer waits; the default
    // drops lines without a trace (spec 1.2).
    let (writer, log_guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .lossy(false)
        .thread_name(LOG_THREAD)
        .finish(ReportingWriter::new(
            CleaningWriter {
                inner: log,
                cleaner: settings.cleaner.clone(),
            },
            Box::new(to_stderr),
        ));
    let mut layers: Vec<BoxedLayer> = vec![
        tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_ansi(false)
            .boxed(),
    ];
    // The last entry of each kind wins. Only one Chrome layer may exist:
    // tracing-chrome keeps each thread's sender to the first layer, so a
    // second layer would leave both files empty.
    let mut perfetto_path = None;
    let mut otlp: Option<Option<String>> = None;
    for exporter in &settings.exporters {
        match exporter {
            Exporter::Perfetto { path } => perfetto_path = Some(path),
            Exporter::Otlp { endpoint } => otlp = Some(endpoint.clone()),
        }
    }
    let mut perfetto = None;
    if let Some(path) = perfetto_path {
        let file = perfetto_file(path)?;
        // Args are kept: the h7.msg_id / h7.cause / h7.tree ids link
        // envelopes. Span fields never hold payload text. Async style:
        // actors move between tokio worker threads, so spans are keyed by
        // id, not by OS thread.
        let (layer, guard) = tracing_chrome::ChromeLayerBuilder::new()
            .writer(file)
            .include_args(true)
            .trace_style(tracing_chrome::TraceStyle::Async)
            .build();
        layers.push(layer.boxed());
        perfetto = Some(guard);
    }
    let mut provider = None;
    if let Some(endpoint) = otlp {
        let mut builder = opentelemetry_otlp::SpanExporter::builder().with_http();
        if let Some(url) = endpoint {
            builder = builder.with_endpoint(url);
        }
        let exporter = builder.build().map_err(TraceError::Otlp)?;
        let p = SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .with_resource(Resource::builder().with_service_name("h7").build())
            .build();
        layers.push(
            tracing_opentelemetry::layer()
                .with_tracer(p.tracer("h7"))
                .boxed(),
        );
        provider = Some(p);
    }
    let subscriber = tracing_subscriber::registry().with(layers).with(filter);
    let guard = TraceGuard {
        _log: log_guard,
        _perfetto: perfetto,
        provider,
    };
    Ok((Dispatch::new(subscriber), guard))
}

/// Builds and installs tracing for the whole process: the `log` bridge
/// (dependencies that log through the `log` crate reach server.log), the
/// subscriber and the panic hook. Once, at start, before the tokio
/// runtime; keep the guard until the runtime has stopped.
pub fn init(settings: &TraceSettings) -> Result<TraceGuard, TraceError> {
    let (dispatch, guard) = build(settings)?;
    // The bridge goes first: if it fails, nothing global is installed yet,
    // so no global subscriber is left writing to a closed server.log.
    let max = filter_of(settings)?
        .max_level_hint()
        .map_or(tracing_log::log::LevelFilter::Trace, |level| level.as_log());
    tracing_log::LogTracer::builder()
        .with_max_level(max)
        .init()
        .map_err(TraceError::LogBridge)?;
    tracing::dispatcher::set_global_default(dispatch).map_err(TraceError::AlreadySet)?;
    install_panic_hook();
    Ok(guard)
}

/// Writes every panic to the trace (so to server.log) as an `h7/internal`
/// error event with its message and location, then runs the hook that
/// was there before (which prints to stderr). A panic that aborts the
/// process can still lose the line if the log writer has not flushed.
/// A panic on the server.log thread itself is not traced: with a full
/// queue the event would wait on the very thread that drains it, and the
/// process would hang instead of crashing.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some(LOG_THREAD) {
            previous(info);
            return;
        }
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let message = info.payload_as_str().unwrap_or("a panic with no message");
        tracing::error!(code = "h7/internal", %location, "panicked: {message}");
        previous(info);
    }));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use super::ReportingWriter;

    /// Fails while `fail` is above zero, counting down.
    struct Flaky {
        fail: usize,
        written: Vec<u8>,
    }

    impl Write for Flaky {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.fail > 0 {
                self.fail -= 1;
                return Err(std::io::Error::other("disk full"));
            }
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_failures_are_reported_once_and_recovery_counts_the_loss() {
        let reports = Arc::new(Mutex::new(Vec::new()));
        let sink = reports.clone();
        let mut w = ReportingWriter::new(
            Flaky {
                fail: 0,
                written: Vec::new(),
            },
            Box::new(move |line| sink.lock().unwrap().push(line)),
        );
        w.write_all(b"one\n").unwrap();
        assert!(
            reports.lock().unwrap().is_empty(),
            "no report while writes work"
        );
        w.inner.fail = 3;
        for _ in 0..3 {
            assert!(
                w.write_all(b"lost\n").is_err(),
                "the error still reaches the caller"
            );
        }
        assert_eq!(
            *reports.lock().unwrap(),
            ["h7: server.log write failed: disk full"]
        );
        w.write_all(b"two\n").unwrap();
        assert_eq!(
            reports.lock().unwrap()[1],
            "h7: server.log writes work again; 3 lines were lost"
        );
        w.write_all(b"three\n").unwrap();
        assert_eq!(reports.lock().unwrap().len(), 2);
        assert_eq!(w.inner.written, b"one\ntwo\nthree\n");
    }
}
