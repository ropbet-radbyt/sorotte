//! Syncplay wire privacy settings and file continuity. These fingerprints
//! belong to a single participant, never to a library search or a comparison
//! between different people's copies.
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const PRIVACY_HIDDEN_FILENAME: &str = "**Hidden filename**";

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            decoded.push((high << 4) | low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

pub fn strip_filename_for_compare(filename: &str, strip_url: bool) -> String {
    let decoded_filename = percent_decode_lossy(filename);
    let mut normalized_name = if strip_url {
        let last_segment = decoded_filename
            .rsplit('/')
            .next()
            .unwrap_or(&decoded_filename);
        percent_decode_lossy(last_segment)
    } else {
        decoded_filename
    };
    normalized_name.retain(|ch| {
        !matches!(
            ch,
            '-' | '~' | '_' | '.' | '[' | ']' | '(' | ')' | ':' | ' '
        )
    });
    normalized_name
}

pub fn is_web_url(filename: &str) -> bool {
    let filename = filename.trim_start();
    filename
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        || filename
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
}

pub fn privacy_hash(value: &str) -> String {
    use std::fmt::Write;
    let mut hash = String::with_capacity(12);
    for byte in &Sha256::digest(value.as_bytes())[..6] {
        write!(hash, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hash
}

// The wire has no flag distinguishing a privacy hash from a literal string.
// Preserve exact names (including punctuation) when both sides disclosed one.
#[derive(Clone, PartialEq)]
struct Field {
    wire_hash: String,
    exact: Option<String>,
}

impl Field {
    fn from_wire(value: &str, filename: bool) -> Self {
        if value.len() == 12 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Self {
                wire_hash: value.to_owned(),
                exact: None,
            };
        }
        let exact = privacy_hash(value);
        let wire_hash = if filename {
            privacy_hash(&strip_filename_for_compare(value, is_web_url(value)))
        } else {
            exact.clone()
        };
        Self {
            wire_hash,
            exact: Some(exact),
        }
    }

    fn conflicts(left: &Option<Self>, right: &Option<Self>) -> bool {
        left.as_ref().zip(right.as_ref()).is_some_and(|(a, b)| {
            a.wire_hash != b.wire_hash
                || a.exact
                    .as_ref()
                    .zip(b.exact.as_ref())
                    .is_some_and(|(x, y)| x != y)
        })
    }
}

/// Only remembers disclosed facts for the lifetime of a file announcement.
/// Withheld fields are unknown. Never send this evidence back to peers.
#[derive(Clone, Default, PartialEq)]
pub struct FileEvidence {
    name: Option<Field>,
    size: Option<Field>,
    duration: Option<f64>,
}

impl std::fmt::Debug for FileEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FileEvidence(..)")
    }
}

impl FileEvidence {
    pub fn new(name: Option<&str>, size: Option<Value>, duration: Option<f64>) -> Self {
        let name = name
            .filter(|n| !n.trim().is_empty() && *n != PRIVACY_HIDDEN_FILENAME)
            .map(|n| Field::from_wire(n, true));
        let size = match size {
            Some(Value::Number(n)) if n.as_f64().is_some_and(|size| size > 0.) => {
                let hash = privacy_hash(&n.to_string());
                Some(Field {
                    wire_hash: hash.clone(),
                    exact: Some(hash),
                })
            }
            Some(Value::String(s)) if !s.trim().is_empty() && s != "0" => {
                Some(Field::from_wire(&s, false))
            }
            _ => None,
        };
        Self {
            name,
            size,
            duration: duration.filter(|d| d.is_finite() && *d > 0.),
        }
    }

    pub fn conflicts(&self, other: &Self) -> bool {
        Field::conflicts(&self.name, &other.name)
            || Field::conflicts(&self.size, &other.size)
            || self
                .duration
                .zip(other.duration)
                .is_some_and(|(a, b)| (a - b).abs() > 0.001)
    }

