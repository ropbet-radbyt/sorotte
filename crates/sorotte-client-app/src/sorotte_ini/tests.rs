use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::paths::write_sorotte_ini_contents_atomically_with_injected_pre_commit;
use super::{
    clear_sorotte_ini_stored_client_settings_at_path,
    load_sorotte_ini_stored_client_settings_from_path, parse_sorotte_ini_stored_client_settings,
    update_sorotte_ini_stored_client_settings_at_path, upsert_sorotte_ini_stored_client_settings,
    upsert_sorotte_ini_stored_client_settings_at_path,
    upsert_sorotte_ini_stored_client_settings_clearing_plex_identity,
};
use crate::stored_settings::{AutoplayThresholdOverride, StoredClientSettings};

fn unique_temp_sorotte_ini_path(label: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time should be after unix epoch")
        .as_nanos();
    std::env::temp_dir()
        .join(format!("sorotte-client-app-{label}-{unique}"))
        .join("sorotte.ini")
}

#[test]
fn parse_sorotte_ini_stored_client_settings_normalizes_and_reads_known_sections() {
    let settings = parse_sorotte_ini_stored_client_settings(
        "[general]\n\
         language = PT-br\n\
         updateChannel = DEV\n\
         [server_data]\n\
         port = 8999\n\
         [client_settings]\n\
         autoplayMinUsers = 3\n\
         [plex]\n\
         syncEnabled = yes\n\
         streamingEnabled = true\n\
         userToken = user-token\n\
         selectedServerId = machine-id\n\
         selectedServerUrl = http://plex.local:32400\n\
         selectedServerToken = server-token\n\
         [plugins]\n\
         streamSupportEnabled = false\n\
         mediaMatchingEnabled = yes\n\
         plexEnabled = no\n\
         [gui]\n\
         chatInputRelativeFontSize = 2\n",
    );

    assert_eq!(settings.language.as_deref(), Some("pt_BR"));
    assert_eq!(settings.update_channel.as_deref(), Some("dev"));
    assert_eq!(settings.port, Some(8999));
    assert_eq!(
        settings.autoplay_min_users,
        Some(AutoplayThresholdOverride::Set(3))
    );
    assert_eq!(settings.plex_sync_enabled, Some(true));
    assert_eq!(settings.plex_streaming_enabled, Some(true));
    assert_eq!(
        settings
            .plex_user_token
            .as_ref()
            .map(|token| token.expose_secret()),
        Some("user-token")
    );
    assert_eq!(
        settings.plex_selected_server_id.as_deref(),
        Some("machine-id")
    );
    assert_eq!(
        settings.plex_selected_server_url.as_deref(),
        Some("http://plex.local:32400")
    );
    assert_eq!(
        settings
            .plex_selected_server_token
            .as_ref()
            .map(|token| token.expose_secret()),
        Some("server-token")
    );
    assert_eq!(settings.stream_support_plugin_enabled, Some(false));
    assert_eq!(settings.media_matching_plugin_enabled, Some(true));
    assert_eq!(settings.plex_plugin_enabled, Some(false));
    assert_eq!(settings.chat_input_relative_font_size, Some(2));
}

#[test]
fn parse_sorotte_ini_stored_client_settings_leaves_missing_plugin_gates_unset() {
    let settings = parse_sorotte_ini_stored_client_settings("[client_settings]\nname = alice\n");

    assert_eq!(settings.stream_support_plugin_enabled, None);
    assert_eq!(settings.media_matching_plugin_enabled, None);
    assert_eq!(settings.plex_plugin_enabled, None);
    assert_eq!(settings.casting_plugin_enabled, None);
    let disabled = parse_sorotte_ini_stored_client_settings("[plugins]\ncastingEnabled = false\n");
    assert_eq!(disabled.casting_plugin_enabled, Some(false));
}

