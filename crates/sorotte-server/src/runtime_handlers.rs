use super::*;

// Clients must be able to rejoin using the exact name the server returned.
// Truncating between words can leave a space that a later Hello trims off.
fn normalized_name(name: &str, max_chars: usize) -> String {
    let mut name = truncate_text_to_max_chars(name.trim(), max_chars);
    name.truncate(name.trim_end().len());
    name
}

fn known_protocol_command(command: &str) -> bool {
    matches!(
        command,
        "Hello" | "Set" | "List" | "State" | "Chat" | "Error" | "TLS"
    )
}

fn top_level_protocol_commands(json_line: &str) -> Option<Vec<String>> {
    let value = decode_line(json_line).ok()?;
    let object = value.as_object()?;
    Some(object.keys().cloned().collect())
}

fn protocol_drop_error_message(error: &ServerRuntimeError, json_line: &str) -> Option<String> {
    match error {
        ServerRuntimeError::Protocol(ProtocolError::InvalidJson(_)) => {
            let Some(commands) = top_level_protocol_commands(json_line) else {
                return Some(format!(
                    "{SYNCPLAY_SERVER_NOT_JSON_ERROR_PREFIX} {json_line}"
                ));
            };
            if commands.iter().any(|command| command == "Hello") {
                return Some(SYNCPLAY_SERVER_HELLO_ERROR.to_owned());
            }
            if commands
                .iter()
                .any(|command| known_protocol_command(command))
            {
                return Some(format!(
                    "{SYNCPLAY_SERVER_NOT_JSON_ERROR_PREFIX} {json_line}"
                ));
            }
            let command_payload = decode_line(json_line)
                .ok()
                .and_then(|value| {
                    value
                        .as_object()
                        .and_then(|object| object.values().next().cloned())
                })
                .unwrap_or(Value::Null);
            Some(unknown_command_error_message(&command_payload))
        }
        ServerRuntimeError::MissingSession(_) => Some(SYNCPLAY_SERVER_NOT_KNOWN_ERROR.to_owned()),
        ServerRuntimeError::InvalidHello => Some(SYNCPLAY_SERVER_HELLO_ERROR.to_owned()),
        ServerRuntimeError::Protocol(ProtocolError::ServerError { message }) => {
            Some(message.clone())
        }
        _ => None,
    }
}

fn unknown_command_error_message(payload: &Value) -> String {
    format!("{SYNCPLAY_SERVER_UNKNOWN_COMMAND_ERROR_PREFIX} {payload}")
}

fn normalize_non_negative_participant_status_value(
    value: Option<f64>,
    maximum: f64,
) -> Option<Option<f64>> {
    match value {
        None => Some(None),
        Some(value) if value.is_finite() && (0.0..=maximum).contains(&value) => Some(Some(value)),
        Some(_) => None,
    }
}

fn normalize_participant_status_report(
    mut report: ParticipantStatusReport,
) -> Option<ParticipantStatusReport> {
    if report.report_sequence == 0 {
        return None;
    }
    if report.playback_scope.is_some_and(|scope| {
        scope.media_generation == 0
            || scope.state_revision == Some(0)
            || scope.transport_revision == Some(0)
    }) {
        return None;
    }
    report.position_seconds = normalize_non_negative_participant_status_value(
        report.position_seconds,
        PARTICIPANT_STATUS_MAX_POSITION_SECONDS,
    )?;
    report.buffered_ahead_seconds = normalize_non_negative_participant_status_value(
        report.buffered_ahead_seconds,
        PARTICIPANT_STATUS_MAX_BUFFERED_AHEAD_SECONDS,
    )?;
    report.cache_percent =
        normalize_non_negative_participant_status_value(report.cache_percent, 100.0)?;
    report.playback_rate = match report.playback_rate {
        None => None,
        Some(rate)
            if rate.is_finite()
                && (PARTICIPANT_STATUS_MIN_PLAYBACK_RATE
                    ..=PARTICIPANT_STATUS_MAX_PLAYBACK_RATE)
                    .contains(&rate) =>
        {
            Some(rate)
        }
        Some(_) => return None,
    };
    if report.sample_age_ms > Some(PARTICIPANT_STATUS_MAX_SAMPLE_AGE_MILLIS) {
        return None;
    }
    if report.position_sample_age_ms > Some(PARTICIPANT_STATUS_MAX_SAMPLE_AGE_MILLIS) {
        return None;
    }
    if report
        .sample_age_ms
        .zip(report.position_sample_age_ms)
        .is_some_and(|(sample_age, position_sample_age)| sample_age < position_sample_age)
    {
        return None;
    }
    // Position without its own provenance is not safe to project, even for a
    // paused player. Preserve the rest of the advisory report while dropping
    // mismatched positional evidence in either direction.
    if report.position_seconds.is_some() != report.position_sample_age_ms.is_some() {
        report.position_seconds = None;
        report.position_sample_age_ms = None;
    }
    report.redact_ineligible_media_evidence();
    Some(report)
}

struct LineFanoutFailure {
    outbound_messages: Vec<DirectedProtocolMessage>,
    error: ServerRuntimeError,
    protocol_error_message: Option<String>,
}

impl LineFanoutFailure {
    fn new(outbound_messages: Vec<DirectedProtocolMessage>, error: ServerRuntimeError) -> Self {
        Self {
            outbound_messages,
            error,
            protocol_error_message: None,
        }
    }

    fn with_protocol_error_message(
        outbound_messages: Vec<DirectedProtocolMessage>,
        error: ServerRuntimeError,
        protocol_error_message: String,
    ) -> Self {
        Self {
            outbound_messages,
            error,
            protocol_error_message: Some(protocol_error_message),
        }
    }
}

impl ServerRuntime {
    fn encode_directed_protocol_messages(
        &self,
        messages: Vec<DirectedProtocolMessage>,
    ) -> Result<Vec<DirectedOutboundLine>, ServerRuntimeError> {
        messages
            .into_iter()
            .map(|message| {
                if !message_fits_line_limit(
                    &message.message,
                    self.recipient_frame_limit(&message.client_id),
                )? {
                    return Err(frame_limits::frame_capacity_error());
                }
                Ok(DirectedOutboundLine {
                    client_id: message.client_id,
                    line: encode_message_line(&message.message)?,
                    delivery: ServerOutboundDelivery::Reliable,
                })
            })
            .collect()
    }

    fn handle_line_fanout_messages(
        &mut self,
        client_id: &str,
        json_line: &str,
    ) -> Result<Vec<DirectedProtocolMessage>, Box<LineFanoutFailure>> {
        self.handle_line_fanout_messages_for_peer(client_id, json_line, None)
    }

    fn handle_line_fanout_messages_for_peer(
        &mut self,
        client_id: &str,
        json_line: &str,
        peer_ip: Option<&str>,
    ) -> Result<Vec<DirectedProtocolMessage>, Box<LineFanoutFailure>> {
        // A recovered application operation transfers authority to a newer
        // connection. Reject the superseded transport before decoding so a
        // repeated Hello, a batched command, or malformed input cannot pass
        // through a command-specific path or replace its session while the
        // network close is still in flight.
        if self.reject_fenced_playback_barrier_transport(client_id) {
            return Ok(Vec::new());
        }
        let items = decode_message_line_items(json_line)
            .map_err(|error| Box::new(LineFanoutFailure::new(Vec::new(), error.into())))?;
        let mut outbound_messages = Vec::new();

        for item in items {
            if item
                .command
                .as_deref()
                .is_some_and(|command| !known_protocol_command(command))
            {
                let protocol_error_message = unknown_command_error_message(&item.payload);
                let error = match item.message {
                    Ok(_) => ServerRuntimeError::Protocol(ProtocolError::ServerError {
                        message: protocol_error_message.clone(),
                    }),
                    Err(error) => error.into(),
                };
                return Err(Box::new(LineFanoutFailure::with_protocol_error_message(
                    outbound_messages,
                    error,
                    protocol_error_message,
                )));
            }

            let message = match item.message {
                Ok(message) => message,
                Err(error) => {
                    return Err(Box::new(LineFanoutFailure::new(
                        outbound_messages,
                        error.into(),
                    )));
                }
            };
            match self.handle_protocol_message_fanout_for_peer(client_id, message, peer_ip) {
                Ok(messages) => {
                    outbound_messages.extend(messages);
                    // STARTTLS is a hard transport boundary. Once accepted,
                    // no remaining item from this plaintext line may execute;
                    // the client must resend application messages after the
                    // socket has completed its TLS upgrade.
                    if self.pending_transport_actions.iter().any(|action| {
                        action.client_id == client_id
                            && action.action == ServerTransportAction::StartTls
                    }) {
                        break;
                    }
                }
                Err(error) => {
                    return Err(Box::new(LineFanoutFailure::new(outbound_messages, error)));
                }
            }
        }

        Ok(outbound_messages)
    }

    pub fn handle_line(
        &mut self,
        client_id: &str,
        json_line: &str,
    ) -> Result<Vec<String>, ServerRuntimeError> {
        let outbound_lines = self.handle_line_fanout(client_id, json_line)?;
        Ok(outbound_lines
            .into_iter()
            .filter(|line| line.client_id == client_id)
            .map(|line| line.line)
            .collect())
    }

    pub fn handle_line_fanout(
        &mut self,
        client_id: &str,
        json_line: &str,
    ) -> Result<Vec<DirectedOutboundLine>, ServerRuntimeError> {
        let outbound_messages = self
            .handle_line_fanout_messages(client_id, json_line)
            .map_err(|failure| {
                let LineFanoutFailure { error, .. } = *failure;
                error
            })?;
        self.encode_directed_protocol_messages(outbound_messages)
    }

    pub fn handle_transport_disconnect_fanout(
        &mut self,
        client_id: &str,
    ) -> Result<Vec<DirectedOutboundLine>, ServerRuntimeError> {
        let outbound_messages = self.timeout_disconnect_messages(client_id)?;
        outbound_messages
            .into_iter()
            .map(|message| {
                Ok(DirectedOutboundLine {
                    client_id: message.client_id,
                    line: encode_message_line(&message.message)?,
                    delivery: ServerOutboundDelivery::Reliable,
                })
            })
            .collect()
    }

    pub fn handle_line_fanout_with_transport_actions(
        &mut self,
        client_id: &str,
        json_line: &str,
    ) -> Result<ServerRuntimeDispatch, ServerRuntimeError> {
        self.handle_line_fanout_with_transport_actions_for_peer(client_id, json_line, None)
    }

    pub fn handle_line_fanout_with_transport_actions_for_peer(
        &mut self,
        client_id: &str,
        json_line: &str,
        peer_ip: Option<&str>,
    ) -> Result<ServerRuntimeDispatch, ServerRuntimeError> {
        let outbound_lines = match self
            .handle_line_fanout_messages_for_peer(client_id, json_line, peer_ip)
        {
            Ok(outbound_messages) => self.encode_directed_protocol_messages(outbound_messages)?,
            Err(failure) => {
                let LineFanoutFailure {
                    outbound_messages,
                    error,
                    protocol_error_message,
                } = *failure;
                let mut outbound_lines =
                    self.encode_directed_protocol_messages(outbound_messages)?;
                let Some(error_message) = protocol_error_message
                    .or_else(|| protocol_drop_error_message(&error, json_line))
                else {
                    return Err(error);
                };
                let error_line =
                    encode_message_line(&ProtocolMessage::error_message(error_message))?;
                outbound_lines.push(DirectedOutboundLine {
                    client_id: client_id.to_owned(),
                    line: error_line,
                    delivery: ServerOutboundDelivery::Reliable,
                });
                return Ok(ServerRuntimeDispatch {
                    outbound_lines,
                    transport_actions: vec![DirectedTransportAction::new(
                        client_id,
                        ServerTransportAction::Close,
                    )],
                });
            }
        };
        let transport_actions = self.drain_transport_actions();
        Ok(ServerRuntimeDispatch {
            outbound_lines,
            transport_actions,
        })
    }

    pub fn handle_protocol_message(
        &mut self,
        client_id: &str,
        message: ProtocolMessage,
    ) -> Result<Vec<ProtocolMessage>, ServerRuntimeError> {
        let outbound_messages = self.handle_protocol_message_fanout(client_id, message)?;
        Ok(outbound_messages
            .into_iter()
            .filter(|message| message.client_id == client_id)
            .map(|message| message.message)
            .collect())
    }

    pub fn handle_protocol_message_fanout(
        &mut self,
        client_id: &str,
        message: ProtocolMessage,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        self.handle_protocol_message_fanout_for_peer(client_id, message, None)
    }

