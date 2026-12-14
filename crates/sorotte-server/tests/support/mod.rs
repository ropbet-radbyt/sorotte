mod tcp;

use rustls_pki_types::pem::PemObject;
use std::{
    collections::VecDeque,
    env, fs, io,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};
use serde_json::{Value, json};
use sorotte_protocol::{
    ChatPayload, FilePayload, HelloPayload, ListPayload, PlaystatePayload, ProtocolMessage,
    ReadyPayload, SetPayload, StatePayload, TlsPayload, decode_message_line, encode_message_line,
};

pub const TEST_TLS_CERT_PEM: &str = include_str!("../../../../fixtures/tls/test_cert.pem");
pub const TEST_TLS_CHAIN_PEM: &str = include_str!("../../../../fixtures/tls/test_chain.pem");
pub const TEST_TLS_PRIVATE_KEY_PEM: &str =
    include_str!("../../../../fixtures/tls/test_privkey.pem");

pub fn strict_release_required() -> bool {
    env_flag_enabled("SYNCPLAY_REQUIRE_SERVER_RELEASE_VERIFY")
        || env_flag_enabled("SOROTTE_SERVER_RELEASE_VERIFY")
}

pub fn env_flag_enabled(name: &str) -> bool {
    env::var(name).ok().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

pub fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("server crate should live under workspace/crates")
        .to_path_buf()
}

pub fn python_bin_from_env() -> std::ffi::OsString {
    env::var_os("SYNCPLAY_PYTHON_BIN").unwrap_or_else(|| "python".into())
}

