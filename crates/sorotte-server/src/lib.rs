use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt::Write as _,
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use crate::room_roster::RoomRoster;
use md5::Md5;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer},
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use sorotte_lifecycle_evidence::{
    Disposition, ProcessRole, TargetKind, TransitionObservation, Trigger, emit_global,
};
use sorotte_protocol::{
    ChatPayload, CommitStartPayload, ControllerAuthPayload, DEFAULT_MAX_PROTOCOL_LINE_BYTES,
    DirectReadinessSurface, FilePayload, HelloPayload, IgnoringOnTheFlyPayload, ListPayload,
    ListUserEntry, MediaLoadIntent, MediaReadyPayload, MixedReadinessPolicy,
    NewControlledRoomPayload, PARTICIPANT_STATUS_MAX_BUFFERED_AHEAD_SECONDS,
    PARTICIPANT_STATUS_MAX_PLAYBACK_RATE, PARTICIPANT_STATUS_MAX_POSITION_SECONDS,
    PARTICIPANT_STATUS_MAX_SAMPLE_AGE_MILLIS, PARTICIPANT_STATUS_MIN_PLAYBACK_RATE,
    ParticipantPlaybackPhase, ParticipantPlaybackScope, ParticipantPlayerConnection,
    ParticipantReadiness, ParticipantReadinessUpdate, ParticipantStatusAvailability,
    ParticipantStatusCorrelation, ParticipantStatusReport, ParticipantStatusSnapshot,
    ParticipantStatusSnapshotMode, ParticipantStatusStateExtension, ParticipantStatusView,
    ParticipantTimelineKind, PingPayload, PlaybackBarrierDegradedReason,
    PlaybackBarrierParticipantPhase, PlaybackBarrierParticipantStatus, PlaybackBarrierPhase,
    PlaybackBarrierPolicy, PlaybackBarrierRecoveryDisposition, PlaybackBarrierRecoveryPayload,
    PlaybackBarrierRequestResultPayload, PlaybackBarrierSetExtension,
    PlaybackBarrierStateExtension, PlaybackBarrierStatusPayload, PlaybackBarrierTimeoutAction,
    PlayerReadinessAction, PlaylistIndexPayload, PlaystatePayload, PrepareMediaPayload,
    ProtocolError, ProtocolMessage, ReadinessIntentRequest, ReadinessMembershipIdentity,
    ReadinessMutationMetadata, ReadinessMutationSource, ReadinessRequestResultPayload,
    ReadinessRequestResultStatus, ReadinessSetExtension, ReadinessStateExtension, ReadyPayload,
    RecoveryStage, RoomBufferingPhase, RoomBufferingPolicy, RoomBufferingPolicyPayload,
    RoomBufferingStatusPayload, RoomPauseOwner, RoomReadinessSnapshot, RoomRef, RoomStartGatePhase,
    SOROTTE_PARTICIPANT_STATUS_V1, SOROTTE_PLAYBACK_BARRIER_V1, SOROTTE_PLEX_PLAYLIST_URIS_FEATURE,
    SOROTTE_READINESS_RECONNECT_TOKEN, SOROTTE_READINESS_V2, SetPayload, StartGateDegradedReason,
    StartParticipationRole, StartedAckPayload, StatePayload, TechnicalBlockCause,
    TechnicalPlayability, TechnicalPlayabilityPhase, TechnicalReadinessBlock,
    TechnicalReadinessReport, TransportBufferingReportPayload, UserReadinessIntent,
    UserReadinessMutationSource, UserSetPayload, canonical_playlist_files_from_change, decode_line,
    decode_message_line_items, encode_message_line, playlist_change_with_plex_sidecar,
};
use sorotte_protocol::{
    SOROTTE_LARGE_PROTOCOL_FRAMES_V1, SOROTTE_MAX_PROTOCOL_LINE_BYTES,
    SYNCPLAY_MAX_PROTOCOL_LINE_BYTES, message_fits_line_limit,
};
use sorotte_secret::SecretValue;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{
        Mutex, broadcast,
        mpsc::{Receiver, Sender, UnboundedSender, channel},
        watch,
    },
    task::{JoinHandle, JoinSet},
    time,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

const SYNCPLAY_COMPAT_VERSION: &str = "1.7.5";

#[derive(Clone, Copy)]
struct LifecycleAuthorityTransition {
    before: &'static str,
    after: &'static str,
}

