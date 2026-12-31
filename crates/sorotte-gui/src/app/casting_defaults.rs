use sorotte_client_app::app_boundary::state::StoredClientSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CastSetting {
    Resolution(u32),
    FrameRate(u32),
    Codec(&'static str),
    AppAudio(bool),
    KeepAspect(bool),
    PlaybackStats(bool),
}

impl CastSetting {
    pub(super) fn apply(self, settings: &mut StoredClientSettings) {
        match self {
            Self::Resolution(v) => settings.casting_resolution = Some(v),
            Self::FrameRate(v) => settings.casting_frame_rate = Some(v),
            Self::Codec(v) => settings.casting_codec = Some(v.to_owned()),
            Self::AppAudio(v) => settings.casting_app_audio = Some(v),
            Self::KeepAspect(v) => settings.casting_keep_aspect = Some(v),
            Self::PlaybackStats(v) => settings.casting_playback_stats = Some(v),
        }
    }

    pub(super) fn choices(id: &str) -> Option<&'static [&'static str]> {
        match id {
            "plugins:casting:resolution" => Some(&["720p", "1080p"]),
            "plugins:casting:fps" => Some(&["30 fps", "60 fps"]),
            "plugins:casting:codec" => Some(&["H.264", "H.265", "AV1"]),
            _ => None,
        }
    }

    pub(super) fn selection(id: &str, value: &str) -> Option<Self> {
        let value = *Self::choices(id)?.iter().find(|v| **v == value)?;
        Some(match id {
            "plugins:casting:resolution" => {
                Self::Resolution(value.strip_suffix('p')?.parse().ok()?)
            }
            "plugins:casting:fps" => Self::FrameRate(value.strip_suffix(" fps")?.parse().ok()?),
            "plugins:casting:codec" => Self::Codec(value),
            _ => return None,
        })
    }
}

/// Project only validated, non-secret preferences into the local helper.
pub(super) struct CastDefaults {
    pub resolution: u32,
    pub fps: u32,
    pub codec: &'static str,
    pub app_audio: bool,
    pub keep_aspect: bool,
    pub playback_stats: bool,
}

impl CastDefaults {
    pub(super) fn from_settings(settings: &StoredClientSettings) -> Self {
        Self {
            resolution: if settings.casting_resolution == Some(1080) {
                1080
            } else {
                720
            },
            fps: if settings.casting_frame_rate == Some(60) {
                60
            } else {
                30
            },
            codec: match settings.casting_codec.as_deref() {
                Some("AV1") => "AV1",
                Some("H.265") => "H.265",
                _ => "H.264",
            },
            app_audio: settings.casting_app_audio.unwrap_or(true),
            keep_aspect: settings.casting_keep_aspect.unwrap_or(false),
            playback_stats: settings.casting_playback_stats.unwrap_or(false),
        }
    }

    #[cfg(windows)]
    pub(super) fn helper_options(&self) -> String {
        serde_json::json!({
            "resolution": self.resolution, "fps": self.fps, "codec": self.codec,
            "appAudio": self.app_audio, "keepAspect": self.keep_aspect,
            "playbackStats": self.playback_stats
        })
        .to_string()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn helper_only_receives_validated_cast_settings() {
        let saved = StoredClientSettings {
            casting_resolution: Some(480),
            casting_frame_rate: Some(120),
            casting_codec: Some("unknown".to_owned()),
            ..Default::default()
        };
        let json = CastDefaults::from_settings(&saved).helper_options();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            serde_json::json!({
                "resolution": 720, "fps": 30, "codec": "H.264", "appAudio": true,
                "keepAspect": false, "playbackStats": false
            })
        );
        assert_eq!(
            CastSetting::selection("plugins:casting:codec", "unknown"),
            None
        );
    }
}