fn python_live_peer_prerequisites() -> Result<(), String> {
    let output = Command::new(python_bin_from_env())
        .arg("-c")
        .arg("import twisted, OpenSSL, service_identity")
        .output()
        .map_err(|error| format!("Python prerequisite check could not start: {error}"))?;
    if output.status.success() {
        return Ok(());
    }

    Err(format!(
        "Python prerequisites are missing or unusable; status={} stdout='{}' stderr='{}'",
        output.status,
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

pub fn syncplay_root() -> Option<PathBuf> {
    if let Some(path) = env::var_os("SYNCPLAY_LEGACY_ROOT").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        if path.join("syncplayServer.py").is_file() {
            return Some(path);
        }
        return None;
    }

    let repo_local = workspace_root()
        .join(".interop-cache")
        .join("syncplay-legacy");
    if repo_local.join("syncplayServer.py").is_file() {
        return Some(repo_local);
    }

    let sibling = workspace_root()
        .parent()
        .expect("workspace should have a parent")
        .join("syncplay");
    if sibling.join("syncplayServer.py").is_file() {
        return Some(sibling);
    }

    None
}

pub fn python_live_peer_probe_script() -> PathBuf {
    workspace_root()
        .join("crates")
        .join("sorotte-compat")
        .join("scripts")
        .join("python_live_peer_probe.py")
}

pub fn reserve_ipv4_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("ephemeral IPv4 port should bind");
    listener
        .local_addr()
        .expect("ephemeral IPv4 listener should have a local address")
        .port()
}

pub fn reserve_ipv6_port_or_skip() -> Option<u16> {
    let listener = match TcpListener::bind("[::1]:0") {
        Ok(listener) => listener,
        Err(error) => {
            if strict_release_required() {
                panic!(
                    "strict server release verification requires IPv6 loopback support: {error}"
                );
            }
            eprintln!("IPv6 listener test skipped; IPv6 loopback is unavailable: {error}");
            return None;
        }
    };
    Some(
        listener
            .local_addr()
            .expect("ephemeral IPv6 listener should have a local address")
            .port(),
    )
}

pub fn temporary_path(label: &str, extension: &str) -> PathBuf {
    temporary_path_at(label, Some(extension), SystemTime::now())
}

pub fn temporary_directory_path(label: &str) -> PathBuf {
    temporary_path_at(label, None, SystemTime::now())
}

fn temporary_path_at(label: &str, extension: Option<&str>, timestamp: SystemTime) -> PathBuf {
    static NEXT_PATH_ID: AtomicU64 = AtomicU64::new(0);
    let suffix = timestamp
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after epoch")
        .as_nanos();
    // Wall clocks can repeat across parallel cases, even with nanosecond units.
    let id = NEXT_PATH_ID.fetch_add(1, Ordering::Relaxed);
    let name = format!("sorotte-{label}-{}-{suffix}-{id}", std::process::id());
    env::temp_dir().join(match extension {
        Some(extension) => format!("{name}.{extension}"),
        None => name,
    })
}

#[test]
fn temporary_paths_are_distinct_when_clock_values_repeat() {
    let timestamp = UNIX_EPOCH + Duration::from_secs(1);
    for extension in [None, Some("sqlite3")] {
        let first = temporary_path_at("same-label", extension, timestamp);
        let second = temporary_path_at("same-label", extension, timestamp);
        assert_ne!(first, second, "independent fixtures must not share a path");
    }
}

pub fn wait_for_committed_playlist(
    database: &Path,
    room: &str,
    expected_files: &[&str],
    expected_index: i64,
    budget: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + budget;
    let context = format!(
        "database={database:?} room={room:?} expected_files={expected_files:?} \
         expected_index={expected_index}"
    );
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("{context}: read-only open failed: {error}"))?;
    // SQLite's own busy wait must not extend the shared observation deadline.
    connection
        .busy_timeout(Duration::ZERO)
        .map_err(|error| format!("{context}: setting zero busy timeout failed: {error}"))?;
    loop {
        // Each SELECT ends its read transaction before the next observation. This
        // neither flushes the server's queue nor commits/checkpoints its database.
        let row = connection
            .query_row(
                "SELECT playlistJson, playlistIndex FROM persistent_rooms WHERE name = ?1",
                [room],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                    ))
                },
            )
            .optional();
        let (matches, observation) = match row {
            Ok(None) => (false, "committed room row is absent".to_owned()),
            Ok(Some((playlist_json, index))) => {
                let observation = format!(
                    "committed playlistJson={:?} playlistIndex={index:?}",
                    playlist_json
                        .as_deref()
                        .map(|value| value.chars().take(1024).collect::<String>())
                );
                let files = playlist_json
                    .as_deref()
                    .map(serde_json::from_str::<Vec<String>>)
                    .transpose()
                    .map_err(|error| {
                        format!(
                            "{context}: invalid committed playlist JSON: {error}; {observation}"
                        )
                    })?;
                (
                    files.as_ref().is_some_and(|files| {
                        files
                            .iter()
                            .map(String::as_str)
                            .eq(expected_files.iter().copied())
                    }) && index == Some(expected_index),
                    observation,
                )
            }
            Err(error)
                if matches!(
                    error.sqlite_error_code(),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                ) =>
            {
                (false, format!("committed row could not be read: {error}"))
            }
            Err(error) => return Err(format!("{context}: committed row query failed: {error}")),
        };
        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "{context}: committed playlist was not observed within {budget:?}; {observation}"
            ));
        }
        if matches {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10).min(deadline - now));
    }
}

#[derive(Clone, Default)]
pub struct CapturedOutput {
    lines: Arc<Mutex<Vec<String>>>,
}

impl CapturedOutput {
    fn push(&self, line: String) {
        let mut lines = self
            .lines
            .lock()
            .expect("captured output lock should not be poisoned");
        lines.push(line.chars().take(4096).collect());
        if lines.len() > 256 {
            lines.remove(0);
        }
    }

    pub fn text(&self) -> String {
        self.lines
            .lock()
            .expect("captured output lock should not be poisoned")
            .join("\n")
    }

    pub fn contains(&self, needle: &str) -> bool {
        self.text().contains(needle)
    }
}

pub fn capture_output_lines<R: Read + Send + 'static>(
    reader: R,
    captured: CapturedOutput,
    sender: Option<mpsc::Sender<String>>,
) {
    thread::spawn(move || {
        let reader = BufReader::new(reader);
        for line in reader.lines() {
            let Ok(line) = line else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            captured.push(trimmed.to_owned());
            if let Some(sender) = sender.as_ref() {
                let _ = sender.send(trimmed.to_owned());
            }
        }
    });
}