    pub fn handle_protocol_message_fanout_for_peer(
        &mut self,
        client_id: &str,
        message: ProtocolMessage,
        peer_ip: Option<&str>,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        // The decoded-message API is also public, so enforce the same
        // transport-wide revocation boundary here rather than relying only on
        // the JSON-line entry point.
        if self.reject_fenced_playback_barrier_transport(client_id) {
            return Ok(Vec::new());
        }
        if !message_fits_line_limit(&message, MAX_PROTOCOL_LINE_BYTES)? {
            return Err(frame_limits::frame_capacity_error());
        }
        if let ProtocolMessage::Set(set) = &message
            && let Some(request) = set.set.extra.get(sorotte_protocol::cast::KEY)
        {
            if set.set.command_order.len() > 1 {
                return Ok(vec![]);
            }
            return self.cast_request(client_id, request.clone());
        }
        let normalized = normalize_server_protocol_message(message);
        let result = match normalized {
            ServerInboundCommand::Hello(hello) => {
                self.handle_hello_for_peer(client_id, hello, peer_ip)
            }
            ServerInboundCommand::Set(commands) => self.handle_set(client_id, commands),
            ServerInboundCommand::ListRequest => self.handle_list(client_id),
            ServerInboundCommand::State(state) => self.handle_state(client_id, *state),
            ServerInboundCommand::Tls(start_tls) => self.handle_tls(client_id, start_tls),
            ServerInboundCommand::Chat(message) => self.handle_chat(client_id, message),
            ServerInboundCommand::Ignore => Ok(Vec::new()),
        };
        self.prune_casts();
        result
    }

    pub(crate) fn handle_chat(
        &mut self,
        client_id: &str,
        message: String,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        if !self.chat_enabled {
            return Ok(Vec::new());
        }
        let (username, room_name) = {
            let session = self
                .sessions
                .get(client_id)
                .ok_or_else(|| ServerRuntimeError::MissingSession(client_id.to_owned()))?;
            (session.username.clone(), session.room.clone())
        };
        let message = truncate_text_to_max_chars(&message, self.max_chat_message_length);
        let outbound_message = ProtocolMessage::chat_message(username, message);
        let recipients = self.chat_clients_in_room(&room_name);
        self.check_fanout_allocation(&outbound_message, recipients.len())?;
        for peer in &recipients {
            if !message_fits_line_limit(&outbound_message, self.recipient_frame_limit(peer))? {
                return Err(frame_limits::frame_capacity_error());
            }
        }
        Ok(self
            .chat_clients_in_room(&room_name)
            .into_iter()
            .map(|peer_client| DirectedProtocolMessage::new(&peer_client, outbound_message.clone()))
            .collect())
    }

    pub(crate) fn handle_tls(
        &mut self,
        client_id: &str,
        start_tls_request: String,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        if !start_tls_request.contains("send") {
            return Ok(Vec::new());
        }
        let should_start_tls = if !self.sessions.contains_key(client_id) && self.server_accepts_tls
        {
            self.refresh_tls_context_after_cert_rotation_if_needed();
            self.tls_context_available
        } else {
            false
        };
        if should_start_tls {
            self.pending_transport_actions
                .push(DirectedTransportAction::new(
                    client_id,
                    ServerTransportAction::StartTls,
                ));
        }
        let start_tls = if should_start_tls { "true" } else { "false" };
        Ok(vec![DirectedProtocolMessage::new(
            client_id,
            ProtocolMessage::start_tls(start_tls),
        )])
    }

    pub(crate) fn handle_hello_for_peer(
        &mut self,
        client_id: &str,
        hello: ServerHelloCommand,
        peer_ip: Option<&str>,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        let requested_username = normalized_name(&hello.username, self.max_username_length);
        let room_name = normalized_name(&hello.room, DEFAULT_MAX_ROOM_NAME_LENGTH);
        let version = hello.version.trim();
        if requested_username.is_empty() || room_name.is_empty() || version.is_empty() {
            return Err(ServerRuntimeError::InvalidHello);
        }
        if let Some(required_password_token) = self.server_password_token.as_ref() {
            let Some(server_password_token) = hello.password_token.as_ref() else {
                self.pending_transport_actions
                    .push(DirectedTransportAction::new(
                        client_id,
                        ServerTransportAction::Close,
                    ));
                return Ok(vec![DirectedProtocolMessage::new(
                    client_id,
                    ProtocolMessage::error_message(SYNCPLAY_SERVER_PASSWORD_REQUIRED_ERROR),
                )]);
            };
            if !server_password_token_matches(
                server_password_token.expose_secret(),
                required_password_token.expose_secret(),
            ) {
                self.pending_transport_actions
                    .push(DirectedTransportAction::new(
                        client_id,
                        ServerTransportAction::Close,
                    ));
                return Ok(vec![DirectedProtocolMessage::new(
                    client_id,
                    ProtocolMessage::error_message(SYNCPLAY_SERVER_WRONG_PASSWORD_ERROR),
                )]);
            }
        }

        let readiness_reconnect_token = hello.readiness_reconnect_token;
        let capabilities = hello.capabilities;
        let username = self
            .find_free_username(&requested_username, Some(client_id))
            .ok_or(ServerRuntimeError::InvalidHello)?;
        if version.len() > 128 {
            return Err(frame_limits::frame_capacity_error());
        }
        let base_motd = motd_for_client_context(
            version,
            self.motd_template.as_deref(),
            peer_ip.unwrap_or_default(),
            &username,
            &room_name,
        );
        let motd = persistent_rooms_notice_motd(
            base_motd,
            self.persistent_rooms_enabled,
            capabilities.persistent_rooms,
        );
        let mut response = HelloPayload::new(username.clone(), room_name.clone(), version)
            .with_realversion(SERVER_REAL_VERSION)
            .with_features(server_feature_list(
                self.persistent_rooms_enabled,
                self.isolate_rooms,
                self.chat_enabled,
                self.readiness_enabled,
                self.max_chat_message_length,
                self.max_username_length,
            ));
        if self.casting.is_some()
            && self.cast_transport
            && let Some(Value::Object(features)) = &mut response.features
        {
            features.insert(sorotte_protocol::cast::KEY.into(), Value::Bool(true));
        }
        response
            .extra
            .insert("motd".to_owned(), Value::String(motd));
        let mut admission_response = response.clone();
        if capabilities.readiness_v2 {
            admission_response.extra.insert(
                SOROTTE_READINESS_RECONNECT_TOKEN.to_owned(),
                Value::String("x".repeat(READINESS_MAX_OPERATION_ID_BYTES)),
            );
        }
        if !message_fits_line_limit(
            &ProtocolMessage::hello(admission_response),
            capabilities.frame_limit(),
        )? {
            return Err(frame_limits::frame_capacity_error());
        }

        self.check_session_frame_projection(
            client_id,
            &ServerSession {
                username: username.clone(),
                room: room_name.clone(),
                version: version.to_owned(),
                capabilities: capabilities.clone(),
                file: None,
                file_evidence: None,
                file_end_revision: None,
            },
        )?;
        let mut replacement_outbound = Vec::new();
        if let Some(previous_session) = self.sessions.get(client_id).cloned() {
            replacement_outbound.extend(self.detach_readiness_membership(client_id, true)?);
            let connection_rate_history = self
                .playback_barrier_new_identity_rate_by_client
                .remove(client_id);
            replacement_outbound.extend(self.mark_playback_barrier_participant_disconnected(
                client_id,
                &previous_session.room,
            )?);
            replacement_outbound.extend(
                self.retire_session(
                    client_id,
                    &previous_session.room,
                    capabilities
                        .playback_barrier_v1
                        .then_some(room_name.as_str()),
                )?,
            );
            if previous_session.file.is_some() {
                self.publish_file_update(
                    client_id,
                    &previous_session,
                    None,
                    false,
                    &mut replacement_outbound,
                );
                self.file_departed(&previous_session.room, &mut replacement_outbound);
            }
            if let Some(connection_rate_history) = connection_rate_history {
                self.playback_barrier_new_identity_rate_by_client
                    .insert(client_id.to_owned(), connection_rate_history);
            }
            replacement_outbound
                .extend(self.refresh_mixed_readiness_cohort(&previous_session.room)?);
            // Replacing a membership in place is not a last-viewer departure.
            if previous_session.room != room_name
                || !self.room_should_be_retained_when_empty(&room_name)
            {
                self.cleanup_room_if_empty(&previous_session.room)?;
            }
        }
        if let Some(peer_ip) = peer_ip.filter(|peer_ip| !peer_ip.is_empty()) {
            self.client_peer_ips
                .insert(client_id.to_owned(), peer_ip.to_owned());
        } else {
            self.client_peer_ips.remove(client_id);
        }
        let room_had_clients_before_join = !self.clients_in_room(&room_name).is_empty();
        let room_should_seed_joiner_position = room_had_clients_before_join
            || self.room_is_persistent(&room_name)
            || self.room_is_permanent(&room_name);
        self.ensure_room_state(&room_name);
        let now = self.current_time_seconds();
        let join_room_playback = self.refresh_room_playback_state_from_clients_at(&room_name, now);
        self.room_roster.join_room(&username, &room_name);
        self.sessions.insert(
            client_id.to_owned(),
            ServerSession {
                username: username.to_owned(),
                room: room_name.clone(),
                version: version.to_owned(),
                capabilities: capabilities.clone(),
                file: None,
                file_evidence: None,
                file_end_revision: None,
            },
        );
        // Membership itself is represented in participant snapshots even
        // before the first report, so a same-timestamp cached room projection
        // must be rebuilt for the new participant.
        self.participant_status_snapshot_cache.remove(&room_name);
        self.assign_room_join_order(client_id);
        let membership_epoch = self.client_room_join_order(client_id);
        emit_server_lifecycle_transition(
            "ROOM-JOIN-001",
            "room-membership",
            TargetKind::ServerState,
            Trigger::RemoteEvent,
            Disposition::Submitted,
            &[("membership-epoch", membership_epoch)],
        );
        emit_server_lifecycle_transition(
            "ROOM-ACTIVE-001",
            "room-membership",
            TargetKind::ServerState,
            Trigger::RemoteEvent,
            Disposition::Applied,
            &[("membership-epoch", membership_epoch)],
        );
        emit_server_lifecycle_transition(
            "SESSION-ACTIVE-001",
            "session",
            TargetKind::ServerState,
            Trigger::RemoteEvent,
            Disposition::Applied,
            &[("membership-epoch", membership_epoch)],
        );
        if capabilities.participant_status_v1 {
            emit_server_lifecycle_transition(
                "STATUS-NEGOTIATE-001",
                "participant-status",
                TargetKind::ServerState,
                Trigger::RemoteEvent,
                Disposition::Accepted,
                &[("membership-epoch", membership_epoch)],
            );
        }
        self.seed_client_playback_state(
            client_id,
            room_should_seed_joiner_position.then_some(join_room_playback.position),
            now,
        );
        self.client_state_counters
            .insert(client_id.to_owned(), ClientStateCounters::default());
        self.client_last_state_update_at
            .insert(client_id.to_owned(), self.local_time_seconds());
        self.client_next_periodic_state_at.insert(
            client_id.to_owned(),
            self.local_time_seconds() + INITIAL_SERVER_STATE_DELAY_SECONDS,
        );

        let mut outbound = replacement_outbound;
        let joined_message = user_joined_message_with_metadata(
            &username,
            &room_name,
            version,
            Some(capabilities.to_wire_value()),
        );
        for existing_client in self.clients_visible_on_join(&room_name, client_id) {
            outbound.push(DirectedProtocolMessage::new(
                existing_client,
                joined_message.clone(),
            ));
        }
        if !(self.readiness_enabled && capabilities.readiness_v2) {
            let ready_message = ready_update_message(&username, None, false, None);
            for room_client in self.clients_in_room(&room_name) {
                outbound.push(DirectedProtocolMessage::new(
                    room_client,
                    ready_message.clone(),
                ));
            }
        }
        if self.persistent_rooms_enabled {
            self.enqueue_list_snapshots_for_clients(
                &mut outbound,
                self.clients_receiving_to_gui_only_list_updates(Some(&room_name)),
            );
        }
        let room_playlist = self.room_playlist_state(&room_name);
        emit_server_playlist_snapshot_evidence(&room_playlist, Trigger::RemoteEvent);
        let playlist_snapshot_message = self.playlist_change_message_for_client(
            client_id,
            room_playlist.files.clone(),
            join_room_playback.set_by.as_deref(),
            room_playlist.epoch,
        );
        outbound.push(DirectedProtocolMessage::new(
            client_id,
            playlist_snapshot_message,
        ));
        outbound.push(DirectedProtocolMessage::new(
            client_id,
            playlist_snapshot_index_message(
                room_playlist.index,
                join_room_playback.set_by.as_deref(),
                room_playlist.epoch,
            ),
        ));

        let readiness_attach_outbound = if self.readiness_enabled && capabilities.readiness_v2 {
            self.attach_readiness_membership(
                client_id,
                readiness_reconnect_token.as_ref(),
                true,
                false,
            )?
        } else {
            Vec::new()
        };
        if let Some(reconnect_identity) = self.readiness_reconnect_identity_by_client.get(client_id)
        {
            response.extra.insert(
                SOROTTE_READINESS_RECONNECT_TOKEN.to_owned(),
                Value::String(reconnect_identity.expose_secret().to_owned()),
            );
        }
        outbound.push(DirectedProtocolMessage::new(
            client_id,
            ProtocolMessage::hello(response),
        ));
        outbound.extend(readiness_attach_outbound);
        outbound.extend(self.refresh_mixed_readiness_cohort(&room_name)?);

        outbound.extend(self.refresh_room_buffering_participant(client_id)?);

        Ok(outbound)
    }

