pub(crate) const MPV_COMMAND_SET_PROPERTY: &str = "set_property";
pub(crate) const MPV_COMMAND_SET: &str = "set";
pub(crate) const MPV_COMMAND_GET_PROPERTY: &str = "get_property";
pub(crate) const MPV_COMMAND_OBSERVE_PROPERTY: &str = "observe_property";
pub(crate) const MPV_COMMAND_LOADFILE: &str = "loadfile";
pub(crate) const MPV_COMMAND_STOP: &str = "stop";
pub(crate) const MPV_COMMAND_APPLY_PROFILE: &str = "apply-profile";
pub(crate) const MPV_COMMAND_SHOW_TEXT: &str = "show-text";
pub(crate) const MPV_COMMAND_LOAD_SCRIPT: &str = "load-script";
pub(crate) const MPV_COMMAND_SCRIPT_MESSAGE_TO: &str = "script-message-to";
pub(crate) const MPV_LOADFILE_REPLACE: &str = "replace";
pub(crate) const MPV_PROPERTY_PAUSE: &str = "pause";
pub(crate) const MPV_PROPERTY_VERSION: &str = "mpv-version";
pub(crate) const MPV_PROPERTY_TIME_POS: &str = "time-pos";
pub(crate) const MPV_PROPERTY_SPEED: &str = "speed";
pub(crate) const MPV_PROPERTY_PAUSED_FOR_CACHE: &str = "paused-for-cache";
pub(crate) const MPV_PROPERTY_CACHE_BUFFERING_STATE: &str = "cache-buffering-state";
pub(crate) const MPV_PROPERTY_SEEKING: &str = "seeking";
pub(crate) const MPV_PROPERTY_SEEKABLE: &str = "seekable";
pub(crate) const MPV_PROPERTY_CORE_IDLE: &str = "core-idle";
pub(crate) const MPV_PROPERTY_DEMUXER_CACHE_STATE: &str = "demuxer-cache-state";
pub(crate) const MPV_PROPERTY_DEMUXER_CACHE_IDLE: &str = "demuxer-cache-idle";
pub(crate) const MPV_PROPERTY_METADATA: &str = "metadata";
pub(crate) const MPV_PROPERTY_MEDIA_TITLE: &str = "media-title";
pub(crate) const MPV_PROPERTY_YTDL_IS_LIVE: &str = "metadata/by-key/ytdl_is_live";
pub(crate) const MPV_PROPERTY_EOF_REACHED: &str = "eof-reached";
pub(crate) const MPV_PROPERTY_MUTE: &str = "mute";
pub(crate) const MPV_PROPERTY_VOLUME: &str = "volume";
pub(crate) const MPV_PROPERTY_DEINTERLACE: &str = "deinterlace";
pub(crate) const MPV_PROPERTY_KEEPASPECT: &str = "keepaspect";
pub(crate) const MPV_PROPERTY_KEEPASPECT_WINDOW: &str = "keepaspect-window";
pub(crate) const MPV_PROPERTY_FULLSCREEN: &str = "fullscreen";
pub(crate) const MPV_PROPERTY_ONTOP: &str = "ontop";
pub(crate) const MPV_PROPERTY_BORDER: &str = "border";
pub(crate) const MPV_PROPERTY_FORCE_WINDOW: &str = "force-window";
pub(crate) const MPV_PROPERTY_KEEP_OPEN: &str = "keep-open";
pub(crate) const MPV_PROPERTY_KEEP_OPEN_PAUSE: &str = "keep-open-pause";
pub(crate) const MPV_PROPERTY_CURSOR_AUTOHIDE_FS_ONLY: &str = "cursor-autohide-fs-only";
pub(crate) const MPV_PROPERTY_STOP_SCREENSAVER: &str = "stop-screensaver";
pub(crate) const MPV_PROPERTY_SUB_VISIBILITY: &str = "sub-visibility";
pub(crate) const MPV_PROPERTY_OSD_BAR: &str = "osd-bar";
pub(crate) const MPV_PROPERTY_WINDOW_MAXIMIZED: &str = "window-maximized";
pub(crate) const MPV_PROPERTY_WINDOW_MINIMIZED: &str = "window-minimized";
pub(crate) const MPV_PROPERTY_OSD_ALIGN_Y: &str = "osd-align-y";
pub(crate) const MPV_PROPERTY_OSD_MARGIN_Y: &str = "osd-margin-y";
pub(crate) const MPV_PROPERTY_PATH: &str = "path";
pub(crate) const MPV_PROPERTY_WORKING_DIRECTORY: &str = "working-directory";
#[cfg_attr(test, allow(dead_code))]
pub(crate) const MPV_PROPERTY_PLAYLIST: &str = "playlist";
pub(crate) const MPV_PROPERTY_DURATION: &str = "duration";
pub(crate) const MPV_PROPERTY_FILE_SIZE: &str = "file-size";
pub(crate) const MPV_RESPONSE_SUCCESS: &str = "success";
pub(crate) const MPV_RESPONSE_PROPERTY_UNAVAILABLE: &str = "property unavailable";
pub(crate) const MPV_EVENT_PROPERTY_CHANGE: &str = "property-change";
pub(crate) const MPV_EVENT_CLIENT_MESSAGE: &str = "client-message";
pub(crate) const MPV_EVENT_FILE_LOADED: &str = "file-loaded";
pub(crate) const MPV_EVENT_END_FILE: &str = "end-file";
pub(crate) const MPV_EVENT_START_FILE: &str = "start-file";
pub(crate) const MPV_EVENT_SEEK: &str = "seek";
pub(crate) const MPV_EVENT_PLAYBACK_RESTART: &str = "playback-restart";
pub(crate) const MPV_END_FILE_REASON_ERROR: &str = "error";
pub(crate) const MPV_OBS_PATH_ID: u64 = 1;
pub(crate) const MPV_OBS_DURATION_ID: u64 = 2;
pub(crate) const MPV_OBS_FILE_SIZE_ID: u64 = 3;
pub(crate) const MPV_OBS_PAUSE_ID: u64 = 4;
pub(crate) const MPV_OBS_TIME_POS_ID: u64 = 5;
pub(crate) const MPV_OBS_SPEED_ID: u64 = 6;
pub(crate) const MPV_OBS_PAUSED_FOR_CACHE_ID: u64 = 7;
pub(crate) const MPV_OBS_CACHE_BUFFERING_STATE_ID: u64 = 8;
pub(crate) const MPV_OBS_SEEKING_ID: u64 = 9;
pub(crate) const MPV_OBS_SEEKABLE_ID: u64 = 10;
pub(crate) const MPV_OBS_CORE_IDLE_ID: u64 = 11;
pub(crate) const MPV_OBS_DEMUXER_CACHE_STATE_ID: u64 = 12;
pub(crate) const MPV_OBS_DEMUXER_CACHE_IDLE_ID: u64 = 13;
pub(crate) const MPV_OBS_EOF_REACHED_ID: u64 = 14;
pub(crate) const MPV_OBS_YTDL_IS_LIVE_ID: u64 = 15;
pub(crate) const MPV_OBS_METADATA_ID: u64 = 16;
pub(crate) const MPV_OBS_MEDIA_TITLE_ID: u64 = 17;
pub(crate) const SYNCPLAY_SHOW_TEXT_OSD_LEVEL: i64 = 1;
pub(crate) const SYNCPLAYINTF_SCRIPT_NAME: &str = "sorotte_syncplayintf";
pub(crate) const SYNCPLAYINTF_PROTOCOL: &str = "sorotte-syncplayintf-v1";
pub(crate) const SYNCPLAYINTF_SET_OPTIONS_MESSAGE: &str = "set_sorotte_syncplayintf_options";
pub(crate) const SYNCPLAYINTF_PING_MESSAGE: &str = "sorotte_syncplayintf_ping";
pub(crate) const SYNCPLAYINTF_HEARTBEAT_MESSAGE: &str = "sorotte_syncplayintf_heartbeat";
pub(crate) const SYNCPLAYINTF_RELEASE_MESSAGE: &str = "sorotte_syncplayintf_release";
pub(crate) const SYNCPLAYINTF_CLIENT_MESSAGE_CHAT: &str = "syncplayintf-chat";
pub(crate) const SYNCPLAYINTF_CLIENT_MESSAGE_OPTIONS_APPLIED: &str =
    "sorotte-syncplayintf-options-applied";
