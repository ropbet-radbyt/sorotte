use super::*;

fn watch(file: LocalFileUpdate, position: f64) -> PlexWatchEvent {
    PlexWatchEvent::new(file)
        .with_position_seconds(position)
        .with_paused(false)
}

fn select_fixture_movie(transport: &FakeTransport, file: &LocalFileUpdate, rating_key: &str) {
    *transport.file_search_results.borrow_mut() = vec![PlexMediaSearchResult {
        rating_key: rating_key.to_owned(),
        title: file.name.clone(),
        parent_title: None,
        grandparent_title: None,
        media_type: PlexMediaType::Movie,
        duration_millis: file.duration_seconds.and_then(seconds_to_millis),
        file_paths: vec![file.path.clone().unwrap_or_else(|| file.name.clone())],
    }];
}

#[test]
fn filename_only_history_keeps_distinct_episode_names() {
    assert_separate_plex_history("Series [01].mkv", "Series [02].mkv");
}

#[test]
fn filename_only_history_supports_non_latin_titles() {
    assert_separate_plex_history("朝.mkv", "夜.mkv");
}

fn assert_separate_plex_history(a: &str, b: &str) {
    let transport = FakeTransport::default();
    let mut engine = configured_engine(transport.clone());
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let first = LocalFileUpdate::new(a).with_duration_seconds(300.0);
    let second = LocalFileUpdate::new(b).with_duration_seconds(300.0);
    select_fixture_movie(&transport, &first, "first");
    engine.tick(Some(watch(first, 60.0)), now);
    select_fixture_movie(&transport, &second, "second");
    engine.tick(Some(watch(second, 1.0)), now + Duration::from_secs(1));
    let reports = transport.reports.borrow();
    assert_eq!(
        reports
            .iter()
            .map(|r| (r.rating_key.as_str(), r.state, r.time_millis))
            .collect::<Vec<_>>(),
        [
            ("first", PlexTimelineState::Playing, 60_000),
            ("first", PlexTimelineState::Stopped, 60_000),
            ("second", PlexTimelineState::Playing, 1_000),
        ],
        "{a} then {b}"
    );
}

#[test]
fn clearing_an_unmatched_file_clears_the_warning_in_ready_status() {
    let mut engine = configured_engine(FakeTransport::default());
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    let missing = engine.tick(Some(watch(movie_file(), 1.0)), now);
    assert!(missing.last_error.is_some());
    let idle = engine.tick(None, now + Duration::from_secs(1));
    assert_eq!(idle.state, PlexSyncState::Ready);
    assert!(idle.current_item.is_none());
    assert_eq!(idle.last_error, None);
}

#[test]
fn same_path_replacement_retires_the_old_item_and_refreshes_its_cached_match() {
    for (new_size, new_duration) in [(2_000, 300.0), (1_000, 600.0)] {
        let old = LocalFileUpdate::new("Current.mkv")
            .with_path("C:/Media/Current.mkv")
            .with_size_bytes(1_000)
            .with_duration_seconds(300.0);
        let new = old
            .clone()
            .with_size_bytes(new_size)
            .with_duration_seconds(new_duration);
        let transport = FakeTransport::default();
        select_fixture_movie(&transport, &old, "old");
        let mut engine = configured_engine(transport.clone());
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        engine.tick(Some(watch(old.clone(), 100.0)), now);
        engine.tick(Some(watch(old, 109.0)), now + Duration::from_secs(9));
        select_fixture_movie(&transport, &new, "replacement");
        let status = engine.tick(Some(watch(new.clone(), 1.0)), now + Duration::from_secs(10));
        assert_eq!(status.current_item.unwrap().rating_key, "replacement");
        assert_eq!(transport.file_searches.borrow().len(), 2);
        let reports = transport.reports.borrow();
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[1].rating_key, "old");
        assert_eq!(reports[1].state, PlexTimelineState::Stopped);
        assert_eq!(reports[1].time_millis, 109_000);
        assert_eq!(reports[2].rating_key, "replacement");
        drop(reports);
        // Persisted caches retain the same corroborating identity after a restart.
        let cache: PlexMatchCache =
            serde_json::from_str(&serde_json::to_string(engine.cache()).unwrap()).unwrap();
        let mut restored = PlexSyncEngine::new(engine.config().clone(), transport.clone(), cache);
        assert_eq!(
            restored
                .tick(Some(watch(new, 2.0)), now)
                .current_item
                .unwrap()
                .rating_key,
            "replacement"
        );
        assert_eq!(transport.file_searches.borrow().len(), 2);
    }
}