    pub(crate) fn handle_list(
        &self,
        client_id: &str,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        if !self.sessions.contains_key(client_id) {
            return Err(ServerRuntimeError::MissingSession(client_id.to_owned()));
        }
        let rooms = self.list_rooms_snapshot_for_client(client_id);
        Ok(vec![DirectedProtocolMessage::new(
            client_id,
            ProtocolMessage::list(ListPayload::rooms(rooms)),
        )])
    }

    fn reset_room_transport_for_canonical_selection_change(
        &mut self,
        room: &str,
        set_by: &str,
        now_seconds: f64,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        let transport_revision_before_selection = self.transport_authority_revision_for_room(room);
        let mut readiness_outbound = self.retire_playback_coordination_for_selection(room);
        if self
            .room_readiness
            .get(room)
            .is_some_and(|room| !matches!(room.pause_owner, RoomPauseOwner::User { .. }))
        {
            self.set_readiness_pause_owner(room, RoomPauseOwner::EndOfPlaylist, false);
        }
        readiness_outbound.extend(self.retire_readiness_generation(room)?);
        {
            let room_state = self.room_playback_state_mut(room);
            room_state.position = 0.0;
            room_state.paused = true;
            room_state.updated_at_seconds = now_seconds;
            room_state.set_by = Some(set_by.to_owned());
        }
        if self.transport_authority_revision_for_room(room) == transport_revision_before_selection {
            self.advance_transport_authority_revision(room);
        }
        self.seed_room_client_playback_states(room, 0.0, now_seconds);
        Ok(readiness_outbound)
    }

    fn current_playback_membership(
        &self,
        session: &ServerSession,
        playback: &sorotte_protocol::PlaybackScope,
    ) -> bool {
        let membership = self
            .readiness_record(&session.room, &session.username)
            .map(|r| r.membership_epoch);
        playback.room == session.room
            && playback.membership_epoch == membership
            && (!self.readiness_enabled
                || !session.capabilities.readiness_v2
                || membership.is_some())
            && playback.transport_revision != 0
    }

    // Retire the entire publication, including the editor's working copy.
    // A later Set.file, even with identical metadata, is a fresh publication.
    fn retire_playlist_files(&mut self, editor: &mut ServerSession) -> bool {
        let mut retired = false;
        for peer in self.sessions.values_mut().filter(|p| p.room == editor.room) {
            retired |= peer.file.take().is_some();
            peer.file_evidence = None;
            peer.file_end_revision = None;
        }
        editor.file = None;
        editor.file_evidence = None;
        editor.file_end_revision = None;
        retired
    }

    fn publish_file_update(
        &self,
        client_id: &str,
        session: &ServerSession,
        file: Option<&ServerSharedFile>,
        switched: bool,
        outbound: &mut Vec<DirectedProtocolMessage>,
    ) {
        let recipients = if self.isolate_rooms {
            self.clients_in_room(&session.room)
        } else {
            self.clients_all()
        };
        for peer in recipients {
            let message = if let Some(file) = file {
                let payload = self.file_payload_for_client_from_source(&peer, client_id, file);
                let viewer = &self.sessions[&peer];
                let decision = (viewer.room == session.room
                    && viewer.capabilities.follows_file_playback()
                    && session.file_evidence.is_some())
                .then_some(switched);
                user_file_update_message(&session.username, &session.room, payload, decision)
            } else if self.sessions[&peer].capabilities.follows_file_playback() {
                user_event_message(
                    &session.username,
                    &session.room,
                    json!({(sorotte_protocol::SOROTTE_FILE_WITHDRAWN): true}),
                )
            } else {
                // Syncplay peers learn of withdrawals from their next List.
                continue;
            };
            outbound.push(DirectedProtocolMessage::new(peer, message));
        }
    }

