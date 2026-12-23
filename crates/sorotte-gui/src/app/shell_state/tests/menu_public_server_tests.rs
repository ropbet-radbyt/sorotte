use super::*;

#[test]
fn gui_shell_app_state_triggers_selected_menu_actions() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        player_path: Some("C:/Program Files/mpv/mpv.exe".to_owned()),
        shared_playlist_enabled: Some(true),
        ..StoredClientSettings::default()
    });
    state.main_window.playlist = vec![MainWindowPlaylistRow::inferred("episode.mkv", true)];
    state.main_window.playback.can_toggle_pause = true;
    state.refresh_validation();
    state.sync_playback_menu_actions_from_runtime_state(state.commands.can_toggle_pause);

    assert!(state.apply(GuiShellAction::SelectMenuAction {
        section_index: 0,
        action_index: 2,
    }));
    assert!(state.apply(GuiShellAction::TriggerSelectedMenuAction));
    assert_eq!(state.active_view, GuiShellView::Setup);

    assert!(state.apply(GuiShellAction::SelectMenuAction {
        section_index: 4,
        action_index: 0,
    }));
    assert!(state.apply(GuiShellAction::TriggerSelectedMenuAction));
    assert_eq!(state.open_modal, Some(GuiShellModal::About));

    assert!(state.apply(GuiShellAction::SelectMenuAction {
        section_index: 1,
        action_index: 1,
    }));
    assert!(state.apply(GuiShellAction::TriggerSelectedMenuAction));
    assert_eq!(
        state.pending_operation.as_ref().map(|pending| pending.kind),
        Some(GuiPendingOperationKind::SetPlaybackPause(true))
    );
    assert!(state.apply(GuiShellAction::CompletePlaybackPauseState(true)));
    assert!(state.main_window.playback_paused);

    let mut disabled_state =
        SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());
    assert!(!disabled_state.apply(GuiShellAction::InvokeMenuAction(MenuActionId::Pause)));
    assert_eq!(
        disabled_state.validation.last_action_error.as_deref(),
        Some("The selected menu action is currently disabled.")
    );
}

#[test]
fn window_menu_exposes_only_real_checkable_visibility_actions() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());
    assert!(state.apply(GuiShellAction::SwitchView(GuiShellView::Room)));

    let visible_tree = state.shell_widget_tree();
    assert!(visible_tree.find("main-window:control:play").is_some());
    assert!(
        visible_tree
            .find("main-window:control:autoplay-toggle")
            .is_some()
    );
    assert!(
        visible_tree
            .find("main-window:browser:hide-empty")
            .is_some()
    );

    assert!(
        state
            .menus
            .action(MenuActionId::TogglePlaybackButtons)
            .is_some_and(|action| action.is_checked)
    );
    assert_eq!(
        state.menus.sections[3]
            .actions
            .iter()
            .map(|action| action.id)
            .collect::<Vec<_>>(),
        vec![
            MenuActionId::TogglePlaybackButtons,
            MenuActionId::ToggleAutoplayControls,
            MenuActionId::ToggleHideEmptyRooms,
        ],
        "Window must not expose visibility commands that do not affect the rendered surface",
    );
    assert_eq!(
        MenuActionId::from_automation_id("menu.toggle_hide_empty_rooms"),
        Some(MenuActionId::ToggleHideEmptyRooms),
    );

    assert!(state.apply(GuiShellAction::SelectMenuAction {
        section_index: 4,
        action_index: 0,
    }));
    assert!(
        state
            .menus
            .action(MenuActionId::About)
            .is_some_and(|action| action.is_selected)
    );
    assert!(
        state
            .menus
            .action(MenuActionId::TogglePlaybackButtons)
            .is_some_and(|action| action.is_checked)
    );

    assert!(state.apply(GuiShellAction::InvokeMenuAction(
        MenuActionId::TogglePlaybackButtons,
    )));
    assert!(
        state
            .menus
            .action(MenuActionId::TogglePlaybackButtons)
            .is_some_and(|action| !action.is_checked)
    );
    assert!(
        state
            .shell_widget_tree()
            .find("main-window:control:play")
            .is_none()
    );
    assert!(
        state
            .shell_widget_tree()
            .find(MenuActionId::TogglePlaybackButtons.automation_id())
            .is_some_and(|node| !node.selected)
    );

    assert!(state.apply(GuiShellAction::InvokeMenuAction(
        MenuActionId::ToggleAutoplayControls,
    )));
    assert!(
        state
            .shell_widget_tree()
            .find("main-window:control:autoplay-toggle")
            .is_none()
    );
    assert!(
        state
            .shell_widget_tree()
            .find(MenuActionId::ToggleAutoplayControls.automation_id())
            .is_some_and(|node| !node.selected)
    );

    assert!(state.apply(GuiShellAction::InvokeMenuAction(
        MenuActionId::ToggleHideEmptyRooms,
    )));
    assert!(state.main_window.hide_empty_rooms);
    assert!(
        state
            .shell_widget_tree()
            .find("main-window:browser:hide-empty")
            .is_some_and(|node| node.value.as_deref() == Some("yes"))
    );
    assert!(
        state
            .shell_widget_tree()
            .find(MenuActionId::ToggleHideEmptyRooms.automation_id())
            .is_some_and(|node| node.selected)
    );
}

