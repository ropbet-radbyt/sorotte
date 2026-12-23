use super::*;

fn startup_search_fixture(folders: &[&str], query: &str) -> (Option<String>, Vec<String>) {
    let root = std::env::temp_dir().join(format!(
        "sorotte-startup-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    for folder in folders {
        let directory = root.join(folder);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("Épisode.MKV"), b"clip").unwrap();
    }
    let resolution = resolve_startup_file_with_media_search_fallback(
        Some(query),
        Some(&StoredClientSettings {
            media_search_directories: Some(vec![root.to_string_lossy().into_owned()]),
            ..Default::default()
        }),
    );
    let hit = resolution
        .file
        .as_deref()
        .and_then(|file| std::path::Path::new(file).strip_prefix(&root).ok())
        .map(|file| file.parent().unwrap().to_string_lossy().into_owned());
    std::fs::remove_dir_all(&root).unwrap();
    (hit, resolution.warning_lines)
}

#[test]
fn cli_startup_search_recognizes_a_case_variant_inside_a_subfolder() {
    let (hit, _) = startup_search_fixture(&["Season"], "épisode.mkv");
    assert_eq!(hit.as_deref(), Some("Season"));
}

#[test]
fn cli_startup_search_prefers_a_nearer_copy_in_either_directory_order() {
    for (near, deep) in [("A", "B/Archive"), ("B", "A/Archive")] {
        let (hit, _) = startup_search_fixture(&[near, deep], "Épisode.MKV");
        assert_eq!(hit.as_deref(), Some(near));
    }
}

#[test]
fn cli_startup_search_does_not_pick_an_arbitrary_episode_from_two_seasons() {
    let (hit, warnings) = startup_search_fixture(&["Season1", "Season2"], "Épisode.MKV");
    assert_eq!(hit, None);
    assert!(warnings.iter().any(|line| line.contains("ambiguous")));
}

#[test]
fn resolve_startup_file_with_media_search_fallback_resolves_recursive_media_match() {
    let unique_suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time should be after epoch")
        .as_nanos();
    let temp_root = std::env::temp_dir().join(format!(
        "sorotte-cli-media-search-recursive-{unique_suffix}"
    ));
    let nested_dir = temp_root.join("Season1");
    std::fs::create_dir_all(&nested_dir).expect("nested media dir should be created");
    let media_file = nested_dir.join("episode1.mkv");
    std::fs::write(&media_file, b"").expect("media file should be created");

    let resolution = resolve_startup_file_with_media_search_fallback(
        Some("episode1.mkv"),
        Some(&StoredClientSettings {
            media_search_directories: Some(vec![temp_root.to_string_lossy().into_owned()]),
            ..StoredClientSettings::default()
        }),
    );

    assert_eq!(
        resolution.file.as_deref(),
        Some(media_file.to_string_lossy().as_ref())
    );
    assert!(
        resolution.warning_lines.is_empty(),
        "successful recursive startup-file resolution should not emit warnings: {:?}",
        resolution.warning_lines
    );

    let _ = std::fs::remove_dir_all(&temp_root);
}

#[test]
fn resolve_startup_file_with_media_search_fallback_respects_folder_search_timeout_zero() {
    let unique_suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time should be after epoch")
        .as_nanos();
    let temp_root =
        std::env::temp_dir().join(format!("sorotte-cli-media-search-timeout-{unique_suffix}"));
    let nested_dir = temp_root.join("Season1");
    std::fs::create_dir_all(&nested_dir).expect("nested media dir should be created");
    let media_file = nested_dir.join("episode1.mkv");
    std::fs::write(&media_file, b"").expect("media file should be created");

    let resolution = resolve_startup_file_with_media_search_fallback(
        Some("episode1.mkv"),
        Some(&StoredClientSettings {
            media_search_directories: Some(vec![temp_root.to_string_lossy().into_owned()]),
            folder_search_timeout_seconds: Some(0.0),
            ..StoredClientSettings::default()
        }),
    );

    assert_eq!(resolution.file.as_deref(), Some("episode1.mkv"));
    assert!(
        resolution
            .warning_lines
            .iter()
            .any(|line| line.contains("folderSearchTimeout is 0")),
        "expected deterministic timeout warning, got {:?}",
        resolution.warning_lines
    );

    let _ = std::fs::remove_dir_all(&temp_root);
}

#[test]
fn apply_stored_media_search_startup_file_fallback_if_missing_updates_startup_file() {
    let unique_suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time should be after epoch")
        .as_nanos();
    let temp_root =
        std::env::temp_dir().join(format!("sorotte-cli-media-search-apply-{unique_suffix}"));
    let nested_dir = temp_root.join("Season1");
    std::fs::create_dir_all(&nested_dir).expect("nested media dir should be created");
    let media_file = nested_dir.join("episode1.mkv");
    std::fs::write(&media_file, b"").expect("media file should be created");

    let mut overrides = SyncplayClientArgOverrides {
        file: Some("episode1.mkv".to_owned()),
        ..SyncplayClientArgOverrides::default()
    };
    let settings = StoredClientSettings {
        media_search_directories: Some(vec![temp_root.to_string_lossy().into_owned()]),
        ..StoredClientSettings::default()
    };

    apply_stored_media_search_startup_file_fallback_if_missing(&mut overrides, Some(&settings));

    assert_eq!(
        overrides.file.as_deref(),
        Some(media_file.to_string_lossy().as_ref())
    );

    let _ = std::fs::remove_dir_all(&temp_root);
}