#[test]
fn metadata_enrichment_and_later_absence_keep_the_current_item_and_report_throttle() {
    for path in [None, Some("C:/Media/Current.mkv")] {
        let mut sparse = LocalFileUpdate::new("Current.mkv");
        sparse.path = path.map(str::to_owned);
        let known = sparse
            .clone()
            .with_size_bytes(1000)
            .with_duration_seconds(300.0);
        let transport = FakeTransport::default();
        select_fixture_movie(&transport, &known, "same");
        let mut engine = configured_engine(transport.clone());
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        for (seconds, file) in [(0, sparse.clone()), (1, known), (2, sparse)] {
            let status = engine.tick(
                Some(watch(file, 10.0 + seconds as f64)),
                now + Duration::from_secs(seconds),
            );
            assert_eq!(status.current_item.unwrap().rating_key, "same");
        }
        assert_eq!(transport.file_searches.borrow().len(), 1);
        assert_eq!(transport.reports.borrow().len(), 1);
        engine.tick(None, now + Duration::from_secs(3));
        assert_eq!(
            transport.reports.borrow().last().unwrap().time_millis,
            12_000
        );
    }
}

#[test]
fn partial_player_samples_preserve_plex_position_and_pause_until_a_real_seek() {
    let file = movie_file();
    let transport = FakeTransport::default();
    select_fixture_movie(&transport, &file, "movie");
    let mut engine = configured_engine(transport.clone());
    let at = |second| SystemTime::UNIX_EPOCH + Duration::from_secs(second);
    let sample = PlexWatchEvent::new(file);
    engine.tick(Some(sample.clone().with_position_seconds(125.5)), at(1));
    engine.tick(Some(sample.clone().with_paused(true)), at(2));
    engine.tick(Some(sample.clone()), at(3));
    engine.tick(Some(sample.clone().with_position_seconds(0.0)), at(4));
    engine.tick(Some(sample.with_paused(false)), at(5));
    engine.tick(None, at(6));
    assert_eq!(
        transport
            .reports
            .borrow()
            .iter()
            .map(|r| (r.state, r.time_millis))
            .collect::<Vec<_>>(),
        [
            (PlexTimelineState::Playing, 125_500),
            (PlexTimelineState::Paused, 125_500),
            (PlexTimelineState::Paused, 0),
            (PlexTimelineState::Playing, 0),
            (PlexTimelineState::Stopped, 0),
        ],
    );
}

#[test]
fn final_stop_retries_the_latest_observation_after_periodic_and_terminal_send_failures() {
    let file = movie_file();
    let transport = FakeTransport::default();
    select_fixture_movie(&transport, &file, "movie");
    let mut engine = configured_engine(transport.clone());
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    engine.tick(Some(watch(file.clone(), 100.0)), now);
    *transport.failed_reports_remaining.borrow_mut() = 2;
    assert_eq!(
        engine
            .tick(Some(watch(file, 125.0)), now + Duration::from_secs(1))
            .state,
        PlexSyncState::Error
    );
    assert_eq!(
        engine.tick(None, now + Duration::from_secs(2)).state,
        PlexSyncState::Error
    );
    assert_eq!(
        engine.tick(None, now + Duration::from_secs(3)).state,
        PlexSyncState::Ready
    );
    engine.tick(None, now + Duration::from_secs(4));
    let reports = transport.reports.borrow();
    assert_eq!(reports.len(), 2, "a successful terminal is not repeated");
    assert_eq!(reports[1].state, PlexTimelineState::Stopped);
    assert_eq!(reports[1].time_millis, 125_000);
}

#[test]
fn old_cache_without_file_identity_is_rejected_for_reconstruction() {
    let old = r#"{"entries":{"path:movie":{"rating_key":"old","title":"Movie","media_type":"Movie","duration_millis":300000}}}"#;
    assert!(serde_json::from_str::<PlexMatchCache>(old).is_err());
}

