use serde_json::Value;
pub use sorotte_client_core::ConnectionPhase;
use sorotte_client_core::{
    AutoplayCountdownNotification, ChatNotification, ClientEffect, ClientEffectError,
    ClientPlayerIo, ClientRuntime, ClientSession, ClientSessionUpdate,
    ControlledRoomCreationNotification, ControllerAuthTransitionNotification, CoordinatorCommandId,
    ExternalPlayerAvailability, FileSize, LogicalMediaId, MediaLoadIntent, MediaLoadPlan,
    MediaTransportKind, PendingProtocolLine, PlaybackBarrierRoomBufferingConfig,
    PlaybackBarrierStartConfig, PlaybackBarrierTimeoutAction, PlaybackCoordinationSnapshot,
    PlaybackCoordinatorAction, PlaybackCoordinatorConfig, PrivacyMode, ProtocolLineLease,
    QueuedRuntimeControl, ReconnectStateRestoreCorrectionMetrics,
    ReconnectStateRestoreCorrectionStateSnapshot, ReconnectTransitionNotification,
    RoomPlaystateView, UserChangeNotification,
};
use sorotte_lifecycle_evidence::{
    Disposition, ProcessRole, TargetKind, TransitionObservation, Trigger, emit_global,
};
use sorotte_player_api::{
    PlayerAdapter, PlayerCommandId, PlayerError, PlayerMediaGeneration,
    PlayerPlaybackTelemetryUpdate, PlayerTransportTelemetryUpdate,
};
pub use sorotte_plex::PlexClientConfig;
use sorotte_plex::{
    cache::PlexMatchCache,
    http::PlexHttpClient,
    timeline::{PlexSyncEngine, PlexWatchEvent},
};
use sorotte_protocol::{
    DirectReadinessSurface, ProtocolError, ProtocolMessage, StatePayload, decode_message_line_items,
};
use sorotte_secret::SecretValue;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::{
    runtime_config::{
        ClientConfig, RoomBufferingPolicy, StartSynchronizationPolicy, StartTimeoutAction,
        StreamingPlaybackConfig, StreamingQualityDowngradeSuggestion,
    },
    stored_settings::AutoplayThresholdOverride,
};

const PLEX_SYNC_PUMP_INTERVAL: Duration = Duration::from_secs(1);
const PLAYER_INTEGRATION_MAINTENANCE_INTERVAL: Duration = Duration::from_millis(100);

type ApplicationPlexSyncEngine = PlexSyncEngine<PlexHttpClient>;

struct ClientPlexService {
    engine: Option<ApplicationPlexSyncEngine>,
    worker: Option<tokio::task::JoinHandle<ClientPlexWorkerResult>>,
    cache_path: Option<PathBuf>,
    next_tick_due_at: Option<Instant>,
}

struct ClientPlexWorkerResult {
    engine: ApplicationPlexSyncEngine,
    cache_save_error: Option<String>,
}

#[derive(Clone, PartialEq, Default)]
pub struct ClientApplicationSettings {
    pub config: ClientConfig,
    pub active_room: Option<String>,
}

impl ClientApplicationSettings {
    pub fn new(config: ClientConfig) -> Self {
        Self {
            config,
            active_room: None,
        }
    }

    pub fn with_active_room(mut self, active_room: impl Into<String>) -> Self {
        self.active_room = Some(active_room.into());
        self
    }
}

impl std::fmt::Debug for ClientApplicationSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClientApplicationSettings")
            .field("config", &self.config)
            .field("has_active_room", &self.active_room.is_some())
            .finish()
    }
}

/// Result of applying the decodable prefix of one transport line.
///
/// A command-level decode error is retained separately so adapters can publish
/// effects produced by earlier commands before they surface the error. Errors
/// while parsing the line itself or applying a decoded command are still
/// returned immediately.
pub struct ProtocolLineApplyOutcome {
    pub state_sync_emitted: bool,
    pub applied_message_count: usize,
    pub trailing_decode_error: Option<ProtocolError>,
}

#[derive(Clone, PartialEq)]
pub enum ClientCommand {
    Connect {
        endpoint: String,
    },
    BeginConnecting,
    InitializeSessionIdentity {
        username: String,
        room: String,
    },
    TransportConnected,
    Reconnect {
        attempt: u32,
    },
    Disconnect {
        now_seconds: f64,
    },
    ReceiveProtocolLine {
        line: String,
        received_at_seconds: f64,
    },
    SetRoom {
        room: String,
        default_room_fallback: bool,
    },
    SetReady {
        username: Option<String>,
        ready: Option<bool>,
        manually_initiated: bool,
    },
    SetReadyFrom {
        username: Option<String>,
        ready: Option<bool>,
        manually_initiated: bool,
        surface: DirectReadinessSurface,
    },
    OpenMedia {
        path: String,
    },
    PlayerPlaybackObserved(PlayerPlaybackTelemetryUpdate),
    UpdateSettings(Box<ClientApplicationSettings>),
    SendChat(String),
    RequestUserList,
    SetPlaylistIndex(i64),
    AdvancePlaylistIndex,
    QueuePlaylistItem {
        file_name: String,
        select_after_queue: bool,
    },
    DeletePlaylistIndex(i64),
    UndoPlaylistChange,
    ShuffleRemainingPlaylist,
    ShuffleEntirePlaylist,
    UndoSeek,
    SeekToPosition(f64),
    SeekByOffset(f64),
    TogglePause,
    SetPaused(bool),
    RequestControllerAuth {
        room: String,
        password: SecretValue,
    },
}

impl std::fmt::Debug for ClientCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReceiveProtocolLine {
                line,
                received_at_seconds,
            } => formatter
                .debug_struct("ReceiveProtocolLine")
                .field("line_bytes", &line.len())
                .field("received_at_seconds", received_at_seconds)
                .finish(),
            Self::OpenMedia { .. } => formatter
                .debug_struct("OpenMedia")
                .field("path", &sorotte_secret::REDACTED_SECRET)
                .finish(),
            Self::RequestControllerAuth { room, password } => formatter
                .debug_struct("RequestControllerAuth")
                .field("room", room)
                .field("password", password)
                .finish(),
            Self::Connect { .. } => formatter.write_str("Connect"),
            Self::BeginConnecting => formatter.write_str("BeginConnecting"),
            Self::InitializeSessionIdentity { .. } => {
                formatter.write_str("InitializeSessionIdentity")
            }
            Self::TransportConnected => formatter.write_str("TransportConnected"),
            Self::Reconnect { .. } => formatter.write_str("Reconnect"),
            Self::Disconnect { .. } => formatter.write_str("Disconnect"),
            Self::SetRoom { .. } => formatter.write_str("SetRoom"),
            Self::SetReady { .. } => formatter.write_str("SetReady"),
            Self::SetReadyFrom { .. } => formatter.write_str("SetReadyFrom"),
            Self::PlayerPlaybackObserved(_) => formatter.write_str("PlayerPlaybackObserved"),
            Self::UpdateSettings(_) => formatter.write_str("UpdateSettings"),
            Self::SendChat(_) => formatter.write_str("SendChat"),
            Self::RequestUserList => formatter.write_str("RequestUserList"),
            Self::SetPlaylistIndex(_) => formatter.write_str("SetPlaylistIndex"),
            Self::AdvancePlaylistIndex => formatter.write_str("AdvancePlaylistIndex"),
            Self::QueuePlaylistItem { .. } => formatter.write_str("QueuePlaylistItem"),
            Self::DeletePlaylistIndex(_) => formatter.write_str("DeletePlaylistIndex"),
            Self::UndoPlaylistChange => formatter.write_str("UndoPlaylistChange"),
            Self::ShuffleRemainingPlaylist => formatter.write_str("ShuffleRemainingPlaylist"),
            Self::ShuffleEntirePlaylist => formatter.write_str("ShuffleEntirePlaylist"),
            Self::UndoSeek => formatter.write_str("UndoSeek"),
            Self::SeekToPosition(_) => formatter.write_str("SeekToPosition"),
            Self::SeekByOffset(_) => formatter.write_str("SeekByOffset"),
            Self::TogglePause => formatter.write_str("TogglePause"),
            Self::SetPaused(_) => formatter.write_str("SetPaused"),
        }
    }
}

impl ClientCommand {
    pub fn update_settings(settings: ClientApplicationSettings) -> Self {
        Self::UpdateSettings(Box::new(settings))
    }