#[test]
fn streaming_controls_roundtrip_through_sorotte_ini() {
    let settings = StoredClientSettings {
        streaming_quality_preset: Some("720p".to_owned()),
        streaming_custom_format: Some("bestvideo[height<=1080]+bestaudio/best".to_owned()),
        streaming_buffer_target_seconds: Some(8.0),
        streaming_read_ahead_seconds: Some(45.0),
        streaming_memory_cache_mebibytes: Some(256),
        streaming_disk_cache_enabled: Some(true),
        streaming_recovery_policy: Some("balanced".to_owned()),
        streaming_max_catchup_rate: Some(1.06),
        streaming_hard_seek_threshold_seconds: Some(9.0),
        streaming_max_hard_seeks_per_episode: Some(1),
        streaming_stability_interval_seconds: Some(4.0),
        streaming_recovery_retry_budget: Some(2),
        streaming_recovery_cooldown_seconds: Some(12.0),
        streaming_room_buffering_policy: Some("quorum".to_owned()),
        streaming_room_quorum_percent: Some(80.0),
        streaming_room_max_pause_seconds: Some(25.0),
        streaming_start_policy: Some("wait-all".to_owned()),
        streaming_start_quorum_percent: Some(90.0),
        streaming_start_timeout_seconds: Some(20.0),
        streaming_start_timeout_action: Some("remain-paused".to_owned()),
        streaming_quality_downgrade_suggestions: Some(true),
        ..StoredClientSettings::default()
    };

    let rendered = upsert_sorotte_ini_stored_client_settings("", &settings);
    let reparsed = parse_sorotte_ini_stored_client_settings(&rendered);

    assert_eq!(reparsed.streaming_quality_preset.as_deref(), Some("720p"));
    assert_eq!(reparsed.streaming_buffer_target_seconds, Some(8.0));
    assert_eq!(reparsed.streaming_memory_cache_mebibytes, Some(256));
    assert_eq!(reparsed.streaming_disk_cache_enabled, Some(true));
    assert_eq!(
        reparsed.streaming_room_buffering_policy.as_deref(),
        Some("quorum")
    );
    assert_eq!(reparsed.streaming_start_policy.as_deref(), Some("wait-all"));
    assert_eq!(
        reparsed.streaming_start_timeout_action.as_deref(),
        Some("remain-paused")
    );
    assert_eq!(reparsed.streaming_quality_downgrade_suggestions, Some(true));
    assert_eq!(reparsed, settings);
}

#[test]
fn imported_lists_keep_windows_path_separators() {
    let settings = parse_sorotte_ini_stored_client_settings(
        r#"[client_settings]
mediaSearchDirectories = ['D:\Movies', "E:\Anime\Season 1"]
"#,
    );
    assert_eq!(
        settings.media_search_directories,
        Some(vec![
            r"D:\Movies".to_owned(),
            r"E:\Anime\Season 1".to_owned()
        ])
    );
}

#[test]
fn imported_player_arguments_keep_windows_paths_and_decode_escaped_newlines() {
    let settings = parse_sorotte_ini_stored_client_settings(
        r"[client_settings]
perPlayerArguments = {'C:\Players\mpv.exe': ['--script=D:\Scripts\clock.lua', '--osd-msg1=Line 1\nLine 2']}",
    );
    let saved = upsert_sorotte_ini_stored_client_settings("", &settings);
    let reloaded = parse_sorotte_ini_stored_client_settings(&saved);
    assert_eq!(reloaded.per_player_arguments, settings.per_player_arguments);
    assert_eq!(
        settings.per_player_arguments.unwrap()[r"C:\Players\mpv.exe"],
        [
            r"--script=D:\Scripts\clock.lua",
            "--osd-msg1=Line 1\nLine 2"
        ]
    );
}

#[test]
fn parse_sorotte_ini_stored_client_settings_filters_blank_media_search_directories() {
    let settings = parse_sorotte_ini_stored_client_settings(
        "[client_settings]\n\
         mediaSearchDirectories = ['Z:/Anime/Seasonal', '', ' Z:/Anime/Temp ', '', 'Z:/Anime/Anime Shows', '']\n",
    );

    assert_eq!(
        settings.media_search_directories,
        Some(vec![
            "Z:/Anime/Seasonal".to_owned(),
            "Z:/Anime/Temp".to_owned(),
            "Z:/Anime/Anime Shows".to_owned(),
        ])
    );
}

