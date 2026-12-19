//! Plex library search and metadata boundary.

use crate::{
    PlexClientConfig, PlexError, PlexHttpClient, PlexResult, SecretPlexPlaybackUrl,
    http::SearchContext, library_section_media_type_filters, parse_metadata_item,
    percent_encode_path_segment, value_as_u64,
};
pub use crate::{
    PlexMatchedItem, PlexMediaMetadata, PlexMediaSearchResult, PlexMediaType, PlexPlayablePart,
    PlexPlaylistUri, PlexStreamTarget,
};

#[derive(Debug, Clone, Copy)]
pub struct PlexLibraryService<'a> {
    http: &'a PlexHttpClient,
}

impl<'a> PlexLibraryService<'a> {
    pub const fn new(http: &'a PlexHttpClient) -> Self {
        Self { http }
    }

    pub fn search_selected(
        &self,
        config: &PlexClientConfig,
        query: &str,
        limit: usize,
    ) -> PlexResult<Vec<PlexMediaSearchResult>> {
        self.http.search_selected_server_media(config, query, limit)
    }

    pub fn playlist_uri(
        &self,
        config: &PlexClientConfig,
        rating_key: &str,
    ) -> PlexResult<PlexPlaylistUri> {
        self.http
            .playlist_uri_for_selected_server_rating_key(config, rating_key)
    }

    pub fn metadata(
        &self,
        server_url: &str,
        token: &str,
        rating_key: &str,
    ) -> PlexResult<PlexMediaMetadata> {
        self.http
            .metadata_by_rating_key(server_url, token, rating_key)
    }

    pub fn stream_url(
        &self,
        server_url: &str,
        token: &str,
        part: &PlexPlayablePart,
    ) -> PlexResult<SecretPlexPlaybackUrl> {
        self.http.build_part_stream_url(server_url, token, part)
    }
}

impl PlexHttpClient {
    pub(crate) fn find_parts_by_size(
        &self,
        server_url: &str,
        token: &str,
        size_bytes: u64,
    ) -> PlexResult<Vec<PlexMatchedItem>> {
        if token.trim().is_empty() {
            return Err(PlexError::MissingToken);
        }
        let mut search = SearchContext::new(server_url, token);
        let mut matches = Vec::new();
        for section in self.fetch_library_sections(&mut search)? {
            let url = format!(
                "{}/library/sections/{}/all",
                server_url.trim_end_matches('/'),
                percent_encode_path_segment(&section.key)
            );
            for kind in library_section_media_type_filters(&section.library_type) {
                // Some servers ignore unknown filters. Bound their response and
                // never infer uniqueness from a single page or from Media totals.
                let request = self
                    .client
                    .get(&url)
                    .headers(self.plex_headers(Some(token)))
                    .query(&[
                        ("type", kind),
                        ("mediaSize", &size_bytes.to_string()),
                        ("X-Plex-Container-Start", "0"),
                        (
                            "X-Plex-Container-Size",
                            &crate::PART_SEARCH_PAGE_SIZE.to_string(),
                        ),
                    ]);
                let json = search.send_json(request, "Plex file size search")?;
                let container = &json["MediaContainer"];
                let items = container["Metadata"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if !crate::complete_part_search_page(
                    items.len(),
                    value_as_u64(&container["totalSize"]),
                    value_as_u64(&container["size"]),
                ) {
                    return Err(PlexError::InvalidResponse(
                        "Incomplete Plex file size search".to_owned(),
                    ));
                }
                for item in items {
                    let metadata = parse_metadata_item(item)?;
                    if !metadata.media_type.is_video_watch_type() {
                        continue;
                    }
                    for part in metadata.parts {
                        if part.size_bytes == Some(size_bytes) {
                            matches.push(PlexMatchedItem {
                                rating_key: metadata.rating_key.clone(),
                                title: metadata.title.clone(),
                                media_type: metadata.media_type,
                                duration_millis: part.duration_millis,
                            });
                        }
                    }
                }
            }
        }
        Ok(matches)
    }
}