#[test]
fn playback_menu_and_toolbar_disable_together_while_an_operation_is_pending() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        player_path: Some("C:/Program Files/mpv/mpv.exe".to_owned()),
        ..StoredClientSettings::default()
    });
    state.main_window.playlist = vec![MainWindowPlaylistRow::inferred("episode.mkv", true)];
    state.main_window.playback.can_toggle_pause = true;
    state.main_window.playback.can_seek = true;
    state.main_window.playback.can_undo_seek = true;
    state.main_window.playback.can_set_offset = true;
    state.refresh_validation();

    let available_tree = state.shell_widget_tree();
    assert!(
        available_tree
            .find("menu.seek")
            .is_some_and(|node| node.enabled)
    );
    assert!(
        available_tree
            .find("main-window:control:seek")
            .is_some_and(|node| node.enabled)
    );

    assert!(state.apply(GuiShellAction::BeginPlaybackPause));
    let pending_tree = state.shell_widget_tree();
    for id in [
        "menu.open_media",
        "menu.seek",
        "menu.undo_seek",
        "menu.set_offset",
        "main-window:control:seek",
        "main-window:control:undo-seek",
    ] {
        assert!(
            pending_tree.find(id).is_some_and(|node| !node.enabled),
            "{id} should be disabled while a playback operation is pending"
        );
    }
    assert!(!state.apply(GuiShellAction::InvokeMenuAction(MenuActionId::Seek)));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("The selected menu action is currently disabled.")
    );
}

#[test]
fn typed_about_action_opens_the_modal_without_changing_views_or_toggling_closed() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());
    assert!(state.apply(GuiShellAction::SwitchView(GuiShellView::Room)));

    assert!(state.apply(GuiShellAction::InvokeMenuAction(MenuActionId::About)));
    assert_eq!(state.active_view, GuiShellView::Room);
    assert_eq!(state.open_modal, Some(GuiShellModal::About));

    assert!(state.apply(GuiShellAction::InvokeMenuAction(MenuActionId::About)));
    assert_eq!(state.open_modal, Some(GuiShellModal::About));
    assert!(MenuActionId::help_url().starts_with("https://"));
}

#[test]
fn desktop_target_does_not_use_the_empty_host_placeholder_as_an_address() {
    let state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        port: Some(8999),
        ..Default::default()
    });
    assert!(state.saved_session_connect_target().is_none());
}

#[test]
fn desktop_target_handles_a_port_box_cleared_by_the_user() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        host: Some("screen.example:9010".to_owned()),
        port: Some(9011),
        ..Default::default()
    });
    assert!(state.apply(GuiShellAction::EditConfigurationText {
        id: SettingId::ConnectionPort,
        value: String::new().into(),
    }));
    assert_eq!(
        state.saved_session_connect_target().unwrap().address,
        "screen.example:9010"
    );
}

#[test]
fn desktop_target_resolves_explicit_embedded_and_default_ports_in_order() {
    for (host, port, expected) in [
        ("screen.example:9010", None, "screen.example:9010"),
        ("[2001:db8::1]:9012", None, "[2001:db8::1]:9012"),
        ("screen.example:9010", Some(9011), "screen.example:9011"),
        ("screen.example", None, "screen.example:8999"),
    ] {
        let state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
            host: Some(host.to_owned()),
            port,
            ..Default::default()
        });
        assert_eq!(
            state.saved_session_connect_target().unwrap().address,
            expected
        );
    }
}