#[test]
fn parse_sorotte_ini_stored_client_settings_reads_media_match_settings() {
    let settings = parse_sorotte_ini_stored_client_settings(
        "[client_settings]\n\
         mediaMatchFingerprintingEnabled = True\n\
         mediaMatchBackgroundWarmupEnabled = False\n\
         mediaMatchWireSharingEnabled = False\n\
         mediaMatchRuntimeToleranceEnabled = False\n\
         mediaMatchAutoplayPolicy = AllowStrongSameMedia\n",
    );

    assert_eq!(settings.media_match_fingerprinting_enabled, Some(true));
    assert_eq!(settings.media_match_background_warmup_enabled, Some(false));
    assert_eq!(settings.media_match_wire_sharing_enabled, Some(false));
    assert_eq!(settings.media_match_runtime_tolerance_enabled, Some(false));
    assert_eq!(
        settings.media_match_autoplay_policy.as_deref(),
        Some("AllowStrongSameMedia")
    );
}

#[test]
fn upsert_sorotte_ini_stored_client_settings_preserves_existing_entries() {
    let updated = upsert_sorotte_ini_stored_client_settings(
        "[misc]\nfoo = bar\n[client_settings]\nname = old\n",
        &StoredClientSettings {
            username: Some("alice".to_owned()),
            update_channel: Some("dev".to_owned()),
            ..StoredClientSettings::default()
        },
    );

    assert!(updated.contains("[misc]\nfoo = bar\n"));
    assert!(updated.contains("[client_settings]\nname = alice\n"));
    assert!(updated.contains("updateChannel = dev\n"));
}

#[test]
fn upsert_sorotte_ini_stored_client_settings_writes_media_match_settings() {
    let updated = upsert_sorotte_ini_stored_client_settings(
        "",
        &StoredClientSettings {
            media_match_fingerprinting_enabled: Some(true),
            media_match_background_warmup_enabled: Some(false),
            media_match_wire_sharing_enabled: Some(false),
            media_match_runtime_tolerance_enabled: Some(false),
            media_match_autoplay_policy: Some("AllowStrongSameMedia".to_owned()),
            ..StoredClientSettings::default()
        },
    );

    assert!(updated.contains("[client_settings]\n"));
    assert!(updated.contains("mediaMatchFingerprintingEnabled = True\n"));
    assert!(updated.contains("mediaMatchBackgroundWarmupEnabled = False\n"));
    assert!(updated.contains("mediaMatchWireSharingEnabled = False\n"));
    assert!(updated.contains("mediaMatchRuntimeToleranceEnabled = False\n"));
    assert!(updated.contains("mediaMatchAutoplayPolicy = AllowStrongSameMedia\n"));
}

#[test]
fn upsert_sorotte_ini_stored_client_settings_writes_plugin_enablement() {
    let updated = upsert_sorotte_ini_stored_client_settings(
        "",
        &StoredClientSettings {
            stream_support_plugin_enabled: Some(false),
            media_matching_plugin_enabled: Some(false),
            plex_plugin_enabled: Some(true),
            ..StoredClientSettings::default()
        },
    );

    assert!(updated.contains("[plugins]\n"));
    assert!(updated.contains("streamSupportEnabled = False\n"));
    assert!(updated.contains("mediaMatchingEnabled = False\n"));
    assert!(updated.contains("plexEnabled = True\n"));
}

#[test]
fn upsert_sorotte_ini_disabling_plugins_preserves_existing_plugin_data() {
    let updated = upsert_sorotte_ini_stored_client_settings(
        "[plugins]\n\
         streamSupportEnabled = True\n\
         mediaMatchingEnabled = True\n\
         plexEnabled = True\n\
         [client_settings]\n\
         mediaMatchFingerprintingEnabled = True\n\
         mediaMatchBackgroundWarmupEnabled = True\n\
         [plex]\n\
         syncEnabled = True\n\
         streamingEnabled = True\n\
         userToken = old-user-token\n\
         selectedServerId = old-machine\n\
         selectedServerUrl = http://old-plex.local:32400\n\
         selectedServerToken = old-server-token\n",
        &StoredClientSettings {
            stream_support_plugin_enabled: Some(false),
            media_matching_plugin_enabled: Some(false),
            plex_plugin_enabled: Some(false),
            ..StoredClientSettings::default()
        },
    );

    assert!(updated.contains("streamSupportEnabled = False\n"));
    assert!(updated.contains("mediaMatchingEnabled = False\n"));
    assert!(updated.contains("plexEnabled = False\n"));
    assert!(updated.contains("mediaMatchFingerprintingEnabled = True\n"));
    assert!(updated.contains("mediaMatchBackgroundWarmupEnabled = True\n"));
    assert!(updated.contains("syncEnabled = True\n"));
    assert!(updated.contains("streamingEnabled = True\n"));
    assert!(updated.contains("userToken = old-user-token\n"));
    assert!(updated.contains("selectedServerId = old-machine\n"));
    assert!(updated.contains("selectedServerUrl = http://old-plex.local:32400\n"));
    assert!(updated.contains("selectedServerToken = old-server-token\n"));
}

