//! Native Rust codec for remote desktop streaming.
//! No external multimedia dependencies — pure Rust frame encoding.
//! Supported codecs:
//!   - "jpeg"   : built-in TurboJPEG-style JPEG (kept for compatibility)
//!   - "native" : raw RGBA frame with a small 16-byte header
//!     sent over the existing WebSocket binary tunnel.
//!
//! Protocol (protocol 1): each binary message is
//!   [x, y, width, height]  (4 x i32 little-endian)
//!   followed by the encoded payload.
//! For "native" the payload is the raw BGRA pixels.
//! desktop_format is sent immediately before the binary frame:
//!   {"type":"desktop_format","codec":"native","encoder":"builtin","preset":"auto",
//!    "bitstream":"raw","codec_string":"rgba8","width":..,"height":..,
//!    "coded_width":..,"coded_height":..,"stream_id":..,"sequence":..,"timestamp":..,"key":true,"packet_bytes":..}

use serde_json::{Value, json};

pub(super) struct Encoded {
    pub packet: Vec<u8>,
    pub format: Value,
}

pub(super) struct NativeEncoder {
    width: u32,
    height: u32,
}

impl NativeEncoder {
    pub(super) fn new(width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 || width > 65535 || height > 65535 {
            return Err("Invalid native frame dimensions".into());
        }
        Ok(Self { width, height })
    }

    /// Encode one BGRA frame into a native payload.
    /// Pixels must be BGRA8 (4 bytes per pixel).
    pub(super) fn encode(&self, pixels: &[u8], stream_id: u64, sequence: u64, timestamp: u64) -> Result<Encoded, String> {
        let expected = self.width as usize * self.height as usize * 4;
        if pixels.len() != expected {
            return Err(format!("Native frame expects {} bytes, got {}", expected, pixels.len()));
        }
        let mut framed = Vec::with_capacity(16 + pixels.len());
        for n in [0i32, 0i32, self.width as i32, self.height as i32] {
            framed.extend_from_slice(&n.to_le_bytes());
        }
        framed.extend_from_slice(pixels);
        let format = json!({
            "type":"desktop_format",
            "codec":"native",
            "encoder":"builtin",
            "preset":"auto",
            "bitstream":"raw",
            "codec_string":"rgba8",
            "width":self.width,
            "height":self.height,
            "coded_width":self.width,
            "coded_height":self.height,
            "stream_id":stream_id,
            "sequence":sequence,
            "timestamp":timestamp,
            "key":true,
            "packet_bytes":framed.len()
        });
        Ok(Encoded { packet: framed, format })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_encoder_round_trip() {
        let enc = NativeEncoder::new(4, 2).unwrap();
        let pixels: Vec<u8> = (0..(4*2*4)).map(|i| i as u8).collect();
        let encoded = enc.encode(&pixels, 1, 2, 3).unwrap();
        assert_eq!(encoded.packet.len(), 16 + 4*2*4);
        // Header: x=0,y=0,w=4,h=2 (4 i32 = 16 bytes)
        assert_eq!(&encoded.packet[0..4], &[0u8, 0, 0, 0]);
        assert_eq!(&encoded.packet[4..8], &[0u8, 0, 0, 0]);
        assert_eq!(&encoded.packet[8..12], &[4u8, 0, 0, 0]);
        assert_eq!(&encoded.packet[12..16], &[2u8, 0, 0, 0]);
        // Payload equals input
        assert_eq!(&encoded.packet[16..], &pixels);
        let fmt = encoded.format;
        assert_eq!(fmt["codec"], "native");
        assert_eq!(fmt["encoder"], "builtin");
        assert_eq!(fmt["bitstream"], "raw");
        assert_eq!(fmt["width"], 4);
        assert_eq!(fmt["height"], 2);
    }

    #[test]
    fn native_encoder_rejects_bad_dimensions() {
        assert!(NativeEncoder::new(0, 10).is_err());
        assert!(NativeEncoder::new(10, 0).is_err());
        assert!(NativeEncoder::new(70000, 10).is_err());
    }
}
