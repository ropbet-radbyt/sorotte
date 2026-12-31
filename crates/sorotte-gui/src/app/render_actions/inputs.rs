use super::*;
use crate::app::casting_defaults::CastSetting;
use crate::app::shell_state::GuiConfigurationTextValue;

impl GuiWidgetEguiRenderer {
    pub(in crate::app) fn action_for_checkbox_node(
        state: &SorotteGuiShellAppState,
        node: &GuiWidgetNode,
        value: bool,
    ) -> Option<GuiShellAction> {
        let setting = match node.id.as_str() {
            "plugins:casting:audio" => Some(CastSetting::AppAudio(value)),
            "plugins:casting:aspect" => Some(CastSetting::KeepAspect(value)),
            "plugins:casting:stats" => Some(CastSetting::PlaybackStats(value)),
            _ => None,
        };
        if let Some(setting) = setting {
            return Some(GuiShellAction::SetCastDefault(setting));
        }
        if node.id == "main-window:control:autoplay-toggle" {
            return Some(GuiShellAction::AnnounceAutoplayState(value));
        }
        if node.id == "main-window:browser:hide-empty" {
            return Some(GuiShellAction::ToggleMainWindowHideEmptyRooms);
        }
        if node.id == "plugins:stream-support:enabled" {
            return Some(GuiShellAction::SetPluginEnabled {
                plugin: GuiPluginSelection::StreamSupport,
                enabled: value,
            });
        }
        if node.id == "plugins:media-matching:enabled" {
            return Some(GuiShellAction::SetPluginEnabled {
                plugin: GuiPluginSelection::MediaMatching,
                enabled: value,
            });
        }
        if node.id == "plugins:casting:enabled" {
            return Some(GuiShellAction::SetPluginEnabled {
                plugin: GuiPluginSelection::Casting,
                enabled: value,
            });
        }
        if node.id == "plugins:plex:enabled" {
            return Some(GuiShellAction::SetPluginEnabled {
                plugin: GuiPluginSelection::Plex,
                enabled: value,
            });
        }
        if node.id == "plugins:media-matching:setting:fingerprinting" {
            return Some(GuiShellAction::SetMediaMatchFingerprintingEnabled(value));
        }
        if node.id == "plugins:media-matching:setting:background-warmup" {
            return Some(GuiShellAction::SetMediaMatchBackgroundWarmupEnabled(value));
        }
        if node.id == "plugins:media-matching:setting:wire-sharing" {
            return Some(GuiShellAction::SetMediaMatchWireSharingEnabled(value));
        }
        if node.id == "plugins:media-matching:setting:runtime-tolerance" {
            return Some(GuiShellAction::SetMediaMatchRuntimeToleranceEnabled(value));
        }
        let (id, kind) = Self::configuration_control_identity(state, node)?;
        if kind != GuiDialogControlKind::Checkbox {
            return None;
        }
        Some(GuiShellAction::EditConfigurationBool { id, value })
    }