pub struct ServerProcess {
    child: Option<Child>,
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    diagnostics: ServerDiagnostics,
}

#[derive(Clone)]
struct ServerDiagnostics {
    pid: u32,
    args: Vec<String>,
    stdout: CapturedOutput,
    stderr: CapturedOutput,
    failure_path: PathBuf,
}

impl ServerDiagnostics {
    fn record(&self, stage: &str, detail: &str) -> String {
        let record = json!({
            "schema_version": 1, "stage": stage, "detail": detail,
            "pid": self.pid, "replay_args": self.args,
            "binary": env!("CARGO_BIN_EXE_sorotte-server"),
            "stdout": self.stdout.text(), "stderr": self.stderr.text(),
        });
        let result = self
            .failure_path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&self.failure_path, record.to_string()));
        format!(
            "pid={} replay_args={:?} stdout={:?} stderr={:?} evidence={:?} export={result:?}",
            self.pid,
            self.args,
            self.stdout.text(),
            self.stderr.text(),
            self.failure_path
        )
    }
}

impl ServerProcess {
    pub fn spawn(args: &[String]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sorotte-server"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("sorotte-server binary should spawn: {error}"));

        let stdout = CapturedOutput::default();
        let stderr = CapturedOutput::default();
        capture_output_lines(
            child
                .stdout
                .take()
                .expect("server stdout should be captured"),
            stdout.clone(),
            None,
        );
        capture_output_lines(
            child
                .stderr
                .take()
                .expect("server stderr should be captured"),
            stderr.clone(),
            None,
        );

        let diagnostics = ServerDiagnostics {
            pid: child.id(),
            args: args.to_vec(),
            stdout: stdout.clone(),
            stderr: stderr.clone(),
            failure_path: workspace_root()
                .join("target/verification/server-fixture-failures")
                .join(format!("{}-{}.json", std::process::id(), child.id())),
        };
        Self {
            child: Some(child),
            stdout,
            stderr,
            diagnostics,
        }
    }

    pub fn wait_for_ipv4(&mut self, port: u16) -> ProtocolClient {
        self.wait_for_address(SocketAddr::from(([127, 0, 0, 1], port)))
    }

    pub fn wait_for_ipv6(&mut self, port: u16) -> ProtocolClient {
        self.wait_for_address(SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)))
    }

    pub fn connect_ipv4(&self, port: u16) -> ProtocolClient {
        let mut client = ProtocolClient::connect_ipv4(port);
        client.diagnostics = Some(self.diagnostics.clone());
        client
    }

    fn wait_for_address(&mut self, address: SocketAddr) -> ProtocolClient {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.assert_running();
            if self.stderr.contains("sorotte-server listening on ")
                && let Ok(mut client) =
                    TcpStream::connect(address).and_then(ProtocolClient::from_stream)
            {
                client.diagnostics = Some(self.diagnostics.clone());
                return client;
            }
            if Instant::now() >= deadline {
                panic!(
                    "sorotte-server did not accept connections on {address}; stdout='{}' stderr='{}'",
                    self.stdout.text(),
                    self.diagnostics
                        .record("readiness-failure", &format!("address={address}"))
                );
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn assert_running(&mut self) {
        let Some(child) = self.child.as_mut() else {
            panic!("server child should still be present");
        };
        if let Some(status) = child
            .try_wait()
            .expect("server child status should be inspectable")
        {
            panic!(
                "sorotte-server exited early with status {status}; stdout='{}' stderr='{}'",
                self.stdout.text(),
                self.stderr.text()
            );
        }
    }

    pub fn wait_for_persisted_playlist(
        &mut self,
        database: &Path,
        room: &str,
        files: &[&str],
        index: i64,
    ) {
        self.assert_running();
        if let Err(detail) =
            wait_for_committed_playlist(database, room, files, index, Duration::from_secs(5))
        {
            panic!(
                "{detail}; {}",
                self.diagnostics
                    .record("persistence-not-committed", &detail)
            );
        }
        self.assert_running();
    }

    pub fn wait_for_stderr_contains(&self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() <= deadline {
            if self.stderr.contains(needle) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "server stderr did not contain {needle:?}; stderr='{}'",
            self.stderr.text()
        );
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let already_exited = child.try_wait().ok().flatten().is_some();
            let killed = already_exited || child.kill().is_ok();
            let waited = child.wait();
            let cleanup = killed && waited.is_ok();
            if thread::panicking() || !cleanup {
                // Separate cleanup record preserves the original causal observation.
                let mut diagnostic = self.diagnostics.clone();
                diagnostic.failure_path.set_extension("cleanup.json");
                eprintln!(
                    "{}",
                    diagnostic.record(
                        if cleanup {
                            "cleanup-passed"
                        } else {
                            "teardown-failure"
                        },
                        &format!("owned child waited={waited:?}"),
                    )
                );
            }
        }
    }
}