#[test]
fn upsert_sorotte_ini_stored_client_settings_writes_plex_settings() {
    let updated = upsert_sorotte_ini_stored_client_settings(
        "",
        &StoredClientSettings {
            plex_sync_enabled: Some(true),
            plex_streaming_enabled: Some(true),
            plex_user_token: Some("user-token".into()),
            plex_selected_server_id: Some("machine-id".to_owned()),
            plex_selected_server_url: Some("http://plex.local:32400".to_owned()),
            plex_selected_server_token: Some("server-token".into()),
            ..StoredClientSettings::default()
        },
    );

    assert!(updated.contains("[plex]\n"));
    assert!(updated.contains("syncEnabled = True\n"));
    assert!(updated.contains("streamingEnabled = True\n"));
    assert!(updated.contains("userToken = user-token\n"));
    assert!(updated.contains("selectedServerId = machine-id\n"));
    assert!(updated.contains("selectedServerUrl = http://plex.local:32400\n"));
    assert!(updated.contains("selectedServerToken = server-token\n"));
}

#[test]
fn upsert_sorotte_ini_preserves_plex_identity_when_only_disabling_sync() {
    let updated = upsert_sorotte_ini_stored_client_settings(
        "[plex]\n\
         syncEnabled = True\n\
         userToken = old-user-token\n\
         selectedServerId = old-machine\n\
         selectedServerUrl = http://old-plex.local:32400\n\
         selectedServerToken = old-server-token\n\
         [PLEX]\n\
         userToken = duplicate-user-token\n\
         selectedServerId = duplicate-machine\n\
         selectedServerUrl = http://duplicate-plex.local:32400\n\
         selectedServerToken = duplicate-server-token\n",
        &StoredClientSettings {
            plex_sync_enabled: Some(false),
            ..StoredClientSettings::default()
        },
    );

    assert!(updated.contains("[plex]\n"));
    assert!(updated.contains("syncEnabled = False\n"));
    assert!(updated.contains("userToken = old-user-token\n"));
    assert!(updated.contains("selectedServerId = old-machine\n"));
    assert!(updated.contains("selectedServerUrl = http://old-plex.local:32400\n"));
    assert!(updated.contains("selectedServerToken = old-server-token\n"));
}

#[test]
fn upsert_sorotte_ini_stored_client_settings_clearing_plex_identity_removes_credentials() {
    let updated = upsert_sorotte_ini_stored_client_settings_clearing_plex_identity(
        "[plex]\n\
         syncEnabled = True\n\
         userToken = old-user-token\n\
         selectedServerId = old-machine\n\
         selectedServerUrl = http://old-plex.local:32400\n\
         selectedServerToken = old-server-token\n",
        &StoredClientSettings {
            plex_sync_enabled: Some(false),
            ..StoredClientSettings::default()
        },
    );

    assert!(updated.contains("[plex]\n"));
    assert!(updated.contains("syncEnabled = False\n"));
    assert!(!updated.contains("old-user-token"));
    assert!(!updated.contains("old-machine"));
    assert!(!updated.contains("old-plex.local"));
    assert!(!updated.contains("old-server-token"));
    assert!(!updated.contains("duplicate-user-token"));
    assert!(!updated.contains("duplicate-machine"));
    assert!(!updated.contains("duplicate-plex.local"));
    assert!(!updated.contains("duplicate-server-token"));

    let parsed = parse_sorotte_ini_stored_client_settings(&updated);
    assert_eq!(parsed.plex_user_token, None);
    assert_eq!(parsed.plex_selected_server_id, None);
    assert_eq!(parsed.plex_selected_server_url, None);
    assert_eq!(parsed.plex_selected_server_token, None);
}