#[test]
fn apply_stored_startup_player_defaults_if_arg_absent_uses_stored_player_path() {
    let mut overrides = SyncplayClientArgOverrides {
        connect_requested: true,
        ..SyncplayClientArgOverrides::default()
    };
    let settings = StoredClientSettings {
        player_path: Some("C:/players/stored-mpv.exe".to_owned()),
        per_player_arguments: Some(std::collections::BTreeMap::from([(
            "C:/players/stored-mpv.exe".to_owned(),
            vec!["--fs".to_owned(), "--profile=fast".to_owned()],
        )])),
        ..StoredClientSettings::default()
    };

    apply_stored_startup_player_defaults_if_arg_absent(&mut overrides, &settings);
    assert_eq!(
        overrides.player_path.as_deref(),
        Some("C:/players/stored-mpv.exe")
    );
    assert_eq!(
        overrides.player_args,
        vec!["--fs".to_owned(), "--profile=fast".to_owned()]
    );

    let mut arg_overrides = SyncplayClientArgOverrides {
        connect_requested: true,
        player_path: Some("C:/players/arg-mpv.exe".to_owned()),
        ..SyncplayClientArgOverrides::default()
    };
    apply_stored_startup_player_defaults_if_arg_absent(&mut arg_overrides, &settings);
    assert_eq!(
        arg_overrides.player_path.as_deref(),
        Some("C:/players/arg-mpv.exe"),
        "explicit legacy arg should take precedence over stored playerPath"
    );
    assert!(
        arg_overrides.player_args.is_empty(),
        "stored per-player args should only apply when the selected player path matches a stored entry"
    );
}

#[test]
fn apply_stored_startup_player_defaults_if_arg_absent_appends_stored_per_player_arguments_after_cli_args()
 {
    let mut overrides = SyncplayClientArgOverrides {
        connect_requested: true,
        player_path: Some("C:/players/stored-mpv.exe".to_owned()),
        player_args: vec!["--profile=fast".to_owned(), "--msg-level=all=v".to_owned()],
        ..SyncplayClientArgOverrides::default()
    };
    let settings = StoredClientSettings {
        per_player_arguments: Some(std::collections::BTreeMap::from([(
            "C:/players/stored-mpv.exe".to_owned(),
            vec!["--fs".to_owned(), "--script-opts=osc=no".to_owned()],
        )])),
        ..StoredClientSettings::default()
    };

    apply_stored_startup_player_defaults_if_arg_absent(&mut overrides, &settings);
    assert_eq!(
        overrides.player_args,
        vec![
            "--profile=fast".to_owned(),
            "--msg-level=all=v".to_owned(),
            "--fs".to_owned(),
            "--script-opts=osc=no".to_owned(),
        ]
    );
}

#[test]
fn apply_stored_startup_player_defaults_if_arg_absent_matches_windows_path_case_and_slashes() {
    let mut overrides = SyncplayClientArgOverrides {
        connect_requested: true,
        player_path: Some(r"C:\Players\MPV.EXE".to_owned()),
        ..SyncplayClientArgOverrides::default()
    };
    let settings = StoredClientSettings {
        per_player_arguments: Some(std::collections::BTreeMap::from([
            (
                "c:/players/mpv.exe".to_owned(),
                vec!["--profile=fast".to_owned()],
            ),
            ("C:/Players/MPV.EXE".to_owned(), vec!["--exact".to_owned()]),
        ])),
        ..StoredClientSettings::default()
    };

    apply_stored_startup_player_defaults_if_arg_absent(&mut overrides, &settings);
    assert_eq!(
        overrides.player_args,
        vec!["--exact".to_owned()],
        "exact key should win before normalized fallback lookup"
    );

    let mut normalized_only_overrides = SyncplayClientArgOverrides {
        connect_requested: true,
        player_path: Some(r"C:\Players\mpv.exe".to_owned()),
        ..SyncplayClientArgOverrides::default()
    };
    let normalized_only_settings = StoredClientSettings {
        per_player_arguments: Some(std::collections::BTreeMap::from([(
            "c:/players/MPV.EXE".to_owned(),
            vec!["--fs".to_owned()],
        )])),
        ..StoredClientSettings::default()
    };

    apply_stored_startup_player_defaults_if_arg_absent(
        &mut normalized_only_overrides,
        &normalized_only_settings,
    );
    assert_eq!(
        normalized_only_overrides.player_args,
        vec!["--fs".to_owned()]
    );
}

#[test]
fn apply_stored_startup_player_defaults_if_arg_absent_keeps_unix_path_matching_case_sensitive() {
    let mut overrides = SyncplayClientArgOverrides {
        connect_requested: true,
        player_path: Some("/usr/bin/MPV".to_owned()),
        ..SyncplayClientArgOverrides::default()
    };
    let settings = StoredClientSettings {
        per_player_arguments: Some(std::collections::BTreeMap::from([(
            "/usr/bin/mpv".to_owned(),
            vec!["--fs".to_owned()],
        )])),
        ..StoredClientSettings::default()
    };

    apply_stored_startup_player_defaults_if_arg_absent(&mut overrides, &settings);
    assert!(
        overrides.player_args.is_empty(),
        "unix-style player paths should not match with case-only differences"
    );
}