    pub fn request_controller_auth(
        room: impl Into<String>,
        password: impl Into<SecretValue>,
    ) -> Self {
        Self::RequestControllerAuth {
            room: room.into(),
            password: password.into(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub enum ClientEvent {
    CommandCompleted {
        command: &'static str,
        changed: bool,
    },
    Notification(String),
    OperationFailed {
        operation: &'static str,
        message: String,
    },
}

impl std::fmt::Debug for ClientEvent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CommandCompleted { command, changed } => formatter
                .debug_struct("CommandCompleted")
                .field("command", command)
                .field("changed", changed)
                .finish(),
            Self::Notification(message) => formatter
                .debug_tuple("Notification")
                .field(message)
                .finish(),
            Self::OperationFailed { operation, .. } => formatter
                .debug_struct("OperationFailed")
                .field("operation", operation)
                .field("message", &sorotte_secret::REDACTED_SECRET)
                .finish(),
        }
    }
}

impl ClientEvent {
    pub fn command_changed(&self) -> Option<bool> {
        match self {
            Self::CommandCompleted { changed, .. } => Some(*changed),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct CanonicalPlaylistSelection {
    room: String,
    index: i64,
    target: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CanonicalMediaResolutionEvidence {
    Resolving,
    Playable,
    Untrusted,
    Failed,
}

fn emit_application_media_transition(
    transition: &'static str,
    trigger: Trigger,
    disposition: Disposition,
    selection: &CanonicalPlaylistSelection,
    player_attachment_revision: u64,
) {
    let mut observation = TransitionObservation::new(
        ProcessRole::Client,
        "application-media-resolver",
        "media-resolution",
        transition,
    )
    .target(TargetKind::PlayerCommand)
    .triggered_by(trigger)
    .authority("selection-pending", "resolver-observed")
    .effect("lifecycle-transition", "lifecycle-transition")
    .disposition(disposition)
    .identity(
        "attachment-revision",
        player_attachment_revision.saturating_add(1),
    );
    if let Ok(index) = u64::try_from(selection.index) {
        observation = observation.identity("playlist-index", index.saturating_add(1));
    }
    let _ = emit_global(observation);
}

pub struct ClientApplication<P>
where
    P: PlayerAdapter,
{
    runtime: ClientRuntime<P, QueuedRuntimeControl>,
    endpoint: Option<String>,
    plex: Option<ClientPlexService>,
    streaming_playback_config: StreamingPlaybackConfig,
    player_connection_observed: Option<bool>,
    player_was_connected: bool,
    pending_unknown_attachment_recovery: bool,
    player_attachment_revision: u64,
    last_file_observation_attachment_revision: Option<u64>,
    pending_canonical_playlist_load: Option<CanonicalPlaylistSelection>,
    retired_canonical_selection_attachment_revision: Option<u64>,
    canonical_media_resolution_evidence:
        Option<(CanonicalPlaylistSelection, CanonicalMediaResolutionEvidence)>,
}

impl<P> ClientApplication<P>
where
    P: PlayerAdapter,
{
    async fn await_worker_with_player_integration_maintenance<T>(
        &mut self,
        mut worker: tokio::task::JoinHandle<T>,
    ) -> Result<T, tokio::task::JoinError> {
        let mut tick = tokio::time::interval(PLAYER_INTEGRATION_MAINTENANCE_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        loop {
            tokio::select! {
                result = &mut worker => return result,
                _ = tick.tick() => {
                    self.runtime
                        .with_player_io(PlayerAdapter::maintain_runtime_leases_nonblocking);
                }
            }
        }
    }

    pub fn with_default_session(player: P) -> Self {
        Self::new(ClientSession::default(), player)
    }

    pub fn new(session: ClientSession, player: P) -> Self {
        Self::from_runtime(ClientRuntime::new(
            session,
            player,
            QueuedRuntimeControl::default(),
        ))
    }

    pub fn from_runtime(runtime: ClientRuntime<P, QueuedRuntimeControl>) -> Self {
        // Construction does not have an owner-clock timestamp. Defer the
        // first lifecycle observation to `synchronize_player_availability`
        // instead of manufacturing a `0.0` observation that can already be
        // expired when the first real runtime tick arrives.
        let player_was_connected = runtime.player().transport_is_connected() == Some(true);
        Self {
            runtime,
            endpoint: None,
            plex: None,
            streaming_playback_config: StreamingPlaybackConfig::default(),
            player_connection_observed: None,
            player_was_connected,
            pending_unknown_attachment_recovery: false,
            player_attachment_revision: 0,
            last_file_observation_attachment_revision: None,
            pending_canonical_playlist_load: None,
            retired_canonical_selection_attachment_revision: None,
            canonical_media_resolution_evidence: None,
        }
    }

    fn observe_player_attachment_signal(&mut self, connected: bool) {
        if self.player_connection_observed.is_some()
            && self.player_connection_observed != Some(connected)
        {
            self.player_attachment_revision = self.player_attachment_revision.saturating_add(1);
            self.pending_canonical_playlist_load = None;
            self.retired_canonical_selection_attachment_revision = None;
            self.canonical_media_resolution_evidence = None;
        }
        self.player_connection_observed = Some(connected);
    }

    /// Publishes cached adapter lifecycle transitions without polling the
    /// player. GUI and CLI owners can call this from their existing runtime
    /// cadence; adapters without an attachment signal remain unchanged.
    pub fn synchronize_player_availability(
        &mut self,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        let Some(connected) = self.runtime.player().transport_is_connected() else {
            if !self.pending_unknown_attachment_recovery {
                return Ok(false);
            }
            let result = self.runtime.set_external_player_availability(
                ExternalPlayerAvailability::Connecting,
                now_seconds,
            );
            if result.is_ok() {
                self.pending_unknown_attachment_recovery = false;
            }
            return result;
        };
        self.pending_unknown_attachment_recovery = false;
        if self.player_connection_observed == Some(connected) {
            return Ok(false);
        }
        self.observe_player_attachment_signal(connected);
        let availability = if connected {
            self.player_was_connected = true;
            ExternalPlayerAvailability::Connecting
        } else if self.player_was_connected {
            ExternalPlayerAvailability::Disconnected
        } else {
            ExternalPlayerAvailability::Unavailable
        };
        self.runtime
            .set_external_player_availability(availability, now_seconds)
    }

    pub fn connection_phase(&self) -> &ConnectionPhase {
        self.runtime.session().connection_phase()
    }

    pub fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    pub fn plex_service_enabled(&self) -> bool {
        self.plex.is_some()
    }

    pub async fn configure_plex_service(
        &mut self,
        config: &PlexClientConfig,
        client_identifier: &str,
        cache_path: Option<PathBuf>,
    ) -> Vec<ClientEvent> {
        let mut events = self.shutdown_plex_service().await;
        if !config.enabled || !config.has_selected_server() {
            return events;
        }

        let config = config.clone();
        let client_identifier = client_identifier.to_owned();
        let worker = tokio::task::spawn_blocking(move || {
            let client = PlexHttpClient::new(&client_identifier)?;
            let (cache, cache_load_error) = load_plex_match_cache(cache_path.as_deref());
            Ok::<_, sorotte_plex::PlexError>((
                ClientPlexService {
                    engine: Some(PlexSyncEngine::new(config, client, cache)),
                    worker: None,
                    cache_path,
                    next_tick_due_at: None,
                },
                cache_load_error,
            ))
        });
        match self
            .await_worker_with_player_integration_maintenance(worker)
            .await
        {
            Ok(Ok((service, cache_load_error))) => {
                self.plex = Some(service);
                if let Some(message) = cache_load_error {
                    events.push(ClientEvent::Notification(message));
                }
            }
            Ok(Err(error)) => events.push(ClientEvent::OperationFailed {
                operation: "configure-plex",
                message: format!("failed to initialize Plex sync client: {error}"),
            }),
            Err(error) => events.push(ClientEvent::OperationFailed {
                operation: "configure-plex",
                message: format!("Plex sync worker failed during initialization: {error}"),
            }),
        }
        events
    }

    pub async fn pump_plex_service(&mut self) -> Vec<ClientEvent> {
        self.runtime
            .with_player_io(PlayerAdapter::maintain_runtime_leases_nonblocking);
        let watch_event = self.current_plex_watch_event();
        let Some(plex) = self.plex.as_mut() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        if plex
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            let worker = plex
                .worker
                .take()
                .expect("finished worker should be present");
            match worker.await {
                Ok(result) => {
                    plex.engine = Some(result.engine);
                    if let Some(message) = result.cache_save_error {
                        events.push(ClientEvent::Notification(message));
                    }
                }
                Err(error) => events.push(ClientEvent::OperationFailed {
                    operation: "pump-plex",
                    message: format!("Plex sync worker failed: {error}"),
                }),
            }
        }
        if plex.worker.is_some() {
            return events;
        }
        let now = Instant::now();
        if plex.next_tick_due_at.is_some_and(|due_at| now < due_at) {
            return events;
        }
        let Some(mut engine) = plex.engine.take() else {
            return events;
        };
        let cache_path = plex.cache_path.clone();
        plex.worker = Some(tokio::task::spawn_blocking(move || {
            let before = engine.cache().clone();
            let _ = engine.tick(watch_event, SystemTime::now());
            let cache_save_error =
                plex_cache_save_error_if_changed(&engine, cache_path.as_deref(), &before);
            ClientPlexWorkerResult {
                engine,
                cache_save_error,
            }
        }));
        plex.next_tick_due_at = Some(now + PLEX_SYNC_PUMP_INTERVAL);
        events
    }

    pub async fn shutdown_plex_service(&mut self) -> Vec<ClientEvent> {
        let Some(mut plex) = self.plex.take() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        if let Some(worker) = plex.worker.take() {
            match self
                .await_worker_with_player_integration_maintenance(worker)
                .await
            {
                Ok(result) => {
                    plex.engine = Some(result.engine);
                    if let Some(message) = result.cache_save_error {
                        events.push(ClientEvent::Notification(message));
                    }
                }
                Err(error) => events.push(ClientEvent::OperationFailed {
                    operation: "shutdown-plex",
                    message: format!("Plex sync worker failed before final stop: {error}"),
                }),
            }
        }
        let Some(mut engine) = plex.engine.take() else {
            return events;
        };
        let cache_path = plex.cache_path.take();
        let worker = tokio::task::spawn_blocking(move || {
            let before = engine.cache().clone();
            let _ = engine.tick(None, SystemTime::now());
            plex_cache_save_error_if_changed(&engine, cache_path.as_deref(), &before)
        });
        match self
            .await_worker_with_player_integration_maintenance(worker)
            .await
        {
            Ok(Some(message)) => events.push(ClientEvent::Notification(message)),
            Ok(None) => {}
            Err(error) => events.push(ClientEvent::OperationFailed {
                operation: "shutdown-plex",
                message: format!("Plex final sync worker failed: {error}"),
            }),
        }
        events
    }

    fn current_plex_watch_event(&self) -> Option<PlexWatchEvent> {
        let session = self.runtime.session();
        let username = session.username()?;
        if session.user_has_file(username) == Some(false) {
            return None;
        }
        let mut session_file =
            sorotte_player_api::LocalFileUpdate::new(session.user_file_name(username)?.to_owned());
        session_file.duration_seconds = session.user_file_duration(username);
        session_file.size_bytes = session.user_file_size(username).and_then(FileSize::as_u64);
        let mut file = self
            .runtime
            .last_local_file_update()
            .cloned()
            .unwrap_or_else(|| session_file.clone());
        if file.duration_seconds.is_none() {
            file.duration_seconds = session_file.duration_seconds;
        }
        if file.size_bytes.is_none() {
            file.size_bytes = session_file.size_bytes;
        }
        let mut event = PlexWatchEvent::new(file);
        if let Some(position_seconds) = session.local_position_seconds() {
            event = event.with_position_seconds(position_seconds);
        }
        if let Some(duration_seconds) = event.duration_seconds {
            event = event.with_duration_seconds(duration_seconds);
        }
        if let Some(paused) = session.local_paused() {
            event = event.with_paused(paused);
        }
        Some(event)
    }

    pub fn session(&self) -> &ClientSession {
        self.runtime.session()
    }

    pub fn session_mut(&mut self) -> ClientSessionUpdate<'_> {
        self.runtime.session_mut()
    }

    pub fn player(&self) -> &P {
        self.runtime.player()
    }

    pub fn player_mut(&mut self) -> ClientPlayerIo<'_, P, QueuedRuntimeControl> {
        self.runtime.player_mut()
    }

    pub fn with_player_io<R>(&mut self, io: impl FnOnce(&mut P) -> R) -> R {
        self.runtime.with_player_io(io)
    }

    /// Reconciles the canonical room playlist selection with this application's
    /// owned player.
    ///
    /// Protocol state alone is not proof that media changed. This method owns
    /// the missing application-layer side effect for clients whose
    /// `ClientApplication` owns the real player (notably the CLI). It suppresses
    /// duplicate asynchronous loads, waits for the selected file observation
    /// before applying the queued pause/rewind reset, and never opens a remote
    /// URL rejected by the session trust policy.
    pub fn synchronize_canonical_playlist_selection_to_player(
        &mut self,
    ) -> Result<bool, PlayerError> {
        let Some(selection) = self.current_canonical_playlist_selection() else {
            return self.synchronize_canonical_playlist_absence_to_player();
        };
        if self
            .canonical_media_resolution_evidence
            .as_ref()
            .is_none_or(|(observed, _)| observed != &selection)
        {
            emit_application_media_transition(
                "MEDIA-SELECT-001",
                Trigger::RemoteEvent,
                Disposition::Applied,
                &selection,
                self.player_attachment_revision,
            );
            emit_application_media_transition(
                "MEDIA-RESOLVE-001",
                Trigger::Internal,
                Disposition::Submitted,
                &selection,
                self.player_attachment_revision,
            );
            self.canonical_media_resolution_evidence = Some((
                selection.clone(),
                CanonicalMediaResolutionEvidence::Resolving,
            ));
        }
        let selection_follows_canonical_retirement = self
            .retired_canonical_selection_attachment_revision
            == Some(self.player_attachment_revision);
        if !self
            .runtime
            .session()
            .playlist_target_switch_allowed(&selection.target)
        {
            self.pending_canonical_playlist_load = None;
            if !self
                .canonical_media_resolution_evidence
                .as_ref()
                .is_some_and(|(observed, outcome)| {
                    observed == &selection
                        && *outcome == CanonicalMediaResolutionEvidence::Untrusted
                })
            {
                emit_application_media_transition(
                    "MEDIA-UNTRUSTED-001",
                    Trigger::Internal,
                    Disposition::Rejected,
                    &selection,
                    self.player_attachment_revision,
                );
                self.canonical_media_resolution_evidence =
                    Some((selection, CanonicalMediaResolutionEvidence::Untrusted));
            }
            return Ok(false);
        }
        if self
            .canonical_media_resolution_evidence
            .as_ref()
            .is_some_and(|(observed, outcome)| {
                observed == &selection
                    && matches!(
                        outcome,
                        CanonicalMediaResolutionEvidence::Untrusted
                            | CanonicalMediaResolutionEvidence::Failed
                    )
            })
        {
            emit_application_media_transition(
                "MEDIA-RESOLVE-001",
                Trigger::Recovery,
                Disposition::Submitted,
                &selection,
                self.player_attachment_revision,
            );
            self.canonical_media_resolution_evidence = Some((
                selection.clone(),
                CanonicalMediaResolutionEvidence::Resolving,
            ));
        }

        // `plex://` is a logical identity, not a directly playable transport.
        // GUI/Plex owners resolve it through their source pipeline. Keep the
        // reset pending rather than sending a logical URI to mpv.
        if selection.target.starts_with("plex://") {
            self.pending_canonical_playlist_load = None;
            return Ok(false);
        }

        // A disconnected transport cannot apply a canonical selection. More
        // importantly, attempting the load here would turn an expected
        // attachment gap into a repeated contained player failure.
        if self.runtime.player().transport_is_connected() == Some(false) {
            self.pending_canonical_playlist_load = None;
            return Ok(false);
        }

        let current_attachment_has_file = !selection_follows_canonical_retirement
            && self.last_file_observation_attachment_revision
                == Some(self.player_attachment_revision)
            && self.runtime.last_local_file_update().is_some();
        let current_file_matches = current_attachment_has_file
            && self
                .runtime
                .last_local_file_update()
                .is_some_and(|file| local_file_matches_playlist_target(file, &selection.target));
        if current_file_matches {
            self.runtime
                .confirm_initial_playlist_selection_for_current_player();
            self.pending_canonical_playlist_load = None;
            if !self
                .canonical_media_resolution_evidence
                .as_ref()
                .is_some_and(|(observed, outcome)| {
                    observed == &selection && *outcome == CanonicalMediaResolutionEvidence::Playable
                })
            {
                emit_application_media_transition(
                    "MEDIA-PLAYABLE-001",
                    Trigger::PlayerEvent,
                    Disposition::Applied,
                    &selection,
                    self.player_attachment_revision,
                );
                self.canonical_media_resolution_evidence = Some((
                    selection.clone(),
                    CanonicalMediaResolutionEvidence::Playable,
                ));
            }
        }

        let mut changed = false;
        if !current_file_matches
            && self.pending_canonical_playlist_load.as_ref() != Some(&selection)
        {
            if self
                .runtime
                .session()
                .has_pending_playlist_index_reset_intent()
                && current_attachment_has_file
            {
                // IPC command acceptance preserves order. Pause the retiring
                // transport before loadfile so a fast successor cannot expose
                // an autoplay window while its paired canonical State frame is
                // still in flight. The post-load pause below remains required
                // because load completion, not command acceptance, proves the
                // new physical media owns the reset. An already empty player
                // has no retiring transport and mpv may not expose its pause
                // property in that state, so it must proceed directly to the
                // new load instead of retrying an impossible precondition.
                self.runtime.player_mut().set_paused(true)?;
            }
            if let Err(error) = self.runtime.player_mut().open_file(&selection.target) {
                emit_application_media_transition(
                    "MEDIA-FAIL-001",
                    Trigger::PlayerEvent,
                    Disposition::Failed,
                    &selection,
                    self.player_attachment_revision,
                );
                self.canonical_media_resolution_evidence =
                    Some((selection, CanonicalMediaResolutionEvidence::Failed));
                return Err(error);
            }
            // An observation of the retiring file (including one delivered
            // late after `stop`) cannot prove this asynchronous load. A
            // matching same-path restore must wait for file evidence observed
            // after the new load command, otherwise it can skip `loadfile` or
            // apply the physical reset against an idle mpv instance.
            self.last_file_observation_attachment_revision = None;
            self.pending_canonical_playlist_load = Some(selection.clone());
            self.retired_canonical_selection_attachment_revision = None;
            changed = true;
        }

        // A successful load command is only an intent. Wait for the adapter's
        // authoritative file observation before consuming the reset, otherwise
        // an asynchronous mpv load can lose the only rewind/pause request.
        if !current_file_matches {
            return Ok(changed);
        }
        let Some(pause_before_sync) = self.runtime.session().pending_playlist_index_reset_intent()
        else {
            return Ok(changed);
        };
        let player_attachment_revision = self.player_attachment_revision;
        if !self
            .runtime
            .session()
            .pending_playlist_index_reset_physical_effect_applied_for_attachment(
                player_attachment_revision,
            )
        {
            let player_position = self.runtime.player_position_for_room(0.0);
            self.runtime.player_mut().set_position(player_position)?;
            // Always reassert the temporary transition hold after authoritative
            // file evidence. A load can change mpv's pause property even when
            // the preceding command was accepted. `pause_before_sync` remains
            // part of the Syncplay intent shape, while post-selection
            // room authority decides whether playback ultimately stays paused
            // or resumes.
            self.runtime.player_mut().set_paused(true)?;
            if !self
                .runtime
                .session_mut()
                .mark_pending_playlist_index_reset_physical_effect_applied(
                    player_attachment_revision,
                )
            {
                return Ok(changed);
            }
            changed = true;
        }
        if !self
            .runtime
            .session()
            .pending_playlist_index_reset_has_post_selection_playstate()
        {
            return Ok(changed);
        }
        let consumed = self
            .runtime
            .session_mut()
            .complete_pending_playlist_index_reset_for_attachment(player_attachment_revision);
        debug_assert_eq!(consumed, Some(pause_before_sync));
        Ok(changed || consumed.is_some())
    }

    fn synchronize_canonical_playlist_absence_to_player(&mut self) -> Result<bool, PlayerError> {
        let pending_load = self.pending_canonical_playlist_load.take().is_some();
        let Some(_pause_before_sync) = self.runtime.session().pending_playlist_index_reset_intent()
        else {
            return Ok(false);
        };
        let attachment_revision = self.player_attachment_revision;
        if self.retired_canonical_selection_attachment_revision == Some(attachment_revision) {
            return Ok(false);
        }
        if self.runtime.player().transport_is_connected() == Some(false) {
            return Ok(false);
        }

        let current_file_observed = self.last_file_observation_attachment_revision
            == Some(attachment_revision)
            && self.runtime.last_local_file_update().is_some();
        let logical_media_active = self
            .runtime
            .playback_coordination_snapshot()
            .media_generation
            .is_some();
        if pending_load || current_file_observed || logical_media_active {
            // Stop is itself terminal, but pause first so an accepted stop can
            // never expose another predecessor frame while it is in flight.
            self.runtime.player_mut().set_paused(true)?;
            self.runtime.player_mut().unload()?;
        }

        self.runtime.retire_playback_media()?;
        self.runtime
            .session_mut()
            .take_pending_playlist_index_reset_intent();
        self.last_file_observation_attachment_revision = None;
        self.retired_canonical_selection_attachment_revision = Some(attachment_revision);
        if let Some((selection, _)) = self.canonical_media_resolution_evidence.take() {
            emit_application_media_transition(
                "MEDIA-CLEAR-001",
                Trigger::RemoteEvent,
                Disposition::Applied,
                &selection,
                attachment_revision,
            );
        }
        Ok(true)
    }

    fn current_canonical_playlist_selection(&self) -> Option<CanonicalPlaylistSelection> {
        let room = self.runtime.session().room()?.to_owned();
        let playlist = self.runtime.session().current_room_playlist()?;
        let index = playlist.index?;
        let index_usize = usize::try_from(index).ok()?;
        let target = playlist.files.get(index_usize)?.clone();
        Some(CanonicalPlaylistSelection {
            room,
            index,
            target,
        })
    }

    fn set_connection_phase(&mut self, phase: ConnectionPhase) {
        if self.connection_phase() == &phase {
            return;
        }
        let mut session = self.runtime.session_mut();
        match phase {
            ConnectionPhase::Disconnected => session.mark_disconnected(),
            ConnectionPhase::Connecting => session.mark_connecting(),
            ConnectionPhase::AwaitingHello => session.mark_awaiting_hello(),
            ConnectionPhase::Reconnecting { attempt } => session.mark_reconnecting(attempt),
            ConnectionPhase::Closing => session.mark_closing(),
            ConnectionPhase::Active(_) => {
                unreachable!("Active is entered only by applying a server Hello")
            }
        }
    }

    /// Applies validated streaming policies without replacing independently composed
    /// connection, compatibility, readiness or environment overrides.
    pub fn configure_streaming_playback(&mut self, config: StreamingPlaybackConfig) {
        self.streaming_playback_config = config.clone();
        self.runtime
            .set_playback_coordinator_config(config.playback_coordinator_config());
        let start = &config.start_synchronization;
        self.runtime
            .set_playback_barrier_start_config(PlaybackBarrierStartConfig {
                policy: match start.policy {
                    StartSynchronizationPolicy::Immediate => None,
                    StartSynchronizationPolicy::WaitForController => {
                        Some(sorotte_protocol::PlaybackBarrierPolicy::Controller)
                    }
                    StartSynchronizationPolicy::WaitForAllEligible => {
                        Some(sorotte_protocol::PlaybackBarrierPolicy::AllEligible)
                    }
                    StartSynchronizationPolicy::Quorum => {
                        Some(sorotte_protocol::PlaybackBarrierPolicy::Quorum)
                    }
                },
                quorum_percent: start.quorum.get().round() as u32,
                timeout_seconds: start.timeout.get(),
                timeout_action: match start.timeout_action {
                    StartTimeoutAction::Continue => PlaybackBarrierTimeoutAction::Continue,
                    StartTimeoutAction::RemainPaused => PlaybackBarrierTimeoutAction::RemainPaused,
                    StartTimeoutAction::AskController => {
                        PlaybackBarrierTimeoutAction::AskController
                    }
                },
            });
        let room_buffering = &config.room_buffering;
        self.runtime.set_playback_barrier_room_buffering_config(
            PlaybackBarrierRoomBufferingConfig {
                policy: match room_buffering.policy {
                    RoomBufferingPolicy::Independent => {
                        sorotte_protocol::RoomBufferingPolicy::Independent
                    }
                    RoomBufferingPolicy::PauseController => {
                        sorotte_protocol::RoomBufferingPolicy::PauseController
                    }
                    RoomBufferingPolicy::PauseEligible => {
                        sorotte_protocol::RoomBufferingPolicy::PauseAnyEligible
                    }
                    RoomBufferingPolicy::Quorum => sorotte_protocol::RoomBufferingPolicy::Quorum,
                },
                quorum_percent: room_buffering.quorum.get().round() as u32,
                maximum_pause_seconds: room_buffering.maximum_pause.get(),
                ..PlaybackBarrierRoomBufferingConfig::default()
            },
        );
    }

    fn apply_settings(&mut self, settings: ClientApplicationSettings) {
        // Build complete replacement slices before borrowing the session mutably. The
        // validated application command is infallible, and no adapter or I/O callback
        // can observe a partially applied configuration.
        let (mut behavior, mut desync, mut readiness) = {
            let session = self.runtime.session();
            (
                session.behavior_config().clone(),
                session.desync_config().clone(),
                session.readiness_autoplay_config().clone(),
            )
        };
        let config = settings.config;
        self.runtime
            .set_shared_playlist_sync_enabled(config.playback.shared_playlist_enabled);
        self.configure_streaming_playback(config.playback.streaming.clone());
        behavior.show_same_room_osd = config.interface.show_same_room_osd;
        behavior.show_osd_warnings = config.interface.show_osd_warnings;
        behavior.show_noncontroller_osd = config.interface.show_noncontroller_osd;
        behavior.show_different_room_osd = config.interface.show_different_room_osd;
        behavior.pause_on_leave = config.playback.pause_on_leave;
        behavior.loop_at_end_of_playlist = config.playback.loop_at_end_of_playlist;
        behavior.loop_single_files = config.playback.loop_single_files;
        behavior.only_switch_to_trusted_domains = config.playback.only_switch_to_trusted_domains;
        behavior.trusted_domains = config.playback.trusted_domains.clone();

        desync.rewind_on_desync = config.synchronization.rewind_on_desync;
        desync.fastforward_on_desync = config.synchronization.fastforward_on_desync;
        desync.slow_on_desync = config.synchronization.slow_on_desync;
        desync.rewind_threshold_seconds = config.synchronization.rewind_threshold.get();
        desync.fastforward_threshold_seconds = config.synchronization.fastforward_threshold.get();
        desync.slowdown_threshold_seconds = config.synchronization.slowdown_threshold.get();

        readiness.autoplay_require_same_filenames =
            config.readiness.autoplay_require_same_filenames;
        readiness.unpause_action = config.readiness.unpause_action.clone();
        readiness.auto_play_threshold = match config.readiness.autoplay_min_users {
            AutoplayThresholdOverride::Disable => None,
            AutoplayThresholdOverride::Set(value) => Some(value),
        };
        readiness.show_duration_notification = config.readiness.show_duration_notification;

        let autoplay_enabled = config.readiness.autoplay_initial_state;
        let controlled_room_password = config.connection.controlled_room_password;
        let mut session = self.runtime.session_mut();
        session.set_behavior_config(behavior);
        session.set_desync_config(desync);
        session.set_readiness_autoplay_config(readiness);
        session.set_autoplay_enabled(autoplay_enabled);
        if let (Some(room), Some(password)) = (settings.active_room, controlled_room_password) {
            // An absent configured password intentionally does not erase credentials
            // learned during this live session. A fresh application/session, including
            // the GUI's reset reconnect path, naturally starts with an empty cache.
            session.remember_control_password_for_room(&room, password);
        }
    }

    pub fn dispatch(&mut self, command: ClientCommand) -> Vec<ClientEvent> {
        let (operation, result) = match command {
            ClientCommand::Connect { endpoint } => {
                self.endpoint = Some(endpoint);
                self.runtime.begin_protocol_connection_generation();
                self.set_connection_phase(ConnectionPhase::Connecting);
                return Vec::new();
            }
            ClientCommand::BeginConnecting => {
                return match self.connection_phase() {
                    ConnectionPhase::Disconnected
                    | ConnectionPhase::AwaitingHello
                    | ConnectionPhase::Reconnecting { .. } => {
                        self.runtime.begin_protocol_connection_generation();
                        self.set_connection_phase(ConnectionPhase::Connecting);
                        Vec::new()
                    }
                    ConnectionPhase::Connecting => Vec::new(),
                    phase => vec![ClientEvent::OperationFailed {
                        operation: "begin-connecting",
                        message: format!(
                            "a connection attempt cannot begin while the session is {phase:?}"
                        ),
                    }],
                };
            }
            ClientCommand::TransportConnected => {
                return match self.connection_phase() {
                    ConnectionPhase::Connecting | ConnectionPhase::Reconnecting { .. } => {
                        self.set_connection_phase(ConnectionPhase::AwaitingHello);
                        Vec::new()
                    }
                    ConnectionPhase::AwaitingHello => Vec::new(),
                    phase => vec![ClientEvent::OperationFailed {
                        operation: "transport-connected",
                        message: format!(
                            "transport connection cannot complete while the session is {phase:?}"
                        ),
                    }],
                };
            }
            ClientCommand::Reconnect { attempt } => {
                self.runtime.begin_protocol_connection_generation();
                self.set_connection_phase(ConnectionPhase::Reconnecting { attempt });
                return Vec::new();
            }
            ClientCommand::Disconnect { now_seconds } => {
                self.runtime.session_mut().mark_closing();
                (
                    "disconnect",
                    self.runtime.run_disconnect(now_seconds).map(|()| true),
                )
            }
            ClientCommand::ReceiveProtocolLine {
                line,
                received_at_seconds,
            } => (
                "receive-protocol-line",
                self.runtime
                    .session_mut()
                    .apply_message_json_at(&line, received_at_seconds)
                    .map(|()| true)
                    .map_err(protocol_player_error),
            ),
            ClientCommand::InitializeSessionIdentity { username, room } => {
                if matches!(
                    self.connection_phase(),
                    ConnectionPhase::Connecting
                        | ConnectionPhase::AwaitingHello
                        | ConnectionPhase::Reconnecting { .. }
                ) {
                    self.runtime
                        .session_mut()
                        .initialize_local_identity(username, room);
                    ("initialize-session-identity", Ok(true))
                } else {
                    (
                        "initialize-session-identity",
                        Err(PlayerError::OperationFailed(format!(
                            "session identity cannot be initialized while the session is {:?}",
                            self.connection_phase()
                        ))),
                    )
                }
            }
            ClientCommand::SetRoom {
                room,
                default_room_fallback,
            } => (
                "set-room",
                if default_room_fallback {
                    self.runtime.run_set_room_with_default_fallback(room)
                } else {
                    self.runtime.run_set_room(room)
                },
            ),
            ClientCommand::SetReady {
                username,
                ready,
                manually_initiated,
            } => (
                "set-ready",
                match (username, ready) {
                    (Some(username), Some(ready)) => {
                        self.runtime
                            .run_set_ready_for_user(username, ready, manually_initiated)
                    }
                    (None, Some(ready)) => {
                        self.runtime
                            .run_set_ready_for_user("", ready, manually_initiated)
                    }
                    (_, None) => self.runtime.run_toggle_ready(manually_initiated),
                },
            ),
            ClientCommand::SetReadyFrom {
                username,
                ready,
                manually_initiated,
                surface,
            } => (
                "set-ready",
                match (username, ready) {
                    (Some(username), Some(ready)) => self.runtime.run_set_ready_for_user_from(
                        username,
                        ready,
                        manually_initiated,
                        surface,
                    ),
                    (None, Some(ready)) => self.runtime.run_set_ready_for_user_from(
                        "",
                        ready,
                        manually_initiated,
                        surface,
                    ),
                    (_, None) => self
                        .runtime
                        .run_toggle_ready_from(manually_initiated, surface),
                },
            ),
            ClientCommand::OpenMedia { path } => (
                "open-media",
                self.runtime.player_mut().open_file(&path).map(|()| true),
            ),
            ClientCommand::PlayerPlaybackObserved(update) => {
                let changed = self
                    .runtime
                    .session_mut()
                    .apply_player_playback_telemetry_update(&update);
                ("player-playback-observed", Ok(changed))
            }
            ClientCommand::UpdateSettings(settings) => {
                self.apply_settings(*settings);
                ("update-settings", Ok(true))
            }
            ClientCommand::SendChat(message) => {
                ("send-chat", self.runtime.run_send_chat_message(message))
            }
            ClientCommand::RequestUserList => {
                ("request-user-list", self.runtime.run_request_user_list())
            }
            ClientCommand::SetPlaylistIndex(index) => (
                "set-playlist-index",
                self.runtime.run_set_playlist_index(index),
            ),
            ClientCommand::AdvancePlaylistIndex => (
                "advance-playlist-index",
                self.runtime.run_advance_playlist_index(),
            ),
            ClientCommand::QueuePlaylistItem {
                file_name,
                select_after_queue,
            } => (
                "queue-playlist-item",
                self.runtime
                    .run_queue_playlist_item(file_name, select_after_queue),
            ),
            ClientCommand::DeletePlaylistIndex(index) => (
                "delete-playlist-index",
                self.runtime.run_delete_playlist_index(index),
            ),
            ClientCommand::UndoPlaylistChange => (
                "undo-playlist-change",
                self.runtime.run_undo_playlist_change(),
            ),
            ClientCommand::ShuffleRemainingPlaylist => (
                "shuffle-remaining-playlist",
                self.runtime.run_shuffle_remaining_playlist(),
            ),
            ClientCommand::ShuffleEntirePlaylist => (
                "shuffle-entire-playlist",
                self.runtime.run_shuffle_entire_playlist(),
            ),
            ClientCommand::UndoSeek => ("undo-seek", self.runtime.run_undo_seek()),
            ClientCommand::SeekToPosition(position_seconds) => (
                "seek-to-position",
                self.runtime.run_seek_to_position(position_seconds),
            ),
            ClientCommand::SeekByOffset(offset_seconds) => (
                "seek-by-offset",
                self.runtime.run_seek_by_offset(offset_seconds),
            ),
            ClientCommand::TogglePause => ("toggle-pause", self.runtime.run_toggle_pause()),
            ClientCommand::SetPaused(paused) => ("set-paused", self.runtime.run_set_paused(paused)),
            ClientCommand::RequestControllerAuth { room, password } => (
                "request-controller-auth",
                self.runtime.run_request_controller_auth(room, password),
            ),
        };

        vec![match result {
            Ok(changed) => ClientEvent::CommandCompleted {
                command: operation,
                changed,
            },
            Err(error) => ClientEvent::OperationFailed {
                operation,
                message: error.to_string(),
            },
        }]
    }

    pub fn pending_protocol_line(&self) -> Result<Option<PendingProtocolLine>, ProtocolError> {
        self.runtime.pending_protocol_line()
    }

    /// Decodes a transport line and applies its domain messages in wire order.
    /// Returns whether an inbound state message emitted an immediate state-sync response.
    pub fn apply_protocol_line(
        &mut self,
        line: &str,
        received_at_seconds: f64,
        reconcile_inbound_state: bool,
        dont_slow_down_with_me: bool,
        apply_fallback_json: bool,
    ) -> Result<bool, ProtocolError> {
        let outcome = self.apply_protocol_line_prefix(
            line,
            received_at_seconds,
            reconcile_inbound_state,
            dont_slow_down_with_me,
            apply_fallback_json,
        )?;
        if let Some(error) = outcome.trailing_decode_error {
            return Err(error);
        }
        Ok(outcome.state_sync_emitted)
    }

    /// Applies commands in wire order until the first command-level decode
    /// error, returning that error alongside the effects of the valid prefix.
    pub fn apply_protocol_line_prefix(
        &mut self,
        line: &str,
        received_at_seconds: f64,
        reconcile_inbound_state: bool,
        dont_slow_down_with_me: bool,
        apply_fallback_json: bool,
    ) -> Result<ProtocolLineApplyOutcome, ProtocolError> {
        self.apply_protocol_line_prefix_at_clocks(
            line,
            received_at_seconds,
            received_at_seconds,
            reconcile_inbound_state,
            dont_slow_down_with_me,
            apply_fallback_json,
        )
    }

    /// Applies a line when session scheduling and Syncplay ping timestamps use
    /// different clock domains. GUI receipt timestamps are wall-clock values,
    /// while the CLI intentionally uses a monotonic runtime clock for session
    /// lifecycle timers and a wall clock for protocol ping echoes.
    pub fn apply_protocol_line_prefix_at_clocks(
        &mut self,
        line: &str,
        received_at_seconds: f64,
        ping_received_at_seconds: f64,
        reconcile_inbound_state: bool,
        dont_slow_down_with_me: bool,
        apply_fallback_json: bool,
    ) -> Result<ProtocolLineApplyOutcome, ProtocolError> {
        let messages = decode_message_line_items(line)?;
        if messages.is_empty() {
            if apply_fallback_json {
                self.runtime
                    .session_mut()
                    .apply_message_json_at(line, received_at_seconds)?;
            }
            return Ok(ProtocolLineApplyOutcome {
                state_sync_emitted: false,
                applied_message_count: 0,
                trailing_decode_error: None,
            });
        }

        let mut state_sync_emitted = false;
        let mut applied_message_count = 0;
        for item in messages {
            let message = match item.message {
                Ok(message) => message,
                Err(error) => {
                    return Ok(ProtocolLineApplyOutcome {
                        state_sync_emitted,
                        applied_message_count,
                        trailing_decode_error: Some(error),
                    });
                }
            };
            // A non-State line may release a previously received State.
            let reconcile =
                reconcile_inbound_state || !matches!(message, ProtocolMessage::State(_));
            for message in self
                .runtime
                .session_mut()
                .order_room_messages(message, received_at_seconds)
            {
                match message {
                    ProtocolMessage::State(state) if reconcile => {
                        state_sync_emitted |= self
                            .runtime
                            .run_state_sync_reconcile_with_inbound_state_with_ping_at_clocks(
                                state.state,
                                dont_slow_down_with_me,
                                received_at_seconds,
                                received_at_seconds,
                                ping_received_at_seconds,
                            );
                    }
                    other => self
                        .runtime
                        .session_mut()
                        .apply_protocol_message_at(other, received_at_seconds)?,
                }
            }
            applied_message_count += 1;
        }
        Ok(ProtocolLineApplyOutcome {
            state_sync_emitted,
            applied_message_count,
            trailing_decode_error: None,
        })
    }

    pub fn acknowledge_protocol_line(
        &mut self,
        lease: ProtocolLineLease,
    ) -> Option<ProtocolMessage> {
        self.runtime.acknowledge_protocol_line(lease)
    }

    pub fn release_protocol_line(&mut self, lease: ProtocolLineLease) -> bool {
        self.runtime.release_protocol_line(lease)
    }

    pub fn pending_protocol_message_count(&self) -> usize {
        self.runtime.control().outbound_messages().len()
    }

    pub fn pending_protocol_messages(&self) -> &VecDeque<ProtocolMessage> {
        self.runtime.control().outbound_messages()
    }

    pub fn flush_queued_protocol_lines_to_transport<F>(
        &mut self,
        send_line: F,
    ) -> Result<(), ProtocolError>
    where
        F: FnMut(&str) -> Result<(), ProtocolError>,
    {
        self.runtime
            .flush_queued_protocol_lines_to_transport(send_line)
    }

    pub fn last_local_file_update(&self) -> Option<&sorotte_player_api::LocalFileUpdate> {
        self.runtime.last_local_file_update()
    }

    pub fn reconnect_state_restore_correction_metrics(
        &self,
    ) -> &ReconnectStateRestoreCorrectionMetrics {
        self.runtime.reconnect_state_restore_correction_metrics()
    }

    pub fn reconnect_state_restore_correction_state_snapshot(
        &self,
    ) -> ReconnectStateRestoreCorrectionStateSnapshot {
        self.runtime
            .reconnect_state_restore_correction_state_snapshot()
    }

    pub fn drain_player_playback_telemetry_updates(
        &mut self,
    ) -> Vec<PlayerPlaybackTelemetryUpdate> {
        self.runtime.drain_player_playback_telemetry_updates()
    }

    pub fn drain_autoplay_notifications(&mut self) -> Vec<AutoplayCountdownNotification> {
        self.runtime.drain_autoplay_notifications()
    }

    pub fn take_media_wait_notice(&mut self) -> bool {
        self.runtime.take_media_wait_notice()
    }

    pub fn drain_chat_notifications(&mut self) -> Vec<ChatNotification> {
        self.runtime.drain_chat_notifications()
    }

    pub fn drain_controlled_room_creation_notifications(
        &mut self,
    ) -> Vec<ControlledRoomCreationNotification> {
        self.runtime.drain_controlled_room_creation_notifications()
    }

    pub fn drain_controller_auth_notifications(
        &mut self,
    ) -> Vec<ControllerAuthTransitionNotification> {
        self.runtime.drain_controller_auth_notifications()
    }

    pub fn drain_user_change_notifications(&mut self) -> Vec<UserChangeNotification> {
        self.runtime.drain_user_change_notifications()
    }

    pub fn drain_reconnect_notifications(&mut self) -> Vec<ReconnectTransitionNotification> {
        self.runtime.drain_reconnect_notifications()
    }

    pub fn pending_autoplay_notification(&self) -> Option<&AutoplayCountdownNotification> {
        self.runtime.pending_autoplay_notification()
    }

    pub fn acknowledge_autoplay_notification(&mut self) -> Option<AutoplayCountdownNotification> {
        self.runtime.acknowledge_autoplay_notification()
    }

    pub fn drain_autoplay_notifications_to_sink<F, E>(&mut self, notify: F) -> Result<(), E>
    where
        F: FnMut(&AutoplayCountdownNotification) -> Result<(), E>,
    {
        self.runtime.drain_autoplay_notifications_to_sink(notify)
    }

    pub fn pending_chat_notification(&self) -> Option<&ChatNotification> {
        self.runtime.pending_chat_notification()
    }

    pub fn acknowledge_chat_notification(&mut self) -> Option<ChatNotification> {
        self.runtime.acknowledge_chat_notification()
    }

    pub fn drain_chat_notifications_to_sink<F, E>(&mut self, notify: F) -> Result<(), E>
    where
        F: FnMut(&ChatNotification) -> Result<(), E>,
    {
        self.runtime.drain_chat_notifications_to_sink(notify)
    }

    pub fn pending_controller_auth_notification(
        &self,
    ) -> Option<&ControllerAuthTransitionNotification> {
        self.runtime.pending_controller_auth_notification()
    }

    pub fn acknowledge_controller_auth_notification(
        &mut self,
    ) -> Option<ControllerAuthTransitionNotification> {
        self.runtime.acknowledge_controller_auth_notification()
    }

    pub fn drain_controller_auth_notifications_to_sink<F, E>(&mut self, notify: F) -> Result<(), E>
    where
        F: FnMut(&ControllerAuthTransitionNotification) -> Result<(), E>,
    {
        self.runtime
            .drain_controller_auth_notifications_to_sink(notify)
    }

    pub fn pending_user_change_notification(&self) -> Option<&UserChangeNotification> {
        self.runtime.pending_user_change_notification()
    }

    pub fn acknowledge_user_change_notification(&mut self) -> Option<UserChangeNotification> {
        self.runtime.acknowledge_user_change_notification()
    }

    pub fn drain_user_change_notifications_to_sink<F, E>(&mut self, notify: F) -> Result<(), E>
    where
        F: FnMut(&UserChangeNotification) -> Result<(), E>,
    {
        self.runtime.drain_user_change_notifications_to_sink(notify)
    }

    pub fn pending_reconnect_notification(&self) -> Option<&ReconnectTransitionNotification> {
        self.runtime.pending_reconnect_notification()
    }

    pub fn acknowledge_reconnect_notification(
        &mut self,
    ) -> Option<ReconnectTransitionNotification> {
        self.runtime.acknowledge_reconnect_notification()
    }

    pub fn drain_reconnect_notifications_to_sink<F, E>(&mut self, notify: F) -> Result<(), E>
    where
        F: FnMut(&ReconnectTransitionNotification) -> Result<(), E>,
    {
        self.runtime.drain_reconnect_notifications_to_sink(notify)
    }

    pub fn run_player_chat_input_if_needed(&mut self) -> Result<usize, PlayerError> {
        self.runtime.run_player_chat_input_if_needed()
    }

    pub fn run_send_chat_message(
        &mut self,
        message: impl Into<String>,
    ) -> Result<bool, PlayerError> {
        self.runtime.run_send_chat_message(message)
    }

    pub fn run_set_ready_for_user(
        &mut self,
        username: impl Into<String>,
        ready: bool,
        manually_initiated: bool,
    ) -> Result<bool, PlayerError> {
        self.runtime
            .run_set_ready_for_user(username, ready, manually_initiated)
    }

    pub fn run_initial_readiness_intent(&mut self, ready: bool) -> Result<bool, PlayerError> {
        self.runtime.run_initial_readiness_intent(ready)
    }

    pub fn run_request_user_list(&mut self) -> Result<bool, PlayerError> {
        self.runtime.run_request_user_list()
    }

    pub fn run_set_room(&mut self, room: impl Into<String>) -> Result<bool, PlayerError> {
        self.runtime.run_set_room(room)
    }

    pub fn run_set_room_with_default_fallback(
        &mut self,
        room: impl Into<String>,
    ) -> Result<bool, PlayerError> {
        self.runtime.run_set_room_with_default_fallback(room)
    }

    pub fn run_request_controller_auth(
        &mut self,
        room: impl Into<String>,
        password: impl Into<SecretValue>,
    ) -> Result<bool, PlayerError> {
        self.runtime.run_request_controller_auth(room, password)
    }

    pub fn run_set_playlist_index(&mut self, index: i64) -> Result<bool, PlayerError> {
        self.runtime.run_set_playlist_index(index)
    }

    pub fn run_advance_playlist_index(&mut self) -> Result<bool, PlayerError> {
        self.runtime.run_advance_playlist_index()
    }

    pub fn run_advance_playlist_after_natural_completion(&mut self) -> Result<bool, PlayerError> {
        self.runtime.run_advance_playlist_after_natural_completion()
    }

    pub fn has_pending_natural_playback_completion(&self) -> bool {
        self.runtime.has_pending_natural_playback_completion()
    }

    pub fn invalidate_pending_natural_playback_completion(&mut self) {
        self.runtime
            .invalidate_pending_natural_playback_completion();
    }

    pub fn run_queue_playlist_item(
        &mut self,
        file_name: impl Into<String>,
        select_after_queue: bool,
    ) -> Result<bool, PlayerError> {
        self.runtime
            .run_queue_playlist_item(file_name, select_after_queue)
    }

    pub fn run_delete_playlist_index(&mut self, index: i64) -> Result<bool, PlayerError> {
        self.runtime.run_delete_playlist_index(index)
    }

    pub fn run_replace_playlist(
        &mut self,
        files: Vec<String>,
        selected_index: Option<usize>,
    ) -> Result<bool, PlayerError> {
        self.runtime.run_replace_playlist(files, selected_index)
    }

    pub fn run_undo_playlist_change(&mut self) -> Result<bool, PlayerError> {
        self.runtime.run_undo_playlist_change()
    }

    pub fn run_shuffle_remaining_playlist(&mut self) -> Result<bool, PlayerError> {
        self.runtime.run_shuffle_remaining_playlist()
    }

    pub fn run_shuffle_entire_playlist(&mut self) -> Result<bool, PlayerError> {
        self.runtime.run_shuffle_entire_playlist()
    }

    pub fn run_set_paused(&mut self, paused: bool) -> Result<bool, PlayerError> {
        self.runtime.run_set_paused(paused)
    }

    pub fn run_seek_to_position(&mut self, position_seconds: f64) -> Result<bool, PlayerError> {
        self.runtime.run_seek_to_position(position_seconds)
    }

    pub fn run_undo_seek(&mut self) -> Result<bool, PlayerError> {
        self.runtime.run_undo_seek()
    }

    pub fn publish_local_file(
        &mut self,
        file_payload: &Value,
        filename_privacy_mode: PrivacyMode,
        filesize_privacy_mode: PrivacyMode,
    ) -> Result<(), PlayerError> {
        self.runtime
            .publish_local_file(file_payload, filename_privacy_mode, filesize_privacy_mode)
    }

    pub fn publish_pending_local_file_update(
        &mut self,
        filename_privacy_mode: sorotte_client_core::PrivacyMode,
        filesize_privacy_mode: sorotte_client_core::PrivacyMode,
    ) -> Result<bool, PlayerError> {
        let published = self
            .runtime
            .publish_pending_local_file_update(filename_privacy_mode, filesize_privacy_mode)?;
        if published {
            self.last_file_observation_attachment_revision = Some(self.player_attachment_revision);
        }
        Ok(published)
    }

    pub fn publish_pending_local_file_update_at(
        &mut self,
        filename_privacy_mode: sorotte_client_core::PrivacyMode,
        filesize_privacy_mode: sorotte_client_core::PrivacyMode,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        let published = self.runtime.publish_pending_local_file_update_at(
            filename_privacy_mode,
            filesize_privacy_mode,
            now_seconds,
        )?;
        if published {
            self.last_file_observation_attachment_revision = Some(self.player_attachment_revision);
        }
        Ok(published)
    }

    pub fn run_disconnect(&mut self, now_seconds: f64) -> Result<(), PlayerError> {
        self.runtime.run_disconnect(now_seconds)
    }

    pub fn run_reconnect_retry(&mut self, retries: u32) -> Result<(), PlayerError> {
        self.runtime.run_reconnect_retry(retries)
    }

    pub fn drain_reconnect_intents<FS, FT>(&mut self, schedule: FS, stop: FT)
    where
        FS: FnMut(f64),
        FT: FnMut(),
    {
        self.runtime.drain_reconnect_intents(schedule, stop);
    }

    pub fn drain_reconnect_requests(&mut self) -> Vec<f64> {
        self.runtime.drain_reconnect_requests()
    }

    pub fn take_stop_reconnect_requested(&mut self) -> bool {
        self.runtime.take_stop_reconnect_requested()
    }

    /// Emits a correlated playback-coordination retry once its server-provided
    /// backoff has elapsed. Repeated calls are safe and emit at most one
    /// attempt for the current operation.
    pub fn run_pending_playback_barrier_retry_at(
        &mut self,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        self.runtime
            .run_pending_playback_barrier_retry_at(now_seconds)
    }

    /// Returns the remaining delay before a pending playback-coordination
    /// attempt may be retried.
    pub fn pending_playback_barrier_retry_delay_at(&self, now_seconds: f64) -> Option<f64> {
        self.runtime
            .pending_playback_barrier_retry_delay_at(now_seconds)
    }

    pub fn run_room_pause_sync_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_room_pause_sync_if_needed()
    }

    pub fn run_room_pause_sync_if_needed_at(
        &mut self,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        self.runtime.run_room_pause_sync_if_needed_at(now_seconds)
    }

    /// Runs Syncplay room pause synchronization for an application that owns
    /// canonical shared-playlist selection.
    ///
    /// Playlist selection and its successor playstate are separate wire
    /// messages. While the selected media reset is pending, the retained room
    /// playstate still belongs to the predecessor and cannot safely target an
    /// EOF-idle player or the successor. Callers that have shared playlists
    /// disabled must use the ordinary method above: they do not own the reset
    /// transaction and must not let an unsolicited playlist frame suspend
    /// normal Syncplay pause synchronization indefinitely.
    pub fn run_room_pause_sync_if_needed_at_for_canonical_playlist_owner(
        &mut self,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        if self
            .runtime
            .session()
            .has_pending_playlist_index_reset_intent()
        {
            return Ok(());
        }
        self.runtime.run_room_pause_sync_if_needed_at(now_seconds)
    }

    pub fn local_playback_offset_seconds(&self) -> f64 {
        self.runtime.local_playback_offset_seconds()
    }

    pub fn local_offset_room_position_at(&self, now_seconds: f64) -> f64 {
        self.runtime.local_offset_room_position_at(now_seconds)
    }

    pub fn set_local_playback_offset_seconds(
        &mut self,
        offset_seconds: f64,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        self.runtime
            .set_local_playback_offset_seconds(offset_seconds, now_seconds)
    }

    pub fn set_playback_coordinator_config(&mut self, config: PlaybackCoordinatorConfig) {
        self.runtime.set_playback_coordinator_config(config);
    }

    pub fn set_playback_barrier_start_config(&mut self, config: PlaybackBarrierStartConfig) {
        self.runtime.set_playback_barrier_start_config(config);
    }

    pub fn set_playback_barrier_room_buffering_config(
        &mut self,
        config: PlaybackBarrierRoomBufferingConfig,
    ) {
        self.runtime
            .set_playback_barrier_room_buffering_config(config);
    }

    pub fn prepare_playback_media(
        &mut self,
        logical_id: LogicalMediaId,
        kind: MediaTransportKind,
        now_seconds: f64,
    ) -> MediaLoadPlan {
        self.runtime
            .prepare_playback_media(logical_id, kind, now_seconds)
    }

    pub fn prepare_playback_media_with_intent(
        &mut self,
        logical_id: LogicalMediaId,
        kind: MediaTransportKind,
        intent: MediaLoadIntent,
        now_seconds: f64,
    ) -> MediaLoadPlan {
        self.runtime
            .prepare_playback_media_with_intent(logical_id, kind, intent, now_seconds)
    }

    pub fn prepare_playback_media_for_room_participation(
        &mut self,
        logical_id: LogicalMediaId,
        kind: MediaTransportKind,
        now_seconds: f64,
    ) -> MediaLoadPlan {
        self.runtime
            .prepare_playback_media_for_room_participation(logical_id, kind, now_seconds)
    }

    pub fn observe_external_player_transport(
        &mut self,
        update: PlayerTransportTelemetryUpdate,
        now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime
            .observe_external_player_transport(update, now_seconds)
    }

    pub fn observe_external_player_transport_at_epoch(
        &mut self,
        update: PlayerTransportTelemetryUpdate,
        now_seconds: f64,
        adapter_epoch: u64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime
            .observe_external_player_transport_at_epoch(update, now_seconds, adapter_epoch)
    }

    pub fn reconcile_external_player_playback(
        &mut self,
        now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime.reconcile_external_player_playback(now_seconds)
    }

    pub fn stage_external_player_pause_intent(
        &mut self,
        paused: bool,
        now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime
            .stage_external_player_pause_intent(paused, now_seconds)
    }

    pub fn rollback_external_player_pause_intent(
        &mut self,
        paused: bool,
        now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime
            .rollback_external_player_pause_intent(paused, now_seconds)
    }

    pub fn interrupt_external_playback_recovery(&mut self) -> Vec<PlaybackCoordinatorAction> {
        self.runtime.interrupt_external_playback_recovery()
    }

    pub fn run_keep_waiting_for_seek_preparation(
        &mut self,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        self.runtime
            .run_keep_waiting_for_seek_preparation(now_seconds)
    }

    pub fn run_cancel_seek_preparation(&mut self, now_seconds: f64) -> Result<bool, PlayerError> {
        self.runtime.run_cancel_seek_preparation(now_seconds)
    }

    pub fn run_join_nearest_buffered_seek_preparation(
        &mut self,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        self.runtime
            .run_join_nearest_buffered_seek_preparation(now_seconds)
    }

    pub fn keep_waiting_for_external_seek_preparation(
        &mut self,
        now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime
            .keep_waiting_for_external_seek_preparation(now_seconds)
    }

    pub fn cancel_external_seek_preparation(
        &mut self,
        now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime.cancel_external_seek_preparation(now_seconds)
    }

    pub fn join_nearest_buffered_external_seek_preparation(
        &mut self,
        now_seconds: f64,
    ) -> Vec<PlaybackCoordinatorAction> {
        self.runtime
            .join_nearest_buffered_external_seek_preparation(now_seconds)
    }

    pub fn report_external_coordinator_command_dispatch(
        &mut self,
        command_id: CoordinatorCommandId,
        result: Result<(), PlayerError>,
        now_seconds: f64,
    ) {
        self.runtime
            .report_external_coordinator_command_dispatch(command_id, result, now_seconds);
    }

    pub fn begin_external_coordinator_command_dispatch(
        &mut self,
        command_id: CoordinatorCommandId,
        now_seconds: f64,
    ) -> Option<PlayerCommandId> {
        self.runtime
            .begin_external_coordinator_command_dispatch(command_id, now_seconds)
    }

    pub fn finish_external_coordinator_command_dispatch(
        &mut self,
        command_id: CoordinatorCommandId,
        player_command_id: Option<PlayerCommandId>,
        result: Result<(), PlayerError>,
        now_seconds: f64,
    ) {
        self.runtime.finish_external_coordinator_command_dispatch(
            command_id,
            player_command_id,
            result,
            now_seconds,
        );
    }

    pub fn playback_coordination_snapshot(&self) -> PlaybackCoordinationSnapshot {
        self.runtime.playback_coordination_snapshot()
    }

    pub fn logical_generation_for_adapter_generation(
        &self,
        adapter_generation: PlayerMediaGeneration,
    ) -> Option<u64> {
        self.runtime
            .logical_generation_for_adapter_generation(adapter_generation)
    }

    pub fn streaming_quality_downgrade_suggestion(
        &self,
        approximate_selected_bitrate_bytes_per_second: Option<u64>,
    ) -> Option<StreamingQualityDowngradeSuggestion> {
        self.streaming_playback_config.quality_downgrade_suggestion(
            &self.runtime.playback_coordination_snapshot().metrics,
            approximate_selected_bitrate_bytes_per_second,
        )
    }

    pub fn take_playback_barrier_timeout_action(&mut self) -> Option<PlaybackBarrierTimeoutAction> {
        self.runtime.take_playback_barrier_timeout_action()
    }

    pub fn reset_playback_transport_adapter_epoch(&mut self, now_seconds: f64) -> u64 {
        self.runtime
            .reset_playback_transport_adapter_epoch(now_seconds)
    }

    pub fn set_external_player_availability(
        &mut self,
        availability: ExternalPlayerAvailability,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        self.runtime
            .set_external_player_availability(availability, now_seconds)
    }

    /// Records a contained player fault without making its terminal lifecycle
    /// state permanent when the adapter remains attached.
    ///
    /// `Disconnected` and `Failed` deliberately fence late telemetry. A
    /// contained failure while the adapter is still attached forgets the
    /// cached observation so the next owner cadence publishes an explicit
    /// `Connecting` transition. An authoritative detached observation stays
    /// cached, preventing `Disconnected` from bouncing back to the
    /// never-observed `Unavailable` state on every cadence.
    pub fn record_contained_external_player_failure(
        &mut self,
        availability: ExternalPlayerAvailability,
        now_seconds: f64,
    ) -> Result<bool, PlayerError> {
        debug_assert!(
            availability == ExternalPlayerAvailability::Disconnected
                || availability == ExternalPlayerAvailability::Failed
        );
        let attachment_signal_unknown = self.runtime.player().transport_is_connected().is_none();
        if availability == ExternalPlayerAvailability::Disconnected && !attachment_signal_unknown {
            self.observe_player_attachment_signal(false);
        }
        let result = self
            .runtime
            .set_external_player_availability(availability, now_seconds);
        self.pending_unknown_attachment_recovery = attachment_signal_unknown;
        self.player_connection_observed =
            if availability == ExternalPlayerAvailability::Disconnected {
                // NotConnected is itself an authoritative detached observation.
                // Retain it so the next cadence does not downgrade Disconnected
                // to never-attached Unavailable. A later true attachment still
                // differs and publishes Connecting before telemetry is accepted.
                Some(false)
            } else {
                // Failed while still attached must reopen through Connecting.
                None
            };
        result
    }

    pub fn run_participant_status_heartbeat(&mut self, now_seconds: f64) -> bool {
        self.runtime.run_participant_status_heartbeat(now_seconds)
    }

    pub fn playback_transport_adapter_epoch(&self) -> u64 {
        self.runtime.playback_transport_adapter_epoch()
    }

    pub fn run_readiness_unpause_attempt(
        &mut self,
        now_seconds: f64,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
    ) -> Result<(), PlayerError> {
        self.runtime.run_readiness_unpause_attempt(
            now_seconds,
            readiness_supported,
            local_can_control,
            is_playing_music,
        )
    }

    pub fn run_direct_player_readiness_intent(
        &mut self,
        paused: bool,
        surface: sorotte_protocol::PlayerInteractionSurface,
    ) -> Result<bool, PlayerError> {
        self.runtime
            .run_direct_player_readiness_intent(paused, surface)
    }

    pub fn confirm_pending_native_player_play(
        &mut self,
        surface: sorotte_protocol::PlayerInteractionSurface,
    ) -> Result<bool, PlayerError> {
        self.runtime.confirm_pending_native_player_play(surface)
    }

    pub fn readiness_gate_holds_current_playback(&self) -> bool {
        self.runtime.readiness_gate_holds_current_playback()
    }

    pub fn begin_external_player_pause_command(
        &mut self,
        paused: bool,
        cause: sorotte_client_core::PlayerCommandCause,
        now_seconds: f64,
    ) -> Option<PlayerCommandId> {
        self.runtime
            .begin_external_player_pause_command(paused, cause, now_seconds)
    }

    pub fn finish_external_player_pause_command(
        &mut self,
        command_id: Option<PlayerCommandId>,
        succeeded: bool,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        self.runtime
            .finish_external_player_pause_command(command_id, succeeded, now_seconds)
    }

    pub fn observe_external_player_end_of_file(
        &mut self,
        completed_file: sorotte_player_api::LocalFileUpdate,
        terminal_position_seconds: Option<f64>,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        self.runtime.observe_external_player_end_of_file(
            completed_file,
            terminal_position_seconds,
            now_seconds,
        )
    }

    pub fn update_autoplay_check(
        &mut self,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
        recently_advanced: bool,
    ) {
        self.runtime.update_autoplay_check(
            readiness_supported,
            local_can_control,
            is_playing_music,
            recently_advanced,
        );
    }

    pub fn tick_autoplay(
        &mut self,
        readiness_supported: bool,
        local_can_control: bool,
        is_playing_music: bool,
        recently_advanced: bool,
    ) -> Result<(), PlayerError> {
        self.runtime.tick_autoplay(
            readiness_supported,
            local_can_control,
            is_playing_music,
            recently_advanced,
        )
    }

    pub fn run_desync_correction_if_needed(
        &mut self,
        now_seconds: f64,
        local_can_control: bool,
        dont_slow_down_with_me: bool,
        connected: bool,
    ) -> Result<(), PlayerError> {
        self.runtime.run_desync_correction_if_needed(
            now_seconds,
            local_can_control,
            dont_slow_down_with_me,
            connected,
        )
    }

    /// Sets whether this player follows canonical playlist load/reset intent.
    /// CLI overrides use the same policy as application settings so all player
    /// observation and correction paths retain the selected-media fence.
    pub fn set_shared_playlist_sync_enabled(&mut self, enabled: bool) {
        self.runtime.set_shared_playlist_sync_enabled(enabled);
    }

    pub fn run_reconnect_state_restore_validation_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime
            .run_reconnect_state_restore_validation_if_needed()
    }