#[test]
fn stored_settings_debug_redacts_plex_tokens() {
    let settings = StoredClientSettings {
        plex_user_token: Some("secret-user-token".into()),
        plex_selected_server_token: Some("secret-server-token".into()),
        ..StoredClientSettings::default()
    };

    let rendered = format!("{settings:?}");

    assert!(rendered.contains("<redacted>"));
    assert!(!rendered.contains("secret-user-token"));
    assert!(!rendered.contains("secret-server-token"));
}

#[test]
fn scalar_control_characters_roundtrip_without_injecting_ini_lines() {
    let malicious = "safe\n[general]\ncheckForUpdatesAutomatically = False\r\n\0tail";
    let settings = StoredClientSettings {
        host: Some(malicious.to_owned()),
        server_password: Some(malicious.into()),
        username: Some(malicious.to_owned()),
        room: Some(malicious.to_owned()),
        plex_user_token: Some(malicious.into()),
        ..StoredClientSettings::default()
    };

    let rendered = upsert_sorotte_ini_stored_client_settings("", &settings);
    assert!(
        rendered.lines().all(|line| line.trim() != "[general]"),
        "untrusted scalar text must not create a physical INI section header"
    );
    assert!(!rendered.contains("\ncheckForUpdatesAutomatically = False\n"));
    assert!(rendered.contains("%{A}"));
    assert!(rendered.contains("%{D}"));
    assert!(rendered.contains("%{0}"));

    let reparsed = parse_sorotte_ini_stored_client_settings(&rendered);
    assert_eq!(reparsed.host.as_deref(), Some(malicious));
    assert_eq!(
        reparsed
            .server_password
            .as_ref()
            .map(|password| password.expose_secret()),
        Some(malicious)
    );
    assert_eq!(reparsed.username.as_deref(), Some(malicious));
    assert_eq!(reparsed.room.as_deref(), Some(malicious));
    assert_eq!(
        reparsed
            .plex_user_token
            .as_ref()
            .map(|token| token.expose_secret()),
        Some(malicious)
    );
}

#[test]
fn explicit_tls_policy_roundtrips_through_server_data() {
    let settings = StoredClientSettings {
        tls_policy: Some("RequireTls".to_owned()),
        ..StoredClientSettings::default()
    };

    let rendered = upsert_sorotte_ini_stored_client_settings("", &settings);
    assert!(rendered.contains("[server_data]\n"));
    assert!(rendered.contains("tlsPolicy = RequireTls\n"));
    assert_eq!(
        parse_sorotte_ini_stored_client_settings(&rendered)
            .tls_policy
            .as_deref(),
        Some("RequireTls")
    );
}

#[cfg(unix)]
#[test]
fn atomic_settings_writes_enforce_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let path = unique_temp_sorotte_ini_path("owner-only-mode");
    let parent = path.parent().expect("sorotte.ini path should have parent");
    std::fs::create_dir_all(parent).expect("temp test directory should be created");
    std::fs::write(&path, "old").expect("initial settings should write");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
        .expect("fixture permissions should be configurable");

    super::paths::write_sorotte_ini_contents_atomically_with_injected_pre_write(
        &path,
        b"secret",
        |file, temp| {
            assert_eq!(
                file.metadata()?.len(),
                0,
                "inspect Unix permissions before secret bytes"
            );
            assert_eq!(
                std::fs::metadata(temp)?.permissions().mode() & 0o777,
                0o600,
                "secret-bearing temporary file must never be group/world readable"
            );
            Ok(())
        },
    )
    .expect("atomic settings write should succeed");

    assert_eq!(
        std::fs::metadata(&path)
            .expect("destination metadata should be readable")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    std::fs::remove_dir_all(parent).expect("temp test directory should be removable");
}

#[test]
fn path_helpers_roundtrip_settings_file_contents() {
    let path = unique_temp_sorotte_ini_path("roundtrip");
    let settings = StoredClientSettings {
        username: Some("alice".to_owned()),
        room: Some("lobby".to_owned()),
        ..StoredClientSettings::default()
    };

    upsert_sorotte_ini_stored_client_settings_at_path(&path, &settings)
        .expect("settings should write");
    let loaded = load_sorotte_ini_stored_client_settings_from_path(&path)
        .expect("settings should load")
        .expect("settings file should exist");

    assert_eq!(loaded.username.as_deref(), Some("alice"));
    assert_eq!(loaded.room.as_deref(), Some("lobby"));

    std::fs::remove_dir_all(path.parent().expect("sorotte.ini path should have parent"))
        .expect("temp test directory should be removable");
}

