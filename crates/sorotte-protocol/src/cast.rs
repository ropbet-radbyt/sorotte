//! Ephemeral, point-to-point room casting commands, negotiated via Hello.
//! SDP contains credentials. Never log it or put it in roster or playlist state.
use crate::{ProtocolMessage, SetPayload};
use serde::Deserialize;
use serde_json::Value;

pub const KEY: &str = "sorotteCastV1";
pub const MAX_OFFER: usize = 12 * 1024;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    /// Room header discovery. Never consumes an answer or renews participation.
    Status,
    Poll,
    Start {
        room: String,
        offer: String,
    },
    Watch {
        id: u64,
    },
    Decide {
        id: u64,
        ticket: u64,
        allow: bool,
    },
    Join {
        id: u64,
        offer: String,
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