pub(crate) const SYNCPLAYINTF_CLIENT_MESSAGE_PONG: &str = "sorotte-syncplayintf-pong";
pub(crate) const SYNCPLAYINTF_CLIENT_MESSAGE_LEASE_EXPIRED: &str =
    "sorotte-syncplayintf-lease-expired";
pub(crate) const SOROTTE_NETWORK_OPTIONS_SCRIPT_NAME: &str = "sorotte_network_options";
pub(crate) const SOROTTE_NETWORK_OPTIONS_PROTOCOL: &str = "sorotte-network-options-v3";
pub(crate) const SOROTTE_NETWORK_OPTIONS_CONFIGURE_MESSAGE: &str =
    "sorotte_network_options_configure";
pub(crate) const SOROTTE_NETWORK_OPTIONS_HEARTBEAT_MESSAGE: &str =
    "sorotte_network_options_heartbeat";
pub(crate) const SOROTTE_NETWORK_OPTIONS_RELEASE_MESSAGE: &str = "sorotte_network_options_release";
pub(crate) const SOROTTE_NETWORK_OPTIONS_APPLY_ACTIVE_MESSAGE: &str =
    "sorotte_network_options_apply_active";
pub(crate) const SOROTTE_NETWORK_OPTIONS_CLIENT_MESSAGE_CONFIGURED: &str =
    "sorotte-network-options-configured";
pub(crate) const SOROTTE_NETWORK_OPTIONS_CLIENT_MESSAGE_OWNERSHIP: &str =
    "sorotte-network-options-ownership";
pub(crate) const SOROTTE_NETWORK_OPTIONS_CLIENT_MESSAGE_HEARTBEAT: &str =
    "sorotte-network-options-heartbeat";
pub(crate) const SOROTTE_NETWORK_OPTIONS_CLIENT_MESSAGE_ACTIVE_RESULT: &str =
    "sorotte-network-options-active-result";
pub(crate) const SOROTTE_NETWORK_OPTIONS_CLIENT_MESSAGE_TRANSITION_RESULT: &str =
    "sorotte-network-options-transition-result";
