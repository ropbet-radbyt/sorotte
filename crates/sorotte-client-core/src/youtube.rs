//! The room carries ordinary YouTube links that both mpv and the browser can open.
//! Only the video ID is part of media identity. Never pass a peer's query through
//! to an embedded player or publish a pasted tracking or playlist parameter.
use url::Url;

pub struct YoutubeVideo {
    id: String,
    live_link: bool,
}

impl YoutubeVideo {
    fn parse(input: &str) -> Option<Self> {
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

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn watch_url(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.id)
    }
}

pub(super) fn youtube_video_id(value: &str) -> Option<String> {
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
    fn on_demand_selection_requires_one_video_on_a_known_host() {
        for link in [
            "https://youtube.com.evil.invalid/watch?v=abcDEF12_3-",
            "https://user@youtube.com/watch?v=abcDEF12_3-",
            "https://youtube.com:8080/watch?v=abcDEF12_3-",
            "file://youtube.com/watch?v=abcDEF12_3-",
            "https://youtube.com/watch?v=abcDEF12_3-&v=abcDEF12_34",
            "https://youtube.com/watch?v=abcDEF12_3%2F",
            "https://youtube.com/playlist?list=abcDEF12_3-",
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