    fn file_publishers<'a>(
        &'a self,
        room: &'a str,
    ) -> impl Iterator<Item = &'a sorotte_protocol::file_privacy::FilePublication> {
        self.sessions
            .values()
            .filter(move |peer| peer.room == room)
            .filter_map(|peer| peer.file_evidence.as_ref())
    }

    // Replacing the original publication retires the room's controls. A
    // participant changing their own copy only updates that participant.
    fn observe_file_publication(
        &self,
        session: &mut ServerSession,
        file: Option<&ServerSharedFile>,
    ) -> bool {
        use sorotte_protocol::file_privacy::FilePublication;
        let room = &session.room;
        let Some(file) = file.filter(|_| {
            self.room_playlists
                .get(room)
                .is_none_or(|list| list.files.is_empty())
        }) else {
            session.file_evidence = None;
            session.file_end_revision = None;
            return false;
        };
        if let Some(publication) = session.file_evidence.as_mut() {
            if !publication.evidence.observe(file.evidence()) {
                return false;
            }
            session.file_end_revision = None;
            return publication.is_host(self.file_publishers(room));
        }
        session.file_end_revision = None;
        let order = FilePublication::next_order(self.file_publishers(room));
        session.file_evidence = Some(FilePublication::new(file.evidence(), order));
        false
    }

    fn playback_durations(
        &self,
        room: &str,
    ) -> Option<sorotte_protocol::file_privacy::PlaybackDurations> {
        let target = self.room_playlists.get(room).and_then(|list| {
            let index = usize::try_from(list.index?).ok()?;
            list.files.get(index).map(String::as_str)
        });
        let copies = self
            .sessions
            .values()
            .filter(|peer| peer.room == room)
            .filter_map(|peer| peer.file.as_ref())
            .map(|file| (file.name.as_deref(), file.duration));
        sorotte_protocol::file_privacy::PlaybackDurations::from_files(target, copies)
    }

    // Duration changes can suspend replay, never invent a finish. A retained
    // row witnesses continuity even if the original player disconnects. In a
    // file-only room at least one original publisher must still be present.
    pub(crate) fn reconcile_playback_end(&mut self, room: &str) -> bool {
        let scope = self
            .room_participant_status_scopes
            .get(room)
            .copied()
            .unwrap_or_default();
        let Some(end) = scope.end_revision else {
            return false;
        };
        let clock = self.room_playback_state(room);
        let selected = self
            .room_playlists
            .get(room)
            .is_some_and(|list| list.index.is_some());
        let witnessed = clock.paused
            && (selected
                || self.sessions.values().any(|peer| {
                    peer.room == room
                        && peer.file_end_revision == Some(end)
                        && peer.file_evidence.is_some()
                }));
        let terminal = witnessed
            && self
                .playback_durations(room)
                .is_none_or(|d| d.reached(clock.position));
        let changed = terminal != scope.terminal;
        if changed {
            // Fence a Play or Replay issued against the previous boundary.
            self.advance_transport_authority_revision(room);
        }
        if changed || !witnessed {
            let current = self
                .room_participant_status_scopes
                .entry(room.to_owned())
                .or_default();
            current.terminal = terminal;
            current.end_revision = witnessed.then_some(end);
        }
        changed
    }

    // A file-only room has no selected row. Only a player sharing media
    // can finish it, at the longest known boundary, never at a shorter
    // alternate copy's endpoint. Membership and revision fence delayed EOF.
    fn valid_file_completion(
        &self,
        session: &ServerSession,
        scope: &sorotte_protocol::PlaybackScope,
        end: Option<f64>,
    ) -> bool {
        let room = &session.room;
        if !self.current_playback_membership(session, scope)
            || self.room_playback_state(room).paused
            || self
                .room_playlists
                .get(room)
                .is_some_and(|list| !list.files.is_empty())
            || session
                .file
                .as_ref()
                .and_then(|f| f.duration)
                .is_none_or(|d| d <= 0.)
        {
            return false;
        }
        self.playback_durations(room)
            .zip(end)
            .is_some_and(|(d, position)| (position - d.endpoint()).abs() <= 0.001)
    }

    // A spectator cannot prepare media. Prefer an active, authorized player
    // and use stable membership order to pick exactly one. The selector's
    // username stays on the index for all peers, including the delegate.
    fn playback_delegate(&self, selector: &ServerSession) -> Option<String> {
        if !selector.capabilities.is_remote_only() {
            return None;
        }
        self.sessions
            .iter()
            .filter(|(id, peer)| {
                peer.room == selector.room
                    && peer.capabilities.playback_barrier_v1
                    && peer.capabilities.readiness_v2
                    && peer.capabilities.shared_playlists
                    && !self.playback_barrier_fenced_clients.contains(*id)
                    && self.user_can_control_playlist(&peer.username, &peer.room)
            })
            .min_by_key(|(id, peer)| (peer.file.is_none(), self.client_room_join_order(id)))
            .map(|(id, _)| id.clone())
    }

    fn selection_for_player(
        &mut self,
        mut message: ProtocolMessage,
        recipient: &str,
        owner: Option<&str>,
        delegated: bool,
    ) -> ProtocolMessage {
        if owner == Some(recipient)
            && let Some(session) = self.sessions.get(recipient)
            && session.capabilities.playback_barrier_v1
            && let ProtocolMessage::Set(msg) = &mut message
            && let Some(index) = &mut msg.set.playlist_index
            && index.index_value().is_some()
            && let Some(playlist_epoch) = index.playlist_epoch()
            && let Some(transport_revision) =
                self.transport_authority_revision_for_room(&session.room)
        {
            let start = sorotte_protocol::PlaylistStart {
                membership: self.client_room_join_order(recipient),
                playlist_epoch,
                transport_revision,
            };
            if let Some(scope) = self.room_participant_status_scopes.get_mut(&session.room) {
                scope.pending_start = Some(start);
            }
            index.extra.insert(
                sorotte_protocol::SOROTTE_PLAYLIST_START.into(),
                serde_json::json!(start),
            );
            if delegated {
                index.extra.insert(
                    sorotte_protocol::SOROTTE_DELEGATED_START.into(),
                    true.into(),
                );
            }
        }
        message
    }

    /// EOF is a conditional operation on a playing episode. A row and
    /// playlist epoch alone can survive a seek or collide across rooms.
    fn accept_completion(
        &mut self,
        client_id: &str,
        session: &ServerSession,
        completion: &sorotte_protocol::PlaylistCompletion,
        precondition: ServerPlaylistIndexPrecondition,
        playlist: &RoomPlaylistState,
        outbound: &mut Vec<DirectedProtocolMessage>,
    ) -> bool {
        let room = &session.room;
        let clock = self.room_playback_state_at(room, self.current_time_seconds());
        let reported = completion.end_position.unwrap_or_else(|| {
            // Older automatic Next messages carried no end position.
            let published = session.file.as_ref().and_then(|f| f.duration);
            clock.position.max(published.unwrap_or_default())
        });
        let completion = &completion.playback;
        let current = !clock.paused && self.current_playback_membership(session, completion);
        let scope = self.room_participant_status_scopes.get(room);
        let expected = match precondition {
            ServerPlaylistIndexPrecondition::Expected { index, epoch } => Some((index, epoch)),
            _ => None,
        };
        let same_occurrence = current
            && expected.is_some_and(|(index, epoch)| {
                playlist.index == Some(index) && playlist.epoch == epoch
            })
            && scope.is_some_and(|s| s.transport_revision == completion.transport_revision);
        if same_occurrence {
            if self
                .playback_durations(room)
                .is_none_or(|d| d.reached(reported))
            {
                return true;
            }
            // The sender's roster lagged the room. Refresh the same
            // privacy-filtered evidence used on join before permitting a
            // fresh decision against the corrected selection and clock.
            let rooms = self.list_rooms_snapshot_for_client(client_id);
            outbound.push(DirectedProtocolMessage::new(
                client_id,
                ProtocolMessage::list(ListPayload::rooms(rooms)),
            ));
        }

        let change = self.playlist_change_message_for_client(
            client_id,
            playlist.files.clone(),
            Some(room),
            playlist.epoch,
        );
        let mut index = playlist_snapshot_index_message(playlist.index, Some(room), playlist.epoch);
        // A fresh snapshot is not itself permission to replay an old end.
        // Retry only a corrected boundary or a continuous chain of
        // list-only changes. Never cross a pause, replay or selection.
        if current
            && (same_occurrence || expected.is_some_and(|(_, epoch)| epoch < playlist.epoch))
            && let Some(scope) = scope
            && (completion.transport_revision == scope.transport_revision
                || scope.retains(completion.transport_revision))
            && let ProtocolMessage::Set(msg) = &mut index
            && let Some(payload) = &mut msg.set.playlist_index
        {
            payload.extra.insert(
                sorotte_protocol::SOROTTE_COMPLETION_RETRY.into(),
                serde_json::json!(sorotte_protocol::CompletionRetry {
                    previous_revision: completion.transport_revision,
                    transport_revision: scope.transport_revision,
                }),
            );
        }
        let state = self.forced_state_sync_message_for_client(
            client_id,
            clock.position,
            clock.paused,
            false,
            clock.set_by.as_deref(),
        );
        outbound.extend(
            [change, index, state]
                .into_iter()
                .map(|frame| DirectedProtocolMessage::new(client_id, frame)),
        );
        false
    }

    pub(crate) fn handle_set(
        &mut self,
        client_id: &str,
        mut commands: Vec<ServerSetCommand>,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        use inbound::PlaylistEditGuard;
        let mut session = self
            .sessions
            .get(client_id)
            .cloned()
            .ok_or_else(|| ServerRuntimeError::MissingSession(client_id.to_owned()))?;

        let mut outbound_messages = Vec::new();

        // Validate every roster-affecting command in the batch before the
        // first mutation, including a capability downgrade or isolated move.
        let mut projected = session.clone();
        let mut projected_playlists = BTreeMap::new();
        let mut projected_rooms = self.known_rooms_for_frame_projection();
        let has_index = commands
            .iter()
            .any(|cmd| matches!(cmd, ServerSetCommand::PlaylistIndex(_)));
        for command in &mut commands {
            match command {
                ServerSetCommand::Room(room) => {
                    *room = normalized_name(room, DEFAULT_MAX_ROOM_NAME_LENGTH);
                    if room.is_empty() {
                        return Ok(vec![DirectedProtocolMessage::new(
                            client_id,
                            ProtocolMessage::error_message("Room name cannot be blank."),
                        )]);
                    }
                    projected.room.clone_from(room);
                    projected_rooms.insert(projected.room.clone());
                }
                ServerSetCommand::File(file) => projected.file = file.clone(),
                ServerSetCommand::Features(features) => projected.capabilities = features.clone(),
                ServerSetCommand::ControllerAuth { room, password } => {
                    let room = room.as_deref().unwrap_or(&projected.room);
                    let password = password.expose_secret();
                    match self.room_password_provider.check(room, password) {
                        Err(RoomPasswordCheckError::NotControlledRoom) => {
                            let name = self
                                .room_password_provider
                                .controlled_room_name_for(room, password);
                            let response = new_controlled_room_message(&name, password);
                            self.check_fanout_allocation(&response, 1)?;
                            if !message_fits_line_limit(
                                &response,
                                self.frame_limit_for_capabilities(&projected.capabilities),
                            )? {
                                return Err(frame_limits::frame_capacity_error());
                            }
                        }
                        result => {
                            let success = matches!(result, Ok(true));
                            if success {
                                // Successful authentication creates visible room state even
                                // when the controller has not joined that room.
                                projected_rooms.insert(room.to_owned());
                            }
                            let response =
                                controller_auth_status_message(&projected.username, room, success);
                            for peer in self
                                .sessions
                                .iter()
                                .filter(|(id, _)| id.as_str() != client_id)
                                .map(|(_, peer)| peer)
                                .chain(std::iter::once(&projected))
                                .filter(|peer| peer.room == room)
                            {
                                if !message_fits_line_limit(
                                    &response,
                                    self.frame_limit_for_capabilities(&peer.capabilities),
                                )? {
                                    return Err(frame_limits::frame_capacity_error());
                                }
                            }
                        }
                    }
                }
                ServerSetCommand::PlaylistChange(files, _, base) => {
                    // Project the final merged size, not just the submitted suffix.
                    if !has_index && let PlaylistEditGuard::Expected(base) = base {
                        self.room_playlist_state(&projected.room)
                            .rebase_append(files, base);
                    }
                    projected_playlists.insert(projected.room.clone(), files.clone());
                    self.check_projected_playlist_frames(
                        client_id,
                        &projected,
                        &projected_playlists,
                    )?;
                    continue;
                }
                _ => continue,
            }
            self.check_frame_projection_with_config(
                client_id,
                &projected,
                self.isolate_rooms,
                &projected_rooms,
            )?;
            self.check_projected_playlist_frames(client_id, &projected, &projected_playlists)?;
        }

        let mut commands = commands.into_iter().peekable();
        while let Some(command) = commands.next() {
            let mut room = None;
            let mut file = None;
            let mut controller_auth = None;
            let mut ready = None;
            let mut playlist_change = None;
            let mut playlist_index = None;
            let mut features = None;
            let mut playback_barrier = None;
            let mut readiness = None;
            let command_name = match command {
                ServerSetCommand::Room(value) => {
                    room = Some(value);
                    "room"
                }
                ServerSetCommand::File(value) => {
                    file = Some(value);
                    "file"
                }
                ServerSetCommand::ControllerAuth { room, password } => {
                    controller_auth = Some((room, password));
                    "controllerAuth"
                }
                ServerSetCommand::Ready {
                    ready: is_ready,
                    manually_initiated,
                    username,
                    set_by,
                } => {
                    ready = Some((is_ready, manually_initiated, username, set_by));
                    "ready"
                }
                ServerSetCommand::PlaylistChange(files, id, base) => {
                    playlist_change = Some((files, id, base));
                    "playlistChange"
                }
                ServerSetCommand::PlaylistIndex(index) => {
                    playlist_index = Some(index);
                    "playlistIndex"
                }
                ServerSetCommand::Features(capabilities) => {
                    features = Some(capabilities);
                    "features"
                }
                ServerSetCommand::PlaybackBarrier(extension) => {
                    playback_barrier = Some(*extension);
                    SOROTTE_PLAYBACK_BARRIER_V1
                }
                ServerSetCommand::Readiness(extension) => {
                    readiness = Some(*extension);
                    SOROTTE_READINESS_V2
                }
            };
            match command_name {
                "room" => {
                    let Some(new_room_name) = room.take() else {
                        continue;
                    };
                    if session.room == new_room_name {
                        continue;
                    }

                    let previous_room = session.room.clone();
                    let previous_membership_epoch = self.client_room_join_order(client_id);
                    emit_server_lifecycle_transition(
                        "ROOM-SWITCH-001",
                        "room-membership",
                        TargetKind::ServerState,
                        Trigger::RemoteEvent,
                        Disposition::Submitted,
                        &[("membership-epoch", previous_membership_epoch)],
                    );
                    self.drop_cast_member(client_id);
                    self.clear_participant_status_for_client(client_id);
                    outbound_messages.extend(self.detach_readiness_membership(client_id, false)?);
                    outbound_messages.extend(self.mark_playback_barrier_participant_disconnected(
                        client_id,
                        &previous_room,
                    )?);
                    let previous_ready =
                        if self.readiness_enabled && session.capabilities.readiness_v2 {
                            Some(false)
                        } else {
                            self.stored_user_ready(&session.username, &previous_room)
                        };
                    if self.isolate_rooms {
                        let left_message = user_event_message(
                            &session.username,
                            &previous_room,
                            json!({
                                "left": true,
                            }),
                        );
                        for peer_client in self.clients_in_room(&previous_room) {
                            outbound_messages.push(DirectedProtocolMessage::new(
                                peer_client,
                                left_message.clone(),
                            ));
                        }
                    }
                    let new_room_had_clients_before_join =
                        !self.clients_in_room(&new_room_name).is_empty();
                    let new_room_should_seed_position = new_room_had_clients_before_join
                        || self.room_is_persistent(&new_room_name)
                        || self.room_is_permanent(&new_room_name);
                    self.room_roster
                        .leave_room(&session.username, &previous_room)?;
                    self.remove_room_controller(&session.username, &previous_room);
                    self.ensure_room_state(&new_room_name);
                    let now_seconds = self.current_time_seconds();
                    let room_playback = self
                        .refresh_room_playback_state_from_clients_at(&new_room_name, now_seconds);
                    self.room_roster.join_room_with_ready(
                        &session.username,
                        &new_room_name,
                        previous_ready,
                    );
                    self.assign_room_join_order(client_id);
                    let left_file = session.file.is_some();
                    session.room = new_room_name;
                    session.file_evidence = None;
                    let carried = session.file.clone();
                    self.observe_file_publication(&mut session, carried.as_ref());
                    self.sessions.insert(client_id.to_owned(), session.clone());
                    // Evaluate the old quorum against the members still there.
                    outbound_messages.extend(
                        self.mark_room_buffering_participant_disconnected(
                            client_id,
                            &previous_room,
                        )?,
                    );
                    // Seeding reads the session's revision. Install the new
                    // membership first, even when both revisions happen to match.
                    self.seed_client_playback_state(
                        client_id,
                        new_room_should_seed_position.then_some(room_playback.position),
                        now_seconds,
                    );
                    self.client_state_counters
                        .entry(client_id.to_owned())
                        .or_default()
                        .awaiting_room_alignment = true;
                    let end_changed = self.reconcile_playback_end(&session.room);
                    emit_server_lifecycle_transition(
                        "PLAYLIST-LOSE-AUTHORITY-001",
                        "playlist-selection",
                        TargetKind::ServerState,
                        Trigger::RemoteEvent,
                        Disposition::Superseded,
                        &[("membership-epoch", previous_membership_epoch)],
                    );
                    let membership_epoch = self.client_room_join_order(client_id);
                    emit_server_lifecycle_transition(
                        "ROOM-ACTIVE-001",
                        "room-membership",
                        TargetKind::ServerState,
                        Trigger::RemoteEvent,
                        Disposition::Applied,
                        &[("membership-epoch", membership_epoch)],
                    );
                    self.participant_status_snapshot_cache.remove(&session.room);
                    outbound_messages.extend(self.refresh_mixed_readiness_cohort(&previous_room)?);
                    // The moving client must observe its canonical room echo
                    // before any unscoped readiness V2 snapshot for the new
                    // membership. Otherwise an old-room revision can poison
                    // comparison or the later room echo can clear the freshly
                    // attached membership.
                    let mut new_room_readiness_outbound =
                        if self.readiness_enabled && session.capabilities.readiness_v2 {
                            self.attach_readiness_membership(client_id, None, true, false)?
                        } else {
                            Vec::new()
                        };
                    new_room_readiness_outbound
                        .extend(self.refresh_mixed_readiness_cohort(&session.room)?);
                    self.client_next_periodic_state_at.insert(
                        client_id.to_owned(),
                        self.local_time_for_wall_sample(now_seconds)
                            + SERVER_STATE_INTERVAL_SECONDS,
                    );

                    let room_set_by = room_playback.set_by.clone();
                    outbound_messages.push(DirectedProtocolMessage::new(
                        client_id,
                        self.forced_state_sync_message_for_client(
                            client_id,
                            room_playback.position,
                            room_playback.paused,
                            true,
                            room_set_by.as_deref(),
                        ),
                    ));

                    if self.isolate_rooms
                        && let Some(file) = session.file.clone()
                    {
                        for peer_client in self.clients_in_room(&session.room) {
                            let file_message = user_file_update_message(
                                &session.username,
                                &session.room,
                                self.file_payload_for_client_from_source(
                                    &peer_client,
                                    client_id,
                                    &file,
                                ),
                                None,
                            );
                            outbound_messages
                                .push(DirectedProtocolMessage::new(peer_client, file_message));
                        }
                    }

                    let room_update_message =
                        user_room_update_message(&session.username, &session.room);
                    for peer_client in self.room_switch_visibility_recipients(
                        client_id,
                        &previous_room,
                        &session.room,
                    ) {
                        outbound_messages.push(DirectedProtocolMessage::new(
                            peer_client,
                            room_update_message.clone(),
                        ));
                    }
                    if end_changed {
                        self.publish_file_clock(&session.room, &mut outbound_messages);
                    }
                    if left_file {
                        self.file_departed(&previous_room, &mut outbound_messages);
                    }
                    self.cleanup_room_if_empty(&previous_room)?;
                    outbound_messages.extend(new_room_readiness_outbound);
                    if !(self.readiness_enabled && session.capabilities.readiness_v2) {
                        let ready_message = ready_update_message(
                            &session.username,
                            if self.readiness_enabled {
                                previous_ready
                            } else {
                                None
                            },
                            false,
                            None,
                        );
                        for peer_client in self.clients_in_room(&session.room) {
                            outbound_messages.push(DirectedProtocolMessage::new(
                                peer_client,
                                ready_message.clone(),
                            ));
                        }
                    }
                    if self.persistent_rooms_enabled {
                        self.enqueue_list_snapshots_for_clients(
                            &mut outbound_messages,
                            self.clients_receiving_to_gui_only_list_updates(Some(&session.room)),
                        );
                    }

                    let room_playlist = self.room_playlist_state(&session.room);
                    emit_server_playlist_snapshot_evidence(&room_playlist, Trigger::RemoteEvent);
                    let playlist_snapshot_message = self.playlist_change_message_for_client(
                        client_id,
                        room_playlist.files.clone(),
                        room_playback.set_by.as_deref(),
                        room_playlist.epoch,
                    );
                    outbound_messages.push(DirectedProtocolMessage::new(
                        client_id,
                        playlist_snapshot_message,
                    ));
                    outbound_messages.push(DirectedProtocolMessage::new(
                        client_id,
                        playlist_snapshot_index_message(
                            room_playlist.index,
                            room_playback.set_by.as_deref(),
                            room_playlist.epoch,
                        ),
                    ));
                    outbound_messages.extend(self.refresh_room_buffering_participant(client_id)?);
                }
                "file" => {
                    let Some(file_update) = file.take() else {
                        continue;
                    };
                    let withdrawn = session.file.is_some() && file_update.is_none();
                    let switched =
                        self.observe_file_publication(&mut session, file_update.as_ref());
                    session.file = file_update.clone();
                    self.sessions.insert(client_id.to_owned(), session.clone());
                    // A file transition retires the prior player sample for
                    // this connection without reopening its sequence fence.
                    self.clear_participant_status_for_client(client_id);

                    if file_update.is_some() || withdrawn {
                        self.publish_file_update(
                            client_id,
                            &session,
                            file_update.as_ref(),
                            switched,
                            &mut outbound_messages,
                        );
                    }
                    if withdrawn {
                        self.file_departed(&session.room, &mut outbound_messages);
                    } else {
                        if switched {
                            self.advance_transport_authority_revision(&session.room);
                        }
                        if switched || self.reconcile_playback_end(&session.room) {
                            self.publish_file_clock(&session.room, &mut outbound_messages);
                        }
                    }
                }
                "controllerAuth" => {
                    let Some((auth_room, auth_password)) = controller_auth.take() else {
                        continue;
                    };
                    let auth_room = auth_room.unwrap_or_else(|| session.room.clone());
                    let auth_password = auth_password.expose_secret();
                    match self.room_password_provider.check(&auth_room, auth_password) {
                        Ok(success) => {
                            if success {
                                self.add_room_controller(&session.username, &auth_room);
                            }
                            let auth_message = controller_auth_status_message(
                                &session.username,
                                &auth_room,
                                success,
                            );
                            for peer_client in self.clients_in_room(&auth_room) {
                                outbound_messages.push(DirectedProtocolMessage::new(
                                    peer_client,
                                    auth_message.clone(),
                                ));
                            }
                        }
                        Err(RoomPasswordCheckError::NotControlledRoom) => {
                            let new_room_name = self
                                .room_password_provider
                                .controlled_room_name_for(&auth_room, auth_password);
                            // A truncated suffix is an ordinary, unrestricted room.
                            let new_room_message = if new_room_name.chars().count()
                                > DEFAULT_MAX_ROOM_NAME_LENGTH
                            {
                                controller_auth_status_message(&session.username, &auth_room, false)
                            } else {
                                new_controlled_room_message(&new_room_name, auth_password)
                            };
                            outbound_messages
                                .push(DirectedProtocolMessage::new(client_id, new_room_message));
                        }
                        Err(RoomPasswordCheckError::InvalidPassword) => {
                            let auth_message = controller_auth_status_message(
                                &session.username,
                                &auth_room,
                                false,
                            );
                            for peer_client in self.clients_in_room(&auth_room) {
                                outbound_messages.push(DirectedProtocolMessage::new(
                                    peer_client,
                                    auth_message.clone(),
                                ));
                            }
                        }
                    }
                }
                "ready" => {
                    let Some((is_ready, manually_initiated, username, _set_by)) = ready.take()
                    else {
                        continue;
                    };
                    let outbound_ready = if self.readiness_enabled {
                        Some(is_ready)
                    } else {
                        None
                    };
                    let requested_username = username.as_deref().unwrap_or(&session.username);
                    if let Some(v2_outbound) = self.apply_syncplay_ready_to_readiness_v2(
                        client_id,
                        requested_username,
                        is_ready,
                        manually_initiated,
                    )? {
                        outbound_messages.extend(v2_outbound);
                        continue;
                    }
                    // Preserve the byte shape expected by rooms without Sorotte extensions:
                    // Python Syncplay does not synthesize `setBy` for ordinary
                    // self-Ready fanout. Controller overrides retain their
                    // authenticated actor in every room; V2/mixed self updates
                    // also derive the actor from the session, never client input.
                    let authenticated_self_actor_projection = (self.readiness_enabled
                        && self.room_readiness.contains_key(&session.room))
                    .then_some(session.username.as_str());
                    if requested_username != session.username {
                        if self.user_can_control_playlist(&session.username, &session.room)
                            && self
                                .room_roster
                                .set_ready(requested_username, &session.room, is_ready)
                                .is_ok()
                        {
                            let ready_message = ready_update_message(
                                requested_username,
                                outbound_ready,
                                manually_initiated,
                                Some(&session.username),
                            );
                            for peer_client in self.clients_in_room(&session.room) {
                                outbound_messages.push(DirectedProtocolMessage::new(
                                    peer_client,
                                    ready_message.clone(),
                                ));
                            }
                            let chat_message = readiness_syncplay_chat_message(
                                &session.username,
                                requested_username,
                                is_ready,
                            );
                            for peer_client in
                                self.syncplay_readiness_chat_clients_in_room(&session.room)
                            {
                                outbound_messages.push(DirectedProtocolMessage::new(
                                    peer_client,
                                    chat_message.clone(),
                                ));
                            }
                        }
                    } else {
                        self.room_roster
                            .set_ready(&session.username, &session.room, is_ready)?;
                        let ready_message = ready_update_message(
                            &session.username,
                            outbound_ready,
                            manually_initiated,
                            manually_initiated
                                .then_some(authenticated_self_actor_projection)
                                .flatten(),
                        );
                        for peer_client in self.clients_in_room(&session.room) {
                            outbound_messages.push(DirectedProtocolMessage::new(
                                peer_client,
                                ready_message.clone(),
                            ));
                        }
                    }
                }
                "playlistChange" => {
                    let Some((new_files, edit_id, base)) = playlist_change.take() else {
                        continue;
                    };
                    self.ensure_room_state(&session.room);
                    let now_seconds = self.current_time_seconds();
                    let creation_identity = self.persistent_room_creation_identity(client_id);
                    let creation_required =
                        self.persistent_room_creation_required(&session.room, &new_files);
                    let authorized =
                        self.user_can_control_playlist(&session.username, &session.room);
                    let guarded = base != PlaylistEditGuard::Legacy;
                    let lifecycle_authority =
                        guarded || self.room_uses_playback_lifecycle_authority(&session.room);
                    // Only legacy changes may fall through to independent
                    // Syncplay index handling. Guarded edits commit as a unit.
                    let compound_index = commands.peek().and_then(|command| match command {
                        ServerSetCommand::PlaylistIndex(command)
                            if lifecycle_authority
                                && command.precondition
                                    == ServerPlaylistIndexPrecondition::Unconditional
                                && match command.index {
                                    None => new_files.is_empty(),
                                    Some(index) => usize::try_from(index)
                                        .is_ok_and(|index| index < new_files.len()),
                                } =>
                        {
                            Some(command.clone())
                        }
                        _ => None,
                    });
                    let replay = matches!(base, PlaylistEditGuard::Expected(b) if b.replay);
                    let valid = playlist_is_valid(&new_files)
                        && base != PlaylistEditGuard::Invalid
                        && (!replay || compound_index.is_some())
                        && (!guarded
                            || compound_index.is_some()
                            || !matches!(
                                commands.peek(),
                                Some(ServerSetCommand::PlaylistIndex(_))
                            ));
                    let current = self.room_playlist_state(&session.room);
                    let stale = matches!(base, PlaylistEditGuard::Expected(b) if b.epoch != current.epoch || b.index != current.index);
                    if authorized
                        && valid
                        && !stale
                        && self.persistent_room_creation_allowed(
                            &session.room,
                            &new_files,
                            &creation_identity,
                        )
                    {
                        if compound_index.is_some() {
                            commands.next();
                        }
                        let playlist_changed = current.files != new_files;
                        // A completely overlapping append confirms the existing
                        // snapshot. Don't stale a third editor's pending change.
                        let redundant_append = !playlist_changed
                            && compound_index.is_none()
                            && matches!(base, PlaylistEditGuard::Expected(b) if b.append_from.is_some());
                        let previous_selected_entry = lifecycle_authority.then(|| {
                            current
                                .selected_entry_identity()
                                .map(|(_, file)| file.to_owned())
                        });
                        let (playlist_epoch, selection_changed, canonical_index) = {
                            let room_playlist = self.room_playlist_state_mut(&session.room);
                            room_playlist.files = new_files.clone();
                            if let Some(command) = &compound_index {
                                room_playlist.index = command.index;
                            }
                            let selection_retired = lifecycle_authority
                                && room_playlist.retire_invalid_selected_index();
                            let canonical_index = room_playlist.index;
                            let selected_entry = lifecycle_authority.then(|| {
                                room_playlist
                                    .selected_entry_identity()
                                    .map(|(_, file)| file.to_owned())
                            });
                            (
                                if redundant_append {
                                    room_playlist.epoch
                                } else {
                                    room_playlist.advance_epoch()
                                },
                                lifecycle_authority
                                    && (replay
                                        || selection_retired
                                        || previous_selected_entry != selected_entry),
                                canonical_index,
                            )
                        };
                        let retired_files = playlist_changed
                            && new_files.is_empty()
                            && self.retire_playlist_files(&mut session);
                        let transaction_identities = [
                            ("playlist-epoch", playlist_epoch),
                            ("membership-epoch", self.client_room_join_order(client_id)),
                        ];
                        emit_server_lifecycle_transition(
                            "PLAYLIST-MUTATE-001",
                            "playlist-selection",
                            TargetKind::ServerState,
                            Trigger::RemoteEvent,
                            Disposition::Accepted,
                            &transaction_identities,
                        );
                        if playlist_changed || selection_changed {
                            emit_server_lifecycle_transition(
                                "TX-COMMIT-001",
                                "canonical-transaction",
                                TargetKind::ServerState,
                                Trigger::RemoteEvent,
                                Disposition::Committed,
                                &transaction_identities,
                            );
                        }
                        emit_server_playlist_snapshot_evidence(
                            &self.room_playlist_state(&session.room),
                            Trigger::RemoteEvent,
                        );
                        if playlist_changed || selection_changed {
                            let previous_scope = self
                                .room_participant_status_scopes
                                .get(&session.room)
                                .copied();
                            self.advance_participant_status_media_generation(&session.room, None);
                            if lifecycle_authority
                                && !selection_changed
                                && let Some(previous) = previous_scope
                                && let Some(scope) =
                                    self.room_participant_status_scopes.get_mut(&session.room)
                            {
                                scope.retained_since = previous
                                    .retained_since
                                    .or(Some(previous.transport_revision));
                                if canonical_index.is_some() {
                                    scope.terminal = previous.terminal;
                                    scope.end_revision = previous.end_revision;
                                }
                                scope.pending_start = previous.pending_start;
                            }
                            self.clear_participant_status_for_room(&session.room);
                        }
                        let readiness_outbound = if selection_changed {
                            self.reset_room_transport_for_canonical_selection_change(
                                &session.room,
                                &session.username,
                                now_seconds,
                            )?
                        } else {
                            Vec::new()
                        };
                        if creation_required {
                            self.record_persistent_room_creation(
                                &session.room,
                                creation_identity,
                                now_seconds,
                            );
                        } else if new_files.is_empty() {
                            self.release_persistent_room_ownership(&session.room);
                        }
                        self.persist_room_if_needed(&session.room)?;
                        let delegate = if selection_changed {
                            self.playback_delegate(&session)
                        } else {
                            None
                        };
                        for peer_client in self.clients_in_room(&session.room) {
                            if redundant_append && peer_client != client_id {
                                continue;
                            }
                            let mut playlist_message = self.playlist_change_message_for_client(
                                &peer_client,
                                new_files.clone(),
                                Some(&session.username),
                                playlist_epoch,
                            );
                            // Keep the original recipient even when a different
                            // participant edits another row during preparation.
                            if !selection_changed
                                && let Some(scope) =
                                    self.room_participant_status_scopes.get(&session.room)
                                && let Some(mut grant) = scope.pending_start
                                && grant.membership == self.client_room_join_order(&peer_client)
                                && let ProtocolMessage::Set(msg) = &mut playlist_message
                                && let Some(change) = &mut msg.set.playlist_change
                            {
                                grant.playlist_epoch = playlist_epoch;
                                grant.transport_revision = scope.transport_revision;
                                change.extra.insert(
                                    sorotte_protocol::SOROTTE_PLAYLIST_START.into(),
                                    serde_json::json!(grant),
                                );
                            }
                            // Only the editor waits for its reply and then a clock.
                            // Observers can seek as soon as the edit is visible.
                            // Publish their revision first for a retained selection.
                            let retained_clock =
                                !selection_changed && playlist_changed && lifecycle_authority;
                            if peer_client == client_id {
                                annotate_playlist_reply(&mut playlist_message, edit_id, None);
                            } else if retained_clock {
                                let clock = self.room_playback_state_at(&session.room, now_seconds);
                                outbound_messages.extend(self.room_clock_update(
                                    &peer_client,
                                    &clock,
                                    now_seconds,
                                ));
                            }
                            outbound_messages
                                .push(DirectedProtocolMessage::new(&peer_client, playlist_message));
                            if replay {
                                // Consume the relocation echo before the same-label
                                // replay, also for older clients in mixed rooms.
                                outbound_messages.push(DirectedProtocolMessage::new(
                                    &peer_client,
                                    playlist_snapshot_index_message(
                                        canonical_index,
                                        Some(&session.username),
                                        playlist_epoch,
                                    ),
                                ));
                            }
                            if selection_changed || compound_index.is_some() {
                                outbound_messages.push(DirectedProtocolMessage::new(
                                    &peer_client,
                                    self.selection_for_player(
                                        playlist_snapshot_index_message(
                                            canonical_index,
                                            Some(&session.username),
                                            playlist_epoch,
                                        ),
                                        &peer_client,
                                        selection_changed
                                            .then_some(delegate.as_deref().unwrap_or(client_id)),
                                        delegate.is_some(),
                                    ),
                                ));
                            }
                            if selection_changed {
                                let state_message = self.forced_state_sync_message_for_client(
                                    &peer_client,
                                    0.0,
                                    true,
                                    false,
                                    Some(&session.username),
                                );
                                outbound_messages
                                    .push(DirectedProtocolMessage::new(peer_client, state_message));
                            } else if peer_client == client_id
                                && (retained_clock || edit_id.is_some())
                            {
                                // Even a no-op needs an ordered clock for the editor.
                                // Respect outstanding correction acknowledgements.
                                let clock = self.room_playback_state_at(&session.room, now_seconds);
                                outbound_messages.extend(self.room_clock_update(
                                    &peer_client,
                                    &clock,
                                    now_seconds,
                                ));
                            }
                        }
                        if retired_files {
                            // One filtered snapshot per observer, after the clear,
                            // regardless of the number of old publishers.
                            let viewers = if self.isolate_rooms {
                                self.clients_in_room(&session.room)
                            } else {
                                self.clients_all()
                            };
                            self.enqueue_list_snapshots_for_clients(
                                &mut outbound_messages,
                                viewers,
                            );
                        }
                        outbound_messages.extend(readiness_outbound);
                        if playlist_changed || selection_changed {
                            emit_server_lifecycle_transition(
                                "TX-FANOUT-001",
                                "canonical-transaction",
                                TargetKind::ProtocolMessage,
                                Trigger::Internal,
                                Disposition::Submitted,
                                &transaction_identities,
                            );
                        }
                    } else {
                        let room_state = self.room_playlist_state(&session.room);
                        emit_server_lifecycle_transition(
                            "TX-REJECT-001",
                            "canonical-transaction",
                            TargetKind::ServerState,
                            Trigger::RemoteEvent,
                            Disposition::Rejected,
                            &[
                                ("playlist-epoch", room_state.epoch),
                                ("membership-epoch", self.client_room_join_order(client_id)),
                            ],
                        );
                        // A refused compound edit must not fall through to
                        // an unconditional replay of its index.
                        if matches!(commands.peek(), Some(ServerSetCommand::PlaylistIndex(_))) {
                            commands.next();
                        }
                        let reason = if !authorized {
                            "controller"
                        } else if !valid {
                            "invalid"
                        } else if stale {
                            "stale"
                        } else {
                            "quota"
                        };
                        let mut snapshot = self.playlist_change_message_for_client(
                            client_id,
                            room_state.files.clone(),
                            Some(&session.room),
                            room_state.epoch,
                        );
                        annotate_playlist_reply(&mut snapshot, edit_id, Some(reason));
                        outbound_messages.push(DirectedProtocolMessage::new(client_id, snapshot));
                        outbound_messages.push(DirectedProtocolMessage::new(
                            client_id,
                            playlist_snapshot_index_message(
                                room_state.index,
                                Some(&session.room),
                                room_state.epoch,
                            ),
                        ));
                        if stale {
                            let clock = self.room_playback_state_at(&session.room, now_seconds);
                            outbound_messages.extend(self.room_clock_update(
                                client_id,
                                &clock,
                                now_seconds,
                            ));
                        }
                    }
                }
                "playlistIndex" => {
                    let Some(command) = playlist_index.take() else {
                        continue;
                    };
                    self.ensure_room_state(&session.room);
                    let room_state = self.room_playlist_state(&session.room);
                    let precondition_matches = match command.precondition {
                        ServerPlaylistIndexPrecondition::Unconditional => true,
                        ServerPlaylistIndexPrecondition::Expected { index, epoch } => {
                            room_state.index == Some(index) && room_state.epoch == epoch
                        }
                        ServerPlaylistIndexPrecondition::Invalid => false,
                    };
                    if let Some(completion) = &command.completion
                        && !self.accept_completion(
                            client_id,
                            &session,
                            completion,
                            command.precondition,
                            &room_state,
                            &mut outbound_messages,
                        )
                    {
                        continue;
                    }
                    if matches!(
                        command.precondition,
                        ServerPlaylistIndexPrecondition::Expected { .. }
                    ) && !precondition_matches
                    {
                        // A peer already committed a transition (or the
                        // playlist changed) after this player observed EOF.
                        // The winning fanout is authoritative; silently
                        // consume the stale compare-and-set so it cannot
                        // become a duplicate selection generation.
                        emit_server_lifecycle_transition(
                            "TX-SUPERSEDE-001",
                            "canonical-transaction",
                            TargetKind::ServerState,
                            Trigger::RemoteEvent,
                            Disposition::Superseded,
                            &[
                                ("playlist-epoch", room_state.epoch),
                                ("membership-epoch", self.client_room_join_order(client_id)),
                            ],
                        );
                        continue;
                    }
                    let index = command.index;
                    let index_is_valid =
                        self.room_playlist_state(&session.room).accepts_index(index);
                    if self.user_can_control_playlist(&session.username, &session.room)
                        && index_is_valid
                        && precondition_matches
                    {
                        let previous_index = self.room_playlist_state(&session.room).index;
                        let selection_changed = previous_index != index;
                        let guarded_natural_advance = selection_changed
                            && matches!(
                                command.precondition,
                                ServerPlaylistIndexPrecondition::Expected { .. }
                            );
                        let lifecycle_authority =
                            self.room_uses_playback_lifecycle_authority(&session.room);
                        // Every accepted selection event is a fresh selection
                        // identity for lifecycle-aware clients, even when the
                        // numeric row is unchanged. Those clients fence local
                        // transport behind the successor revision, so the
                        // server must publish matching paused-zero authority
                        // for the replay instead of leaving them permanently
                        // behind the predecessor transport generation.
                        let selection_generation_changed = selection_changed || lifecycle_authority;
                        let reset_transport = guarded_natural_advance || lifecycle_authority;
                        let now_seconds = self.current_time_seconds();
                        let playlist_epoch = {
                            let room_playlist = self.room_playlist_state_mut(&session.room);
                            room_playlist.index = index;
                            room_playlist.advance_epoch()
                        };
                        let mut transaction_identities = vec![("playlist-epoch", playlist_epoch)];
                        if let Some(index) = index.and_then(|value| u64::try_from(value).ok()) {
                            transaction_identities
                                .push(("playlist-index", index.saturating_add(1)));
                        }
                        emit_server_lifecycle_transition(
                            "PLAYLIST-SELECT-001",
                            "playlist-selection",
                            TargetKind::ServerState,
                            if guarded_natural_advance {
                                Trigger::PlayerEvent
                            } else {
                                Trigger::RemoteEvent
                            },
                            Disposition::Accepted,
                            &transaction_identities,
                        );
                        if selection_generation_changed {
                            emit_server_lifecycle_transition(
                                "TX-COMMIT-001",
                                "canonical-transaction",
                                TargetKind::ServerState,
                                if guarded_natural_advance {
                                    Trigger::PlayerEvent
                                } else {
                                    Trigger::RemoteEvent
                                },
                                Disposition::Committed,
                                &transaction_identities,
                            );
                        }
                        emit_server_playlist_snapshot_evidence(
                            &self.room_playlist_state(&session.room),
                            if guarded_natural_advance {
                                Trigger::PlayerEvent
                            } else {
                                Trigger::RemoteEvent
                            },
                        );
                        if selection_generation_changed {
                            self.advance_participant_status_media_generation(&session.room, None);
                            self.clear_participant_status_for_room(&session.room);
                        }
                        let readiness_outbound = if reset_transport {
                            self.reset_room_transport_for_canonical_selection_change(
                                &session.room,
                                &session.username,
                                now_seconds,
                            )?
                        } else if selection_changed
                            && self.room_readiness.get(&session.room).is_some_and(|room| {
                                matches!(
                                    room.pause_owner,
                                    RoomPauseOwner::None
                                        | RoomPauseOwner::ReadinessStartGate { .. }
                                        | RoomPauseOwner::EndOfPlaylist
                                )
                            })
                        {
                            self.set_readiness_pause_owner(
                                &session.room,
                                RoomPauseOwner::EndOfPlaylist,
                                true,
                            )
                        } else {
                            Vec::new()
                        };
                        self.persist_room_if_needed(&session.room)?;
                        let playlist_index = PlaylistIndexPayload::from_optional(index)
                            .with_user(session.username.clone())
                            .with_playlist_epoch(playlist_epoch);
                        let playlist_message = ProtocolMessage::set(
                            SetPayload::new().with_playlist_index(playlist_index),
                        );
                        let delegate = self.playback_delegate(&session);
                        for peer_client in self.clients_in_room(&session.room) {
                            outbound_messages.push(DirectedProtocolMessage::new(
                                &peer_client,
                                self.selection_for_player(
                                    playlist_message.clone(),
                                    &peer_client,
                                    reset_transport
                                        .then_some(delegate.as_deref().unwrap_or(client_id)),
                                    delegate.is_some(),
                                ),
                            ));
                        }
                        if reset_transport {
                            // Per-recipient ordering is deliberate: select and
                            // begin loading the successor before applying its
                            // zero-position transport authority.
                            for peer_client in self.clients_in_room(&session.room) {
                                let state_message = self.forced_state_sync_message_for_client(
                                    &peer_client,
                                    0.0,
                                    true,
                                    false,
                                    Some(&session.username),
                                );
                                outbound_messages
                                    .push(DirectedProtocolMessage::new(peer_client, state_message));
                            }
                        }
                        if selection_generation_changed {
                            emit_server_lifecycle_transition(
                                "TX-FANOUT-001",
                                "canonical-transaction",
                                TargetKind::ProtocolMessage,
                                Trigger::Internal,
                                Disposition::Submitted,
                                &transaction_identities,
                            );
                        }
                        outbound_messages.extend(readiness_outbound);
                    } else {
                        let room_state = self.room_playlist_state(&session.room);
                        emit_server_lifecycle_transition(
                            "TX-REJECT-001",
                            "canonical-transaction",
                            TargetKind::ServerState,
                            Trigger::RemoteEvent,
                            Disposition::Rejected,
                            &[
                                ("playlist-epoch", room_state.epoch),
                                ("membership-epoch", self.client_room_join_order(client_id)),
                            ],
                        );
                        outbound_messages.push(DirectedProtocolMessage::new(
                            client_id,
                            playlist_snapshot_index_message(
                                room_state.index,
                                Some(&session.room),
                                room_state.epoch,
                            ),
                        ));
                    }
                }
                "features" => {
                    let Some(capabilities) = features.take() else {
                        continue;
                    };
                    if session.capabilities == capabilities {
                        // Identical capability reports are heartbeats at best;
                        // never amplify them into an N-way reliable fanout.
                        continue;
                    }
                    let previously_supported = session.capabilities.playback_barrier_v1;
                    let now_supported = capabilities.playback_barrier_v1;
                    let previously_supported_readiness =
                        self.readiness_enabled && session.capabilities.readiness_v2;
                    let now_supported_readiness =
                        self.readiness_enabled && capabilities.readiness_v2;
                    let previously_supported_participant_status =
                        session.capabilities.participant_status_v1;
                    let now_supported_participant_status = capabilities.participant_status_v1;
                    session.capabilities = capabilities;
                    self.sessions.insert(client_id.to_owned(), session.clone());
                    if previously_supported_participant_status != now_supported_participant_status {
                        self.clear_participant_status_for_client(client_id);
                        emit_server_lifecycle_transition(
                            if now_supported_participant_status {
                                "STATUS-NEGOTIATE-001"
                            } else {
                                "STATUS-UNAVAILABLE-001"
                            },
                            "participant-status",
                            TargetKind::ServerState,
                            Trigger::RemoteEvent,
                            Disposition::Applied,
                            &[("membership-epoch", self.client_room_join_order(client_id))],
                        );
                    }
                    let feature_update = user_features_update_message(
                        &session.username,
                        session.capabilities.to_wire_value(),
                    );
                    let recipients = if self.isolate_rooms {
                        self.clients_in_room(&session.room)
                    } else {
                        self.clients_all()
                    };
                    outbound_messages.extend(recipients.into_iter().map(|peer_client| {
                        DirectedProtocolMessage::new(peer_client, feature_update.clone())
                    }));
                    if !previously_supported && now_supported {
                        outbound_messages
                            .extend(self.refresh_room_buffering_participant(client_id)?);
                    } else if previously_supported && !now_supported {
                        outbound_messages.extend(
                            self.mark_room_buffering_participant_disconnected(
                                client_id,
                                &session.room,
                            )?,
                        );
                    }
                    if !previously_supported_readiness && now_supported_readiness {
                        let reconnect_identity = self
                            .readiness_reconnect_identity_by_client
                            .get(client_id)
                            .cloned();
                        outbound_messages.extend(self.attach_readiness_membership(
                            client_id,
                            reconnect_identity.as_ref(),
                            true,
                            true,
                        )?);
                    } else if previously_supported_readiness && !now_supported_readiness {
                        outbound_messages
                            .extend(self.detach_readiness_membership(client_id, true)?);
                    }
                    if previously_supported != now_supported
                        || previously_supported_readiness != now_supported_readiness
                    {
                        outbound_messages
                            .extend(self.refresh_mixed_readiness_cohort(&session.room)?);
                    }
                }
                SOROTTE_PLAYBACK_BARRIER_V1 => {
                    let Some(extension) = playback_barrier.take() else {
                        continue;
                    };
                    outbound_messages
                        .extend(self.handle_playback_barrier_set(client_id, extension)?);
                }
                SOROTTE_READINESS_V2 => {
                    let Some(extension) = readiness.take() else {
                        continue;
                    };
                    outbound_messages.extend(self.handle_readiness_set(client_id, extension)?);
                }
                _ => {}
            }
        }

        Ok(outbound_messages)
    }

    pub(crate) fn handle_state(
        &mut self,
        client_id: &str,
        mut state: ServerStateCommand,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        let session = self
            .sessions
            .get(client_id)
            .cloned()
            .ok_or_else(|| ServerRuntimeError::MissingSession(client_id.to_owned()))?;

        if let Some(server_ignoring_counter) = state.server_ignoring {
            self.acknowledge_server_ignoring_counter(client_id, server_ignoring_counter);
        }
        if let Some(client_ignoring_counter) = state.client_ignoring {
            self.queue_client_ignoring_counter(client_id, client_ignoring_counter);
        }
        if let Some(ping) = state.ping.as_ref() {
            if let Some(client_latency_calculation) = ping.client_latency_calculation {
                self.queue_client_latency_calculation(client_id, client_latency_calculation);
            }
            self.ingest_client_ping_metrics(client_id, ping.latency_calculation, ping.client_rtt);
        }
        self.record_client_state_update_now(client_id);
        if let Some(extension) = state.participant_status.take()
            && let Some(report) = extension.report
        {
            if let Some(scope) = &report.playback_scope
                && scope.transport_revision.is_some()
                && let Some(counters) = self.client_state_counters.get_mut(client_id)
            {
                counters.revisioned_playback = true;
            }
            self.retain_participant_status_report(client_id, &session, report);
        }
        self.persist_occupied_room_activity_if_due_at(&session.room, self.current_time_seconds())?;
        let had_barrier_ack = state
            .playback_barrier
            .as_ref()
            .is_some_and(|extension| extension.ready.is_some() || extension.started.is_some());
        let had_readiness_report = state
            .readiness
            .as_ref()
            .is_some_and(|extension| extension.technical.is_some());
        let mut barrier_outbound = if let Some(extension) = state.readiness.take() {
            self.handle_readiness_state(client_id, extension)?
        } else {
            Vec::new()
        };
        if let Some(extension) = state.playback_barrier.take() {
            barrier_outbound.extend(self.handle_playback_barrier_state(client_id, extension)?);
        }
        let buffering_changed_room_playback = barrier_outbound.iter().any(|directed| {
            matches!(
                &directed.message,
                ProtocolMessage::State(message) if message.state.playstate.is_some()
            )
        });
        // Acknowledgements can contain stale optimistic player samples.
        if had_barrier_ack || had_readiness_report || buffering_changed_room_playback {
            return Ok(barrier_outbound);
        }
        let Some(playstate) = state.playstate else {
            return Ok(barrier_outbound);
        };
        self.handle_playstate(
            client_id,
            &session,
            playstate,
            state.client_ignoring,
            barrier_outbound,
        )
    }

    pub(crate) fn reject_unloaded_start(
        &mut self,
        client_id: &str,
        room: &str,
        seek: bool,
    ) -> DirectedProtocolMessage {
        self.clear_pending_user_transport(client_id);
        let clock = self.room_playback_state(room);
        // Correct the optimistic local player without seeking other clients.
        let mut correction = self.forced_state_sync_message_for_client(
            client_id,
            clock.position,
            true,
            seek,
            clock.set_by.as_deref(),
        );
        if let ProtocolMessage::State(msg) = &mut correction
            && let Some(sample) = &mut msg.state.playstate
        {
            sample.extra.insert(
                sorotte_protocol::SOROTTE_TRANSPORT_REJECTED.into(),
                true.into(),
            );
            sample.extra.insert(
                sorotte_protocol::SOROTTE_WAITING_FOR_MEDIA.into(),
                true.into(),
            );
            if seek {
                sample.extra.insert(
                    sorotte_protocol::SOROTTE_ACCEPTED_SEEK.into(),
                    serde_json::Value::Null,
                );
            }
        }
        DirectedProtocolMessage::new(client_id, correction)
    }

    pub(crate) fn handle_playstate(
        &mut self,
        client_id: &str,
        session: &ServerSession,
        playstate: inbound::ServerPlaystateCommand,
        client_counter: Option<u32>,
        mut barrier_outbound: Vec<DirectedProtocolMessage>,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        // A deliberate seek or queued control can overtake a queued acknowledgement. Its exact
        // transport revision must reach validation below, which either admits
        // the current revision or sends a correlated rejection of a stale one.
        // Dropping it here would leave only the optimistic local player moved.
        // Legacy/unscoped commands and periodic observations retain the fence.
        let revisioned_control = (playstate.do_seek == Some(true) || playstate.followup.is_some())
            && playstate
                .transport_revision
                .is_some_and(|revision| revision != 0);
        let terminal = playstate.terminal.as_ref();
        if self.server_ignoring_counter(client_id) > 0 && !revisioned_control && terminal.is_none()
        {
            return Ok(barrier_outbound);
        }
        let preparing = self
            .room_playback_barriers
            .get(&session.room)
            .is_some_and(|barrier| barrier.phase == PlaybackBarrierPhase::Preparing);
        if preparing && (!revisioned_control || terminal.is_some()) {
            return Ok(barrier_outbound);
        }

        self.ensure_room_state(&session.room);
        if let Some(inbound::TerminalPause::Playlist(end)) = &playstate.terminal {
            let playlist = self.room_playlist_state(&session.room);
            let expected = ServerPlaylistIndexPrecondition::Expected {
                index: end.index,
                epoch: end.playlist_epoch,
            };
            if !self.accept_completion(
                client_id,
                session,
                &sorotte_protocol::PlaylistCompletion {
                    playback: end.playback.clone(),
                    end_position: playstate.position,
                },
                expected,
                &playlist,
                &mut barrier_outbound,
            ) || usize::try_from(end.index).ok() != playlist.files.len().checked_sub(1)
            {
                return Ok(barrier_outbound);
            }
        }
        let now_seconds = self.current_time_seconds();
        let room_state_before = self.room_playback_state_at(&session.room, now_seconds);
        let current_transport_revision = self.transport_authority_revision_for_room(&session.room);
        // A queued user command can be based on the seek receipt just
        // before an unrelated row edit. Only the server can prove that
        // every intervening revision preserved this playback occurrence.
        let current = playstate
            .transport_revision
            .is_none_or(|revision| revision != 0 && Some(revision) == current_transport_revision);
        let valid = match &playstate.followup {
            None => {
                current
                    && match &playstate.terminal {
                        Some(inbound::TerminalPause::File(scope)) => {
                            self.valid_file_completion(session, scope, playstate.position)
                        }
                        _ => true,
                    }
            }
            Some(scope) => {
                playstate.terminal.is_none()
                    && playstate.transport_revision == Some(scope.transport_revision)
                    && self.current_playback_membership(session, scope)
                    && (current
                        || self
                            .room_participant_status_scopes
                            .get(&session.room)
                            .is_some_and(|room| room.retains(scope.transport_revision)))
            }
        };
        if preparing || !valid {
            // A control racing preparation needs the same private rejection
            // as a stale command. Otherwise its sender waits for an echo
            // that cannot arrive, even after the barrier commits.
            let mut correction = self.forced_state_sync_message_for_client(
                client_id,
                room_state_before.position,
                room_state_before.paused,
                true,
                room_state_before.set_by.as_deref(),
            );
            if let ProtocolMessage::State(msg) = &mut correction
                && let Some(sample) = &mut msg.state.playstate
            {
                // The correction is private to the sender. Signal a stale
                // first seek as well as a queued control, never an EOF poll.
                if revisioned_control && playstate.terminal.is_none() {
                    sample.extra.insert(
                        sorotte_protocol::SOROTTE_TRANSPORT_REJECTED.into(),
                        true.into(),
                    );
                }
                if playstate.do_seek == Some(true) {
                    sample.extra.insert(
                        sorotte_protocol::SOROTTE_ACCEPTED_SEEK.into(),
                        serde_json::Value::Null,
                    );
                }
            }
            barrier_outbound.push(DirectedProtocolMessage::new(client_id, correction));
            return Ok(barrier_outbound);
        }
        let can_control_room = self.user_can_control_playlist(&session.username, &session.room);
        if can_control_room
            && room_state_before.paused
            && playstate.paused == Some(false)
            && self.waiting_for_youtube_media(&session.room)
        {
            barrier_outbound.push(self.reject_unloaded_start(
                client_id,
                &session.room,
                playstate.do_seek == Some(true),
            ));
            return Ok(barrier_outbound);
        }
        let do_seek = playstate.do_seek;
        let forward_delay_seconds = self.forward_delay_seconds(client_id);
        let pause_changed = playstate
            .paused
            .is_some_and(|paused| paused != room_state_before.paused);
        let readiness_v2_transport = self.readiness_enabled
            && session.capabilities.readiness_v2
            && self.room_readiness.contains_key(&session.room);
        let v2_transport_change = can_control_room && pause_changed && readiness_v2_transport;
        let observed_paused = playstate.paused.unwrap_or(room_state_before.paused);
        let accepted_v2_user_transport = v2_transport_change
            && playstate.terminal.is_none()
            && self.consume_pending_user_transport(
                client_id,
                &session.room,
                &session.username,
                observed_paused,
                PendingUserTransportEvidence::AcceptedIndirectAction,
            );
        let automatic_v2_transport_owner = if !v2_transport_change {
            None
        } else if playstate.terminal.is_some() {
            // The terminal pause already passed the playing, membership,
            // media and revision checks above. A separate readiness
            // sample may still describe the seek that reached the end.
            Some(RoomPauseOwner::EndOfPlaylist)
        } else {
            self.automatic_transport_owner_for_observation(
                &session.room,
                &session.username,
                observed_paused,
            )
        };
        let pause_is_already_automatic = playstate.paused == Some(true)
            && self.room_readiness.get(&session.room).is_some_and(|room| {
                !matches!(
                    room.pause_owner,
                    RoomPauseOwner::None | RoomPauseOwner::User { .. }
                )
            });
        let syncplay_transport_change = can_control_room
            && pause_changed
            && !readiness_v2_transport
            && !pause_is_already_automatic;
        let sample_paused = playstate.paused.unwrap_or(room_state_before.paused);
        // A revisioned Play without a seek resumes the paused clock. A
        // pre-seek sample can arrive with the new pause flag, including
        // from another controller. Never seed the room with that sample.
        let resume = room_state_before.paused
            && !sample_paused
            && do_seek != Some(true)
            && playstate.transport_revision.is_some();
        let position = if resume {
            let frozen = room_state_before.position;
            let observed = playstate.position.unwrap_or(frozen);
            Some(sorotte_protocol::resume_position(frozen, observed))
        } else {
            playstate.position
        };
        let playback_sample_position = position.map(|mut position| {
            if !sample_paused {
                position += forward_delay_seconds;
            }
            position
        });
        let awaiting_intent = v2_transport_change
            && !accepted_v2_user_transport
            && automatic_v2_transport_owner.is_none();
        // A proposed seek is not a clock sample. Publishing it here lets
        // slowest-player reconciliation move the frozen room before the
        // matching readiness intent has even been accepted.
        if !awaiting_intent || !revisioned_control {
            if let Some(counters) = self.client_state_counters.get_mut(client_id) {
                counters.revisioned_playback |= playstate.transport_revision.is_some();
                if playstate.transport_revision.is_some()
                    && playback_sample_position.is_some_and(|position| {
                        (position - room_state_before.position).abs()
                            <= sorotte_protocol::SEEK_THRESHOLD_SECONDS
                    })
                {
                    counters.awaiting_room_alignment = false;
                }
            }
            self.record_client_playback_state_sample(
                client_id,
                playback_sample_position,
                now_seconds,
                playstate.transport_revision,
            );
        }
        if awaiting_intent {
            self.stage_unclassified_user_transport_observation(
                client_id,
                &session.room,
                &session.username,
                observed_paused,
            );
            if let Some(pending) = self.pending_user_transport_by_client.get_mut(client_id) {
                pending.client_counter = client_counter;
                pending.control = revisioned_control.then_some(playstate);
            }
            barrier_outbound.push(DirectedProtocolMessage::new(
                client_id,
                self.forced_state_sync_message_for_client(
                    client_id,
                    room_state_before.position,
                    room_state_before.paused,
                    false,
                    room_state_before.set_by.as_deref(),
                ),
            ));
            return Ok(barrier_outbound);
        }
        if accepted_v2_user_transport || syncplay_transport_change {
            barrier_outbound
                .extend(self.retire_awaiting_playback_barrier_decision(client_id, &session.room));
        }
        if (accepted_v2_user_transport || syncplay_transport_change) && observed_paused {
            barrier_outbound
                .extend(self.claim_user_pause_ownership(&session.room, &session.username));
        } else if observed_paused
            && let Some(owner) = automatic_v2_transport_owner
            && self.room_readiness.get(&session.room).is_some_and(|room| {
                matches!(room.pause_owner, RoomPauseOwner::None) || room.pause_owner == owner
            })
        {
            barrier_outbound.extend(self.set_readiness_pause_owner(&session.room, owner, true));
        }

        if can_control_room
            && playstate.paused == Some(false)
            && room_state_before.paused
            && self.readiness_enabled
            && self.room_readiness.contains_key(&session.room)
            && self
                .room_playback_barriers
                .get(&session.room)
                .is_some_and(|barrier| barrier.phase == PlaybackBarrierPhase::Preparing)
        {
            barrier_outbound.push(DirectedProtocolMessage::new(
                client_id,
                self.forced_state_sync_message_for_client(
                    client_id,
                    room_state_before.position,
                    true,
                    false,
                    room_state_before.set_by.as_deref(),
                ),
            ));
            return Ok(barrier_outbound);
        }

        if !do_seek.unwrap_or(false) && !pause_changed {
            return Ok(barrier_outbound);
        }

        if can_control_room {
            let watcher_position = self
                .client_playback_states
                .get(client_id)
                .and_then(|state| state.position_at(sample_paused, now_seconds))
                .unwrap_or(room_state_before.position);
            {
                let room_state = self.room_playback_state_mut(&session.room);
                room_state.position = watcher_position;
                room_state.paused = sample_paused;
                room_state.updated_at_seconds = now_seconds;
                room_state.set_by = Some(session.username.clone());
            }
            // A paused seek to the same endpoint still needs a transport
            // receipt. Carry forward only an already confirmed end.
            let retained = self
                .room_participant_status_scopes
                .get(&session.room)
                .copied()
                .filter(|_| {
                    room_state_before.paused
                        && sample_paused
                        && watcher_position == room_state_before.position
                });
            self.advance_transport_authority_revision(&session.room);
            if let Some(scope) = self.room_participant_status_scopes.get_mut(&session.room) {
                scope.terminal =
                    playstate.terminal.is_some() || retained.is_some_and(|s| s.terminal);
                scope.end_revision = if playstate.terminal.is_some() {
                    Some(scope.transport_revision)
                } else {
                    retained.and_then(|s| s.end_revision)
                };
                if matches!(playstate.terminal, Some(inbound::TerminalPause::File(_))) {
                    for peer in self
                        .sessions
                        .values_mut()
                        .filter(|peer| peer.room == session.room && peer.file_evidence.is_some())
                    {
                        peer.file_end_revision = scope.end_revision;
                    }
                }
            }
            let transport_revision = self
                .transport_authority_revision_for_room(&session.room)
                .unwrap_or_default();
            emit_server_lifecycle_transition(
                "TX-COMMIT-001",
                "canonical-transaction",
                TargetKind::ServerState,
                Trigger::RemoteEvent,
                Disposition::Committed,
                &[("transport-revision", transport_revision)],
            );
            self.seed_room_client_playback_states(&session.room, watcher_position, now_seconds);
            self.persist_room_if_needed(&session.room)?;
            if pause_changed && !sample_paused {
                barrier_outbound.extend(self.set_readiness_pause_owner(
                    &session.room,
                    RoomPauseOwner::None,
                    true,
                ));
            }
            let room_state = self.room_playback_state_at(&session.room, now_seconds);
            let mut outbound_messages = barrier_outbound;
            for peer_client in self.clients_in_room(&session.room) {
                let mut state_message = self.forced_state_sync_message_for_client(
                    &peer_client,
                    room_state.position,
                    room_state.paused,
                    do_seek,
                    Some(&session.username),
                );
                // The clock includes network compensation. Echo the accepted
                // input separately, only on the originating connection.
                if peer_client == client_id
                    && playstate.transport_revision.is_some()
                    && let ProtocolMessage::State(msg) = &mut state_message
                    && let Some(sample) = &mut msg.state.playstate
                {
                    sample.extra.insert(
                        sorotte_protocol::SOROTTE_ACCEPTED_TRANSPORT_BASE.into(),
                        serde_json::Value::from(playstate.transport_revision),
                    );
                    if do_seek == Some(true) {
                        sample.extra.insert(
                            sorotte_protocol::SOROTTE_ACCEPTED_SEEK.into(),
                            serde_json::Value::from(playstate.position),
                        );
                    }
                }
                outbound_messages.push(DirectedProtocolMessage::new(peer_client, state_message));
            }
            emit_server_lifecycle_transition(
                "TX-FANOUT-001",
                "canonical-transaction",
                TargetKind::ProtocolMessage,
                Trigger::Internal,
                Disposition::Submitted,
                &[("transport-revision", transport_revision)],
            );
            return Ok(outbound_messages);
        }

        let watcher_pause_state = playstate.paused.unwrap_or(room_state_before.paused);
        barrier_outbound.extend([
            DirectedProtocolMessage::new(
                client_id,
                self.forced_state_sync_message_for_client(
                    client_id,
                    room_state_before.position,
                    watcher_pause_state,
                    false,
                    Some(&session.username),
                ),
            ),
            DirectedProtocolMessage::new(
                client_id,
                self.forced_state_sync_message_for_client(
                    client_id,
                    room_state_before.position,
                    room_state_before.paused,
                    true,
                    room_state_before.set_by.as_deref(),
                ),
            ),
        ]);
        Ok(barrier_outbound)
    }

    fn retain_participant_status_report(
        &mut self,
        client_id: &str,
        session: &ServerSession,
        report: ParticipantStatusReport,
    ) {
        if !session.capabilities.participant_status_v1 {
            return;
        }
        let Some(report) = normalize_participant_status_report(report) else {
            return;
        };
        if self
            .client_participant_status_last_sequence
            .get(client_id)
            .is_some_and(|last_sequence| report.report_sequence <= *last_sequence)
        {
            return;
        }
        self.client_participant_status_last_sequence
            .insert(client_id.to_owned(), report.report_sequence);
        let received_at_seconds = self.current_time_seconds();
        let forward_delay_ms =
            self.participant_status_forward_delay_ms_at(client_id, received_at_seconds);
        let room_join_sequence = self.client_room_join_order(client_id);
        let report_sequence = report.report_sequence;
        let playback_scope = report.playback_scope;
        self.client_participant_status.insert(
            client_id.to_owned(),
            RetainedParticipantStatus {
                report,
                received_at_seconds,
                max_projected_report_age_ms: MonotonicParticipantStatusAge::new(0),
                projected_availability: MonotonicParticipantStatusAvailability::new(
                    ParticipantStatusAvailability::Fresh,
                ),
                forward_delay_ms,
                room: session.room.clone(),
                username: session.username.clone(),
                room_join_sequence,
            },
        );
        self.participant_status_snapshot_cache.remove(&session.room);
        let mut identities = vec![
            ("membership-epoch", room_join_sequence),
            ("report-sequence", report_sequence),
        ];
        if let Some(scope) = playback_scope {
            identities.push(("media-generation", scope.media_generation));
            if let Some(state_revision) = scope.state_revision {
                identities.push(("state-revision", state_revision));
            }
            if let Some(transport_revision) = scope.transport_revision {
                identities.push(("transport-revision", transport_revision));
            }
        }
        emit_server_lifecycle_transition(
            "STATUS-FRESH-001",
            "participant-status",
            TargetKind::ServerState,
            Trigger::RemoteEvent,
            Disposition::Committed,
            &identities,
        );
    }
}

// Echo only a bounded integer to the requesting connection. It never
// becomes part of the persisted playlist or another participant's view.
fn annotate_playlist_reply(message: &mut ProtocolMessage, id: Option<u64>, rejected: Option<&str>) {
    if let Some(id) = id
        && let ProtocolMessage::Set(msg) = message
        && let Some(change) = &mut msg.set.playlist_change
    {
        change
            .extra
            .insert(sorotte_protocol::SOROTTE_PLAYLIST_EDIT_ID.into(), id.into());
        if let Some(reason) = rejected {
            change.extra.insert(
                sorotte_protocol::SOROTTE_PLAYLIST_REJECTED.into(),
                reason.into(),
            );
        }
    }
}