pub struct ProtocolClient {
    reader: BufReader<TcpStream>,
    recent: VecDeque<String>,
    diagnostics: Option<ServerDiagnostics>,
}

impl ProtocolClient {
    pub fn connect_ipv4(port: u16) -> Self {
        TcpStream::connect(("127.0.0.1", port))
            .and_then(Self::from_stream)
            .expect("client should connect to a server over IPv4")
    }

    pub fn from_stream(stream: TcpStream) -> io::Result<Self> {
        // An ephemeral client port can equal the released reservation while
        // the child is still starting. TCP then echoes the client's own Hello.
        tcp::require_server_peer(&stream)?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        Ok(Self {
            reader: BufReader::new(stream),
            recent: VecDeque::new(),
            diagnostics: None,
        })
    }

    pub fn write_raw_line(&mut self, line: &[u8]) {
        self.reader
            .get_mut()
            .write_all(line)
            .expect("protocol line should write");
        self.reader
            .get_mut()
            .write_all(b"\r\n")
            .expect("protocol newline should write");
        self.reader
            .get_mut()
            .flush()
            .expect("protocol line should flush");
    }

    pub fn write_json_line(&mut self, line: &str) {
        self.write_raw_line(line.as_bytes());
    }

    pub fn write_message(&mut self, message: &ProtocolMessage) {
        let line = encode_message_line(message).expect("protocol message should encode");
        self.write_json_line(&line);
    }

    #[track_caller]
    pub fn hello(&mut self, username: &str, room: &str) {
        self.write_message(&ProtocolMessage::hello_basic(username, room, "1.7.5"));
        self.read_until_kind("Hello");
    }

    #[track_caller]
    pub fn read_message(&mut self) -> Option<ProtocolMessage> {
        self.read_message_before(
            Instant::now() + Duration::from_secs(3),
            "next protocol frame",
        )
    }

    #[track_caller]
    fn fail(&self, stage: &str, expectation: &str, detail: &str) -> ! {
        let detail = format!(
            "expected={expectation:?} caller={} local={:?} peer={:?} recent={:?} detail={detail}",
            std::panic::Location::caller(),
            self.reader.get_ref().local_addr(),
            self.reader.get_ref().peer_addr(),
            self.recent
        );
        let server = self
            .diagnostics
            .as_ref()
            .map(|diagnostic| diagnostic.record(stage, &detail));
        panic!("server fixture {stage}: {detail}; server={server:?}");
    }

