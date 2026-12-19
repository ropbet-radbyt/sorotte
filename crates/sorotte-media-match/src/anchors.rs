use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    MEDIA_MATCH_ANCHOR_VERSION, MEDIA_MATCH_V3_PROFILE_LABEL, identity::duration_seconds_to_millis,
    types::MediaFingerprintRecord,
};

const MAX_WIRE_ANCHORS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioAnchor {
    pub bucket: u32,
    pub t_ms: u32,
    pub weight: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaAnchorProfile {
    pub version: u32,
    pub profile: String,
    pub duration_ms: Option<u32>,
    pub audio_anchors: Vec<AudioAnchor>,
}

impl MediaAnchorProfile {
    pub fn is_empty(&self) -> bool {
        self.audio_anchors.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaWireAnchorDecodeError {
    InvalidMagic,
    UnsupportedVersion(u16),
    InvalidLength,
    TooManyAnchors(usize),
}

impl fmt::Display for MediaWireAnchorDecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => write!(formatter, "invalid media wire anchor block magic"),
            Self::UnsupportedVersion(version) => {
                write!(
                    formatter,
                    "unsupported media wire anchor block version {version}"
                )
            }
            Self::InvalidLength => write!(formatter, "invalid media wire anchor block length"),
            Self::TooManyAnchors(count) => {
                write!(
                    formatter,
                    "media wire anchor block has too many anchors ({count})"
                )
            }
        }
    }
}

impl std::error::Error for MediaWireAnchorDecodeError {}

const AUDIO_SUMMARY_MAGIC: &[u8; 4] = b"SAU2";
const SUMMARY_FORMAT_VERSION: u16 = 1;
pub fn media_anchor_profile_from_record(record: &MediaFingerprintRecord) -> MediaAnchorProfile {
    MediaAnchorProfile {
        version: MEDIA_MATCH_ANCHOR_VERSION,
        profile: MEDIA_MATCH_V3_PROFILE_LABEL.to_owned(),
        duration_ms: record.duration_seconds.and_then(duration_seconds_to_millis),
        audio_anchors: audio_anchors_from_record(record),
    }
}

pub fn media_anchor_profile_from_wire_summaries(
    profile: impl Into<String>,
    duration_ms: Option<u32>,
    audio_summary: Option<&[u8]>,
) -> Result<MediaAnchorProfile, MediaWireAnchorDecodeError> {
    Ok(MediaAnchorProfile {
        version: MEDIA_MATCH_ANCHOR_VERSION,
        profile: profile.into(),
        duration_ms,
        audio_anchors: audio_summary
            .map(decode_wire_audio_anchor_summary)
            .transpose()?
            .unwrap_or_default(),
    })
}

pub fn audio_anchors_from_record(record: &MediaFingerprintRecord) -> Vec<AudioAnchor> {
    if !record.audio_anchors.is_empty() {
        return record.audio_anchors.clone();
    }
    Vec::new()
}

pub fn encode_wire_audio_anchor_summary(anchors: &[AudioAnchor]) -> Vec<u8> {
    let mut sorted = anchors.to_vec();
    sorted.sort_by_key(|anchor| (anchor.t_ms, anchor.bucket, anchor.weight));
    sorted.truncate(MAX_WIRE_ANCHORS);

    let mut bytes = Vec::with_capacity(8 + sorted.len() * 7);
    bytes.extend_from_slice(AUDIO_SUMMARY_MAGIC);
    bytes.extend_from_slice(&SUMMARY_FORMAT_VERSION.to_le_bytes());
    encode_varint(sorted.len() as u64, &mut bytes);
    let mut previous_t_ms = 0u32;
    for anchor in sorted {
        encode_varint(
            u64::from(anchor.t_ms.saturating_sub(previous_t_ms)),
            &mut bytes,
        );
        previous_t_ms = anchor.t_ms;
        bytes.extend_from_slice(&anchor.bucket.to_le_bytes());
        bytes.extend_from_slice(&anchor.weight.to_le_bytes());
    }
    bytes
}