#[test]
fn desktop_target_rejects_bad_embedded_ports_before_save_or_connect() {
    for host in [
        "screen.example:65536",
        "[::1]:0",
        "screen.example:",
        "screen.example:oops",
    ] {
        let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
            port: Some(8999),
            ..Default::default()
        });
        assert!(state.apply(GuiShellAction::EditConfigurationText {
            id: SettingId::ConnectionHost,
            value: host.to_owned().into(),
        }));
        assert!(state.saved_session_connect_target().is_none(), "{host}");
        assert!(!state.commands.can_connect_saved_server);
        assert!(!state.validation.issues.is_empty());
    }
}

#[test]
fn gui_shell_app_state_selects_public_server_and_updates_config_host_port() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(vec![
            ("Primary".to_owned(), "syncplay.pl:8999".to_owned()),
            ("Backup".to_owned(), "syncplay.example:8995".to_owned()),
        ]),
        ..StoredClientSettings::default()
    });

    assert!(state.apply(GuiShellAction::SelectPublicServer(1)));
    assert!(!state.public_servers.servers[0].is_selected);
    assert!(state.public_servers.servers[1].is_selected);

    let saved = state.configuration.to_stored_settings();
    assert_eq!(saved.host.as_deref(), Some("syncplay.example"));
    assert_eq!(saved.port, Some(8995));
}

#[test]
fn gui_shell_app_state_handles_public_server_browser_event_actions() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(vec![("Primary".to_owned(), "syncplay.pl:8999".to_owned())]),
        ..StoredClientSettings::default()
    });

    assert!(state.apply(GuiShellAction::AnnouncePublicServerSelectionChanged(0)));
    assert_eq!(
        state
            .main_window
            .chat
            .last()
            .map(|row| row.message.as_str()),
        Some("Public server selected: Primary.")
    );

    assert!(state.apply(GuiShellAction::BeginSelectedPublicServerConnect));
    assert_eq!(
        state.pending_operation.as_ref().map(|pending| pending.kind),
        Some(GuiPendingOperationKind::ConnectPublicServer)
    );
    assert!(state.apply(GuiShellAction::CompleteSelectedPublicServerConnect));
    assert_eq!(state.pending_operation, None);
    assert_eq!(state.active_view, GuiShellView::Setup);

    assert!(state.apply(GuiShellAction::BeginPublicServerRefresh));
    assert_eq!(
        state.pending_operation.as_ref().map(|pending| pending.kind),
        Some(GuiPendingOperationKind::RefreshPublicServers)
    );
    assert!(
        state.apply(GuiShellAction::CompletePublicServerRefresh(vec![
            ("Refreshed".to_owned(), "syncplay.example:8995".to_owned()),
            ("Backup".to_owned(), "backup.example:8998".to_owned()),
        ]))
    );
    assert_eq!(state.pending_operation, None);
    assert_eq!(state.public_servers.servers.len(), 2);
    assert!(state.public_servers.servers[0].is_selected);
    assert_eq!(
        state.configuration.to_stored_settings().host.as_deref(),
        Some("syncplay.example")
    );

    assert!(
        state.apply(GuiShellAction::AnnounceCustomPublicServerAdded {
            label: "Custom".to_owned(),
            address: "custom.example:9000".to_owned(),
        })
    );
    assert_eq!(state.public_servers.servers.len(), 3);
    assert!(state.public_servers.servers[2].is_selected);
    assert_eq!(
        state.configuration.to_stored_settings().host.as_deref(),
        Some("custom.example")
    );
}

#[test]
fn gui_shell_app_state_rejects_invalid_public_server_browser_event_actions() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());

    assert!(!state.apply(GuiShellAction::BeginSelectedPublicServerConnect));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("Public server connect is unavailable when browser connect actions are disabled.")
    );

    assert!(!state.apply(GuiShellAction::CompletePublicServerRefresh(vec![])));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("No public server refresh is currently in progress.")
    );

    assert!(state.apply(GuiShellAction::BeginPublicServerRefresh));
    assert!(!state.apply(GuiShellAction::BeginPublicServerRefresh));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("Another GUI operation is already in progress.")
    );

    assert!(
        !state.apply(GuiShellAction::AnnounceCustomPublicServerAdded {
            label: "Broken".to_owned(),
            address: ":8999".to_owned(),
        })
    );
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("Custom public-server address is not valid.")
    );
}