    #[track_caller]
    fn read_message_before(
        &mut self,
        deadline: Instant,
        expectation: &str,
    ) -> Option<ProtocolMessage> {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            self.fail("absent-response", expectation, "semantic deadline expired");
        };
        self.reader
            .get_ref()
            .set_read_timeout(Some(remaining.max(Duration::from_millis(1))))
            .expect("semantic read deadline should be configurable");
        let mut line = String::new();
        let read = match self.reader.read_line(&mut line) {
            Ok(read) => read,
            Err(error) => self.fail(
                "absent-response",
                expectation,
                &format!("socket={error}; partial_frame={line:?}"),
            ),
        };
        if read == 0 {
            return None;
        }
        self.recent.push_back(line.chars().take(1024).collect());
        if self.recent.len() > 16 {
            self.recent.pop_front();
        }
        Some(match decode_message_line(line.trim_end()) {
            Ok(message) => message,
            Err(error) => self.fail("wrong-response", expectation, &format!("decode={error:?}")),
        })
    }

    #[track_caller]
    pub fn read_until_kind(&mut self, kind: &str) -> ProtocolMessage {
        self.read_until_expected(kind, Duration::from_secs(3), 64, |message| {
            message.kind() == kind
        })
    }

    #[track_caller]
    pub fn read_until(&mut self, predicate: impl Fn(&ProtocolMessage) -> bool) -> ProtocolMessage {
        self.read_until_with_limit(64, predicate)
    }

    #[track_caller]
    pub fn read_until_with_limit(
        &mut self,
        message_limit: usize,
        predicate: impl Fn(&ProtocolMessage) -> bool,
    ) -> ProtocolMessage {
        self.read_until_expected(
            "predicate at caller",
            Duration::from_secs(3),
            message_limit,
            predicate,
        )
    }

    #[track_caller]
    pub fn read_until_expected(
        &mut self,
        expectation: &str,
        budget: Duration,
        message_limit: usize,
        predicate: impl Fn(&ProtocolMessage) -> bool,
    ) -> ProtocolMessage {
        let deadline = Instant::now() + budget;
        for _ in 0..message_limit {
            let message = match self.read_message_before(deadline, expectation) {
                Some(message) => message,
                None => self.fail(
                    "absent-response",
                    expectation,
                    "peer closed before exchange",
                ),
            };
            if predicate(&message) {
                return message;
            }
        }
        self.fail("wrong-response", expectation, "message limit exhausted");
    }

    pub fn upgrade_to_tls(mut self) -> TlsProtocolClient {
        self.write_message(&ProtocolMessage::tls(TlsPayload::new("send")));
        let response = self.read_until_kind("TLS");
        let ProtocolMessage::Tls(payload) = response else {
            unreachable!("read_until_kind returned non-TLS response");
        };
        assert_eq!(payload.tls.start_tls, "true");

        let stream = self.reader.into_inner();
        let connection = ClientConnection::new(
            tls_client_config(),
            ServerName::try_from("localhost").expect("test server name should parse"),
        )
        .expect("TLS client connection should initialize");
        TlsProtocolClient {
            stream: StreamOwned::new(connection, stream),
        }
    }
}

pub struct TlsProtocolClient {
    stream: StreamOwned<ClientConnection, TcpStream>,
}

impl TlsProtocolClient {
    pub fn write_message(&mut self, message: &ProtocolMessage) {
        let line = encode_message_line(message).expect("protocol message should encode");
        self.stream
            .write_all(line.as_bytes())
            .expect("TLS protocol line should write");
        self.stream
            .write_all(b"\r\n")
            .expect("TLS protocol newline should write");
        self.stream.flush().expect("TLS protocol line should flush");
    }

    pub fn read_message(&mut self) -> Option<ProtocolMessage> {
        let line = read_tls_line(&mut self.stream).expect("TLS server response should read");
        line.map(|line| decode_message_line(&line).expect("TLS server response should decode"))
    }

    pub fn read_until_kind(&mut self, kind: &str) -> ProtocolMessage {
        for _ in 0..64 {
            let message = self
                .read_message()
                .expect("TLS server should not close before expected response");
            if message.kind() == kind {
                return message;
            }
        }
        panic!("TLS server did not produce {kind} response before read limit");
    }
}

fn read_tls_line(
    stream: &mut StreamOwned<ClientConnection, TcpStream>,
) -> io::Result<Option<String>> {
    let mut raw = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) if raw.is_empty() => return Ok(None),
            Ok(0) => break,
            Ok(_) => {
                raw.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            Err(error) => return Err(error),
        }
    }
    while raw
        .last()
        .is_some_and(|byte| *byte == b'\n' || *byte == b'\r')
    {
        raw.pop();
    }
    Ok(Some(String::from_utf8_lossy(&raw).to_string()))
}

pub fn hello_message(username: &str, room: &str) -> ProtocolMessage {
    ProtocolMessage::hello(HelloPayload::new(username, room, "1.7.5"))
}