    pub fn run_reconnect_state_restore_validation_if_needed_at(
        &mut self,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        self.runtime
            .run_reconnect_state_restore_validation_if_needed_at(now_seconds)
    }

    pub fn run_state_sync_reconcile_with_inbound_state_with_ping(
        &mut self,
        state: StatePayload,
        dont_slow_down_with_me: bool,
    ) -> bool {
        self.runtime
            .run_state_sync_reconcile_with_inbound_state_with_ping(state, dont_slow_down_with_me)
    }

    pub fn run_state_sync_reconcile_with_inbound_state_with_ping_at(
        &mut self,
        state: StatePayload,
        dont_slow_down_with_me: bool,
        received_at_seconds: f64,
    ) -> bool {
        self.runtime
            .run_state_sync_reconcile_with_inbound_state_with_ping_at(
                state,
                dont_slow_down_with_me,
                received_at_seconds,
            )
    }

    pub fn run_state_sync_reconcile_with_inbound_state_with_ping_at_clocks(
        &mut self,
        state: StatePayload,
        dont_slow_down_with_me: bool,
        received_at_seconds: f64,
        response_at_seconds: f64,
        ping_received_at_seconds: f64,
    ) -> bool {
        self.runtime
            .run_state_sync_reconcile_with_inbound_state_with_ping_at_clocks(
                state,
                dont_slow_down_with_me,
                received_at_seconds,
                response_at_seconds,
                ping_received_at_seconds,
            )
    }