#[test]
fn gui_shell_app_state_adds_edits_and_removes_public_server_rows() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());

    assert!(state.apply(GuiShellAction::BeginAddPublicServer));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditLabel(
        "Primary".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditAddress(
        "syncplay.pl:8999".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::CommitPublicServerEdit));
    assert_eq!(state.public_servers.servers.len(), 1);
    assert_eq!(state.public_servers.servers[0].label, "Primary");
    assert!(state.public_servers.servers[0].is_selected);
    assert_eq!(
        state.configuration.to_stored_settings().public_servers,
        Some(vec![("Primary".to_owned(), "syncplay.pl:8999".to_owned())])
    );
    let saved = state.configuration.to_stored_settings();
    assert_eq!(saved.host.as_deref(), Some("syncplay.pl"));
    assert_eq!(saved.port, Some(8999));

    assert!(state.apply(GuiShellAction::BeginEditSelectedPublicServer));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditLabel(
        "Primary EU".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditAddress(
        "syncplay.example:8995".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::CommitPublicServerEdit));
    assert_eq!(state.public_servers.servers[0].label, "Primary EU");
    assert_eq!(
        state.public_servers.servers[0].address,
        "syncplay.example:8995"
    );
    let saved = state.configuration.to_stored_settings();
    assert_eq!(saved.host.as_deref(), Some("syncplay.example"));
    assert_eq!(saved.port, Some(8995));

    assert!(state.apply(GuiShellAction::BeginAddPublicServer));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditLabel(
        "Secondary".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditAddress(
        "backup.example:8998".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::CancelPublicServerEdit));
    assert!(state.public_server_edit_session.is_none());
    assert_eq!(state.public_servers.servers.len(), 1);

    assert!(state.apply(GuiShellAction::RemoveSelectedPublicServer));
    assert!(state.public_servers.servers.is_empty());
    assert_eq!(
        state.configuration.to_stored_settings().public_servers,
        Some(Vec::new())
    );
}

#[test]
fn gui_shell_app_state_manually_refreshes_an_explicitly_empty_public_server_list() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(Vec::new()),
        ..StoredClientSettings::default()
    });

    assert!(state.apply(GuiShellAction::BeginPublicServerRefresh));
    assert!(
        state.apply(GuiShellAction::CompletePublicServerRefresh(vec![(
            "Manual".to_owned(),
            "manual.example:8999".to_owned(),
        )]))
    );

    assert_eq!(
        state.configuration.to_stored_settings().public_servers,
        Some(vec![(
            "Manual".to_owned(),
            "manual.example:8999".to_owned(),
        )])
    );
    assert_eq!(state.selected_public_server_index(), Some(0));
}

#[test]
fn gui_shell_app_state_preserves_explicit_empty_result_from_manual_public_server_refresh() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(vec![(
            "Cached".to_owned(),
            "cached.example:8999".to_owned(),
        )]),
        ..StoredClientSettings::default()
    });

    assert!(state.apply(GuiShellAction::BeginPublicServerRefresh));
    assert!(state.apply(GuiShellAction::CompletePublicServerRefresh(Vec::new())));

    assert_eq!(
        state.configuration.to_stored_settings().public_servers,
        Some(Vec::new())
    );
    assert!(state.public_servers.servers.is_empty());
    assert_eq!(state.selected_public_server_index(), None);
}