pub fn set_file_message(name: &str) -> ProtocolMessage {
    ProtocolMessage::set(
        SetPayload::new().with_file(
            FilePayload::new()
                .with_name(name)
                .with_duration(12.0)
                .with_size(json!(1234)),
        ),
    )
}

pub fn set_ready_message(ready: bool) -> ProtocolMessage {
    ProtocolMessage::set(
        SetPayload::new().with_ready(ReadyPayload::new(ready).with_manually_initiated(true)),
    )
}

pub fn set_playlist_message(files: &[&str]) -> ProtocolMessage {
    ProtocolMessage::set(SetPayload::new().with_playlist_change(
        sorotte_protocol::PlaylistChangePayload::new(files.iter().copied()),
    ))
}

pub fn set_playlist_index_message(index: usize) -> ProtocolMessage {
    ProtocolMessage::set(
        SetPayload::new()
            .with_playlist_index(sorotte_protocol::PlaylistIndexPayload::new(index as i64)),
    )
}

pub fn state_message(position: f64, paused: bool) -> ProtocolMessage {
    ProtocolMessage::state(
        StatePayload::new().with_playstate(
            PlaystatePayload::new()
                .with_position(position)
                .with_paused(paused)
                .with_do_seek(false),
        ),
    )
}

pub fn chat_message(text: &str) -> ProtocolMessage {
    ProtocolMessage::chat(ChatPayload::text(text))
}

pub fn expect_list_rooms(
    message: ProtocolMessage,
) -> std::collections::BTreeMap<
    String,
    std::collections::BTreeMap<String, sorotte_protocol::ListUserEntry>,
> {
    let ProtocolMessage::List(payload) = message else {
        panic!("expected List response, got {}", message.kind());
    };
    match payload.list {
        ListPayload::Rooms(rooms) => rooms,
        ListPayload::Request(_) => panic!("expected List room snapshot, got request shape"),
    }
}

pub fn write_valid_tls_bundle(path: &Path) {
    fs::create_dir_all(path).expect("TLS fixture directory should be creatable");
    fs::write(path.join("privkey.pem"), TEST_TLS_PRIVATE_KEY_PEM)
        .expect("valid private key fixture should write");
    fs::write(path.join("cert.pem"), TEST_TLS_CERT_PEM)
        .expect("valid certificate fixture should write");
    fs::write(path.join("chain.pem"), TEST_TLS_CHAIN_PEM)
        .expect("valid chain fixture should write");
}