    pub fn run_reconnect_transition_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_reconnect_transition_if_needed()
    }

    pub fn run_controller_reidentify_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_controller_reidentify_if_needed()
    }

    pub fn run_controller_auth_notifications_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_controller_auth_notifications_if_needed()
    }

    pub fn run_controller_auth_notifications_if_needed_at(
        &mut self,
        now_seconds: f64,
    ) -> Result<(), PlayerError> {
        self.runtime
            .run_controller_auth_notifications_if_needed_at(now_seconds)
    }

    pub fn run_controlled_room_creation_notifications_if_needed(
        &mut self,
    ) -> Result<(), PlayerError> {
        self.runtime
            .run_controlled_room_creation_notifications_if_needed()
    }

    pub fn run_chat_notifications_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_chat_notifications_if_needed()
    }

    pub fn run_user_change_notifications_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_user_change_notifications_if_needed()
    }

    pub fn run_reconnect_state_restore_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_reconnect_state_restore_if_needed()
    }

    pub fn run_reconnect_playlist_restore_if_needed(&mut self) -> Result<(), PlayerError> {
        self.runtime.run_reconnect_playlist_restore_if_needed()
    }

    pub fn current_room_playstate_with_ping_at(
        &self,
        now_seconds: f64,
    ) -> Option<RoomPlaystateView> {
        self.runtime
            .current_room_playstate_with_ping_at(now_seconds)
    }

    pub fn current_room_playstate_with_ping_now(&self) -> Option<RoomPlaystateView> {
        self.runtime.current_room_playstate_with_ping_now()
    }

    pub fn projected_local_position_at(&self, now_seconds: f64) -> Option<f64> {
        self.runtime.projected_local_position_at(now_seconds)
    }

    pub fn publish_native_transport_if_needed(&mut self, dont_slow_down_with_me: bool) -> bool {
        self.runtime
            .publish_native_transport_if_needed(dont_slow_down_with_me)
    }

    pub fn run_state_sync_heartbeat_with_ping(&mut self, dont_slow_down_with_me: bool) -> bool {
        self.runtime
            .run_state_sync_heartbeat_with_ping(dont_slow_down_with_me)
    }

    pub fn emit_effect(&mut self, effect: ClientEffect) -> Result<(), ClientEffectError> {
        self.runtime.emit_effect(effect)
    }
}