#[test]
fn gui_shell_app_state_remaps_public_server_edit_sessions_by_row_identity_across_configuration_runtime_snapshots()
 {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(vec![
            ("Alpha".to_owned(), "alpha.example:8999".to_owned()),
            ("Beta".to_owned(), "beta.example:8999".to_owned()),
        ]),
        ..StoredClientSettings::default()
    });

    assert!(state.apply(GuiShellAction::SelectPublicServer(1)));
    assert!(state.apply(GuiShellAction::BeginEditSelectedPublicServer));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditLabel(
        "Beta Edited".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::SelectPublicServer(0)));

    let mut draft = state.configuration.to_stored_settings();
    draft.public_servers = Some(vec![
        ("Inserted".to_owned(), "inserted.example:8999".to_owned()),
        ("Alpha".to_owned(), "alpha.example:8999".to_owned()),
        ("Beta".to_owned(), "beta.example:8999".to_owned()),
    ]);
    let saved = state.saved_configuration.clone();

    assert!(
        state.apply(GuiShellAction::ApplyGuiConfigurationRuntimeSnapshot(
            GuiConfigurationRuntimeSnapshot {
                draft_settings: draft,
                saved_settings: saved,
            }
        ))
    );

    assert_eq!(
        state
            .public_server_edit_session
            .as_ref()
            .map(|session| session.editing_index),
        Some(Some(2))
    );
    assert_eq!(
        state
            .public_server_edit_session
            .as_ref()
            .map(|session| session.label_buffer.as_str()),
        Some("Beta Edited")
    );
    assert_eq!(state.selected_public_server_index(), Some(2));
    assert!(state.public_servers.servers[2].is_selected);
}

#[test]
fn gui_shell_app_state_clears_public_server_edit_sessions_when_the_edited_row_disappears() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(vec![
            ("Alpha".to_owned(), "alpha.example:8999".to_owned()),
            ("Beta".to_owned(), "beta.example:8999".to_owned()),
        ]),
        ..StoredClientSettings::default()
    });

    assert!(state.apply(GuiShellAction::SelectPublicServer(1)));
    assert!(state.apply(GuiShellAction::BeginEditSelectedPublicServer));

    let mut draft = state.configuration.to_stored_settings();
    draft.public_servers = Some(vec![("Alpha".to_owned(), "alpha.example:8999".to_owned())]);
    let saved = state.saved_configuration.clone();

    assert!(
        state.apply(GuiShellAction::ApplyGuiConfigurationRuntimeSnapshot(
            GuiConfigurationRuntimeSnapshot {
                draft_settings: draft,
                saved_settings: saved,
            }
        ))
    );

    assert!(state.public_server_edit_session.is_none());
}

#[test]
fn gui_shell_app_state_keeps_public_server_selection_on_the_active_edit_row() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(vec![
            ("Alpha".to_owned(), "alpha.example:8999".to_owned()),
            ("Beta".to_owned(), "beta.example:8999".to_owned()),
        ]),
        ..StoredClientSettings::default()
    });

    assert!(state.apply(GuiShellAction::SelectPublicServer(1)));
    assert!(state.apply(GuiShellAction::BeginEditSelectedPublicServer));
    assert!(state.apply(GuiShellAction::SelectPublicServer(0)));

    assert_eq!(state.selected_public_server_index(), Some(1));
    assert!(state.public_servers.servers[1].is_selected);
    assert!(
        state
            .public_server_edit_session
            .as_ref()
            .is_some_and(|session| session.editing_index == Some(1))
    );
}

#[test]
fn public_server_port_error_keeps_the_edit_and_the_previous_target() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        public_servers: Some(vec![(
            "Primary".to_owned(),
            "primary.example:9010".to_owned(),
        )]),
        ..Default::default()
    });
    assert!(state.apply(GuiShellAction::SelectPublicServer(0)));
    let original = state.configuration.to_stored_settings();
    assert!(state.apply(GuiShellAction::BeginEditSelectedPublicServer));
    for address in [
        "media.example:bad",
        "[::1]:65536",
        "media.example:0",
        "media.example:",
    ] {
        assert!(state.apply(GuiShellAction::UpdatePublicServerEditAddress(
            address.into()
        )));
        assert!(
            !state.apply(GuiShellAction::CommitPublicServerEdit),
            "{address}"
        );
        assert_eq!(
            state
                .public_server_edit_session
                .as_ref()
                .unwrap()
                .address_buffer,
            address
        );
        assert_eq!(state.configuration.to_stored_settings(), original);
    }
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditAddress(
        "[::1]:9000".into()
    )));
    assert!(state.apply(GuiShellAction::CommitPublicServerEdit));
    assert_eq!(state.configuration.to_stored_settings().port, Some(9000));
}