    pub(in crate::app) fn actions_for_text_input_node(
        state: &SorotteGuiShellAppState,
        node: &GuiWidgetNode,
        value: &str,
        changed: bool,
        submitted: bool,
    ) -> Option<Vec<GuiShellAction>> {
        if changed && let Some(setting) = CastSetting::selection(&node.id, value) {
            return Some(vec![GuiShellAction::SetCastDefault(setting)]);
        }
        if node.id == "main-window:chat-input" {
            let mut actions = Vec::new();
            if changed {
                actions.push(GuiShellAction::ApplyGuiDraftRuntimeSnapshot(
                    GuiDraftRuntimeSnapshot {
                        outgoing_chat_message: (!value.is_empty()).then(|| value.to_owned()),
                    },
                ));
            }
            if submitted {
                actions.push(GuiShellAction::BeginLocalChatSend(value.to_owned()));
            }
            return (!actions.is_empty()).then_some(actions);
        }

        if node.id == "main-window:room-input" {
            let mut actions = Vec::new();
            if changed {
                actions.push(GuiShellAction::EditConfigurationText {
                    id: SettingId::ConnectionRoom,
                    value: value.to_owned().into(),
                });
            }
            if submitted && nonempty_room_name_text(value).is_some() {
                actions.push(GuiShellAction::JoinMainWindowRoom(value.to_owned()));
            }
            return (!actions.is_empty()).then_some(actions);
        }

        if node.id == "main-window:user:new" {
            let mut actions = Vec::new();
            if changed {
                actions.push(GuiShellAction::UpdateNewMainWindowUserDraft(
                    value.to_owned(),
                ));
            }
            if submitted && normalized_editable_text(value).is_some() {
                actions.push(GuiShellAction::CommitNewMainWindowUser);
            }
            return (!actions.is_empty()).then_some(actions);
        }

        if node.id == "room-history:edit:entries" {
            return changed.then(|| vec![GuiShellAction::UpdateRoomHistoryEdit(value.to_owned())]);
        }

        if node.id == "main-window:playlist-edit:text" {
            return changed.then(|| {
                vec![GuiShellAction::UpdateSharedPlaylistTextEdit(
                    value.to_owned(),
                )]
            });
        }

        if node.id == "main-window:playlist-url-edit:text" {
            return changed.then(|| {
                vec![GuiShellAction::UpdateSharedPlaylistUrlEdit(
                    value.to_owned(),
                )]
            });
        }

        if node.id == "main-window:playlist-plex-search:query" {
            let mut actions = Vec::new();
            if changed {
                actions.push(GuiShellAction::UpdatePlexPlaylistSearchQuery(
                    value.to_owned(),
                ));
            }
            if submitted {
                actions.push(GuiShellAction::SubmitPlexPlaylistSearch {
                    query: value.to_owned(),
                });
            }
            return (!actions.is_empty()).then_some(actions);
        }

        if node.id == "main-window:media-url-edit:text" {
            let mut actions = Vec::new();
            if changed {
                actions.push(GuiShellAction::UpdateMediaUrlEdit(value.to_owned()));
            }
            if submitted && let Some(target) = normalized_editable_text(value) {
                actions.push(GuiShellAction::RequestMainWindowUserMediaOpen(target));
                actions.push(GuiShellAction::CancelMediaUrlEdit);
            }
            return (!actions.is_empty()).then_some(actions);
        }

        if node.id == "main-window:controlled-room-create:room" {
            let mut actions = Vec::new();
            if changed {
                actions.push(GuiShellAction::UpdateCreateControlledRoomEdit(
                    value.to_owned(),
                ));
            }
            if submitted {
                let room_name = controlled_room_base_name(value);
                if let Some(room_name) = nonempty_room_name_text(&room_name) {
                    actions.push(GuiShellAction::RequestControllerAuth {
                        room: room_name,
                        password: generate_room_password().into(),
                    });
                    actions.push(GuiShellAction::CancelCreateControlledRoomEdit);
                }
            }
            return (!actions.is_empty()).then_some(actions);
        }

        if node.id == "main-window:controller-auth:password" {
            let mut actions = Vec::new();
            if changed {
                actions.push(GuiShellAction::UpdateControllerAuthPasswordEdit(
                    value.into(),
                ));
            }
            if submitted
                && let Some(session) = state.controller_auth_edit_session.as_ref()
                && normalized_editable_text(value).is_some()
            {
                actions.push(GuiShellAction::RequestControllerAuth {
                    room: session.room_name.clone(),
                    password: value.into(),
                });
                actions.push(GuiShellAction::CancelControllerAuthEdit);
            }
            return (!actions.is_empty()).then_some(actions);
        }

        if let Some((id, kind)) = Self::configuration_control_identity(state, node) {
            if matches!(
                kind,
                GuiDialogControlKind::TextInput
                    | GuiDialogControlKind::TextArea
                    | GuiDialogControlKind::PasswordInput
                    | GuiDialogControlKind::NumericInput
                    | GuiDialogControlKind::Select
            ) && changed
            {
                return Some(vec![GuiShellAction::EditConfigurationText {
                    id,
                    value: GuiConfigurationTextValue::for_control(kind, value),
                }]);
            }
            return None;
        }

        let mut actions = Vec::new();
        match node.id.as_str() {
            "public-servers:edit:label" => {
                if changed {
                    actions.push(GuiShellAction::UpdatePublicServerEditLabel(
                        value.to_owned(),
                    ));
                }
                if submitted {
                    actions.push(GuiShellAction::CommitPublicServerEdit);
                }
            }
            "public-servers:edit:address" => {
                if changed {
                    actions.push(GuiShellAction::UpdatePublicServerEditAddress(
                        value.to_owned(),
                    ));
                }
                if submitted {
                    actions.push(GuiShellAction::CommitPublicServerEdit);
                }
            }
            "main-window:user-edit:username" => {
                if changed {
                    actions.push(GuiShellAction::UpdateMainWindowUserEdit(value.to_owned()));
                }
                if submitted {
                    actions.push(GuiShellAction::CommitMainWindowUserEdit);
                }
            }
            _ => {}
        }
        (!actions.is_empty()).then_some(actions)
    }

    pub(in crate::app) fn configuration_select_options_for_node(
        state: &SorotteGuiShellAppState,
        node: &GuiWidgetNode,
    ) -> Option<Vec<String>> {
        if let Some(choices) = CastSetting::choices(&node.id) {
            return Some(choices.iter().map(|s| (*s).to_owned()).collect());
        }
        let (id, kind) = Self::configuration_control_identity(state, node)?;
        if kind != GuiDialogControlKind::Select {
            return None;
        }
        Some(match id {
            SettingId::PlaybackUnpauseAction => [
                "IfAlreadyReady",
                "IfOthersReady",
                "IfMinUsersReady",
                "Always",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            SettingId::PlaybackAutoplayMinUsers => {
                let mut options = ["app-default", "0", "1", "2", "3", "4", "5"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                if let Some(value) = node.value.as_ref()
                    && !value.is_empty()
                    && !options.iter().any(|option| option == value)
                {
                    options.push(value.clone());
                }
                options
            }
            SettingId::PrivacyFilename | SettingId::PrivacyFilesize => {
                ["SendRaw", "SendHashed", "DoNotSend"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            }
            SettingId::StreamingQuality => [
                "auto",
                "best",
                "balanced",
                "1080p",
                "720p",
                "480p",
                "compatibility",
                "custom",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            SettingId::StreamingRecoveryPolicy => {
                ["preserve-content", "balanced", "stay-closest", "pause-room"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            }
            SettingId::StreamingRoomBufferingPolicy => [
                "independent",
                "pause-controller",
                "pause-eligible",
                "quorum",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            SettingId::StreamingStartSynchronization => {
                ["immediate", "wait-controller", "wait-all", "quorum"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            }
            SettingId::StreamingStartTimeoutAction => {
                ["continue", "remain-paused", "ask-controller"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            }
            SettingId::ChatInputPosition => ["Top", "Middle", "Bottom"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            SettingId::ChatOutputMode => ["Chatroom", "Scrolling"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            SettingId::GeneralLanguage => SUPPORTED_RUNTIME_LANGUAGE_TAGS_DISPLAY
                .split('/')
                .map(str::to_owned)
                .collect(),
            SettingId::GeneralUpdateChannel => {
                ["stable", "dev"].into_iter().map(str::to_owned).collect()
            }
            _ => return None,
        })
    }
}
