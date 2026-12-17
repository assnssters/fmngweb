//! Shell WebSocket wire helpers used by the native terminal transport.
//!
//! The server sends control state in binary messages prefixed with `WMC1`,
//! output acknowledgement capability as a four-byte `WMS1` hello, and terminal
//! output as text. Client control commands are short text messages.

use serde_json::Value;

pub const CONTROL_PREFIX: &[u8; 4] = b"WMC1";
pub const OUTPUT_ACK_HELLO: &[u8; 4] = b"WMS1";
pub const MAX_CONTROL_BYTES: usize = 16 * 1024;
pub const MAX_ACK_BYTES: u64 = 64 * 1024;

/// Binary handshake announcing output acknowledgements.
pub fn is_output_ack_hello(data: &[u8]) -> bool {
    data == OUTPUT_ACK_HELLO
}

/// Parse a `WMC1` control packet. Non-control or malformed packets return
/// `None`; callers must not close the connection for unknown binary messages
/// that are not control packets.
pub fn control_packet(data: &[u8]) -> Option<Value> {
    let payload = data.strip_prefix(CONTROL_PREFIX)?;
    if payload.is_empty() || payload.len() > MAX_CONTROL_BYTES {
        return None;
    }
    let value: Value = serde_json::from_slice(payload).ok()?;
    value.is_object().then_some(value)
}

/// Acknowledge bytes consumed by the terminal parser.
pub fn ack_message(bytes: usize) -> String {
    format!("\u{2}ack:{bytes}")
}

/// Resize message understood by the shell server (`\x01<cols>;<rows>`).
pub fn resize_message(rows: u16, cols: u16) -> String {
    format!("\u{1}{cols};{rows}")
}

/// Request or release terminal control.
pub fn control_message(take: bool) -> &'static str {
    if take {
        "\u{2}control:take"
    } else {
        "\u{2}control:release"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn control_packets_are_bounded_and_prefixed() {
        let mut packet = CONTROL_PREFIX.to_vec();
        packet.extend_from_slice(br#"{"controlled":true,"output_start":12}"#);
        let value = control_packet(&packet).unwrap();
        assert_eq!(value["controlled"], true);
        assert_eq!(value["output_start"], 12);
        assert!(control_packet(b"WMC1").is_none());
        assert!(control_packet(b"WMC1not json").is_none());
        assert!(control_packet(b"WMS1").is_none());
        assert!(control_packet(&[b'W'; MAX_CONTROL_BYTES + 8]).is_none());
        assert!(is_output_ack_hello(OUTPUT_ACK_HELLO));
    }

    #[test]
    fn client_messages_match_the_shell_protocol() {
        assert_eq!(ack_message(1024), "\u{2}ack:1024");
        assert_eq!(resize_message(24, 80), "\u{1}80;24");
        assert_eq!(control_message(true), "\u{2}control:take");
        assert_eq!(control_message(false), "\u{2}control:release");
        assert_eq!(json!(control_message(true)), "\u{2}control:take");
    }
}
