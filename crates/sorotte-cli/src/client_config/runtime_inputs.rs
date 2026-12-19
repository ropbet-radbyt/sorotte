use super::*;

pub(crate) fn derive_runtime_loop_inputs(
    runtime: &ClientApplication<MpvAdapter>,
    config: &ClientLoopConfig,
    now_seconds: f64,
) -> RuntimeLoopInputs {
    let session = runtime.session();
    let readiness_supported = config.readiness_supported_override.unwrap_or_else(|| {
        if session.is_active() {
            session.server_readiness_supported()
        } else {
            true
        }
    });
    let local_can_control = config
        .local_can_control_override
        .or_else(|| session.local_can_control())
        .unwrap_or(true);
    let is_playing_music = config
        .is_playing_music_override
        .unwrap_or_else(|| session.is_playing_music());
    let recently_advanced = config
        .recently_advanced_override
        .unwrap_or_else(|| session.recently_advanced(now_seconds));

    RuntimeLoopInputs {
        readiness_supported,
        local_can_control,
        is_playing_music,
        recently_advanced,
    }
}

pub(crate) fn shared_playlists_enabled_cli(config: &ClientLoopConfig) -> bool {
    config.shared_playlists_enabled_override.unwrap_or(true)
}

pub(crate) fn client_hello_features(config: &ClientLoopConfig) -> Value {
    let features = ClientSession::room_features("CLI", shared_playlists_enabled_cli(config), true);
    Value::Object(features)
}