#[cfg(test)]
#[derive(Clone, Debug, Eq, PartialEq)]
struct CapturedServerLifecycleTransition {
    transition: &'static str,
    trigger: Trigger,
    disposition: Disposition,
    identities: Vec<(&'static str, u64)>,
}

#[cfg(test)]
std::thread_local! {
    static CAPTURED_SERVER_LIFECYCLE_TRANSITIONS:
        std::cell::RefCell<Option<Vec<CapturedServerLifecycleTransition>>> =
            const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn capture_server_lifecycle_transitions<R>(
    action: impl FnOnce() -> R,
) -> (R, Vec<CapturedServerLifecycleTransition>) {
    CAPTURED_SERVER_LIFECYCLE_TRANSITIONS.with(|capture| {
        assert!(
            capture.replace(Some(Vec::new())).is_none(),
            "server lifecycle evidence capture must not be nested"
        );
    });
    let result = action();
    let transitions = CAPTURED_SERVER_LIFECYCLE_TRANSITIONS.with(|capture| {
        capture
            .borrow_mut()
            .take()
            .expect("server lifecycle evidence capture should remain active")
    });
    (result, transitions)
}

fn emit_server_lifecycle_transition(
    transition: &'static str,
    machine: &'static str,
    target: TargetKind,
    trigger: Trigger,
    disposition: Disposition,
    identities: &[(&'static str, u64)],
) {
    emit_server_lifecycle_state_transition(
        transition,
        machine,
        target,
        trigger,
        disposition,
        LifecycleAuthorityTransition {
            before: "server-pending",
            after: "server-committed",
        },
        identities,
    );
}

fn emit_server_lifecycle_state_transition(
    transition: &'static str,
    machine: &'static str,
    target: TargetKind,
    trigger: Trigger,
    disposition: Disposition,
    authority: LifecycleAuthorityTransition,
    identities: &[(&'static str, u64)],
) {
    #[cfg(test)]
    if CAPTURED_SERVER_LIFECYCLE_TRANSITIONS.with(|capture| {
        let mut capture = capture.borrow_mut();
        let Some(transitions) = capture.as_mut() else {
            return false;
        };
        transitions.push(CapturedServerLifecycleTransition {
            transition,
            trigger,
            disposition,
            identities: identities.to_vec(),
        });
        true
    }) {
        return;
    }
    let mut observation =
        TransitionObservation::new(ProcessRole::Server, "server-room", machine, transition)
            .target(target)
            .triggered_by(trigger)
            .authority(authority.before, authority.after)
            .effect("lifecycle-transition", "lifecycle-transition")
            .disposition(disposition);
    for (name, value) in identities.iter().copied().filter(|(_, value)| *value > 0) {
        observation = observation.identity(name, value);
    }
    let _ = emit_global(observation);
}

fn emit_server_playlist_snapshot_evidence(state: &RoomPlaylistState, trigger: Trigger) {
    let transition = if state.files.is_empty() {
        "PLAYLIST-SNAPSHOT-EMPTY-001"
    } else if state.selected_entry_identity().is_some() {
        "PLAYLIST-SNAPSHOT-SELECTED-001"
    } else {
        "PLAYLIST-SNAPSHOT-POPULATED-001"
    };
    let mut identities = vec![("playlist-epoch", state.epoch)];
    if let Some(index) = state.index.and_then(|index| u64::try_from(index).ok()) {
        identities.push(("playlist-index", index.saturating_add(1)));
    }
    emit_server_lifecycle_transition(
        transition,
        "playlist-selection",
        TargetKind::ServerState,
        trigger,
        Disposition::Applied,
        &identities,
    );
}

fn lowercase_hex(bytes: impl AsRef<[u8]>) -> String {
    let bytes = bytes.as_ref();
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}
const SERVER_REAL_VERSION: &str = SYNCPLAY_COMPAT_VERSION;
const SYNCPLAY_COMPAT_UPGRADE_URL: &str = "https://syncplay.pl";
const DEFAULT_OUTDATED_MOTD_TEMPLATE: &str =
    "You are using Syncplay {client_version} but a newer version is available from {upgrade_url}";
const SYNCPLAY_SERVER_MOTD_UNESCAPED_PLACEHOLDERS: &str =
    "Message of the Day has unescaped placeholders. All $ signs should be doubled ($$).";
const SYNCPLAY_SERVER_MOTD_TOO_LONG_PREFIX: &str = "Message of the Day is too long - maximum of";
const SYNCPLAY_SERVER_MAX_TEMPLATE_LENGTH: usize = 10_000;
const SYNCPLAY_PERSISTENT_ROOMS_NOTICE: &str = "NOTICE: This server uses persistent rooms, which means that the playlist information is stored between playback sessions. If you want to create a room where information is not saved then put -temp at the end of the room name.";
const SYNCPLAY_SERVER_PASSWORD_REQUIRED_ERROR: &str = "Password required";
const SYNCPLAY_SERVER_WRONG_PASSWORD_ERROR: &str = "Wrong password supplied";
const SYNCPLAY_CONTROLLED_ROOMS_MIN_VERSION: &str = "1.3.0";
const SYNCPLAY_USER_READY_MIN_VERSION: &str = "1.3.0";
const SYNCPLAY_SHARED_PLAYLIST_MIN_VERSION: &str = "1.4.0";
const SYNCPLAY_CHAT_MIN_VERSION: &str = "1.5.0";
const SYNCPLAY_UI_MODE_GRAPHICAL: &str = "GUI";
const SYNCPLAY_UI_MODE_UNKNOWN: &str = "Unknown";
// This value is part of controlled-room hash compatibility; keep it byte-stable.
const DEFAULT_CONTROLLED_ROOM_HASH_SALT: &str = "syncplay-rs-controlled-room-v1";
const DEFAULT_MAX_CHAT_MESSAGE_LENGTH: usize = 150;
const DEFAULT_MAX_USERNAME_LENGTH: usize = 16;
const DEFAULT_MAX_ROOM_NAME_LENGTH: usize = 35;
const DEFAULT_MAX_PERSISTENT_ROOMS: usize = 1_024;
const DEFAULT_MAX_PERSISTENT_ROOMS_PER_IDENTITY: usize = 64;
const DEFAULT_PERSISTENT_ROOM_CREATION_COOLDOWN_SECONDS: f64 = 1.0;
const DEFAULT_PERSISTENT_ROOM_INACTIVITY_EXPIRY_SECONDS: f64 = 30.0 * 24.0 * 60.0 * 60.0;
const PERSISTENT_ROOM_ACTIVITY_HEARTBEAT_MAX_INTERVAL_SECONDS: f64 = 30.0;
const UNATTRIBUTED_PERSISTENT_ROOM_OWNER_BUCKET: &str = "quota:legacy-unattributed";
const DEFAULT_MAX_FILENAME_LENGTH: usize = 250;
#[cfg(test)]
use sorotte_protocol::DEFAULT_PLAYLIST_MAX_ITEMS;
const SERVER_STATE_INTERVAL_SECONDS: f64 = 1.0;
const INITIAL_SERVER_STATE_DELAY_SECONDS: f64 = 0.1;
// GUI clients can spend tens of seconds doing local media-match fingerprinting
// or media-root scans. Keep room liveness tolerant of those local stalls while
// retaining shorter IO-specific timeouts below for handshakes and writes.
const PROTOCOL_TIMEOUT_SECONDS: f64 = 90.0;
const IO_TIMEOUT_SECONDS: f64 = 12.5;
const PING_MOVING_AVERAGE_WEIGHT: f64 = 0.85;
const SERVER_STATS_SNAPSHOT_INTERVAL_SECONDS: f64 = 3600.0;
const SERVER_STATS_DELAY_STEP_SECONDS: f64 = 5.0;
const SERVER_NETWORK_TICK_INTERVAL_SECONDS: f64 = 0.25;
const PLAYBACK_BARRIER_DEFAULT_TIMEOUT_SECONDS: f64 = 20.0;
const PLAYBACK_BARRIER_MIN_TIMEOUT_SECONDS: f64 = 1.0;
const PLAYBACK_BARRIER_MAX_TIMEOUT_SECONDS: f64 = 30.0;
const PLAYBACK_BARRIER_STARTED_TIMEOUT_SECONDS: f64 = 10.0;
const PLAYBACK_BARRIER_MAX_LOGICAL_MEDIA_ID_CHARS: usize = 2048;
const PLAYBACK_BARRIER_MAX_REQUEST_ID_BYTES: usize = 128;
const READINESS_MAX_OPERATION_ID_BYTES: usize = 128;
const READINESS_MAX_RETAINED_OPERATIONS_PER_MEMBERSHIP: usize = 256;
const READINESS_RECONNECT_TTL_SECONDS: f64 = PROTOCOL_TIMEOUT_SECONDS * 2.0;
const READINESS_RECONNECT_MAX_RETAINED: usize = 4_096;
const READINESS_USER_TRANSPORT_GRACE_SECONDS: f64 = 5.0;
const PARTICIPANT_STATUS_MAX_ABSOLUTE_ROOM_OFFSET_SECONDS: f64 = 86_400.0;
const PARTICIPANT_STATUS_FRESH_MILLIS: u64 = 3_000;
const PARTICIPANT_STATUS_DELAYED_MILLIS: u64 = 10_000;
// Superseded transports are forcibly closed and ordinary live connections
// time out after PROTOCOL_TIMEOUT_SECONDS. Retain displaced request identities
// across that lifetime plus two IO deadlines and shutdown scheduling margin.
const PLAYBACK_BARRIER_REQUEST_TOMBSTONE_TTL_SECONDS: f64 =
    PROTOCOL_TIMEOUT_SECONDS + (2.0 * IO_TIMEOUT_SECONDS) + SERVER_NETWORK_SHUTDOWN_GRACE_SECONDS;
const PLAYBACK_BARRIER_MAX_REQUEST_TOMBSTONES_PER_ROOM: usize = 4096;
const PLAYBACK_BARRIER_MAX_REQUEST_TOMBSTONES_GLOBAL: usize = 16_384;
const PLAYBACK_BARRIER_REQUEST_RETRY_MIN_MILLIS: u64 = 250;
const PLAYBACK_BARRIER_REQUEST_RETRY_MAX_MILLIS: u64 = 30_000;
// New identities are deliberately burst-tolerant for normal playlist skips,
// while remaining far below the rate needed to keep the 120-second replay
// window continuously saturated. Exact retries use the same identity and do
// not consume this budget.
const PLAYBACK_BARRIER_NEW_IDENTITY_RATE_WINDOW_SECONDS: f64 = 10.0;
const PLAYBACK_BARRIER_MAX_NEW_IDENTITIES_PER_CLIENT_WINDOW: usize = 16;
const PLAYBACK_BARRIER_MAX_NEW_IDENTITIES_PER_ROOM_WINDOW: usize = 64;
const ROOM_BUFFERING_DEFAULT_QUORUM_PERCENT: u32 = 75;
const ROOM_BUFFERING_DEFAULT_DEBOUNCE_SECONDS: f64 = 0.75;
const ROOM_BUFFERING_MAX_DEBOUNCE_SECONDS: f64 = 10.0;
const ROOM_BUFFERING_DEFAULT_RESUME_HYSTERESIS_SECONDS: f64 = 1.5;
const ROOM_BUFFERING_MAX_RESUME_HYSTERESIS_SECONDS: f64 = 15.0;
const ROOM_BUFFERING_DEFAULT_MAX_PAUSE_SECONDS: f64 = 30.0;
const ROOM_BUFFERING_MIN_MAX_PAUSE_SECONDS: f64 = 1.0;
const ROOM_BUFFERING_MAX_MAX_PAUSE_SECONDS: f64 = 60.0;
const ROOM_BUFFERING_REPORT_FRESHNESS_SECONDS: f64 = SERVER_STATE_INTERVAL_SECONDS * 3.0;
// Media-match signatures can push otherwise valid Set/List lines above the
// base Syncplay line size, especially when multiple users publish signatures.
const MAX_PROTOCOL_LINE_BYTES: usize = SOROTTE_MAX_PROTOCOL_LINE_BYTES;
const PROTOCOL_LINE_TOO_LONG_ERROR: &str = "Protocol line too long";
const CLIENT_OUTBOUND_QUEUE_CAPACITY: usize = 256;
// A reliable line gets a short chance to enter a temporarily full queue. If
// capacity does not recover, the client is explicitly closed and cleaned up.
const CLIENT_OUTBOUND_OVERLOAD_GRACE_MILLIS: u64 = 100;
const ACCEPTED_CLIENT_QUEUE_CAPACITY: usize = 1024;
const ACCEPT_RETRY_INITIAL_BACKOFF_MILLIS: u64 = 10;
const ACCEPT_RETRY_MAX_BACKOFF_MILLIS: u64 = 1_000;
const SERVER_NETWORK_SHUTDOWN_GRACE_SECONDS: f64 = 5.0;
const SERVER_PERSISTENCE_EVENT_CAPACITY: usize = 256;
const TLS_HANDSHAKE_TIMEOUT_SECONDS: f64 = IO_TIMEOUT_SECONDS;
const SERVER_WRITE_TIMEOUT_SECONDS: f64 = IO_TIMEOUT_SECONDS;
const TLS_REQUIRED_CERT_FILENAMES: [&str; 3] = ["privkey.pem", "cert.pem", "chain.pem"];
const TLS_CERT_ROTATION_MAX_RETRIES: u32 = 10;
const SYNCPLAY_SERVER_UNKNOWN_COMMAND_ERROR_PREFIX: &str = "Unknown command";
const SYNCPLAY_SERVER_NOT_JSON_ERROR_PREFIX: &str = "Not a json encoded string";
const SYNCPLAY_SERVER_LINE_DECODE_ERROR: &str = "Not a utf-8 string";
const SYNCPLAY_SERVER_NOT_KNOWN_ERROR: &str =
    "You must be known to server before sending this command";
const SYNCPLAY_SERVER_HELLO_ERROR: &str = "Not enough Hello arguments";

mod actor;
mod app;
mod auth;
mod backpressure;
mod casting;
mod compat;
mod frame_limits;
mod inbound;
mod local_clock;
mod messages;
mod network;
mod persistence;
mod persistence_actor;
mod resources;
mod room_roster;
mod runtime_api;
mod runtime_handlers;
mod runtime_maintenance;
mod runtime_playback_barrier;
mod runtime_readiness;
mod tls;

pub use actor::{ServerActorError, ServerActorHandle};
pub use app::ServerApp;
pub use backpressure::ServerOutboundBackpressureSnapshot;
pub use inbound::ServerClientCapabilities;
pub use network::{
    run_server_network_loop_until_shutdown, run_server_network_loops_and_shutdown_actor,
    run_server_network_loops_until_shutdown,
};
pub use persistence::{RoomPersistenceError, StatsPersistenceError};
pub use persistence_actor::{
    ServerPersistenceEffect, ServerPersistenceEvent, ServerPersistenceWorkerKind,
    persistence_workers_awaiting_join,
};
pub use resources::{ServerResourceLimits, ServerResourceSnapshot};
pub use room_roster::RoomRosterError;

pub(crate) use auth::{RoomPasswordCheckError, RoomPasswordProvider, generate_server_salt};
pub(crate) use backpressure::ServerOutboundBackpressureMetrics;
pub(crate) use compat::*;
pub(crate) use inbound::{
    ServerHelloCommand, ServerInboundCommand, ServerPlaylistIndexPrecondition, ServerSetCommand,
    ServerSharedFile, ServerStateCommand, normalize_server_protocol_message,
};
pub(crate) use messages::*;
#[cfg(test)]
pub(crate) use network::read_network_line_from_stream;
pub(crate) use persistence::{PersistedRoomState, RoomPersistenceStore, StatsPersistenceStore};
pub(crate) use persistence_actor::{RoomPersistenceService, StatsPersistenceService};
pub(crate) use tls::{
    TlsCertificateBundleFingerprint, TlsCertificateBundleSnapshot, load_tls_server_config,
    load_tls_server_config_from_snapshot, read_tls_certificate_bundle_snapshot,
};
#[cfg(test)]
pub(crate) use tls::{
    TlsCertificateBundleMetadataClock, read_tls_certificate_bundle_snapshot_with_test_hook,
    read_tls_certificate_bundle_snapshot_with_test_reader, tls_certificate_bundle_fingerprint,
};

#[derive(Debug, Clone, PartialEq)]
pub struct ServerSession {
    pub username: String,
    pub room: String,
    pub version: String,
    pub capabilities: ServerClientCapabilities,
    pub(crate) file: Option<ServerSharedFile>,
    pub(crate) file_evidence: Option<sorotte_protocol::file_privacy::FilePublication>,
    // Identifies the finish witnessed by this uninterrupted publication.
    file_end_revision: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum ServerRuntimeError {
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    RoomRoster(#[from] RoomRosterError),
    #[error(transparent)]
    StatsPersistence(#[from] StatsPersistenceError),
    #[error(transparent)]
    RoomPersistence(#[from] RoomPersistenceError),
    #[error("failed to read permanent rooms file '{path}': {source}")]
    PermanentRoomsFileRead {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("missing session for client id '{0}'")]
    MissingSession(String),
    #[error("hello payload is missing required username, room, or version")]
    InvalidHello,
    #[error("{0} persistence worker is unavailable")]
    PersistenceWorkerUnavailable(&'static str),
    #[error("cannot reconfigure the persistent-room database while room '{0}' is occupied")]
    PersistentRoomDatabaseReconfigurationBusy(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ServerNetworkError {
    #[error(transparent)]
    Actor(#[from] ServerActorError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(
        "client '{client_id}' disconnected after sustained outbound overload at queue depth {queue_depth}"
    )]
    OutboundOverload {
        client_id: String,
        queue_depth: usize,
    },
    #[error(
        "server network shutdown exceeded its {timeout_millis} ms grace period with {acceptor_tasks} acceptor task(s) and {session_tasks} client session task(s) still active"
    )]
    ShutdownTimeout {
        timeout_millis: u64,
        acceptor_tasks: usize,
        session_tasks: usize,
    },
}

/// Errors from the production lifecycle boundary. Network teardown and the
/// actor durability barrier are both attempted, and a dual failure preserves
/// both causes for diagnostics.
#[derive(Debug, thiserror::Error)]
pub enum ServerLifecycleError {
    #[error("server network failed: {0}")]
    Network(ServerNetworkError),
    #[error("server actor shutdown failed: {0}")]
    Shutdown(ServerActorError),
    #[error("server network failed: {network}; server actor shutdown also failed: {shutdown}")]
    NetworkAndShutdown {
        network: ServerNetworkError,
        shutdown: ServerActorError,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectedProtocolMessage {
    pub client_id: String,
    pub message: ProtocolMessage,
}

impl DirectedProtocolMessage {
    fn new(client_id: impl Into<String>, message: ProtocolMessage) -> Self {
        Self {
            client_id: client_id.into(),
            message,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DirectedOutboundLine {
    pub client_id: String,
    pub line: String,
    pub delivery: ServerOutboundDelivery,
}

impl std::fmt::Debug for DirectedOutboundLine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DirectedOutboundLine")
            .field("client_id", &self.client_id)
            .field("line_bytes", &self.line.len())
            .field("delivery", &self.delivery)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerOutboundDelivery {
    Reliable,
    CoalesciblePeriodicState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRuntimeDispatch {
    pub outbound_lines: Vec<DirectedOutboundLine>,
    pub transport_actions: Vec<DirectedTransportAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerTransportAction {
    StartTls,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectedTransportAction {
    pub client_id: String,
    pub action: ServerTransportAction,
}

impl DirectedTransportAction {
    fn new(client_id: impl Into<String>, action: ServerTransportAction) -> Self {
        Self {
            client_id: client_id.into(),
            action,
        }
    }
}

#[derive(Debug)]
pub struct ServerRuntime {
    casting: Option<casting::Service>,
    cast_transport: bool,
    room_roster: RoomRoster,
    sessions: BTreeMap<String, ServerSession>,
    room_controllers: BTreeMap<String, BTreeSet<String>>,
    room_playlists: BTreeMap<String, RoomPlaylistState>,
    room_playback_states: BTreeMap<String, RoomPlaybackState>,
    room_playback_barriers: BTreeMap<String, RoomPlaybackBarrier>,
    room_buffering_controls: BTreeMap<String, RoomBufferingControl>,
    room_readiness: BTreeMap<String, RoomReadinessCoordinator>,
    readiness_reconnect_cache: BTreeMap<[u8; 32], DetachedReadinessMembership>,
    readiness_reconnect_identity_by_client: BTreeMap<String, SecretValue>,
    mixed_readiness_policy: MixedReadinessPolicy,
    pending_user_transport_by_client: BTreeMap<String, PendingUserTransportTransition>,
    next_readiness_membership_epoch: u64,
    /// Superseded transport identities awaiting network teardown after a
    /// newer connection recovered their playback lifecycle. Fenced clients
    /// cannot dispatch any protocol command, and a later disconnect therefore
    /// cannot degrade the replacement owner.
    playback_barrier_fenced_clients: BTreeSet<String>,
    /// Recently displaced application operations. Current identity remains
    /// canonical in the barrier or buffering control; only retired identities
    /// consume this time-bounded, per-room and globally bounded replay cache.
    playback_barrier_request_tombstones:
        BTreeMap<(String, PlaybackBarrierRequestId), PlaybackBarrierRequestTombstone>,
    playback_barrier_request_tombstone_policy: PlaybackBarrierRequestTombstonePolicy,
    playback_barrier_request_clock_started_at: Instant,
    #[cfg(test)]
    playback_barrier_request_clock_override_seconds: Option<f64>,
    playback_barrier_new_identity_rate_policy: PlaybackBarrierNewIdentityRatePolicy,
    playback_barrier_new_identity_rate_by_client:
        BTreeMap<String, VecDeque<PlaybackBarrierNewIdentityRateEvent>>,
    playback_barrier_new_identity_rate_by_room:
        BTreeMap<String, VecDeque<PlaybackBarrierNewIdentityRateEvent>>,
    /// Highest accepted/consumed request nonce for each live connection.
    /// This bounds duplicate suppression to live sessions and prevents
    /// delayed requests from older room generations replaying as fresh user
    /// intent, including after a room switch.
    playback_barrier_request_nonces: BTreeMap<String, u64>,
    next_playback_barrier_generation: u64,
    next_playback_barrier_revision: u64,
    client_playback_states: BTreeMap<String, ClientPlaybackState>,
    client_participant_status: BTreeMap<String, RetainedParticipantStatus>,
    client_participant_status_last_sequence: BTreeMap<String, u64>,
    room_participant_status_scopes: BTreeMap<String, RoomParticipantStatusScope>,
    room_participant_status_snapshot_revisions: BTreeMap<String, u64>,
    participant_status_snapshot_cache: BTreeMap<String, CachedParticipantStatusSnapshot>,
    client_room_join_sequence: BTreeMap<String, u64>,
    next_room_join_sequence: u64,
    client_state_counters: BTreeMap<String, ClientStateCounters>,
    client_last_state_update_at: BTreeMap<String, f64>,
    client_next_periodic_state_at: BTreeMap<String, f64>,
    /// Last wall-clock value observed by the periodic scheduler. Network
    /// cadence is driven by a monotonic timer, but protocol timestamps are
    /// wall-clock seconds, so a rollback must rebase every pending deadline.
    client_peer_ips: BTreeMap<String, String>,
    time_now_override_seconds: Option<f64>,
    local_clock: local_clock::ServerLocalClock,
    last_ping_challenge_timestamp: Option<f64>,
    resource_limits: ServerResourceLimits,
    room_password_provider: RoomPasswordProvider,
    server_password_token: Option<SecretValue>,
    motd_template: Option<String>,
    stats_persistence: Option<StatsPersistenceService>,
    stats_snapshot_start_delay_seconds: f64,
    stats_snapshot_interval_seconds: f64,
    stats_next_snapshot_at_seconds: Option<f64>,
    tls_cert_path: Option<PathBuf>,
    tls_server_config: Option<Arc<ServerConfig>>,
    tls_context_available: bool,
    server_accepts_tls: bool,
    tls_certificate_bundle_fingerprint: Option<TlsCertificateBundleFingerprint>,
    #[cfg(test)]
    tls_certificate_bundle_metadata_clock: Option<TlsCertificateBundleMetadataClock>,
    tls_rotation_attempts: u32,
    pending_transport_actions: Vec<DirectedTransportAction>,
    persistent_rooms_enabled: bool,
    max_persistent_rooms: usize,
    max_persistent_rooms_per_identity: usize,
    persistent_room_creation_cooldown_seconds: f64,
    persistent_room_inactivity_expiry_seconds: f64,
    persistent_room_owner_by_room: BTreeMap<String, String>,
    persistent_room_created_at_by_room: BTreeMap<String, f64>,
    // Elapsed clock for cooldowns and retention. Per-room creation times above are persisted wall times.
    persistent_room_last_creation_by_identity: BTreeMap<String, f64>,
    persistent_room_last_activity_at: BTreeMap<String, f64>,
    persistent_room_quota_secret: [u8; 32],
    isolate_rooms: bool,
    chat_enabled: bool,
    readiness_enabled: bool,
    max_chat_message_length: usize,
    max_username_length: usize,
    room_persistence: Option<RoomPersistenceService>,
    persisted_room_names: BTreeSet<String>,
    next_room_persistence_version: u64,
    persistence_events: broadcast::Sender<ServerPersistenceEvent>,
    persistence_degraded_worker_count: Arc<AtomicUsize>,
    permanent_rooms: BTreeSet<String>,
}

#[derive(Clone, PartialEq, Eq, Default)]
struct RoomPlaylistState {
    files: Vec<String>,
    index: Option<i64>,
    epoch: u64,
}

impl RoomPlaylistState {
    /// Two independent appends commute if the editor's entire prefix
    /// survives. Never rebase a selection, deletion, reorder or replay.
    fn rebase_append(
        &self,
        files: &mut Vec<String>,
        base: &mut sorotte_protocol::PlaylistEditBase,
    ) {
        if let Some(prefix) = base.append_from
            && prefix > 0
            && prefix < files.len()
            && base.epoch < self.epoch
            && !base.replay
            && self.files.starts_with(&files[..prefix])
        {
            // Preserve every existing occurrence, including duplicates in older
            // playlists. Only the editor's suffix is a set of new additions.
            let additions =
                sorotte_player_api::unique_playlist_additions(&self.files, files.split_off(prefix));
            files.clone_from(&self.files);
            files.extend(additions.into_iter().map(|(key, _)| key));
            base.epoch = self.epoch;
            base.index = self.index;
        }
    }

    fn normalize_index(&mut self) -> bool {
        let normalized = if self.files.is_empty() {
            None
        } else {
            Some(self.index.unwrap_or(0).clamp(
                0,
                i64::try_from(self.files.len() - 1).expect("playlist item limit must fit in i64"),
            ))
        };
        let changed = self.index != normalized;
        self.index = normalized;
        changed
    }

    fn selected_entry_identity(&self) -> Option<(i64, &str)> {
        let index = self.index?;
        let index_usize = usize::try_from(index).ok()?;
        self.files
            .get(index_usize)
            .map(|file| (index, file.as_str()))
    }

    fn accepts_index(&self, index: Option<i64>) -> bool {
        match index {
            None => self.files.is_empty(),
            Some(_) if self.files.is_empty() => false,
            Some(index) => {
                index >= 0 && usize::try_from(index).is_ok_and(|index| index < self.files.len())
            }
        }
    }

    fn retire_invalid_selected_index(&mut self) -> bool {
        let Some(index) = self.index else {
            return false;
        };
        if self.accepts_index(Some(index)) {
            return false;
        }
        self.index = None;
        true
    }

    fn advance_epoch(&mut self) -> u64 {
        self.epoch = self
            .epoch
            .checked_add(1)
            .expect("canonical playlist epoch exhausted");
        self.epoch
    }
}

impl std::fmt::Debug for RoomPlaylistState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RoomPlaylistState")
            .field("files_count", &self.files.len())
            .field("index", &self.index)
            .field("epoch", &self.epoch)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct RoomPlaybackState {
    position: f64,
    paused: bool,
    set_by: Option<String>,
    updated_at_seconds: f64,
}

impl Default for RoomPlaybackState {
    fn default() -> Self {
        Self::new_at(0.0)
    }
}

impl RoomPlaybackState {
    fn new_at(updated_at_seconds: f64) -> Self {
        Self {
            position: 0.0,
            paused: true,
            set_by: None,
            updated_at_seconds,
        }
    }

    fn position_at(&self, now_seconds: f64) -> f64 {
        if self.paused {
            return self.position;
        }
        let elapsed_seconds = now_seconds - self.updated_at_seconds;
        if elapsed_seconds.is_finite() && elapsed_seconds > 0.0 {
            self.position + elapsed_seconds
        } else {
            self.position
        }
    }

    fn aged_at(&self, now_seconds: f64) -> Self {
        let mut aged = self.clone();
        aged.position = self.position_at(now_seconds);
        aged.updated_at_seconds = now_seconds;
        aged
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ClientPlaybackState {
    position: Option<f64>,
    updated_at_seconds: f64,
    transport_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
struct RetainedParticipantStatus {
    report: ParticipantStatusReport,
    received_at_seconds: f64,
    max_projected_report_age_ms: MonotonicParticipantStatusAge,
    projected_availability: MonotonicParticipantStatusAvailability,
    forward_delay_ms: Option<u64>,
    room: String,
    username: String,
    room_join_sequence: u64,
}

#[derive(Debug)]
struct MonotonicParticipantStatusAge(AtomicU64);

impl MonotonicParticipantStatusAge {
    fn new(age_ms: u64) -> Self {
        Self(AtomicU64::new(age_ms))
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn set(&self, age_ms: u64) {
        self.0.fetch_max(age_ms, Ordering::Relaxed);
    }
}

impl Clone for MonotonicParticipantStatusAge {
    fn clone(&self) -> Self {
        Self::new(self.get())
    }
}

impl PartialEq for MonotonicParticipantStatusAge {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

#[derive(Debug)]
struct MonotonicParticipantStatusAvailability(AtomicU8);

impl MonotonicParticipantStatusAvailability {
    fn new(availability: ParticipantStatusAvailability) -> Self {
        Self(AtomicU8::new(Self::code(availability)))
    }

    fn advance(&self, availability: ParticipantStatusAvailability) -> bool {
        let next = Self::code(availability);
        self.0.fetch_max(next, Ordering::Relaxed) < next
    }

    const fn code(availability: ParticipantStatusAvailability) -> u8 {
        match availability {
            ParticipantStatusAvailability::Fresh => 1,
            ParticipantStatusAvailability::Delayed => 2,
            ParticipantStatusAvailability::Stale => 3,
            ParticipantStatusAvailability::AwaitingReport
            | ParticipantStatusAvailability::Unsupported
            | ParticipantStatusAvailability::Unavailable => 0,
        }
    }
}

impl Clone for MonotonicParticipantStatusAvailability {
    fn clone(&self) -> Self {
        Self(AtomicU8::new(self.0.load(Ordering::Relaxed)))
    }
}

impl PartialEq for MonotonicParticipantStatusAvailability {
    fn eq(&self, other: &Self) -> bool {
        self.0.load(Ordering::Relaxed) == other.0.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RoomParticipantStatusScope {
    // Earliest transport revision connected to this one solely by edits
    // preserving the selected occurrence. All other transitions break the chain.
    retained_since: Option<u64>,
    pending_start: Option<sorotte_protocol::PlaylistStart>,
    terminal: bool,
    // Original confirmed pause, even while replay is suspended. The
    // playlist row or an uninterrupted file publisher must still exist.
    end_revision: Option<u64>,
    media_generation: u64,
    transport_revision: u64,
}

impl RoomParticipantStatusScope {
    fn retains(self, revision: u64) -> bool {
        self.retained_since
            .is_some_and(|first| (first..self.transport_revision).contains(&revision))
    }
}

impl Default for RoomParticipantStatusScope {
    fn default() -> Self {
        Self {
            retained_since: None,
            pending_start: None,
            terminal: false,
            end_revision: None,
            media_generation: 1,
            transport_revision: 1,
        }
    }
}

impl RoomParticipantStatusScope {
    fn to_wire(self, state_revision: Option<u64>) -> ParticipantPlaybackScope {
        let scope = ParticipantPlaybackScope::new(self.media_generation)
            .with_transport_revision(self.transport_revision);
        if let Some(state_revision) = state_revision {
            scope.with_state_revision(state_revision)
        } else {
            scope
        }
    }
}

#[derive(Debug, Clone)]
struct CachedParticipantStatusSnapshot {
    generated_at_bits: u64,
    snapshot: ParticipantStatusSnapshot,
}

impl ClientPlaybackState {
    fn new(
        position: Option<f64>,
        updated_at_seconds: f64,
        transport_revision: Option<u64>,
    ) -> Self {
        Self {
            position,
            updated_at_seconds,
            transport_revision,
        }
    }

    fn position_at(&self, room_paused: bool, now_seconds: f64) -> Option<f64> {
        let position = self.position?;
        if room_paused {
            return Some(position);
        }
        let elapsed_seconds = now_seconds - self.updated_at_seconds;
        if elapsed_seconds.is_finite() && elapsed_seconds > 0.0 {
            Some(position + elapsed_seconds)
        } else {
            Some(position)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
struct ClientStateCounters {
    // A client can report an old decoder position after acknowledging a
    // forced clock. Keep revision support across switches on this connection.
    revisioned_playback: bool,
    awaiting_room_alignment: bool,
    server_ignoring_on_the_fly: u32,
    pending_client_ignoring_on_the_fly: Option<u32>,
    pending_client_latency_calculation: Option<f64>,
    pending_client_latency_calculation_arrival_time: Option<f64>,
    ping_rtt_seconds: f64,
    ping_average_rtt_seconds: f64,
    ping_forward_delay_seconds: f64,
    ping_metrics_observed_at_seconds: Option<f64>,
    ping_metrics_wall_observed_at_seconds: Option<f64>,
    outstanding_ping_challenges: VecDeque<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
struct RoomPlaybackBarrierParticipant {
    username: String,
    status: PlaybackBarrierParticipantStatus,
}

#[derive(Debug, Clone, PartialEq)]
struct RoomPlaybackBarrier {
    prepare: PrepareMediaPayload,
    /// Retained after the barrier becomes terminal so an idempotent retry can
    /// replay the canonical lifecycle without making the commit active again.
    commit: Option<CommitStartPayload>,
    initiator_client_id: String,
    initiator_session_sequence: u64,
    initiator_username: String,
    participants: BTreeMap<String, RoomPlaybackBarrierParticipant>,
    excluded_unsupported_clients: BTreeSet<String>,
    phase: PlaybackBarrierPhase,
    state_revision: Option<u64>,
    readiness_revision: Option<u64>,
    deadline: f64,
    started_deadline: Option<f64>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PlaybackBarrierRequestId(String);

impl PlaybackBarrierRequestId {
    fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl std::fmt::Debug for PlaybackBarrierRequestId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("<redacted-playback-request-id>")
    }
}

#[derive(Clone, PartialEq)]
struct PlaybackBarrierRequestTombstone {
    request_nonce: u64,
    logical_media_id_digest: Option<[u8; 32]>,
    media_generation: u64,
    retain_until_seconds: f64,
}

impl std::fmt::Debug for PlaybackBarrierRequestTombstone {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlaybackBarrierRequestTombstone")
            .field("request_nonce", &self.request_nonce)
            .field(
                "logical_media_id_digest",
                &self.logical_media_id_digest.as_ref().map(|_| "<redacted>"),
            )
            .field("media_generation", &self.media_generation)
            .field("retain_until_seconds", &self.retain_until_seconds)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PlaybackBarrierRequestTombstonePolicy {
    ttl_seconds: f64,
    max_per_room: usize,
    max_global: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PlaybackBarrierNewIdentityRatePolicy {
    window_seconds: f64,
    max_per_client: usize,
    max_per_room: usize,
}

impl Default for PlaybackBarrierNewIdentityRatePolicy {
    fn default() -> Self {
        Self {
            window_seconds: PLAYBACK_BARRIER_NEW_IDENTITY_RATE_WINDOW_SECONDS,
            max_per_client: PLAYBACK_BARRIER_MAX_NEW_IDENTITIES_PER_CLIENT_WINDOW,
            max_per_room: PLAYBACK_BARRIER_MAX_NEW_IDENTITIES_PER_ROOM_WINDOW,
        }
    }
}

#[derive(Clone, PartialEq)]
struct PlaybackBarrierNewIdentityRateEvent {
    username: String,
    room_name: String,
    request_id: Option<PlaybackBarrierRequestId>,
    request_nonce: u64,
    observed_at_seconds: f64,
}

impl PlaybackBarrierNewIdentityRateEvent {
    fn matches_operation(
        &self,
        username: &str,
        room_name: &str,
        request_id: Option<&str>,
        request_nonce: u64,
    ) -> bool {
        self.username == username
            && self.room_name == room_name
            && self
                .request_id
                .as_ref()
                .map(|request_id| request_id.0.as_str())
                == request_id
            && self.request_nonce == request_nonce
    }
}

impl std::fmt::Debug for PlaybackBarrierNewIdentityRateEvent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlaybackBarrierNewIdentityRateEvent")
            .field("username", &self.username)
            .field("room_name", &self.room_name)
            .field(
                "request_id",
                &self.request_id.as_ref().map(|_| "<redacted>"),
            )
            .field("request_nonce", &self.request_nonce)
            .field("observed_at_seconds", &self.observed_at_seconds)
            .finish()
    }
}

impl Default for PlaybackBarrierRequestTombstonePolicy {
    fn default() -> Self {
        Self {
            ttl_seconds: PLAYBACK_BARRIER_REQUEST_TOMBSTONE_TTL_SECONDS,
            max_per_room: PLAYBACK_BARRIER_MAX_REQUEST_TOMBSTONES_PER_ROOM,
            max_global: PLAYBACK_BARRIER_MAX_REQUEST_TOMBSTONES_GLOBAL,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DisplacedPlaybackBarrierRequest {
    request_nonce: u64,
    logical_media_id_digest: Option<[u8; 32]>,
    media_generation: u64,
}

#[derive(Debug, Clone, PartialEq)]
struct RoomBufferingParticipantReport {
    username: String,
    buffering: bool,
    buffered_seconds: Option<f64>,
    reported_at_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct RoomBufferingControl {
    config: RoomBufferingPolicyPayload,
    requested_config: RoomBufferingPolicyPayload,
    configured_by_client_id: String,
    configured_by_username: String,
    reports: BTreeMap<String, RoomBufferingParticipantReport>,
    condition_active_since: Option<f64>,
    condition_clear_since: Option<f64>,
    paused_by_policy: bool,
    pause_deadline: Option<f64>,
    fail_open_latched: bool,
    /// Retain the request identity for retries, but never accept predecessor
    /// reports or reuse its generation after canonical selection changes.
    retired_for_selection: bool,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ReadinessOperationId(String);

impl ReadinessOperationId {
    fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl std::fmt::Debug for ReadinessOperationId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("<redacted-readiness-operation-id>")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AcceptedReadinessOperation {
    membership_epoch: u64,
    desired: UserReadinessIntent,
    source: UserReadinessMutationSource,
    target_username: Option<String>,
    accepted_revision: u64,
    accepted_user_intent_revision: u64,
}

#[derive(Debug, Clone, PartialEq)]
struct ServerReadinessParticipant {
    client_id: String,
    record: ParticipantReadiness,
    initialization_open: bool,
    highest_request_nonce: u64,
    accepted_operations: BTreeMap<ReadinessOperationId, AcceptedReadinessOperation>,
    pending_automatic_pause_owner: Option<RoomPauseOwner>,
    last_technical_observed_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
struct RoomReadinessCoordinator {
    revision: u64,
    /// Monotonic fence for canonical room transport authority. Unlike the
    /// readiness revision, this changes only when a playstate or pause-owner
    /// transition establishes newer transport authority.
    transport_authority_revision: u64,
    media_generation: Option<u64>,
    start_gate_phase: RoomStartGatePhase,
    pause_owner: RoomPauseOwner,
    participants: BTreeMap<String, ServerReadinessParticipant>,
}

impl Default for RoomReadinessCoordinator {
    fn default() -> Self {
        Self {
            revision: 0,
            transport_authority_revision: 0,
            media_generation: None,
            start_gate_phase: RoomStartGatePhase::Inactive,
            pause_owner: RoomPauseOwner::None,
            participants: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct DetachedReadinessMembership {
    room_name: String,
    username: String,
    membership_epoch: u64,
    user_intent: UserReadinessIntent,
    user_intent_revision: u64,
    last_user_mutation: Option<ReadinessMutationMetadata>,
    last_technical_report_sequence: u64,
    initialization_open: bool,
    accepted_operations: BTreeMap<ReadinessOperationId, AcceptedReadinessOperation>,
    room_readiness_revision: u64,
    detached_at_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct PendingUserTransportTransition {
    room_name: String,
    actor: String,
    desired_paused: bool,
    evidence: PendingUserTransportEvidence,
    // A revisioned Seek is not interchangeable with a player sample.
    control: Option<inbound::ServerPlaystateCommand>,
    client_counter: Option<u32>,
    transport_authority_revision: u64,
    expires_at_seconds: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingUserTransportEvidence {
    AcceptedIndirectAction,
    UnclassifiedObservation,
}
#[cfg(test)]
mod tests;
