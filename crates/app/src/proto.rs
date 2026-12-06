//! What the relay and the app say to each other before pairing, and the limits both apply.

use overlap_core::session::MAX_FRAME;
use serde::{Deserialize, Serialize};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::Message;

/// Room numbers the relay hands out; a code starts with one.
pub const ROOMS: std::ops::Range<u32> = 10_000..100_000;

/// Control messages from the relay, sent as WebSocket text before and at pairing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    /// A room was opened for this code.
    Room(u32),
    /// The partner has joined; binary messages flow from here on.
    Paired,
    /// The relay refused: "busy", "no such room" or "too many attempts".
    Error(String),
}

impl Control {
    pub fn message(&self) -> Message {
        Message::Text(serde_json::to_string(self).expect("serialize").into())
    }

    pub fn parse(text: &str) -> Option<Control> {
        serde_json::from_str(text).ok()
    }
}

pub fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(MAX_FRAME + 1024)).max_frame_size(Some(MAX_FRAME + 1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_messages_round_trip() {
        for c in [Control::Room(12345), Control::Paired, Control::Error("busy".into())] {
            let Message::Text(t) = c.message() else { panic!() };
            assert_eq!(Control::parse(&t), Some(c));
        }
    }
}