#[test]
fn path_helper_atomically_replaces_existing_contents_without_temporary_files() {
    let path = unique_temp_sorotte_ini_path("atomic-replace");
    let parent = path.parent().expect("sorotte.ini path should have parent");
    std::fs::create_dir_all(parent).expect("temp test directory should be created");
    std::fs::write(
        &path,
        "[misc]\nkeep = yes\n[client_settings]\nname = before\n",
    )
    .expect("initial settings should write");

    upsert_sorotte_ini_stored_client_settings_at_path(
        &path,
        &StoredClientSettings {
            username: Some("after".to_owned()),
            ..StoredClientSettings::default()
        },
    )
    .expect("settings replacement should succeed");

    let contents = std::fs::read_to_string(&path).expect("replacement should be readable");
    assert!(contents.contains("[misc]\nkeep = yes\n"));
    assert!(contents.contains("[client_settings]\nname = after\n"));
    assert_eq!(
        std::fs::read_dir(parent)
            .expect("temp test directory should be readable")
            .count(),
        2,
        "successful replacement should not leave a temporary file"
    );

    std::fs::remove_dir_all(parent).expect("temp test directory should be removable");
}

#[test]
fn injected_pre_commit_failure_preserves_original_and_cleans_temporary_file() {
    let path = unique_temp_sorotte_ini_path("atomic-pre-commit-failure");
    let parent = path.parent().expect("sorotte.ini path should have parent");
    let original = "[client_settings]\nname = before\n";
    std::fs::create_dir_all(parent).expect("temp test directory should be created");
    std::fs::write(&path, original).expect("initial settings should write");

    let error = write_sorotte_ini_contents_atomically_with_injected_pre_commit(
        &path,
        b"[client_settings]\nname = after\n",
        |_| Err(std::io::Error::other("injected pre-commit failure")),
    )
    .expect_err("injected failure should stop replacement");

    assert!(error.to_string().contains("injected pre-commit failure"));
    assert_eq!(
        std::fs::read_to_string(&path).expect("original settings should remain readable"),
        original
    );
    assert_eq!(
        std::fs::read_dir(parent)
            .expect("temp test directory should be readable")
            .count(),
        1,
        "failed replacement should clean its temporary file"
    );

    std::fs::remove_dir_all(parent).expect("temp test directory should be removable");
}

#[test]
fn load_sorotte_ini_stored_client_settings_from_path_returns_none_for_missing_file() {
    let path = unique_temp_sorotte_ini_path("missing");

    let loaded = load_sorotte_ini_stored_client_settings_from_path(&path)
        .expect("missing path should not error");

    assert_eq!(loaded, None);
}

#[test]
fn update_helper_loads_mutates_and_rewrites_existing_settings() {
    let path = unique_temp_sorotte_ini_path("update");
    upsert_sorotte_ini_stored_client_settings_at_path(
        &path,
        &StoredClientSettings {
            username: Some("alice".to_owned()),
            ..StoredClientSettings::default()
        },
    )
    .expect("initial settings should write");

    update_sorotte_ini_stored_client_settings_at_path(&path, |settings| {
        settings.room = Some("lobby".to_owned());
    })
    .expect("settings should update");
    let loaded = load_sorotte_ini_stored_client_settings_from_path(&path)
        .expect("settings should load")
        .expect("settings file should exist");

    assert_eq!(loaded.username.as_deref(), Some("alice"));
    assert_eq!(loaded.room.as_deref(), Some("lobby"));

    std::fs::remove_dir_all(path.parent().expect("sorotte.ini path should have parent"))
        .expect("temp test directory should be removable");
}

#[test]
fn clear_helper_removes_existing_settings_file() {
    let path = unique_temp_sorotte_ini_path("clear");
    upsert_sorotte_ini_stored_client_settings_at_path(
        &path,
        &StoredClientSettings {
            username: Some("alice".to_owned()),
            ..StoredClientSettings::default()
        },
    )
    .expect("initial settings should write");

    let cleared =
        clear_sorotte_ini_stored_client_settings_at_path(&path).expect("clear should succeed");

    assert!(cleared);
    assert!(!path.exists());

    std::fs::remove_dir_all(path.parent().expect("sorotte.ini path should have parent"))
        .expect("temp test directory should be removable");
}
