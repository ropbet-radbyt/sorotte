//! Translate the shared command plan into browser controls. Never fall
//! through to sending a malformed command (including passwords) as chat.
use super::{Browser, Request};
use serde_json::{Value, json};
use sorotte_client_core::local_commands::{
    LocalInputCommand, LocalInputCommandErrorKind, LocalInputCommandPlanningContext,
    PlannedLocalInputDispatch as Plan, PlannedLocalRuntimeAction as Action,
    parse_local_input_command, plan_local_input_dispatch, resolved_local_user_offset_seconds,
};

impl Browser {
    pub(crate) fn command(&mut self, text: &str, now: f64, editing: bool) -> Option<Value> {
        let Some(command) = parse_local_input_command(text) else {
            return Some(json!({"help":true}));
        };
        // Browser room creation uses the password form so the controller
        // chooses and keeps the credential outside the chat history.
        if matches!(command, LocalInputCommand::CreateControlledRoom(_)) {
            return Some(json!({"rooms":true}));
        }
        let session = self.runtime.session();
        let room = session.room()?;
        let context = LocalInputCommandPlanningContext {
            current_room: Some(room),
            configured_room: room,
        };
        let plan = plan_local_input_dispatch(
            command,
            &context,
            session
                .server_capabilities()
                .is_some_and(|c| c.shared_playlists),
            String::new,
        );
        let action = match plan {
            Plan::Run(a) => a,
            Plan::EmitPlaylist => return Some(json!({"panel":"queue"})),
            Plan::EmitError(kind) => {
                let error = match kind {
                    LocalInputCommandErrorKind::PlaylistInvalidIndex => {
                        "Enter a playlist row number starting at 1."
                    }
                    LocalInputCommandErrorKind::QueueMissingFile => {
                        "Use /queue followed by a YouTube link."
                    }
                };
                return Some(json!({"error":error}));
            }
            _ => return Some(json!({"help":true})),
        };
        if editing
            && matches!(
                action,
                Action::SetPlaylistIndex(_)
                    | Action::AdvancePlaylistIndex
                    | Action::DeletePlaylistIndex(_)
                    | Action::UndoPlaylistChange
                    | Action::ShuffleRemainingPlaylist
                    | Action::ShuffleEntirePlaylist
                    | Action::QueuePlaylistItem { .. }
            )
        {
            return Some(json!({"waiting":true}));
        }
        if let Action::SetPlaylistIndex(index) | Action::DeletePlaylistIndex(index) = &action {
            let count = session.current_room_playlist().map_or(0, |p| p.files.len());
            if count == 0 {
                return Some(json!({"error":"The playlist is empty."}));
            }
            if !usize::try_from(*index).is_ok_and(|row| row < count) {
                return Some(json!({"error":format!("Choose a playlist row from 1 to {count}.")}));
            }
        }
        let binding = self.runtime.local_playback_offset_seconds();
        let position = session
            .current_room_playstate_at(now)
            .and_then(|s| s.position)
            .unwrap_or(0.);
        let task = match action {
            Action::SendChat(text) => Request::Chat { text },
            Action::RequestUserList => {
                return Some(json!({"panel":"members","reply":self.run(Request::List)?}));
            }
            Action::SetPlaylistIndex(index) => Request::Select { index },
            Action::AdvancePlaylistIndex => {
                let actions = session.runtime_actions_for_direct_playlist_next();
                return Some(json!({"reply":session.direct_commands(&actions)}));
            }
            Action::DeletePlaylistIndex(index) => Request::Delete { index },
            Action::UndoPlaylistChange => Request::Undo,
            Action::ShuffleRemainingPlaylist => Request::Shuffle { all: false },
            Action::ShuffleEntirePlaylist => Request::Shuffle { all: true },
            Action::UndoSeek => return Some(json!({"undoSeek":true})),
            Action::KeepWaitingForSeekPreparation => return Some(json!({"decision":"wait"})),
            Action::JoinNearestBufferedSeekPreparation => return Some(json!({"decision":"join"})),
            Action::CancelSeekPreparation => return Some(json!({"decision":"cancel"})),
            Action::SeekToPosition(t) => {
                return Some(json!({"seek":t}));
            }
            Action::SeekByOffset(delta) => {
                return Some(json!({"relative":delta}));
            }
            Action::TogglePause => return Some(json!({"toggle":true})),
            Action::Play => return Some(json!({"pause":false})),
            Action::Pause => return Some(json!({"pause":true})),
            Action::SetUserOffset(offset) => {
                return Some(
                    json!({"offset":resolved_local_user_offset_seconds(binding,position,&offset)}),
                );
            }
            Action::ToggleReady => Request::Ready,
            Action::SetUserReady { username, ready } => Request::UserReady {
                name: username,
                ready,
            },
            Action::SetRoom(room) => return Some(json!({"room":room})),
            Action::SetRoomWithDefaultFallback(_) => return Some(json!({"rooms":true})),
            Action::RequestControllerAuth { room, password } => {
                self.runtime
                    .run_request_controller_auth(room, password)
                    .ok()?;
                return Some(json!({"reply":self.runtime.drain_direct_messages()}));
            }
            Action::QueuePlaylistItem {
                file_name,
                select_after_queue: false,
            } => {
                if sorotte_client_core::YoutubeVideo::from_playlist_url(&file_name).is_none() {
                    return Some(
                        json!({"error":"Use Add videos for local files or /queue with a YouTube link."}),
                    );
                }
                Request::AddYoutube { url: file_name }
            }
            Action::QueuePlaylistItem { .. } => {
                return Some(json!({"error":"Add the video, then select its playlist row."}));
            }
        };
        let reply = self.run(task)?;
        if reply.get("error").is_some() {
            return Some(reply);
        }
        Some(json!({"reply":reply.get("message").unwrap_or(&reply)}))
    }
}