    /// Across a disconnect, require at least one shared observation.
    pub fn confirms(&self, other: &Self) -> bool {
        !self.conflicts(other)
            && ((self.name.is_some() && other.name.is_some())
                || (self.size.is_some() && other.size.is_some())
                || self.duration.zip(other.duration).is_some())
    }

    /// Returns true only when this participant replaced the video.
    pub fn observe(&mut self, next: Self) -> bool {
        if self.conflicts(&next) {
            *self = next;
            return true;
        }
        for (saved, disclosed) in [(&mut self.name, next.name), (&mut self.size, next.size)] {
            if saved.as_ref().is_none_or(|field| field.exact.is_none()) && disclosed.is_some() {
                *saved = disclosed;
            }
        }
        self.duration = self.duration.or(next.duration);
        false
    }
}

/// A room without a playlist follows the first continuous publisher.
/// Participants can arrive before they open a file. Joining order and
/// lexical username order therefore cannot determine who started it.
#[derive(Clone, Debug, PartialEq)]
pub struct FilePublication {
    pub evidence: FileEvidence,
    pub order: u64,
}

impl FilePublication {
    pub fn next_order<'a>(active: impl Iterator<Item = &'a Self>) -> u64 {
        active
            .map(|p| p.order)
            .max()
            .unwrap_or_default()
            .saturating_add(1)
    }

    pub fn new(evidence: FileEvidence, order: u64) -> Self {
        Self { evidence, order }
    }

    pub fn is_host<'a>(&self, mut active: impl Iterator<Item = &'a Self>) -> bool {
        active.all(|peer| self.order <= peer.order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_disclosure_keeps_the_last_known_fields_until_a_real_conflict() {
        let raw = FileEvidence::new(Some("One-1.webm"), Some(123.into()), Some(50.));
        let hashed = FileEvidence::new(
            Some(&privacy_hash("One1webm")),
            Some(privacy_hash("123").into()),
            None,
        );
        let hidden =
            FileEvidence::new(Some(PRIVACY_HIDDEN_FILENAME), Some(0.into()), Some(50.0005));
        let unknown = FileEvidence::new(Some(""), Some("0".into()), Some(0.));
        assert!(!raw.confirms(&unknown));
        assert!(raw.confirms(&hidden));
        assert!(raw.confirms(&FileEvidence::new(None, Some("123".into()), None)));
        assert!(raw.confirms(&hashed));
        assert!(!format!("{raw:?}").contains("One"));
        let mut evidence = hashed;
        assert!(!evidence.observe(raw.clone()));
        assert!(!evidence.observe(hidden));
        assert!(!evidence.observe(unknown));
        assert_eq!(evidence, raw);
        assert!(evidence.observe(FileEvidence::new(Some("One.1.webm"), None, None)));
        assert!(evidence.observe(raw.clone()));
        assert!(evidence.observe(FileEvidence::new(None, Some(124.into()), Some(50.))));
        assert!(evidence.observe(FileEvidence::new(None, None, Some(51.))));
        assert!(!evidence.observe(FileEvidence::new(Some("Two.webm"), None, Some(51.))));
    }

    #[test]
    fn url_privacy_matches_desktop_basename_decoding_and_preserves_exact_urls() {
        let name = "https://host/path/A%2520B-%7e%5F%2FSome%20File.mp4";
        let mut file = FileEvidence::new(Some(name), None, Some(1.));
        assert!(file.confirms(&FileEvidence::new(
            Some(&privacy_hash("SomeFilemp4")),
            None,
            None
        )));
        assert!(file.observe(FileEvidence::new(
            Some("https://else/Some%20File.mp4"),
            None,
            None
        )));
        assert_eq!(strip_filename_for_compare("a%ZZb%20c", false), "a%ZZbc");
        let size = FileEvidence::new(None, Some(123456789012_u64.into()), None);
        assert!(size.confirms(&FileEvidence::new(
            None,
            Some(privacy_hash("123456789012").into()),
            None
        )));
    }
}