#[test]
fn disabling_and_reenabling_sync_discards_the_previous_pending_progress() {
    let file = movie_file();
    let transport = FakeTransport::default();
    select_fixture_movie(&transport, &file, "movie");
    let mut engine = configured_engine(transport.clone());
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    engine.tick(Some(watch(file.clone(), 100.0)), now);
    engine.tick(
        Some(watch(file.clone(), 109.0)),
        now + Duration::from_secs(9),
    );
    assert_eq!(transport.reports.borrow().len(), 1);

    let enabled = engine.config().clone();
    let mut disabled = enabled.clone();
    disabled.enabled = false;
    engine.set_config(disabled);
    engine.tick(None, now + Duration::from_secs(10));
    engine.set_config(enabled);
    engine.tick(None, now + Duration::from_secs(11));
    assert_eq!(transport.reports.borrow().len(), 1);
    assert!(engine.status.current_item.is_none());

    engine.tick(Some(watch(file, 3.0)), now + Duration::from_secs(12));
    let reports = transport.reports.borrow();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[1].state, PlexTimelineState::Playing);
    assert_eq!(reports[1].time_millis, 3_000);
}

#[test]
fn stream_resolution_rechecks_replaced_local_file_even_when_old_metadata_still_exists() {
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_dir(self.0.parent().unwrap());
        }
    }
    let fixture = Fixture(plex_cache_test_path("stream-replacement").with_file_name("Current.mkv"));
    fs::write(&fixture.0, b"old").unwrap();
    let file = LocalFileUpdate::new("Current.mkv").with_path(fixture.0.to_string_lossy());
    let transport = FakeTransport::default();
    select_fixture_movie(&transport, &file, "old");
    for key in ["old", "replacement"] {
        let mut metadata = metadata_for_rating_key(key);
        metadata.parts[0].file_name = Some("Current.mkv".to_owned());
        transport
            .metadata_results
            .borrow_mut()
            .insert(key.to_owned(), metadata);
    }
    let mut resolver = PlexMediaResolver::new(
        stream_resolver_config(),
        transport.clone(),
        PlexMatchCache::default(),
    );
    let now = SystemTime::UNIX_EPOCH;
    assert_eq!(
        resolver
            .resolve_stream_target(&fixture.0.to_string_lossy(), now)
            .unwrap()
            .unwrap()
            .matched_item
            .rating_key,
        "old"
    );
    fs::write(&fixture.0, b"replacement contents").unwrap();
    select_fixture_movie(&transport, &file, "replacement");
    assert_eq!(
        resolver
            .resolve_stream_target(&fixture.0.to_string_lossy(), now)
            .unwrap()
            .unwrap()
            .matched_item
            .rating_key,
        "replacement"
    );
    assert_eq!(transport.file_searches.borrow().len(), 2);
}

#[test]
fn failed_stop_keeps_its_own_retry_deadline_during_a_new_episode() {
    let transport = FakeTransport::default();
    let mut engine = configured_engine(transport.clone());
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let first = movie_file();
    let second = LocalFileUpdate::new("Second.mkv").with_duration_seconds(7200.);
    select_fixture_movie(&transport, &first, "one");
    engine.tick(Some(watch(first, 142.)), start);
    select_fixture_movie(&transport, &second, "two");
    *transport.failed_reports_remaining.borrow_mut() = 1;
    let next = start + Duration::from_secs(1);
    let second = Some(watch(second, 1.));
    let active = engine.tick(second.clone(), next);
    assert_eq!(active.current_item.unwrap().rating_key, "two");
    let interval = DEFAULT_TIMELINE_INTERVAL;
    assert_eq!(engine.pending_stops.len(), 1);
    let due = next + interval;
    engine.tick(second.clone(), due - Duration::from_millis(1));
    // Only the stop is due at this point. Test a second failed stop as
    // well, so repeated samples cannot turn a scheduled retry into a burst.
    *transport.failed_reports_remaining.borrow_mut() = 1;
    engine.retry_pending_stops(due);
    engine.retry_pending_stops(due + Duration::from_millis(1));
    assert_eq!(engine.pending_stops.len(), 1);
    engine.tick(second.clone(), due + interval);
    engine.tick(second, due + 2 * interval);
    assert!(engine.pending_stops.is_empty());
    let reports = transport.reports.borrow();
    let stops = reports
        .iter()
        .filter(|r| r.state == PlexTimelineState::Stopped)
        .collect::<Vec<_>>();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].rating_key, "one");
    assert_eq!(stops[0].time_millis, 142_000);
    assert_eq!(engine.status().current_item.unwrap().rating_key, "two");
}

