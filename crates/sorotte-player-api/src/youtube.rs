//! The room carries ordinary YouTube links that both mpv and the browser can open.
//! Only the video ID is part of media identity. Never pass a peer's query through
//! to an embedded player or publish a pasted tracking or playlist parameter.
use url::Url;

pub struct YoutubeVideo {
    id: String,
    live_link: bool,
}

impl YoutubeVideo {
    fn web_url(input: &str) -> Option<Url> {
        let input = input.trim();
        if input.contains(['\\', '\r', '\n', '\t']) {
            return None;
        }
        let url = Url::parse(input).ok()?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            return None;
        }
        Some(url)
    }

    fn parse(input: &str) -> Option<Self> {
        let url = Self::web_url(input)?;
        let path = url.path().trim_end_matches('/');
        let mut live_link = false;
        let id = match url.host_str()? {
            "youtu.be" | "www.youtu.be" => path.strip_prefix('/')?.to_owned(),
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
                if path == "/watch" {
                    let mut ids = url.query_pairs().filter(|(key, _)| key == "v");
                    let id = ids.next()?.1.into_owned();
                    if ids.next().is_some() {
                        return None;
                    }
                    id
                } else {
                    let (kind, id) = path.strip_prefix('/')?.split_once('/')?;
                    match kind {
                        "embed" if id == "videoseries" => return None,
                        "shorts" | "embed" => {}
                        "live" => live_link = true,
                        _ => return None,
                    }
                    id.to_owned()
                }
            }
            _ => return None,
        };
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        Some(Self { id, live_link })
    }

    /// IDs for the on-demand player are more restrictive than logical identity.
    pub fn from_playlist_url(value: &str) -> Option<Self> {
        let video = Self::parse(value)?;
        (!video.live_link && video.id.len() == 11).then_some(video)
    }

    /// Only the selected on-demand video belongs in a shared room or mpv.
    /// Never pass a radio mix, playlist, time range or tracking token through.
    pub fn canonical_watch_url(value: &str) -> Option<String> {
        Self::from_playlist_url(value).map(|video| video.watch_url())
    }

    fn watch_needs_selection(url: &Url) -> bool {
        let mut seen_video = false;
        for (key, _) in url.query_pairs() {
            if key == "list" {
                return true;
            }
            if key == "v" {
                if seen_video {
                    return true;
                }
                seen_video = true;
            }
        }
        false
    }

    /// A collection or an ambiguous watch link cannot safely select the same
    /// item on every player. Leave other media and live links to their provider.
    pub fn playback_url(value: &str) -> Result<Option<String>, &'static str> {
        if let Some(target) = Self::canonical_watch_url(value) {
            return Ok(Some(target));
        }
        if let Some(url) = Self::web_url(value)
            && matches!(
                url.host_str(),
                Some("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com")
            )
        {
            let path = url.path().trim_end_matches('/');
            if matches!(path, "/playlist" | "/embed/videoseries")
                || (path == "/watch" && Self::watch_needs_selection(&url))
            {
                return Err(
                    "Open a single YouTube video and paste its link. A playlist or multiple video IDs cannot be played in sync.",
                );
            }
        }
        Ok(None)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn watch_url(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.id)
    }
}

pub fn youtube_video_id(value: &str) -> Option<String> {
    let value = value.trim();
    if value.contains("://") {
        YoutubeVideo::parse(value).map(|v| v.id)
    } else if value.contains("youtu") {
        YoutubeVideo::parse(&format!("https://{value}")).map(|v| v.id)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_identity_and_web_links_use_the_same_video() {
        for link in [
            "https://youtu.be/abcDEF12_3-?si=private",
            "https://www.youtube.com/watch?list=mix&v=abcDEF12_3-#t=20",
            "http://m.youtube.com/shorts/abcDEF12_3-",
            "https://music.youtube.com/watch?v=abcDEF12_3-&t=12",
            "https://youtube.com/embed/abcDEF12_3-",
        ] {
            let video = YoutubeVideo::from_playlist_url(link).unwrap();
            assert_eq!(
                video.watch_url(),
                "https://www.youtube.com/watch?v=abcDEF12_3-"
            );
            assert_eq!(youtube_video_id(link).as_deref(), Some(video.id()));
        }
    }

    #[test]
    fn watch_links_require_an_unambiguous_selection_before_playback() {
        for query in [
            "list=RDabcDEF12_3-",
            "v=&list=RDabcDEF12_3-",
            "v=abcDEF12_3-&t=30&v=abcDEF12_3-",
            "v=abcDEF12_3-&%76=ABCdef12_3-",
        ] {
            let link = format!("https://youtube.com/watch?{query}");
            assert!(YoutubeVideo::playback_url(&link).is_err(), "{query}");
        }
        let video = "https://www.youtube.com/watch?v=abcDEF12_3-";
        let mix = format!("{video}&list=RDabcDEF12_3-&start_radio=1");
        assert_eq!(
            YoutubeVideo::playback_url(&mix).unwrap().as_deref(),
            Some(video)
        );
        for other in [
            "https://youtube.com/watch?t=10&v=bad",
            "https://example.org/watch?list=1",
        ] {
            assert_eq!(YoutubeVideo::playback_url(other), Ok(None));
        }
    }

    #[test]
    fn on_demand_selection_requires_one_video_on_a_known_host() {
        for link in [
            "https://youtube.com.evil.invalid/watch?v=abcDEF12_3-",
            "https://user@youtube.com/watch?v=abcDEF12_3-",
            "https://youtube.com:8080/watch?v=abcDEF12_3-",
            "file://youtube.com/watch?v=abcDEF12_3-",
            "https://youtube.com/watch?v=abcDEF12_3-&v=abcDEF12_34",
            "https://youtube.com/watch?v=abcDEF12_3%2F",
            "https://youtube.com/playlist?list=abcDEF12_3-",
            "https://youtube.com/embed/videoseries?list=abcDEF12_3-",
            "https://youtube.com/live/abcDEF12_3-",
            "https://youtube.com/redirect?v=abcDEF12_3-",
            "https://youtu.be/short",
            "https://youtu.be/abcDEF12_3-/extra",
        ] {
            assert!(YoutubeVideo::from_playlist_url(link).is_none());
        }
        assert_eq!(
            youtube_video_id("https://youtube.com/live/abcDEF12_3-").as_deref(),
            Some("abcDEF12_3-")
        );
    }
}