pub fn decode_wire_audio_anchor_summary(
    bytes: &[u8],
) -> Result<Vec<AudioAnchor>, MediaWireAnchorDecodeError> {
    if bytes.len() < 6 || &bytes[0..4] != AUDIO_SUMMARY_MAGIC {
        return Err(MediaWireAnchorDecodeError::InvalidMagic);
    }
    let version = read_u16_le(bytes, 4)?;
    if version != SUMMARY_FORMAT_VERSION {
        return Err(MediaWireAnchorDecodeError::UnsupportedVersion(version));
    }
    let mut cursor = 6usize;
    let count = decode_varint(bytes, &mut cursor)
        .ok_or(MediaWireAnchorDecodeError::InvalidLength)? as usize;
    if count > MAX_WIRE_ANCHORS {
        return Err(MediaWireAnchorDecodeError::TooManyAnchors(count));
    }
    let mut anchors = Vec::with_capacity(count);
    let mut previous_t_ms = 0u32;
    for _ in 0..count {
        let delta = decode_varint(bytes, &mut cursor)
            .ok_or(MediaWireAnchorDecodeError::InvalidLength)? as u32;
        let t_ms = previous_t_ms
            .checked_add(delta)
            .ok_or(MediaWireAnchorDecodeError::InvalidLength)?;
        let bucket = read_u32_le(bytes, cursor)?;
        cursor += 4;
        let weight = read_u16_le(bytes, cursor)?;
        cursor += 2;
        previous_t_ms = t_ms;
        anchors.push(AudioAnchor {
            bucket,
            t_ms,
            weight,
        });
    }
    if cursor != bytes.len() {
        return Err(MediaWireAnchorDecodeError::InvalidLength);
    }
    Ok(anchors)
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, MediaWireAnchorDecodeError> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or(MediaWireAnchorDecodeError::InvalidLength)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, MediaWireAnchorDecodeError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or(MediaWireAnchorDecodeError::InvalidLength)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn encode_varint(mut value: u64, output: &mut Vec<u8>) {
    while value >= 0x80 {
        output.push((value as u8) | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

fn decode_varint(bytes: &[u8], cursor: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*cursor)?;
        *cursor += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod storage;
#[cfg(not(target_arch = "wasm32"))]
pub use storage::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio_v3::AudioLandmarkV3, tuning::V3_AUDIO_SAMPLED_FAST_INDEX_LANDMARK_LIMIT};

    #[test]
    fn audio_wire_summary_round_trips() {
        let anchors = vec![
            AudioAnchor {
                bucket: 42,
                t_ms: 1_000,
                weight: 3,
            },
            AudioAnchor {
                bucket: 99,
                t_ms: 2_500,
                weight: 7,
            },
        ];

        let encoded = encode_wire_audio_anchor_summary(&anchors);
        let decoded = decode_wire_audio_anchor_summary(&encoded).expect("summary decodes");

        assert_eq!(decoded, anchors);
    }

    #[test]
    fn audio_blob_round_trips() {
        let blob = MediaFingerprintBlobV3 {
            duration_ms: Some(123_456),
            audio_landmarks: vec![
                AudioLandmarkV3 {
                    hash: 1,
                    t_ms: 10,
                    weight: 2,
                },
                AudioLandmarkV3 {
                    hash: 2,
                    t_ms: 20,
                    weight: 3,
                },
            ],
        };

        let encoded = encode_media_fingerprint_blob_v3(&blob);
        let decoded = decode_media_fingerprint_blob_v3(&encoded).expect("blob decodes");

        assert_eq!(decoded, blob);
    }

    #[test]
    fn audio_index_landmarks_are_bounded() {
        let record = MediaFingerprintRecord {
            identity: crate::MediaFileIdentity::new("a.mkv", 1, 2),
            algorithm_version: crate::MEDIA_MATCH_ALGORITHM_VERSION,
            extraction_settings: crate::MediaExtractionSettings::sampled_fast_audio_index_v3(),
            duration_seconds: Some(1500.0),
            container_fingerprint: "container".to_owned(),
            audio_anchors: (0..(V3_AUDIO_SAMPLED_FAST_INDEX_LANDMARK_LIMIT + 100))
                .map(|index| AudioAnchor {
                    bucket: index as u32,
                    t_ms: index as u32 * 250,
                    weight: 10,
                })
                .collect(),
            audio_error: None,
        };

        assert!(
            audio_index_landmarks_v3_from_record(&record).len()
                <= V3_AUDIO_SAMPLED_FAST_INDEX_LANDMARK_LIMIT
        );
    }
}