#[test]
fn public_server_port_error_cannot_replace_a_working_refresh_target() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());
    assert!(state.apply(GuiShellAction::BeginPublicServerRefresh));
    assert!(
        state.apply(GuiShellAction::CompletePublicServerRefresh(vec![
            ("Broken".into(), "bad.example:65536".into()),
            ("Good".into(), "good.example:9020".into()),
            ("Default".into(), "default.example".into()),
        ]))
    );
    let saved = state.configuration.to_stored_settings();
    assert_eq!(saved.host.as_deref(), Some("good.example"));
    assert_eq!(saved.port, Some(9020));
    assert_eq!(state.public_servers.servers.len(), 2);
}

#[test]
fn public_server_port_error_in_a_saved_row_allows_repair_without_changing_the_host() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings {
        host: Some("primary.example".into()),
        port: Some(9010),
        public_servers: Some(vec![
            ("Primary".into(), "primary.example:9010".into()),
            ("Needs repair".into(), "other.example:99999".into()),
        ]),
        ..Default::default()
    });
    assert!(!state.apply(GuiShellAction::SelectPublicServer(1)));
    assert_eq!(
        state.configuration.to_stored_settings().host.as_deref(),
        Some("primary.example")
    );
    assert!(!state.apply(GuiShellAction::BeginSelectedPublicServerConnect));
    assert!(state.apply(GuiShellAction::BeginEditSelectedPublicServer));
    assert_eq!(
        state.public_server_edit_session.unwrap().address_buffer,
        "other.example:99999"
    );
}

#[test]
fn public_server_port_error_rejects_custom_additions() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());
    assert!(
        !state.apply(GuiShellAction::AnnounceCustomPublicServerAdded {
            label: "Bad".into(),
            address: "bad.example:65536".into(),
        })
    );
    assert!(state.public_servers.servers.is_empty());
}

#[test]
fn gui_shell_app_state_rejects_invalid_public_server_edit_sessions() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());

    assert!(!state.apply(GuiShellAction::BeginEditSelectedPublicServer));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("No public server is currently selected.")
    );

    assert!(!state.apply(GuiShellAction::CommitPublicServerEdit));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("No public-server edit session is currently active.")
    );

    assert!(state.apply(GuiShellAction::BeginAddPublicServer));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditLabel(
        "Broken".to_owned(),
    )));
    assert!(state.apply(GuiShellAction::UpdatePublicServerEditAddress(
        ":8999".to_owned(),
    )));
    assert!(!state.apply(GuiShellAction::CommitPublicServerEdit));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("Public-server address is not valid.")
    );
}

#[test]
fn gui_shell_app_state_tracks_transient_notification_queue() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());

    for (level, message) in [
        (GuiTransientNotificationLevel::Info, "one"),
        (GuiTransientNotificationLevel::Success, "two"),
        (GuiTransientNotificationLevel::Warning, "three"),
        (GuiTransientNotificationLevel::Error, "four"),
        (GuiTransientNotificationLevel::Info, "five"),
        (GuiTransientNotificationLevel::Success, "six"),
    ] {
        assert!(state.apply(GuiShellAction::PushTransientNotification {
            level,
            message: message.to_owned(),
        }));
    }

    assert_eq!(state.notifications.len(), 5);
    assert_eq!(state.notifications[0].message, "two");
    assert_eq!(state.notifications[4].message, "six");

    let rendered = state.render_lines().join("\n");
    assert!(rendered.contains("[Notifications] count=5"));
    assert!(rendered.contains("- success: two"));
    assert!(rendered.contains("- success: six"));

    assert!(state.apply(GuiShellAction::DismissTransientNotification(1)));
    assert_eq!(state.notifications.len(), 4);
    assert!(state.apply(GuiShellAction::ClearTransientNotifications));
    assert!(state.notifications.is_empty());
    assert!(!state.apply(GuiShellAction::ClearTransientNotifications));
}

#[test]
fn gui_shell_app_state_rejects_invalid_transient_notification_actions() {
    let mut state = SorotteGuiShellAppState::from_stored_settings(&StoredClientSettings::default());

    assert!(!state.apply(GuiShellAction::PushTransientNotification {
        level: GuiTransientNotificationLevel::Info,
        message: "   ".to_owned(),
    }));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("Transient notification messages must be non-empty.")
    );

    assert!(!state.apply(GuiShellAction::DismissTransientNotification(0)));
    assert_eq!(
        state.validation.last_action_error.as_deref(),
        Some("No transient notification exists at the requested index.")
    );
}