#[test]
fn resume_or_account_change_cancels_queued_stops() {
    for resume in [true, false] {
        let transport = FakeTransport::default();
        let mut engine = configured_engine(transport.clone());
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let first = movie_file();
        let second = LocalFileUpdate::new("Two.mkv").with_duration_seconds(100.);
        select_fixture_movie(&transport, &first, "one");
        engine.tick(Some(watch(first.clone(), 11.)), now);
        select_fixture_movie(&transport, &second, "two");
        *transport.failed_reports_remaining.borrow_mut() = 1;
        engine.tick(Some(watch(second, 1.)), now + Duration::from_secs(1));
        assert_eq!(engine.pending_stops.len(), 1);
        if resume {
            engine.tick(Some(watch(first, 12.)), now + Duration::from_secs(2));
            assert_eq!(engine.status().current_item.unwrap().rating_key, "one");
        } else {
            let mut changed = engine.config().clone();
            changed.selected_server_token = Some("replacement".into());
            engine.set_config(changed);
            assert_eq!(engine.status().state, PlexSyncState::Ready);
        }
        assert!(engine.pending_stops.is_empty());
        engine.retry_pending_stops(now + Duration::from_secs(300));
        assert!(
            !transport
                .reports
                .borrow()
                .iter()
                .any(|r| r.rating_key == "one" && r.state == PlexTimelineState::Stopped)
        );
    }
}

#[test]
fn direct_watch_history_validates_metadata_and_reuses_only_the_correct_identity() {
    let transport = FakeTransport::default();
    let mut engine = configured_engine(transport.clone());
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let event = Some(watch(
        LocalFileUpdate::new("Example.mkv").with_path(
            "plex://abc123machine/metadata/456?file=Example.mkv&duration=7200000&type=movie",
        ),
        15.,
    ));
    let mut metadata = example_metadata();
    metadata.rating_key = "different".to_string();
    transport
        .metadata_results
        .borrow_mut()
        .insert("456".into(), metadata);
    assert_eq!(engine.tick(event.clone(), now).state, PlexSyncState::Error);
    assert!(transport.reports.borrow().is_empty());
    transport
        .metadata_results
        .borrow_mut()
        .insert("456".into(), example_metadata());
    for seconds in [1, 10] {
        let then = now + Duration::from_secs(seconds);
        let active = engine.tick(event.clone(), then);
        assert_eq!(active.current_item.unwrap().rating_key, "456");
        engine.tick(None, then + Duration::from_secs(1));
    }
    assert_eq!(transport.metadata_lookups.borrow().len(), 2);
    assert!(transport.file_searches.borrow().is_empty());
    assert!(transport.searches.borrow().is_empty());
    assert!(
        transport
            .reports
            .borrow()
            .iter()
            .all(|report| report.rating_key == "456")
    );
}

#[test]
fn playback_part_requests_require_a_complete_connection_and_keep_credentials_out_of_debug() {
    let mut config = stream_resolver_config();
    assert!(config.has_selected_server());
    let client = PlexHttpClient::new("playback-part-test").unwrap();
    let mut part = example_metadata().parts.remove(0);
    let base = "https://plex.example.test:32400/";
    for path in ["movie.mkv", "/movie.mkv"] {
        part.key = path.into();
        let url = client
            .build_part_stream_url(base, "secret-value", &part)
            .unwrap();
        assert!(
            url.as_str()
                .starts_with("https://plex.example.test:32400/movie.mkv?")
        );
        assert!(!format!("{url:?}").contains("secret-value"));
    }
    assert!(client.build_part_stream_url(base, "  ", &part).is_err());
    assert!(
        client
            .build_part_stream_url("invalid", "fixture", &part)
            .is_err()
    );
    part.key = " ".into();
    assert!(
        client
            .build_part_stream_url(base, "fixture", &part)
            .is_err()
    );
    config.selected_server_token = None;
    config.user_token = None;
    assert!(!config.has_selected_server());
    config.user_token = Some("fixture".into());
    assert!(config.has_selected_server());
    config.selected_server_url = Some(" ".into());
    assert!(!config.has_selected_server());
}