fn load_plex_match_cache(path: Option<&Path>) -> (PlexMatchCache, Option<String>) {
    let Some(path) = path else {
        return (PlexMatchCache::default(), None);
    };
    match PlexMatchCache::load_from_path(path) {
        Ok(cache) => (cache, None),
        Err(error) => (
            PlexMatchCache::default(),
            Some(format!("failed to load Plex match cache: {error}")),
        ),
    }
}

fn plex_cache_save_error_if_changed(
    engine: &ApplicationPlexSyncEngine,
    cache_path: Option<&Path>,
    before: &PlexMatchCache,
) -> Option<String> {
    if engine.cache() == before {
        return None;
    }
    cache_path.and_then(|path| {
        engine
            .cache()
            .save_to_path(path)
            .err()
            .map(|error| format!("failed to save Plex match cache: {error}"))
    })
}

fn protocol_player_error(error: ProtocolError) -> PlayerError {
    PlayerError::OperationFailed(error.to_string())
}

fn local_file_matches_playlist_target(
    file: &sorotte_player_api::LocalFileUpdate,
    target: &str,
) -> bool {
    if file.name == target || file.path.as_deref() == Some(target) {
        return true;
    }
    if target.contains("://") {
        return false;
    }
    let target_name = Path::new(target).file_name().and_then(|name| name.to_str());
    target_name.is_some_and(|target_name| {
        target_name == file.name
            || file.path.as_deref().is_some_and(|path| {
                Path::new(path).file_name().and_then(|name| name.to_str()) == Some(target_name)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Default)]
    struct TestPlayer {
        opened: Vec<String>,
        unload_calls: usize,
        paused_when_opened: Vec<bool>,
        paused: bool,
        pause_calls: usize,
        position_seconds: Option<f64>,
        position_calls: usize,
        connected: Option<bool>,
        open_error: Option<String>,
        pause_error: Option<String>,
        position_error: Option<String>,
        events: Option<sorotte_player_api::scripted_events::ScriptedPlayerEvents>,
        media_generation: u64,
        maintenance_calls: Arc<AtomicUsize>,
        blocking_maintenance_calls: Arc<AtomicUsize>,
    }

    impl TestPlayer {
        fn events(&mut self) -> &mut sorotte_player_api::scripted_events::ScriptedPlayerEvents {
            self.events.get_or_insert_with(|| {
                sorotte_player_api::scripted_events::ScriptedPlayerEvents::new(
                    sorotte_player_api::PlayerAttachmentEpoch::new(1),
                )
            })
        }

        fn observe_loaded_file(&mut self, update: sorotte_player_api::LocalFileUpdate) {
            use sorotte_player_api::*;
            self.media_generation += 1;
            let media_generation = PlayerMediaGeneration::new(self.media_generation);
            let attempt_id = LoadAttemptId::new(self.media_generation);
            let playlist_entry_id = self.media_generation as i64;
            self.events().push_event(PlayerEvent::LoadAttemptActive {
                attempt_id,
                media_generation,
                command_id: None,
                playlist_entry_id,
            });
            self.observe_local_file(update);
        }

        fn observe_local_file(&mut self, update: sorotte_player_api::LocalFileUpdate) {
            use sorotte_player_api::*;
            let media_generation = PlayerMediaGeneration::new(self.media_generation);
            let attempt_id = LoadAttemptId::new(self.media_generation);
            self.events().push_event(PlayerEvent::LocalFileChanged {
                attempt_id,
                media_generation,
                update,
            });
        }
    }

    impl PlayerAdapter for TestPlayer {
        fn name(&self) -> &'static str {
            "client-application-test"
        }

        fn take_player_event_batch(&mut self) -> Option<sorotte_player_api::PlayerEventBatch> {
            self.events.as_ref().and_then(|events| events.peek())
        }

        fn acknowledge_player_event_batch(
            &mut self,
            token: sorotte_player_api::PlayerEventAcknowledgementToken,
        ) -> Result<(), PlayerError> {
            self.events().acknowledge(token)
        }

        fn transport_is_connected(&self) -> Option<bool> {
            self.connected
        }

        fn maintain_runtime_integrations(&mut self) {
            self.blocking_maintenance_calls
                .fetch_add(1, Ordering::SeqCst);
        }

        fn maintain_runtime_leases_nonblocking(&mut self) {
            self.maintenance_calls.fetch_add(1, Ordering::SeqCst);
        }

        fn open_file(&mut self, path: &str) -> Result<(), PlayerError> {
            self.paused_when_opened.push(self.paused);
            self.opened.push(path.to_owned());
            match self.open_error.as_ref() {
                Some(message) => Err(PlayerError::OperationFailed(message.clone())),
                None => {
                    let name = Path::new(path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(path)
                        .to_owned();
                    self.observe_loaded_file(
                        sorotte_player_api::LocalFileUpdate::new(name).with_path(path.to_owned()),
                    );
                    Ok(())
                }
            }
        }

        fn unload(&mut self) -> Result<(), PlayerError> {
            self.unload_calls = self.unload_calls.saturating_add(1);
            if self.media_generation > 0 {
                use sorotte_player_api::*;
                let media_generation = PlayerMediaGeneration::new(self.media_generation);
                let attempt_id = LoadAttemptId::new(self.media_generation);
                self.events().push_event(PlayerEvent::LoadAttemptTerminal {
                    attempt_id,
                    media_generation,
                    outcome: PlayerPhysicalLoadOutcome::Ended,
                });
                self.events()
                    .push_event(PlayerEvent::LogicalPlaybackTerminal {
                        attempt_id,
                        media_generation,
                        outcome: PlayerPhysicalLoadOutcome::Ended,
                    });
            }
            Ok(())
        }

        fn set_paused(&mut self, paused: bool) -> Result<(), PlayerError> {
            self.pause_calls = self.pause_calls.saturating_add(1);
            self.paused = paused;
            match self.pause_error.as_ref() {
                Some(message) => Err(PlayerError::OperationFailed(message.clone())),
                None => Ok(()),
            }
        }

        fn set_position(&mut self, position_seconds: f64) -> Result<(), PlayerError> {
            self.position_calls = self.position_calls.saturating_add(1);
            self.position_seconds = Some(position_seconds);
            match self.position_error.as_ref() {
                Some(message) => Err(PlayerError::OperationFailed(message.clone())),
                None => Ok(()),
            }
        }
    }

    struct InitiallyConnectedPlayer;

    impl PlayerAdapter for InitiallyConnectedPlayer {
        fn name(&self) -> &'static str {
            "initially-connected-test"
        }

        fn transport_is_connected(&self) -> Option<bool> {
            Some(true)
        }
    }

    struct InitiallyDisconnectedPlayer;

    impl PlayerAdapter for InitiallyDisconnectedPlayer {
        fn name(&self) -> &'static str {
            "initially-disconnected-test"
        }

        fn transport_is_connected(&self) -> Option<bool> {
            Some(false)
        }
    }

    struct UnknownAttachmentPlayer;

    impl PlayerAdapter for UnknownAttachmentPlayer {
        fn name(&self) -> &'static str {
            "unknown-attachment-test"
        }

        fn transport_is_connected(&self) -> Option<bool> {
            None
        }
    }

    #[test]
    fn initially_connected_player_uses_the_first_owner_timestamp_for_starting() {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room"},"version":"1.7.5","features":{"sorotteParticipantStatusV1":true}}}"#,
            )
            .expect("participant-status Hello should apply");
        let mut application = ClientApplication::new(session, InitiallyConnectedPlayer);

        while let Some(pending) = application
            .pending_protocol_line()
            .expect("initial protocol messages should encode")
        {
            let _ = application.acknowledge_protocol_line(pending.lease());
        }

        assert!(
            application
                .synchronize_player_availability(30.0)
                .expect("the first owner observation should publish")
        );
        let pending = application
            .pending_protocol_line()
            .expect("starting status should encode")
            .expect("first owner observation should queue a starting status");
        let message = application
            .acknowledge_protocol_line(pending.lease())
            .expect("starting status should acknowledge");
        let ProtocolMessage::State(state) = message else {
            panic!("expected participant status State");
        };
        let report = state
            .state
            .participant_status_v1()
            .expect("participant-status extension should decode")
            .and_then(|extension| extension.report)
            .expect("starting status should contain a report");
        assert_eq!(
            report.player_connection,
            sorotte_protocol::ParticipantPlayerConnection::Starting
        );
    }

    #[test]
    fn participant_status_heartbeat_runs_without_an_ordinary_state_sync() {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room"},"version":"1.7.5","features":{"sorotteParticipantStatusV1":true}}}"#,
            )
            .expect("participant-status Hello should apply");
        let mut application = ClientApplication::new(session, InitiallyConnectedPlayer);
        while let Some(pending) = application
            .pending_protocol_line()
            .expect("initial protocol messages should encode")
        {
            let _ = application.acknowledge_protocol_line(pending.lease());
        }
        assert!(application.synchronize_player_availability(30.0).unwrap());
        let starting = application
            .pending_protocol_line()
            .unwrap()
            .expect("the lifecycle transition should queue");
        let _ = application.acknowledge_protocol_line(starting.lease());

        assert!(
            application.run_participant_status_heartbeat(31.1),
            "status liveness must not depend on the ordinary State-sync gate"
        );
        let heartbeat = application
            .pending_protocol_line()
            .unwrap()
            .expect("the status-only heartbeat should queue");
        let ProtocolMessage::State(heartbeat) = application
            .acknowledge_protocol_line(heartbeat.lease())
            .expect("status-only heartbeat should acknowledge")
        else {
            panic!("expected participant status State");
        };
        let report = heartbeat
            .state
            .participant_status_v1()
            .expect("participant-status extension should decode")
            .and_then(|extension| extension.report)
            .expect("status-only heartbeat should carry a report");
        assert_eq!(report.report_sequence, 2);
        assert_eq!(
            report.player_connection,
            sorotte_protocol::ParticipantPlayerConnection::Starting
        );
        assert!(heartbeat.state.playstate.is_none());
    }

    #[test]
    fn participant_status_heartbeat_is_silent_for_legacy_servers() {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room"},"version":"1.7.5"}}"#,
            )
            .expect("legacy Hello should apply");
        let mut application = ClientApplication::new(session, InitiallyConnectedPlayer);
        while let Some(pending) = application
            .pending_protocol_line()
            .expect("initial protocol messages should encode")
        {
            let _ = application.acknowledge_protocol_line(pending.lease());
        }

        assert!(!application.run_participant_status_heartbeat(31.1));
        assert!(
            application.pending_protocol_line().unwrap().is_none(),
            "a legacy peer must not receive an empty advisory State"
        );
    }

    #[test]
    fn contained_failure_attachment_observation_has_an_exact_truth_table() {
        fn seed_attachment_owned_state<P>(application: &mut ClientApplication<P>)
        where
            P: PlayerAdapter,
        {
            application.player_connection_observed = Some(true);
            application.player_attachment_revision = 7;
            application.pending_canonical_playlist_load = Some(CanonicalPlaylistSelection {
                room: "room".to_owned(),
                index: 1,
                target: "episode2.mkv".to_owned(),
            });
            application.retired_canonical_selection_attachment_revision = Some(7);
        }

        let mut known_disconnect =
            ClientApplication::new(ClientSession::default(), InitiallyConnectedPlayer);
        seed_attachment_owned_state(&mut known_disconnect);
        known_disconnect
            .record_contained_external_player_failure(
                ExternalPlayerAvailability::Disconnected,
                30.0,
            )
            .expect("a known disconnect should be contained");
        assert_eq!(known_disconnect.player_attachment_revision, 8);
        assert!(known_disconnect.pending_canonical_playlist_load.is_none());
        assert!(
            known_disconnect
                .retired_canonical_selection_attachment_revision
                .is_none()
        );

        let mut known_failure =
            ClientApplication::new(ClientSession::default(), InitiallyConnectedPlayer);
        seed_attachment_owned_state(&mut known_failure);
        known_failure
            .record_contained_external_player_failure(ExternalPlayerAvailability::Failed, 31.0)
            .expect("a known attached failure should be contained");
        assert_eq!(known_failure.player_attachment_revision, 7);
        assert!(known_failure.pending_canonical_playlist_load.is_some());
        assert_eq!(
            known_failure.retired_canonical_selection_attachment_revision,
            Some(7)
        );

        let mut unknown_disconnect =
            ClientApplication::new(ClientSession::default(), UnknownAttachmentPlayer);
        seed_attachment_owned_state(&mut unknown_disconnect);
        unknown_disconnect
            .record_contained_external_player_failure(
                ExternalPlayerAvailability::Disconnected,
                32.0,
            )
            .expect("an unknown attachment disconnect should be contained");
        assert_eq!(unknown_disconnect.player_attachment_revision, 7);
        assert!(unknown_disconnect.pending_canonical_playlist_load.is_some());
        assert_eq!(
            unknown_disconnect.retired_canonical_selection_attachment_revision,
            Some(7)
        );
    }

    #[test]
    fn contained_terminal_player_status_requires_a_fresh_connecting_transition() {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room"},"version":"1.7.5","features":{"sorotteParticipantStatusV1":true}}}"#,
            )
            .expect("participant-status Hello should apply");
        let mut application = ClientApplication::new(session, InitiallyConnectedPlayer);

        while let Some(pending) = application
            .pending_protocol_line()
            .expect("initial protocol messages should encode")
        {
            let _ = application.acknowledge_protocol_line(pending.lease());
        }
        assert!(
            application
                .synchronize_player_availability(30.0)
                .expect("initial attachment should publish")
        );
        let starting = application
            .pending_protocol_line()
            .expect("starting status should encode")
            .expect("starting status should queue");
        let _ = application.acknowledge_protocol_line(starting.lease());

        assert!(
            application
                .record_contained_external_player_failure(ExternalPlayerAvailability::Failed, 31.0,)
                .expect("contained failure should publish")
        );
        let failed = application
            .pending_protocol_line()
            .expect("failed status should encode")
            .expect("failed status should queue");
        let ProtocolMessage::State(failed) = application
            .acknowledge_protocol_line(failed.lease())
            .expect("failed status should acknowledge")
        else {
            panic!("expected participant status State");
        };
        assert_eq!(
            failed
                .state
                .participant_status_v1()
                .expect("participant-status extension should decode")
                .and_then(|extension| extension.report)
                .expect("failed status should contain a report")
                .player_connection,
            sorotte_protocol::ParticipantPlayerConnection::Failed
        );

        assert!(
            application
                .synchronize_player_availability(32.0)
                .expect("the attached adapter should begin a fresh lifecycle")
        );
        let reconnecting = application
            .pending_protocol_line()
            .expect("reconnecting status should encode")
            .expect("reconnecting status should queue");
        let ProtocolMessage::State(reconnecting) = application
            .acknowledge_protocol_line(reconnecting.lease())
            .expect("reconnecting status should acknowledge")
        else {
            panic!("expected participant status State");
        };
        assert_eq!(
            reconnecting
                .state
                .participant_status_v1()
                .expect("participant-status extension should decode")
                .and_then(|extension| extension.report)
                .expect("reconnecting status should contain a report")
                .player_connection,
            sorotte_protocol::ParticipantPlayerConnection::Starting
        );
    }

    #[test]
    fn contained_disconnect_does_not_bounce_back_to_never_attached_unavailable() {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room"},"version":"1.7.5","features":{"sorotteParticipantStatusV1":true}}}"#,
            )
            .expect("participant-status Hello should apply");
        let mut application = ClientApplication::new(session, InitiallyDisconnectedPlayer);

        while let Some(pending) = application
            .pending_protocol_line()
            .expect("initial protocol messages should encode")
        {
            let _ = application.acknowledge_protocol_line(pending.lease());
        }
        assert!(
            application
                .record_contained_external_player_failure(
                    ExternalPlayerAvailability::Disconnected,
                    30.0,
                )
                .expect("contained disconnect should publish")
        );
        let disconnected = application
            .pending_protocol_line()
            .expect("disconnected status should encode")
            .expect("disconnected status should queue");
        let ProtocolMessage::State(disconnected) = application
            .acknowledge_protocol_line(disconnected.lease())
            .expect("disconnected status should acknowledge")
        else {
            panic!("expected participant status State");
        };
        assert_eq!(
            disconnected
                .state
                .participant_status_v1()
                .expect("participant-status extension should decode")
                .and_then(|extension| extension.report)
                .expect("disconnected status should contain a report")
                .player_connection,
            sorotte_protocol::ParticipantPlayerConnection::Disconnected
        );

        assert!(
            !application
                .synchronize_player_availability(31.0)
                .expect("reobserving the same detached transport should be a no-op")
        );
        assert!(
            application
                .pending_protocol_line()
                .expect("the empty outbox should remain encodable")
                .is_none(),
            "a detached cadence must not overwrite Disconnected with Unavailable"
        );
    }

    #[test]
    fn contained_unknown_attachment_failure_reopens_through_connecting() {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room"},"version":"1.7.5","features":{"sorotteParticipantStatusV1":true}}}"#,
            )
            .expect("participant-status Hello should apply");
        let mut application = ClientApplication::new(session, UnknownAttachmentPlayer);
        while let Some(pending) = application.pending_protocol_line().unwrap() {
            let _ = application.acknowledge_protocol_line(pending.lease());
        }

        assert!(
            application
                .record_contained_external_player_failure(
                    ExternalPlayerAvailability::Disconnected,
                    30.0,
                )
                .unwrap(),
        );
        let terminal = application
            .pending_protocol_line()
            .unwrap()
            .expect("terminal lifecycle should queue");
        let _ = application.acknowledge_protocol_line(terminal.lease());

        assert!(
            application.synchronize_player_availability(31.0).unwrap(),
            "an adapter without an attachment signal still needs an explicit recovery lifecycle",
        );
        let reconnecting = application
            .pending_protocol_line()
            .unwrap()
            .expect("unknown attachment recovery should queue Starting");
        let ProtocolMessage::State(reconnecting) = application
            .acknowledge_protocol_line(reconnecting.lease())
            .unwrap()
        else {
            panic!("expected participant status State");
        };
        assert_eq!(
            reconnecting
                .state
                .participant_status_v1()
                .unwrap()
                .and_then(|extension| extension.report)
                .unwrap()
                .player_connection,
            sorotte_protocol::ParticipantPlayerConnection::Starting,
        );
    }

    fn configured_runtime_settings() -> ClientConfig {
        let mut config = ClientConfig::default();
        config.interface.show_same_room_osd = false;
        config.interface.show_osd_warnings = false;
        config.interface.show_noncontroller_osd = true;
        config.interface.show_different_room_osd = true;
        config.playback.pause_on_leave = false;
        config.playback.loop_at_end_of_playlist = true;
        config.playback.loop_single_files = true;
        config.playback.only_switch_to_trusted_domains = false;
        config.playback.trusted_domains = vec!["*.example.test/media".to_owned()];
        config.synchronization.rewind_on_desync = false;
        config.synchronization.fastforward_on_desync = false;
        config.synchronization.slow_on_desync = false;
        config.synchronization.rewind_threshold =
            crate::runtime_config::Seconds::new(1.25).expect("valid rewind threshold");
        config.synchronization.fastforward_threshold =
            crate::runtime_config::Seconds::new(4.5).expect("valid fast-forward threshold");
        config.synchronization.slowdown_threshold =
            crate::runtime_config::Seconds::new(0.75).expect("valid slowdown threshold");
        config.readiness.autoplay_initial_state = true;
        config.readiness.autoplay_require_same_filenames = true;
        config.readiness.unpause_action = sorotte_client_core::UnpauseActionMode::Always;
        config.readiness.autoplay_min_users = AutoplayThresholdOverride::Set(4);
        config.readiness.show_duration_notification = false;
        config
    }

    fn assert_runtime_settings_match(
        application: &ClientApplication<TestPlayer>,
        config: &ClientConfig,
    ) {
        let session = application.session();
        let behavior = session.behavior_config();
        assert_eq!(
            behavior.show_same_room_osd,
            config.interface.show_same_room_osd
        );
        assert_eq!(
            behavior.show_osd_warnings,
            config.interface.show_osd_warnings
        );
        assert_eq!(
            behavior.show_noncontroller_osd,
            config.interface.show_noncontroller_osd
        );
        assert_eq!(
            behavior.show_different_room_osd,
            config.interface.show_different_room_osd
        );
        assert_eq!(behavior.pause_on_leave, config.playback.pause_on_leave);
        assert_eq!(
            behavior.loop_at_end_of_playlist,
            config.playback.loop_at_end_of_playlist
        );
        assert_eq!(
            behavior.loop_single_files,
            config.playback.loop_single_files
        );
        assert_eq!(
            behavior.only_switch_to_trusted_domains,
            config.playback.only_switch_to_trusted_domains
        );
        assert_eq!(behavior.trusted_domains, config.playback.trusted_domains);

        let desync = session.desync_config();
        assert_eq!(
            desync.rewind_on_desync,
            config.synchronization.rewind_on_desync
        );
        assert_eq!(
            desync.fastforward_on_desync,
            config.synchronization.fastforward_on_desync
        );
        assert_eq!(desync.slow_on_desync, config.synchronization.slow_on_desync);
        assert_eq!(
            desync.rewind_threshold_seconds,
            config.synchronization.rewind_threshold.get()
        );
        assert_eq!(
            desync.fastforward_threshold_seconds,
            config.synchronization.fastforward_threshold.get()
        );
        assert_eq!(
            desync.slowdown_threshold_seconds,
            config.synchronization.slowdown_threshold.get()
        );

        let readiness = session.readiness_autoplay_config();
        assert_eq!(
            readiness.autoplay_require_same_filenames,
            config.readiness.autoplay_require_same_filenames
        );
        assert_eq!(readiness.unpause_action, config.readiness.unpause_action);
        assert_eq!(
            readiness.auto_play_threshold,
            match config.readiness.autoplay_min_users {
                AutoplayThresholdOverride::Disable => None,
                AutoplayThresholdOverride::Set(value) => Some(value),
            }
        );
        assert_eq!(
            readiness.show_duration_notification,
            config.readiness.show_duration_notification
        );
        assert_eq!(
            session.autoplay_enabled(),
            config.readiness.autoplay_initial_state
        );
    }

    #[test]
    fn application_tracks_connection_lifecycle_in_session_state() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        assert!(
            application
                .dispatch(ClientCommand::Connect {
                    endpoint: "sync.example:8999".to_owned(),
                })
                .is_empty()
        );
        assert_eq!(application.endpoint(), Some("sync.example:8999"));
        let identity_events = application.dispatch(ClientCommand::InitializeSessionIdentity {
            username: "alice".to_owned(),
            room: "room-a".to_owned(),
        });
        assert!(
            identity_events
                .iter()
                .any(|event| event.command_changed() == Some(true))
        );
        assert_eq!(application.session().room(), Some("room-a"));
        assert_eq!(application.connection_phase(), &ConnectionPhase::Connecting);
        for (command, phase) in [
            (
                ClientCommand::TransportConnected,
                ConnectionPhase::AwaitingHello,
            ),
            (
                ClientCommand::Reconnect { attempt: 2 },
                ConnectionPhase::Reconnecting { attempt: 2 },
            ),
            (
                ClientCommand::TransportConnected,
                ConnectionPhase::AwaitingHello,
            ),
        ] {
            assert!(application.dispatch(command).is_empty());
            assert_eq!(application.connection_phase(), &phase);
        }
        let events = application.dispatch(ClientCommand::ReceiveProtocolLine {
            line: r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.7.5","features":{"chat":true}}}"#
                .to_owned(),
            received_at_seconds: 1.0,
        });
        assert!(
            events
                .iter()
                .any(|event| event.command_changed() == Some(true))
        );
        assert!(
            matches!(application.connection_phase(), ConnectionPhase::Active(capabilities) if capabilities.chat)
        );

        let identity_events = application.dispatch(ClientCommand::InitializeSessionIdentity {
            username: "mallory".to_owned(),
            room: "wrong-room".to_owned(),
        });
        assert!(identity_events.iter().any(|event| matches!(
            event,
            ClientEvent::OperationFailed {
                operation: "initialize-session-identity",
                ..
            }
        )));
        assert_eq!(application.session().username(), Some("alice"));
        assert_eq!(application.session().room(), Some("room-a"));

        let transport_events = application.dispatch(ClientCommand::TransportConnected);
        assert!(transport_events.iter().any(|event| matches!(
            event,
            ClientEvent::OperationFailed {
                operation: "transport-connected",
                ..
            }
        )));
        assert!(matches!(
            application.connection_phase(),
            ConnectionPhase::Active(_)
        ));
    }

    #[test]
    fn application_executes_player_commands_and_reports_completion() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let events = application.dispatch(ClientCommand::OpenMedia {
            path: "episode.mkv".to_owned(),
        });

        assert_eq!(application.player().opened, vec!["episode.mkv"]);
        assert!(events.iter().any(|event| {
            matches!(
                event,
                ClientEvent::CommandCompleted {
                    command: "open-media",
                    changed: true,
                }
            )
        }));
    }

    fn apply_active_playlist_protocol(
        application: &mut ClientApplication<TestPlayer>,
        files: &[&str],
        index: i64,
        set_by: &str,
    ) {
        application
            .apply_protocol_line(
                r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.7.5","features":{"sharedPlaylists":true}}}"#,
                1.0,
                false,
                false,
                true,
            )
            .expect("server Hello should apply");
        let files = serde_json::to_string(files).expect("playlist fixture should encode");
        application
            .apply_protocol_line(
                &format!(r#"{{"Set":{{"playlistChange":{{"files":{files},"user":"{set_by}"}}}}}}"#),
                2.0,
                false,
                false,
                true,
            )
            .expect("playlist files should apply");
        application
            .apply_protocol_line(
                &format!(r#"{{"Set":{{"playlistIndex":{{"index":{index},"user":"{set_by}"}}}}}}"#),
                3.0,
                false,
                false,
                true,
            )
            .expect("playlist index should apply");
    }

    fn application_with_pending_successor_selection() -> ClientApplication<TestPlayer> {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.7.5","features":{"sharedPlaylists":true}}}"#,
            )
            .expect("server Hello should apply");
        session
            .apply_message_json(
                r#"{"Set":{"playlistChange":{"files":["episode-a.mkv","episode-b.mkv"],"user":"bob"}}}"#,
            )
            .expect("playlist should apply");
        session
            .apply_message_json(r#"{"Set":{"playlistIndex":{"index":0,"user":"bob"}}}"#)
            .expect("initial selection should apply");
        session
            .apply_message_json(
                r#"{"State":{"playstate":{"position":9.9,"paused":false,"doSeek":false,"setBy":"bob"}}}"#,
            )
            .expect("predecessor playstate should apply");
        session
            .apply_message_json(r#"{"Set":{"playlistIndex":{"index":1,"user":"bob"}}}"#)
            .expect("successor selection should apply");
        assert!(session.has_pending_playlist_index_reset_intent());
        assert!(
            !session.pending_playlist_index_reset_has_post_selection_playstate(),
            "the predecessor State must not satisfy successor authority"
        );

        ClientApplication::new(
            session,
            TestPlayer {
                pause_error: Some("property unavailable".to_owned()),
                ..TestPlayer::default()
            },
        )
    }

    #[test]
    fn room_pause_sync_fences_predecessor_only_for_canonical_playlist_owner() {
        let mut owner = application_with_pending_successor_selection();
        owner
            .run_room_pause_sync_if_needed_at_for_canonical_playlist_owner(4.0)
            .expect("the playlist owner should fence predecessor room sync");
        assert_eq!(
            owner.player().pause_calls,
            0,
            "stale predecessor play authority must not reach the EOF-idle player"
        );
        assert!(owner.session().has_pending_playlist_index_reset_intent());

        let mut opted_out = application_with_pending_successor_selection();
        opted_out.set_shared_playlist_sync_enabled(false);
        opted_out
            .run_room_pause_sync_if_needed_at(4.0)
            .expect_err("a non-owner must preserve ordinary Syncplay pause synchronization");
        assert_eq!(
            opted_out.player().pause_calls,
            1,
            "an unsolicited playlist frame must not suspend an opted-out client's room sync"
        );
    }

    fn room_message(app: &mut ClientApplication<TestPlayer>, frame: serde_json::Value) -> bool {
        app.apply_protocol_line(
            &frame.to_string(),
            10.,
            frame.get("State").is_some(),
            false,
            true,
        )
        .unwrap()
    }

    fn switch_clock(position: f64, revision: u64) -> serde_json::Value {
        serde_json::json!({"State":{
            "playstate":{"position":position,"paused":true,"doSeek":true,
                "sorotteTransportRevision":revision,"setBy":"bob"},
            "ignoringOnTheFly":{"server":3}
        }})
    }

    #[test]
    fn a_delayed_room_confirmation_preserves_the_age_of_the_running_clock_only() {
        for (paused, confirmation, expected) in
            [(true, 11.25, 32.), (false, 11.25, 33.25), (false, 9., 32.)]
        {
            let mut app = loaded_application_for_desync_selection();
            assert!(app.run_set_room("destination").unwrap());
            let mut clock = switch_clock(32., 7);
            clock["State"]["playstate"]["paused"] = serde_json::json!(paused);
            room_message(&mut app, clock);
            app.apply_protocol_line(
                r#"{"Set":{"room":{"name":"destination"}}}"#,
                confirmation,
                false,
                false,
                true,
            )
            .unwrap();
            assert_eq!(
                app.session()
                    .current_room_playstate_at(confirmation)
                    .unwrap()
                    .position,
                Some(expected)
            );
        }
    }

    #[test]
    fn sorotte_switch_acknowledges_the_running_clock_only_after_the_selection() {
        use serde_json::json;
        for clock_first in [true, false] {
            let mut app = ClientApplication::new(ClientSession::default(), TestPlayer::default());
            room_message(
                &mut app,
                json!({"Hello":{"username":"alice","room":{"name":"old"},"version":"1.7.5",
                 "features":{"sharedPlaylists":true,"sorottePlaylistCompletion":true}}}),
            );
            assert!(app.run_set_room("next").unwrap());
            let mut clock = switch_clock(32., 7);
            clock["State"]["playstate"]["paused"] = json!(false);
            let membership = json!({"Set":{"room":{"name":"next"}}});
            let (first, second) = if clock_first {
                (clock, membership)
            } else {
                (membership, clock)
            };
            assert!(!room_message(&mut app, first));
            assert!(!room_message(&mut app, second));
            assert_eq!(app.session().room(), Some("next"));
            assert!(app.session().current_room_playstate().is_none());
            let list = json!({"Set":{"playlistChange":{"files":["One","Two"]}}});
            let index = json!({"Set":{"playlistIndex":{"index":1}}});
            let (first, second) = if clock_first {
                (list, index)
            } else {
                (index, list)
            };
            assert!(!room_message(&mut app, first));
            assert!(app.session().current_room_playstate().is_none());
            assert!(
                app.apply_protocol_line(&second.to_string(), 12.25, false, false, true)
                    .unwrap()
            );
            assert_eq!(app.session().current_room_transport_revision(), Some(7));
            assert_eq!(
                app.session()
                    .current_room_playstate_at(12.5)
                    .unwrap()
                    .position,
                Some(34.5)
            );
        }
    }

    #[test]
    fn room_switch_reconciles_the_clock_only_after_the_local_membership() {
        use serde_json::json;
        for membership in [
            json!({"Set":{"user":{"alice":{"room":{"name":"destination"}}}}}),
            json!({"Set":{"room":{"name":"destination"}}}),
            json!({"List":{"destination":{"alice":{}}}}),
        ] {
            let mut app = loaded_application_for_desync_selection();
            room_message(&mut app, switch_clock(10., 19));
            assert!(app.run_set_room("destination").unwrap());
            let start = app.pending_protocol_message_count();
            assert!(!room_message(&mut app, switch_clock(32., 7)));
            // A peer, a delayed old-room playlist, and a ping are not our echo.
            room_message(
                &mut app,
                json!({"Set":{"user":{"bob":{"room":{"name":"destination"}}}}}),
            );
            room_message(&mut app, json!({"Set":{"playlistIndex":{"index":1}}}));
            room_message(&mut app, json!({"State":{"ping":{"serverRtt":0.2}}}));
            app.run_state_sync_heartbeat_with_ping(false);
            assert_eq!(app.session().room(), Some("room-a"));
            assert_eq!(
                app.session().current_room_playlist().unwrap().index,
                Some(0)
            );
            assert_eq!(app.session().current_room_transport_revision(), Some(19));
            assert_eq!(
                app.session().current_room_playstate().unwrap().position,
                Some(10.)
            );
            // The CLI classifies this line as non-State. It still owes the
            // forced clock an acknowledgement after applying the membership.
            assert!(room_message(&mut app, membership));
            assert_eq!(app.session().room(), Some("destination"));
            assert_eq!(app.session().current_room_transport_revision(), Some(7));
            assert_eq!(
                app.session().current_room_playstate().unwrap().position,
                Some(32.)
            );
            observe_desync_selection_position(&mut app, 10., true, 10.1);
            app.run_state_sync_heartbeat_with_ping(false);
            room_message(
                &mut app,
                json!({"State":{"playstate":{
                    "position":32.,"paused":true,"doSeek":false,"sorotteTransportRevision":7
                }}}),
            );
            let mut acknowledgements = 0;
            for msg in app.pending_protocol_messages().iter().skip(start) {
                if let ProtocolMessage::State(state) = msg {
                    assert!(
                        state.state.playstate.is_none(),
                        "an old frame escaped during the switch"
                    );
                    if state
                        .state
                        .ignoring_on_the_fly
                        .as_ref()
                        .and_then(|i| i.server)
                        == Some(3)
                    {
                        acknowledgements += 1;
                    }
                }
            }
            assert_eq!(acknowledgements, 1);
        }
    }

    #[test]
    fn room_switch_drops_superseded_clocks_even_when_a_destination_is_reused() {
        use serde_json::json;
        let mut app = loaded_application_for_desync_selection();
        room_message(&mut app, switch_clock(23., 9));
        for room in ["B", "C", "B"] {
            app.run_set_room(room).unwrap();
        }
        for (room, pos) in [("B", 0.), ("C", 4.)] {
            assert!(!room_message(&mut app, switch_clock(pos, 12)));
            assert!(!room_message(
                &mut app,
                json!({"Set":{"room":{"name":room}}})
            ));
            assert_eq!(app.session().connection_target_room(), Some("B"));
            assert_eq!(app.session().room(), Some("room-a"));
        }
        assert!(!room_message(&mut app, switch_clock(32., 2)));
        assert!(room_message(
            &mut app,
            json!({"Set":{"user":{"alice":{"room":{"name":"B"}}}}})
        ));
        assert_eq!(
            app.session().current_room_playstate().unwrap().position,
            Some(32.)
        );
        app.run_set_room("C").unwrap();
        room_message(&mut app, switch_clock(0., 1));
        app.run_set_room("B").unwrap();
        room_message(&mut app, json!({"Set":{"room":{"name":"C"}}}));
        room_message(&mut app, json!({"Set":{"room":{"name":"B"}}}));
        assert!(app.session().current_room_playstate().is_none());
        assert!(app.session().current_room_transport_revision().is_none());
        assert!(room_message(&mut app, switch_clock(17., 1)));
        assert_eq!(
            app.session().current_room_playstate().unwrap().position,
            Some(17.)
        );
    }

    #[test]
    fn room_switch_clock_cannot_survive_rejection_redirect_or_disconnect() {
        use serde_json::json;
        for action in ["rejection", "redirect", "disconnect"] {
            let mut app = loaded_application_for_desync_selection();
            app.run_set_room("B").unwrap();
            room_message(&mut app, switch_clock(32., 7));
            match action {
                "rejection" => {
                    assert!(
                        app.apply_protocol_line(
                            r#"{"Error":{"message":"denied"}}"#,
                            10.,
                            false,
                            false,
                            true
                        )
                        .is_err()
                    );
                    assert_eq!(app.session().connection_target_room(), Some("room-a"));
                }
                "redirect" => {
                    assert!(!room_message(
                        &mut app,
                        json!({"Set":{"room":{"name":"C"}}})
                    ));
                    assert_eq!(app.session().connection_target_room(), Some("C"));
                    assert!(app.session().current_room_playstate().is_none());
                }
                _ => {
                    app.session_mut().reset_sync_state_for_reconnect();
                    assert_eq!(app.session().connection_target_room(), Some("B"));
                    room_message(
                        &mut app,
                        json!({"Hello":{"username":"alice","room":{"name":"B"},"version":"1.7.5"}}),
                    );
                }
            }
            assert!(!app.session().room_switch_pending());
            assert!(!room_message(
                &mut app,
                json!({"Set":{"room":{"name":"B"}}})
            ));
            assert!(app.session().current_room_playstate().is_none());
        }
    }

    fn loaded_application_for_desync_selection() -> ClientApplication<TestPlayer> {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        apply_active_playlist_protocol(
            &mut application,
            &["episode-a.mkv", "episode-b.mkv"],
            0,
            "bob",
        );
        application.session_mut().apply_message_json_at(
            r#"{"State":{"playstate":{"position":9.8,"paused":false,"doSeek":false,"setBy":"bob"}}}"#,
            1.0,
        ).unwrap();
        application
            .synchronize_canonical_playlist_selection_to_player()
            .unwrap();
        application
            .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw)
            .unwrap();
        application
            .synchronize_canonical_playlist_selection_to_player()
            .unwrap();
        observe_desync_selection_position(&mut application, 9.8, false, 1.0);
        application.run_room_pause_sync_if_needed_at(1.0).unwrap();
        assert!(
            !application
                .session()
                .has_pending_playlist_index_reset_intent()
        );
        application
    }

    fn observe_desync_selection_position(
        application: &mut ClientApplication<TestPlayer>,
        position: f64,
        paused: bool,
        now: f64,
    ) {
        application.with_player_io(|player| {
            use sorotte_player_api::*;
            let generation = player.media_generation;
            player
                .events()
                .push_event(PlayerEvent::TransportDelta(PlayerTransportDelta {
                    load_attempt_id: Some(LoadAttemptId::new(generation)),
                    media_generation: Some(PlayerMediaGeneration::new(generation)),
                    observed_at: Some(PlayerObservationTimestamp::from_adapter_start(
                        Duration::from_secs_f64(now),
                    )),
                    phase: Some(if paused {
                        PlayerTransportPhase::ReadyPaused
                    } else {
                        PlayerTransportPhase::Playing
                    }),
                    position_seconds: Some(position),
                    playback_rate: Some(1.0),
                    logical_pause: Some(paused),
                    paused_for_cache: Some(false),
                    seeking: Some(false),
                    ..PlayerTransportDelta::default()
                }));
        });
    }

    fn select_desync_successor(application: &mut ClientApplication<TestPlayer>, index: i64) {
        application
            .session_mut()
            .apply_message_json(
                &serde_json::json!({"Set":{"playlistIndex":{"index":index,"user":"bob"}}})
                    .to_string(),
            )
            .unwrap();
        application.session_mut().apply_message_json_at(
            r#"{"State":{"playstate":{"position":0.0,"paused":true,"doSeek":false,"setBy":"bob"}}}"#,
            1.1,
        ).unwrap();
        assert!(
            application
                .session()
                .has_pending_playlist_index_reset_intent()
        );
    }

    #[test]
    fn canonical_playlist_desync_waits_for_successor_load_then_resumes_correction() {
        let mut application = loaded_application_for_desync_selection();
        select_desync_successor(&mut application, 1);
        let before = application.player().position_calls;
        application
            .run_desync_correction_if_needed(1.2, false, false, true)
            .unwrap();
        assert_eq!(
            application.player().position_calls,
            before,
            "successor state must not seek the retiring physical file"
        );
        application
            .synchronize_canonical_playlist_selection_to_player()
            .unwrap();
        assert_eq!(
            application.player().opened,
            ["episode-a.mkv", "episode-b.mkv"]
        );
        application
            .run_desync_correction_if_needed(1.3, false, false, true)
            .unwrap();
        assert_eq!(
            application.player().position_calls,
            before,
            "accepted load alone must not release the reset fence"
        );
        application
            .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw)
            .unwrap();
        application
            .synchronize_canonical_playlist_selection_to_player()
            .unwrap();
        assert_eq!(application.player().position_seconds, Some(0.0));
        assert!(
            !application
                .session()
                .has_pending_playlist_index_reset_intent()
        );
        let after_reset = application.player().position_calls;
        observe_desync_selection_position(&mut application, 0.0, true, 2.0);
        application.session_mut().apply_message_json_at(
            r#"{"State":{"playstate":{"position":5.0,"paused":true,"doSeek":true,"setBy":"bob"}}}"#,
            2.0,
        ).unwrap();
        application
            .run_desync_correction_if_needed(2.0, false, false, true)
            .unwrap();
        assert!(
            application.player().position_calls > after_reset,
            "ordinary correction must resume on the observed successor"
        );
        assert_eq!(application.player().position_seconds, Some(5.0));
    }

    #[test]
    fn canonical_playlist_desync_fence_preserves_same_file_replay_reset() {
        let mut application = loaded_application_for_desync_selection();
        select_desync_successor(&mut application, 0);
        let before = application.player().position_calls;
        application
            .run_desync_correction_if_needed(1.2, false, false, true)
            .unwrap();
        assert_eq!(application.player().position_calls, before);
        application
            .synchronize_canonical_playlist_selection_to_player()
            .unwrap();
        assert_eq!(application.player().opened, ["episode-a.mkv"]);
        assert_eq!(application.player().position_calls, before + 1);
        assert_eq!(application.player().position_seconds, Some(0.0));
        assert!(application.player().paused);
        assert!(
            !application
                .session()
                .has_pending_playlist_index_reset_intent()
        );
    }

    #[test]
    fn canonical_playlist_desync_fence_does_not_suspend_opted_out_correction() {
        let mut application = loaded_application_for_desync_selection();
        application.set_shared_playlist_sync_enabled(false);
        select_desync_successor(&mut application, 1);
        let before = application.player().position_calls;
        application
            .run_desync_correction_if_needed(1.2, false, false, true)
            .unwrap();
        assert!(application.player().position_calls > before);
        assert_eq!(application.player().position_seconds, Some(0.0));
        assert!(
            application
                .session()
                .has_pending_playlist_index_reset_intent()
        );
    }

    #[test]
    fn canonical_playlist_desync_reports_real_failure_after_selection_settles() {
        let mut application = loaded_application_for_desync_selection();
        application.with_player_io(|player| {
            player.position_error = Some("seek rejected while media is active".to_owned())
        });
        application.session_mut().apply_message_json_at(
            r#"{"State":{"playstate":{"position":0.0,"paused":true,"doSeek":true,"setBy":"bob"}}}"#,
            1.1,
        ).unwrap();
        application
            .run_desync_correction_if_needed(1.2, false, false, true)
            .unwrap_err();
        assert!(!application.has_pending_natural_playback_completion());
    }

    #[test]
    fn canonical_playlist_selection_waits_for_file_evidence_and_suppresses_duplicate_loads() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        apply_active_playlist_protocol(
            &mut application,
            &["episode-a.mkv", "episode-b.mkv"],
            0,
            "bob",
        );

        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("first canonical selection should dispatch")
        );
        assert_eq!(application.player().opened, vec!["episode-a.mkv"]);
        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("an in-flight canonical selection should be idempotent")
        );
        assert_eq!(
            application.player().opened,
            vec!["episode-a.mkv"],
            "the same unobserved asynchronous load must not be dispatched twice"
        );

        assert!(
            application
                .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw,)
                .expect("the selected file observation should publish")
        );
        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("an observed selection without a reset should settle")
        );

        application
            .apply_protocol_line(
                r#"{"Set":{"playlistIndex":{"index":1,"user":"bob"}}}"#,
                4.0,
                false,
                false,
                true,
            )
            .expect("remote canonical selection should apply");
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            Some(false)
        );
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the next selected item should load")
        );
        assert_eq!(
            application.player().opened,
            vec!["episode-a.mkv", "episode-b.mkv"]
        );
        assert_eq!(
            application.player().paused_when_opened,
            vec![false, true],
            "a successor load must be preceded by the temporary pause hold"
        );
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            Some(false),
            "player command acceptance is not file-load evidence"
        );

        assert!(
            application
                .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw,)
                .expect("the next file observation should publish")
        );
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("observed media should receive its physical reset")
        );
        assert_eq!(application.player().position_seconds, Some(0.0));
        let physical_reset_calls = (
            application.player().position_calls,
            application.player().pause_calls,
        );
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            Some(false),
            "physical reset cannot replay predecessor authority before a post-selection State"
        );
        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("waiting for successor authority should be idempotent")
        );
        assert_eq!(
            (
                application.player().position_calls,
                application.player().pause_calls,
            ),
            physical_reset_calls,
            "the physical reset must run once while canonical State is delayed"
        );
        application
            .apply_protocol_line(
                r#"{"State":{"playstate":{"position":0.0,"paused":true,"doSeek":false,"setBy":"bob","sorotteTransportRevision":1}}}"#,
                5.0,
                false,
                false,
                true,
            )
            .expect("successor transport authority should apply");
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("post-selection authority should commit the reset")
        );
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            None
        );
        assert_eq!(
            (
                application.player().position_calls,
                application.player().pause_calls,
            ),
            physical_reset_calls,
            "completing the authority half must not repeat the player commands"
        );
    }

    #[test]
    fn same_index_selected_entry_replacement_loads_under_a_fresh_physical_reset() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        apply_active_playlist_protocol(
            &mut application,
            &["episode-a.mkv", "episode-b.mkv"],
            0,
            "bob",
        );
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the initial selection should load")
        );
        assert!(
            application
                .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw,)
                .expect("the initial file observation should publish")
        );

        application
            .apply_protocol_line(
                r#"{"Set":{"playlistChange":{"files":["replacement.mkv","episode-b.mkv"],"user":"bob","sorottePlaylistEpoch":3}}}"#,
                4.0,
                false,
                false,
                true,
            )
            .expect("replacement contents should apply");
        application
            .apply_protocol_line(
                r#"{"Set":{"playlistIndex":{"index":0,"user":"bob","sorottePlaylistEpoch":3}}}"#,
                4.1,
                false,
                false,
                true,
            )
            .expect("same-row selection generation should apply");
        application
            .apply_protocol_line(
                r#"{"State":{"playstate":{"position":0.0,"paused":true,"doSeek":false,"setBy":"bob","sorotteTransportRevision":1}}}"#,
                4.2,
                false,
                false,
                true,
            )
            .expect("replacement transport authority should apply");
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            Some(false)
        );
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the replacement should load")
        );
        assert_eq!(
            application.player().opened,
            vec!["episode-a.mkv", "replacement.mkv"]
        );
        assert_eq!(application.player().paused_when_opened, vec![false, true]);
        assert!(
            application
                .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw,)
                .expect("the replacement file observation should publish")
        );
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the replacement reset should complete")
        );
        assert_eq!(application.player().position_seconds, Some(0.0));
        assert!(application.player().paused);
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            None
        );
    }

    #[test]
    fn canonical_null_selection_unloads_once_and_allows_a_fresh_restore() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        apply_active_playlist_protocol(
            &mut application,
            &["episode-a.mkv", "episode-b.mkv"],
            0,
            "bob",
        );
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the selected file should open")
        );
        assert!(
            application
                .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw,)
                .expect("the selected file observation should publish")
        );
        assert!(
            application
                .playback_coordination_snapshot()
                .media_generation
                .is_some()
        );

        application
            .apply_protocol_line(
                r#"{"Set":{"playlistChange":{"files":[],"user":"bob","sorottePlaylistEpoch":3}}}"#,
                4.0,
                false,
                false,
                true,
            )
            .expect("empty contents should apply");
        application
            .apply_protocol_line(
                r#"{"Set":{"playlistIndex":{"index":null,"user":"bob","sorottePlaylistEpoch":3}}}"#,
                4.1,
                false,
                false,
                true,
            )
            .expect("null selection should apply");
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            Some(false)
        );
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("canonical selection retirement should unload")
        );
        assert_eq!(application.player().unload_calls, 1);
        assert_eq!(
            application.session().pending_playlist_index_reset_intent(),
            None
        );
        assert_eq!(
            application
                .playback_coordination_snapshot()
                .media_generation,
            None
        );
        assert!(application.runtime.last_local_file_update().is_none());
        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("retired selection should be idempotent")
        );
        assert_eq!(application.player().unload_calls, 1);

        application.with_player_io(|player| {
            player.observe_local_file(
                sorotte_player_api::LocalFileUpdate::new("episode-a.mkv")
                    .with_path("episode-a.mkv"),
            );
        });
        assert!(
            !application
                .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw,)
                .expect("a late observation from the ended load should be rejected")
        );
        assert!(application.runtime.last_local_file_update().is_none());

        let pause_calls_after_unload = application.player().pause_calls;
        application.with_player_io(|player| {
            player.pause_error = Some("property unavailable".to_owned());
        });

        application
            .apply_protocol_line(
                r#"{"Set":{"playlistChange":{"files":["episode-a.mkv"],"user":"bob","sorottePlaylistEpoch":4}}}"#,
                5.0,
                false,
                false,
                true,
            )
            .expect("restored contents should apply");
        application
            .apply_protocol_line(
                r#"{"Set":{"playlistIndex":{"index":0,"user":"bob","sorottePlaylistEpoch":5}}}"#,
                5.1,
                false,
                false,
                true,
            )
            .expect("restored selection should apply");
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("restored canonical selection should open")
        );
        assert_eq!(
            application.player().opened,
            vec!["episode-a.mkv", "episode-a.mkv"],
            "same-path evidence from before the restore load must not suppress that load"
        );
        assert_eq!(
            application.player().pause_calls,
            pause_calls_after_unload,
            "an empty mpv attachment has no predecessor to pause and may not expose the pause property"
        );
        assert_eq!(application.last_file_observation_attachment_revision, None);
        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the restored load should wait idempotently for fresh file evidence")
        );
        assert_eq!(
            application.player().opened,
            vec!["episode-a.mkv", "episode-a.mkv"],
            "the same in-flight restore must not dispatch twice"
        );
    }

    #[test]
    fn canonical_playlist_selection_never_opens_an_untrusted_remote_url() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        apply_active_playlist_protocol(
            &mut application,
            &["https://untrusted.invalid/private/video.mkv"],
            0,
            "bob",
        );

        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("an untrusted selection should be deferred without a player failure")
        );
        assert!(application.player().opened.is_empty());
    }

    #[test]
    fn canonical_playlist_selection_requires_current_attachment_file_evidence() {
        let mut application = ClientApplication::new(
            ClientSession::default(),
            TestPlayer {
                connected: Some(true),
                ..TestPlayer::default()
            },
        );
        apply_active_playlist_protocol(&mut application, &["episode-a.mkv"], 0, "bob");
        let _ = application
            .synchronize_player_availability(3.1)
            .expect("initial attachment observation should succeed");

        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the initial attachment should load the canonical item")
        );
        assert!(
            application
                .publish_pending_local_file_update(PrivacyMode::SendRaw, PrivacyMode::SendRaw,)
                .expect("the initial attachment should publish file evidence")
        );
        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("the current attachment should now be synchronized")
        );

        application.with_player_io(|player| player.connected = Some(false));
        let _ = application
            .synchronize_player_availability(4.0)
            .expect("detach observation should succeed");
        assert!(
            !application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("a detached player should not receive a load command")
        );

        application.with_player_io(|player| player.connected = Some(true));
        let _ = application
            .synchronize_player_availability(5.0)
            .expect("replacement attachment observation should succeed");
        assert!(
            application
                .synchronize_canonical_playlist_selection_to_player()
                .expect("a replacement attachment needs its own canonical load")
        );
        assert_eq!(
            application.player().opened,
            vec!["episode-a.mkv", "episode-a.mkv"],
            "file evidence from the preceding attachment must not satisfy the replacement"
        );
    }

    #[test]
    fn application_toggles_from_observed_player_playback_state() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let _ = application.dispatch(ClientCommand::PlayerPlaybackObserved(
            PlayerPlaybackTelemetryUpdate::default()
                .with_paused(false)
                .with_position_seconds(12.5),
        ));

        let events = application.dispatch(ClientCommand::TogglePause);

        assert!(application.player().paused);
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::CommandCompleted {
                command: "toggle-pause",
                changed: true,
            }
        )));
    }

    #[test]
    fn application_forwards_seek_preparation_actions_without_side_effects_when_inactive() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        assert!(
            application
                .keep_waiting_for_external_seek_preparation(1.0)
                .is_empty()
        );
        assert!(
            application
                .join_nearest_buffered_external_seek_preparation(1.0)
                .is_empty()
        );
        assert!(application.cancel_external_seek_preparation(1.0).is_empty());
        assert!(
            !application
                .run_keep_waiting_for_seek_preparation(1.0)
                .expect("inactive keep-waiting should remain a valid no-op")
        );
        assert!(
            !application
                .run_join_nearest_buffered_seek_preparation(1.0)
                .expect("inactive nearest-buffered join should remain a valid no-op")
        );
        assert!(
            !application
                .run_cancel_seek_preparation(1.0)
                .expect("inactive cancellation should remain a valid no-op")
        );
        assert!(
            application
                .playback_coordination_snapshot()
                .seek_preparation
                .is_none()
        );
    }

    #[test]
    fn application_applies_complete_player_playback_telemetry_updates() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        let events = application.dispatch(ClientCommand::PlayerPlaybackObserved(
            PlayerPlaybackTelemetryUpdate::default()
                .with_paused(false)
                .with_position_seconds(42.5)
                .with_playback_rate(0.95)
                .with_paused_for_cache(false)
                .with_cache_buffering_percent(37.5),
        ));

        assert_eq!(application.session().local_paused(), Some(false));
        assert_eq!(application.session().local_position_seconds(), Some(42.5));
        assert_eq!(application.session().local_playback_rate(), Some(0.95));
        assert_eq!(application.session().local_paused_for_cache(), Some(false));
        assert_eq!(
            application.session().local_cache_buffering_percent(),
            Some(37.5)
        );
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::CommandCompleted {
                command: "player-playback-observed",
                changed: true,
            }
        )));

        let _ = application.dispatch(ClientCommand::PlayerPlaybackObserved(
            PlayerPlaybackTelemetryUpdate::default().with_playback_rate(f64::NAN),
        ));
        assert_eq!(application.session().local_playback_rate(), Some(0.95));
        application.session_mut().reset_sync_state_for_reconnect();
        assert_eq!(application.session().local_playback_rate(), None);
    }

    #[test]
    fn application_reports_unchanged_for_empty_identical_and_invalid_player_telemetry() {
        fn assert_unchanged(events: &[ClientEvent]) {
            assert!(events.iter().any(|event| matches!(
                event,
                ClientEvent::CommandCompleted {
                    command: "player-playback-observed",
                    changed: false,
                }
            )));
        }

        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        assert_unchanged(&application.dispatch(ClientCommand::PlayerPlaybackObserved(
            PlayerPlaybackTelemetryUpdate::default(),
        )));

        let accepted = PlayerPlaybackTelemetryUpdate::default()
            .with_paused(false)
            .with_position_seconds(42.5)
            .with_playback_rate(0.95)
            .with_paused_for_cache(false)
            .with_cache_buffering_percent(37.5);
        let _ = application.dispatch(ClientCommand::PlayerPlaybackObserved(accepted.clone()));
        assert_unchanged(&application.dispatch(ClientCommand::PlayerPlaybackObserved(accepted)));

        for invalid_update in [
            PlayerPlaybackTelemetryUpdate::default()
                .with_position_seconds(f64::NAN)
                .with_playback_rate(f64::INFINITY)
                .with_cache_buffering_percent(f64::NEG_INFINITY),
            PlayerPlaybackTelemetryUpdate::default().with_playback_rate(-1.0),
            PlayerPlaybackTelemetryUpdate::default().with_playback_rate(0.0),
            PlayerPlaybackTelemetryUpdate::default().with_cache_buffering_percent(-0.1),
            PlayerPlaybackTelemetryUpdate::default().with_cache_buffering_percent(100.1),
            PlayerPlaybackTelemetryUpdate::default().with_position_seconds(-0.1),
        ] {
            assert_unchanged(
                &application.dispatch(ClientCommand::PlayerPlaybackObserved(invalid_update)),
            );
        }

        assert_eq!(application.session().local_paused(), Some(false));
        assert_eq!(application.session().local_position_seconds(), Some(42.5));
        assert_eq!(application.session().local_playback_rate(), Some(0.95));
        assert_eq!(application.session().local_paused_for_cache(), Some(false));
        assert_eq!(
            application.session().local_cache_buffering_percent(),
            Some(37.5)
        );
    }

    #[test]
    fn application_failure_preserves_final_session_state() {
        let player = TestPlayer {
            pause_error: Some("pause transport failed".to_owned()),
            ..TestPlayer::default()
        };
        let mut application = ClientApplication::new(ClientSession::default(), player);
        let mut behavior = application.session().behavior_config().clone();
        behavior.pause_on_leave = true;
        application.session_mut().set_behavior_config(behavior);
        let _ = application.dispatch(ClientCommand::Connect {
            endpoint: "sync.example:8999".to_owned(),
        });
        let _ = application.dispatch(ClientCommand::PlayerPlaybackObserved(
            PlayerPlaybackTelemetryUpdate::default().with_paused(false),
        ));

        let events = application.dispatch(ClientCommand::Disconnect { now_seconds: 1.0 });

        assert!(matches!(
            events.last(),
            Some(ClientEvent::OperationFailed { .. })
        ));
        assert!(matches!(
            application.connection_phase(),
            ConnectionPhase::Disconnected
        ));
    }

    #[test]
    fn application_settings_command_applies_full_runtime_slices_atomically() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        {
            let mut behavior = application.session().behavior_config().clone();
            let mut desync = application.session().desync_config().clone();
            let mut readiness = application.session().readiness_autoplay_config().clone();
            behavior.reconnect_state_restore_correction_retry_max_attempts = 91;
            desync.slowdown_rate = 0.8125;
            readiness.autoplay_delay_seconds = 17.25;

            let mut session = application.session_mut();
            session.set_behavior_config(behavior);
            session.set_desync_config(desync);
            session.set_readiness_autoplay_config(readiness);
        }
        let config = configured_runtime_settings();

        let events = application.dispatch(ClientCommand::update_settings(
            ClientApplicationSettings::new(config.clone()).with_active_room("room-a"),
        ));

        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::CommandCompleted {
                command: "update-settings",
                changed: true,
            }
        )));
        assert_runtime_settings_match(&application, &config);
        assert_eq!(
            application
                .session()
                .behavior_config()
                .reconnect_state_restore_correction_retry_max_attempts,
            91,
            "the application must preserve behavior fields outside validated ClientConfig ownership"
        );
        assert_eq!(application.session().desync_config().slowdown_rate, 0.8125);
        assert_eq!(
            application
                .session()
                .readiness_autoplay_config()
                .autoplay_delay_seconds,
            17.25
        );
    }

    #[test]
    fn application_settings_propagate_room_buffering_policy_to_wire() {
        let mut session = ClientSession::default();
        session
            .apply_message_json(
                r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.7.5","features":{"sorottePlaybackBarrierV1":true}}}"#,
            )
            .expect("barrier-capable Hello should apply");
        let mut application = ClientApplication::new(session, TestPlayer::default());
        let mut config = ClientConfig::default();
        config.playback.streaming.room_buffering.policy = RoomBufferingPolicy::Quorum;
        config.playback.streaming.room_buffering.quorum =
            crate::runtime_config::Percent::new(63.0).unwrap();
        config.playback.streaming.room_buffering.maximum_pause =
            crate::runtime_config::Seconds::new(47.25).unwrap();
        let _ = application.dispatch(ClientCommand::update_settings(
            ClientApplicationSettings::new(config).with_active_room("room-a"),
        ));

        application.prepare_playback_media(
            LogicalMediaId::new("media-sha256:settings-propagation").unwrap(),
            MediaTransportKind::NetworkVod,
            10.0,
        );
        let pending = application
            .pending_protocol_line()
            .unwrap()
            .expect("media preparation should queue a playback-barrier Set");
        let ProtocolMessage::Set(set) = application
            .acknowledge_protocol_line(pending.lease())
            .expect("playback-barrier Set should acknowledge")
        else {
            panic!("expected playback-barrier Set");
        };
        let buffering = set
            .set
            .playback_barrier_v1()
            .unwrap()
            .and_then(|extension| extension.buffering_policy)
            .expect("room-buffering policy should be emitted");
        assert_eq!(
            buffering.policy,
            sorotte_protocol::RoomBufferingPolicy::Quorum
        );
        assert_eq!(buffering.quorum_percent, Some(63));
        assert_eq!(buffering.max_pause_ms, Some(47_250));
    }

    #[test]
    fn application_settings_command_clears_mapped_values_to_validated_defaults() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let configured = configured_runtime_settings();
        let defaults = ClientConfig::default();

        let _ = application.dispatch(ClientCommand::update_settings(
            ClientApplicationSettings::new(configured).with_active_room("room-a"),
        ));
        let _ = application.dispatch(ClientCommand::update_settings(
            ClientApplicationSettings::new(defaults.clone()).with_active_room("room-a"),
        ));

        assert_runtime_settings_match(&application, &defaults);
    }

    #[test]
    fn application_settings_redact_and_cache_controlled_room_password() {
        const SECRET: &str = "APP-CONFIG-PASSWORD-123";
        const ROOM: &str = "+room:ABCDEF123456";
        let mut config = ClientConfig::default();
        config.connection.controlled_room_password = Some(SECRET.into());
        let settings = ClientApplicationSettings::new(config).with_active_room(ROOM);
        let settings_debug = format!("{settings:?}");
        let command = ClientCommand::update_settings(settings);
        let command_debug = format!("{command:?}");
        assert!(!settings_debug.contains(SECRET));
        assert!(!command_debug.contains(SECRET));
        assert!(settings_debug.contains(sorotte_secret::REDACTED_SECRET));

        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let _ = application.dispatch(command);
        let _ = application.dispatch(ClientCommand::ReceiveProtocolLine {
            line: format!(
                r#"{{"Hello":{{"username":"alice","room":{{"name":"{ROOM}"}},"version":"1.3.0","features":{{"managedRooms":true}}}}}}"#
            ),
            received_at_seconds: 1.0,
        });
        application
            .run_controller_reidentify_if_needed()
            .expect("configured controller password should produce a re-identification effect");

        let line = application
            .pending_protocol_line()
            .expect("controller-auth message should encode")
            .expect("configured controller password should be cached for the active room");
        assert!(line.line().contains(SECRET));

        let _ = application.acknowledge_protocol_line(line.lease());
        let _ = application.dispatch(ClientCommand::update_settings(
            ClientApplicationSettings::new(ClientConfig::default()).with_active_room(ROOM),
        ));
        let _ = application.dispatch(ClientCommand::ReceiveProtocolLine {
            line: format!(
                r#"{{"Hello":{{"username":"alice","room":{{"name":"{ROOM}"}},"version":"1.3.0","features":{{"managedRooms":true}}}}}}"#
            ),
            received_at_seconds: 2.0,
        });
        application.run_controller_reidentify_if_needed().expect(
            "clearing configured settings must not erase a password learned by the live session",
        );
        assert!(
            application
                .pending_protocol_line()
                .expect("cached controller-auth message should encode")
                .expect("live session should retain its cached controller password")
                .line()
                .contains(SECRET)
        );
    }

    #[test]
    fn application_protocol_input_updates_room_and_negotiated_capabilities() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let events = application.dispatch(ClientCommand::ReceiveProtocolLine {
            line: r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.2.255"}}"#
                .to_owned(),
            received_at_seconds: 1.0,
        });

        assert!(
            events
                .iter()
                .any(|event| event.command_changed() == Some(true))
        );
        assert_eq!(application.session().room(), Some("room-a"));
        assert!(matches!(
            application.connection_phase(),
            ConnectionPhase::Active(capabilities) if !capabilities.chat
        ));
    }

    #[test]
    fn application_reconnect_drops_staged_state_and_retains_reliable_commands_until_new_hello() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let _ = application.dispatch(ClientCommand::ReceiveProtocolLine {
            line: r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.7.5"}}"#
                .to_owned(),
            received_at_seconds: 1.0,
        });
        assert!(
            application
                .runtime
                .run_state_sync_heartbeat_with_ping(false)
        );
        let staged_state = application
            .pending_protocol_line()
            .expect("State should encode")
            .expect("State should be staged");
        assert!(staged_state.line().contains("\"State\""));
        application
            .runtime
            .emit_effect(ClientEffect::SendChat("retain-chat".to_owned()))
            .expect("chat should queue");
        application
            .runtime
            .emit_effect(ClientEffect::SetPlaylist(vec!["episode.mkv".to_owned()]))
            .expect("playlist command should queue");

        let _ = application.dispatch(ClientCommand::Reconnect { attempt: 1 });
        assert!(
            application
                .pending_protocol_messages()
                .iter()
                .all(|message| !matches!(message, ProtocolMessage::State(_)))
        );
        assert_eq!(application.pending_protocol_message_count(), 2);

        let _ = application.dispatch(ClientCommand::TransportConnected);
        let _ = application.dispatch(ClientCommand::ReceiveProtocolLine {
            line: r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.7.5"}}"#
                .to_owned(),
            received_at_seconds: 2.0,
        });
        assert!(
            application
                .pending_protocol_messages()
                .iter()
                .all(|message| !matches!(message, ProtocolMessage::State(_)))
        );
        assert!(matches!(
            &application.pending_protocol_messages()[0],
            ProtocolMessage::Chat(message)
                if message.chat == sorotte_protocol::ChatPayload::Text("retain-chat".to_owned())
        ));
        assert!(matches!(
            &application.pending_protocol_messages()[1],
            ProtocolMessage::Set(message) if message.set.playlist_change.is_some()
        ));
    }

    #[test]
    fn application_begin_connecting_after_disconnect_starts_fresh_protocol_generation() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let _ = application.dispatch(ClientCommand::ReceiveProtocolLine {
            line: r#"{"Hello":{"username":"alice","room":{"name":"room-a"},"version":"1.7.5"}}"#
                .to_owned(),
            received_at_seconds: 1.0,
        });
        assert!(
            application
                .runtime
                .run_state_sync_heartbeat_with_ping(false)
        );
        let staged_state = application
            .pending_protocol_line()
            .expect("State should encode")
            .expect("State should be staged");
        assert!(staged_state.line().contains("\"State\""));
        application
            .runtime
            .emit_effect(ClientEffect::SendChat("retain-chat".to_owned()))
            .expect("chat should queue");

        let _ = application.dispatch(ClientCommand::Disconnect { now_seconds: 2.0 });
        assert!(matches!(
            application.connection_phase(),
            ConnectionPhase::Disconnected
        ));
        assert!(
            application
                .pending_protocol_messages()
                .iter()
                .any(|message| matches!(message, ProtocolMessage::State(_)))
        );

        let _ = application.dispatch(ClientCommand::BeginConnecting);

        assert!(matches!(
            application.connection_phase(),
            ConnectionPhase::Connecting
        ));
        assert_eq!(application.pending_protocol_message_count(), 1);
        assert!(matches!(
            application.pending_protocol_messages().front(),
            Some(ProtocolMessage::Chat(message))
                if message.chat
                    == sorotte_protocol::ChatPayload::Text("retain-chat".to_owned())
        ));
    }

    #[test]
    fn application_protocol_line_applies_valid_prefix_before_malformed_known_command() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        let error = application
            .apply_protocol_line(
                r#"{"Set":{"room":{"name":"prefix-room"}},"List":42}"#,
                1.0,
                false,
                false,
                false,
            )
            .expect_err("malformed List command should be reported");

        assert!(matches!(error, ProtocolError::InvalidJson(_)));
        assert_eq!(application.session().room(), Some("prefix-room"));
    }

    #[test]
    fn application_protocol_line_applies_valid_prefix_before_unknown_command() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        let error = application
            .apply_protocol_line(
                r#"{"Set":{"room":{"name":"prefix-room"}},"FutureCommand":{"value":1}}"#,
                1.0,
                false,
                false,
                false,
            )
            .expect_err("unknown command should be reported");

        assert!(matches!(error, ProtocolError::InvalidJson(_)));
        assert_eq!(application.session().room(), Some("prefix-room"));
    }

    #[test]
    fn application_protocol_line_stops_when_first_command_is_invalid() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        let error = application
            .apply_protocol_line(
                r#"{"FutureCommand":{"value":1},"Set":{"room":{"name":"must-not-apply"}}}"#,
                1.0,
                false,
                false,
                false,
            )
            .expect_err("leading unknown command should be reported");

        assert!(matches!(error, ProtocolError::InvalidJson(_)));
        assert_eq!(application.session().room(), None);
    }

    #[test]
    fn application_protocol_line_applies_several_valid_commands_then_stops_at_error() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        let error = application
            .apply_protocol_line(
                r#"{"Set":{"room":{"name":"prefix-room"}},"List":{"listed-room":{}},"State":{"playstate":{"position":42.0,"paused":true,"doSeek":true,"setBy":"alice"}},"FutureCommand":{"value":1},"Hello":{"username":"must-not-apply","room":{"name":"trailing-room"},"version":"1.2.255"}}"#,
                1.0,
                false,
                false,
                false,
            )
            .expect_err("unknown command should stop the ordered application pass");

        assert!(matches!(error, ProtocolError::InvalidJson(_)));
        assert_eq!(application.session().room(), Some("prefix-room"));
        assert_eq!(
            application.session().room_names(),
            vec!["listed-room".to_owned(), "prefix-room".to_owned()]
        );
        let playstate = application
            .session()
            .current_room_playstate()
            .expect("valid State command should be applied before the error");
        assert_eq!(playstate.position, Some(42.0));
        assert_eq!(playstate.paused, Some(true));
        assert_eq!(application.session().username(), None);
    }

    #[test]
    fn application_commands_redact_all_credential_bearing_inputs() {
        let secret = "never-print-this";
        let commands = [
            ClientCommand::request_controller_auth("room-a", secret),
            ClientCommand::ReceiveProtocolLine {
                line: format!(r#"{{\"Hello\":{{\"password\":\"{secret}\"}}}}"#),
                received_at_seconds: 1.0,
            },
            ClientCommand::OpenMedia {
                path: format!("https://plex.invalid/video?X-Plex-Token={secret}"),
            },
        ];

        for debug in commands.iter().map(|command| format!("{command:?}")) {
            assert!(!debug.contains(secret));
        }
        assert!(format!("{:?}", commands[0]).contains("<redacted>"));
        assert!(format!("{:?}", commands[2]).contains("<redacted>"));
    }

    #[test]
    fn application_failure_event_redacts_tokenized_media_target() {
        let secret = "application-player-error-token-canary";
        let target = format!("https://plex.invalid/video?X-Plex-Token={secret}");
        let player = TestPlayer {
            open_error: Some(format!("mpv could not load {target}")),
            ..TestPlayer::default()
        };
        let mut application = ClientApplication::new(ClientSession::default(), player);

        let events = application.dispatch(ClientCommand::OpenMedia { path: target });
        let debug = format!("{events:?}");
        assert!(debug.contains(sorotte_secret::REDACTED_SECRET));
        assert!(!debug.contains(secret));
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::OperationFailed { message, .. }
                if message.contains(sorotte_secret::REDACTED_SECRET)
                    && !message.contains(secret)
        )));
    }

    #[test]
    fn application_failure_event_debug_redacts_whitespace_reflected_password() {
        const MARKER: &str = "application-reflected-password-canary";
        let event = ClientEvent::OperationFailed {
            operation: "receive-protocol-line",
            message: format!(r#"server error: Not JSON: {{"password" : "{MARKER}"}}"#),
        };

        let debug = format!("{event:?}");

        assert!(debug.contains(sorotte_secret::REDACTED_SECRET));
        assert!(!debug.contains(MARKER));
    }

    #[tokio::test]
    async fn disabled_plex_configuration_keeps_service_unowned() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let config = PlexClientConfig {
            enabled: false,
            ..PlexClientConfig::default()
        };

        let events = application
            .configure_plex_service(&config, "test-client", None)
            .await;

        assert!(events.is_empty());
        assert!(!application.plex_service_enabled());
    }

    #[tokio::test]
    async fn worker_wait_keeps_player_integrations_maintained() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());
        let maintenance_calls =
            application.with_player_io(|player| Arc::clone(&player.maintenance_calls));
        let (release_worker, wait_for_release) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            wait_for_release
                .await
                .expect("maintenance observer should release the worker");
            42_u8
        });
        let observer = tokio::spawn(async move {
            while maintenance_calls.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            let _ = release_worker.send(());
        });

        let result = tokio::time::timeout(
            Duration::from_secs(2),
            application.await_worker_with_player_integration_maintenance(worker),
        )
        .await
        .expect("maintenance-aware worker should not stall")
        .expect("maintenance-aware worker should join");

        assert_eq!(result, 42);
        observer.await.expect("maintenance observer should finish");
        assert!(
            application
                .with_player_io(|player| { player.maintenance_calls.load(Ordering::SeqCst) })
                >= 1,
            "maintenance must run before the pending worker is released"
        );
        assert_eq!(
            application.with_player_io(|player| {
                player.blocking_maintenance_calls.load(Ordering::SeqCst)
            }),
            0,
            "an async worker wait must not invoke potentially blocking player maintenance"
        );
    }

    #[tokio::test]
    async fn async_plex_pump_uses_only_nonblocking_player_maintenance() {
        let mut application =
            ClientApplication::new(ClientSession::default(), TestPlayer::default());

        assert!(application.pump_plex_service().await.is_empty());
        assert_eq!(
            application.with_player_io(|player| player.maintenance_calls.load(Ordering::SeqCst)),
            1
        );
        assert_eq!(
            application.with_player_io(|player| {
                player.blocking_maintenance_calls.load(Ordering::SeqCst)
            }),
            0,
            "an async Plex pump must not invoke potentially blocking player maintenance"
        );
    }
}