pub fn tls_client_config() -> Arc<ClientConfig> {
    let mut cert_reader = io::BufReader::new(TEST_TLS_CERT_PEM.as_bytes());
    let certs = rustls_pki_types::CertificateDer::pem_reader_iter(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .expect("test certificate fixture should parse");
    let mut roots = RootCertStore::empty();
    for cert in certs {
        roots
            .add(cert)
            .expect("test certificate should be addable to root store");
    }
    Arc::new(
        ClientConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .expect("AWS-LC supports the default TLS protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

pub struct PythonPeer {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    status_rx: mpsc::Receiver<String>,
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
}

const PYTHON_PEER_COMMAND_TIMEOUT: Duration = Duration::from_secs(6);
const PYTHON_PEER_OBSERVATION_TIMEOUT: Duration = Duration::from_secs(15);
const PYTHON_PEER_STRICT_OBSERVATION_TIMEOUT: Duration = Duration::from_secs(45);

fn python_peer_observation_timeout() -> Duration {
    if strict_release_required() {
        PYTHON_PEER_STRICT_OBSERVATION_TIMEOUT
    } else {
        PYTHON_PEER_OBSERVATION_TIMEOUT
    }
}

impl PythonPeer {
    pub fn spawn_or_skip(
        host: &str,
        port: u16,
        username: &str,
        room: &str,
        password: Option<&str>,
    ) -> Option<Self> {
        Self::spawn_with_options(host, port, username, room, password, None)
    }

    pub fn spawn_tls_or_skip(
        host: &str,
        port: u16,
        username: &str,
        room: &str,
        tls_ca_file: &Path,
    ) -> Option<Self> {
        Self::spawn_with_options(host, port, username, room, None, Some(tls_ca_file))
    }

    fn spawn_with_options(
        host: &str,
        port: u16,
        username: &str,
        room: &str,
        password: Option<&str>,
        tls_ca_file: Option<&Path>,
    ) -> Option<Self> {
        let Some(legacy_root) = syncplay_root() else {
            if strict_release_required() {
                panic!(
                    "strict server release verification requires Syncplay checkout at SYNCPLAY_LEGACY_ROOT or .interop-cache/syncplay-legacy"
                );
            }
            eprintln!("legacy Python client test skipped; missing Syncplay checkout");
            return None;
        };
        let probe = python_live_peer_probe_script();
        if !probe.is_file() {
            if strict_release_required() {
                panic!(
                    "strict server release verification requires {}",
                    probe.display()
                );
            }
            eprintln!(
                "legacy Python client test skipped; missing {}",
                probe.display()
            );
            return None;
        }

        if let Err(reason) = python_live_peer_prerequisites() {
            if strict_release_required() {
                panic!(
                    "strict server release verification requires Python live peer support: {reason}"
                );
            }
            eprintln!("legacy Python client test skipped; {reason}");
            return None;
        }

        let mut command = Command::new(python_bin_from_env());
        command
            .arg(&probe)
            .arg("--host")
            .arg(host)
            .arg("--port")
            .arg(port.to_string())
            .arg("--name")
            .arg(username)
            .arg("--room")
            .arg(room)
            .arg("--timeout-seconds")
            .arg("5")
            .current_dir(&legacy_root)
            .env("PYTHONUNBUFFERED", "1")
            .env("SYNCPLAY_LEGACY_ROOT", &legacy_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(password) = password {
            command.arg("--password").arg(password);
        }
        if let Some(tls_ca_file) = tls_ca_file {
            command
                .arg("--tls")
                .arg("--tls-ca-file")
                .arg(tls_ca_file)
                .arg("--tls-hostname")
                .arg("localhost");
        }
        let mut child = command
            .spawn()
            .unwrap_or_else(|error| panic!("legacy Python live peer should spawn: {error}"));
        let stdin = child.stdin.take().expect("peer stdin should be captured");
        let stdout = CapturedOutput::default();
        let stderr = CapturedOutput::default();
        let (status_tx, status_rx) = mpsc::channel();
        capture_output_lines(
            child.stdout.take().expect("peer stdout should be captured"),
            stdout.clone(),
            Some(status_tx),
        );
        capture_output_lines(
            child.stderr.take().expect("peer stderr should be captured"),
            stderr.clone(),
            None,
        );
        let mut peer = Self {
            child: Some(child),
            stdin: Some(stdin),
            status_rx,
            stdout,
            stderr,
        };
        peer.wait_for_status("connected");
        Some(peer)
    }

    pub fn command(&mut self, value: Value) {
        let stdin = self
            .stdin
            .as_mut()
            .expect("peer stdin should remain open while peer is active");
        let mut bytes = serde_json::to_vec(&value).expect("peer command should encode");
        bytes.push(b'\n');
        stdin
            .write_all(&bytes)
            .expect("peer command should write to stdin");
        stdin.flush().expect("peer command should flush");
    }

    pub fn wait_for_status(&mut self, expected: &str) -> Value {
        self.wait_for_status_with_timeout(expected, PYTHON_PEER_COMMAND_TIMEOUT)
    }

    fn wait_for_observation_status(&mut self, expected: &str) -> Value {
        self.wait_for_status_with_timeout(
            expected,
            python_peer_observation_timeout() + PYTHON_PEER_COMMAND_TIMEOUT,
        )
    }

    fn wait_for_status_with_timeout(&mut self, expected: &str, timeout: Duration) -> Value {
        let status_line = self.status_rx.recv_timeout(timeout).unwrap_or_else(|_| {
            panic!(
                "legacy Python peer timed out waiting for status {expected:?}; stdout='{}' stderr='{}'",
                self.stdout.text(),
                self.stderr.text()
            )
        });
        let parsed: Value =
            serde_json::from_str(&status_line).expect("peer status line should be valid JSON");
        let actual = parsed.get("status").and_then(Value::as_str);
        assert_eq!(
            actual,
            Some(expected),
            "legacy Python peer reported unexpected status: {status_line}"
        );
        parsed
    }

    pub fn snapshot(&mut self) -> Value {
        self.command(json!({"command": "snapshot"}));
        self.wait_for_status("snapshot")
    }

    pub fn set_ready(&mut self, ready: bool) {
        self.command(json!({"command": "set_ready", "ready": ready}));
        self.wait_for_status("ready-command-sent");
    }

    pub fn send_chat_message(&mut self, message: &str) {
        self.command(json!({"command": "send_chat_message", "message": message}));
        self.wait_for_status("chat-command-sent");
    }

    pub fn set_room(&mut self, room: &str) {
        self.command(json!({"command": "set_room", "room": room}));
        self.wait_for_status("room-command-sent");
    }

    pub fn set_file(&mut self, name: &str) {
        self.command(json!({
            "command": "set_file",
            "file": {"name": name, "duration": 12.0, "size": 1234}
        }));
        self.wait_for_status("file-command-sent");
    }

    pub fn set_playlist(&mut self, files: &[&str]) {
        self.command(json!({"command": "set_playlist", "files": files}));
        self.wait_for_status("playlist-command-sent");
    }

    pub fn set_playlist_index(&mut self, index: usize) {
        self.command(json!({"command": "set_playlist_index", "index": index}));
        self.wait_for_status("playlist-index-command-sent");
    }

    pub fn request_controlled_room(&mut self, room: &str, password: &str) {
        self.command(json!({
            "command": "request_controlled_room",
            "room": room,
            "password": password
        }));
        self.wait_for_status("controlled-room-command-sent");
    }

    pub fn wait_for_user_ready(&mut self, username: &str, ready: bool) {
        self.command(json!({
            "command": "wait_for_user_ready",
            "username": username,
            "ready": ready,
            "timeoutSeconds": python_peer_observation_timeout().as_secs_f64()
        }));
        self.wait_for_observation_status("user-ready");
    }

    pub fn wait_for_user_room(&mut self, username: &str, room: &str) {
        self.command(json!({
            "command": "wait_for_user_room",
            "username": username,
            "room": room,
            "timeoutSeconds": python_peer_observation_timeout().as_secs_f64()
        }));
        self.wait_for_observation_status("user-room");
    }

    pub fn wait_for_user_file_name(&mut self, username: &str, file_name: &str) {
        self.command(json!({
            "command": "wait_for_user_file_name",
            "username": username,
            "fileName": file_name,
            "timeoutSeconds": python_peer_observation_timeout().as_secs_f64()
        }));
        self.wait_for_observation_status("user-file");
    }

    pub fn wait_for_chat_message(&mut self, username: &str, message: &str) {
        self.command(json!({
            "command": "wait_for_chat_message",
            "username": username,
            "message": message,
            "timeoutSeconds": python_peer_observation_timeout().as_secs_f64()
        }));
        self.wait_for_observation_status("chat-message");
    }

    pub fn wait_for_playlist(&mut self, files: &[&str]) {
        self.command(json!({
            "command": "wait_for_playlist",
            "files": files,
            "timeoutSeconds": python_peer_observation_timeout().as_secs_f64()
        }));
        self.wait_for_observation_status("playlist");
    }

    pub fn wait_for_playlist_index(&mut self, index: usize) {
        self.command(json!({
            "command": "wait_for_playlist_index",
            "index": index,
            "timeoutSeconds": python_peer_observation_timeout().as_secs_f64()
        }));
        self.wait_for_observation_status("playlist-index");
    }

    pub fn wait_for_local_controller(&mut self, controller: bool) {
        self.command(json!({
            "command": "wait_for_local_controller",
            "controller": controller,
            "timeoutSeconds": python_peer_observation_timeout().as_secs_f64()
        }));
        self.wait_for_observation_status("local-controller");
    }
}

impl Drop for PythonPeer {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
