//! Ephemeral, point-to-point room casting commands, negotiated via Hello.
//! SDP contains credentials. Never log it or put it in roster or playlist state.
use crate::{ProtocolMessage, SetPayload};
use serde::Deserialize;
use serde_json::Value;

pub const KEY: &str = "sorotteCastV2";
pub const MAX_OFFER: usize = 12 * 1024;

/// Both video layers and all receivers use the same codec. Older clients
/// omit this field and only negotiate H.264.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub enum VideoCodec {
    #[default]
    H264,
    H265,
    #[serde(rename = "AV1")]
    Av1,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    /// Room header discovery. Never consumes an answer or renews participation.
    Status,
    Poll,
    Start {
        room: String,
        offer: String,
        #[serde(default)]
        codec: VideoCodec,
        #[serde(default, rename = "fullHd")]
        full_hd: bool,
    },
    Join {
        id: u64,
        offer: String,
        #[serde(default)]
        codec: VideoCodec,
        #[serde(default, rename = "fullHd")]
        full_hd: bool,
    },
    Leave {
        id: u64,
    },
}

pub fn message(payload: Value) -> ProtocolMessage {
    let mut set = SetPayload::default();
    set.extra.insert(KEY.into(), payload);
    ProtocolMessage::set(set)
}

#[test]
fn cast_uses_one_redacted_set_extension() {
    let m = message(serde_json::json!({"op":"start","room":"demo","offer":"private-data"}));
    assert!(!format!("{m:?}").contains("private-data"));
    let line = crate::encode_message_line(&m).unwrap();
    let parsed = crate::decode_message_lines(&line).unwrap();
    assert_eq!(parsed, [m]);
    assert!(
        serde_json::from_str::<Request>(r#"{"op":"watch","id":1,"username":"forged"}"#).is_err()
    );
}

#[test]
fn hd_casting_is_explicit_for_each_participant() {
    use serde_json::json;
    for command in [
        json!({"op":"start","room":"demo","offer":"sdp"}),
        json!({"op":"join","id":1,"offer":"sdp"}),
    ] {
        for value in [None, Some(false), Some(true)] {
            let mut request = command.clone();
            if let Some(flag) = value {
                request["fullHd"] = json!(flag);
            }
            match serde_json::from_value::<Request>(request).unwrap() {
                Request::Start { full_hd, codec, .. } | Request::Join { full_hd, codec, .. } => {
                    assert_eq!(codec, VideoCodec::H264);
                    assert_eq!(full_hd, value.unwrap_or(false))
                }
                _ => panic!("expected a media offer"),
            }
        }
        let mut malformed = command;
        malformed["fullHd"] = json!("yes");
        assert!(serde_json::from_value::<Request>(malformed).is_err());
    }
}
