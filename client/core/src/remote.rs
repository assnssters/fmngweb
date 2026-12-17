//! Wire-level helpers for the remote desktop protocol.
//!
//! JPEG and H.264 binary messages share a 16-byte little-endian signed
//! rectangle header. H.264 uses one full-desktop Annex B access unit per
//! message; JPEG may describe a damage rectangle. Metadata (`desktop_format`,
//! `desktop_size`, `codec_fallback`) arrives as JSON text immediately before
//! the binary frame it describes.

use serde_json::Value;

pub const FRAME_HEADER_BYTES: usize = 16;
pub const MAX_FRAME_BYTES: usize = 24 * 1024 * 1024;
pub const MAX_PIXELS: u64 = 8_388_608;

/// A validated rectangle from a binary desktop frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rectangle {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rectangle {
    pub fn is_full(self, desktop: (u32, u32)) -> bool {
        self.x == 0 && self.y == 0 && self.width == desktop.0 && self.height == desktop.1
    }
}

/// Split a binary frame into its rectangle header and encoded payload.
pub fn decode_frame(data: &[u8]) -> Option<(Rectangle, &[u8])> {
    if data.len() <= FRAME_HEADER_BYTES || data.len() > MAX_FRAME_BYTES {
        return None;
    }
    let read = |offset: usize| {
        i32::from_le_bytes(data[offset..offset + 4].try_into().expect("four bytes"))
    };
    let (x, y, width, height) = (read(0), read(4), read(8), read(12));
    if x < 0 || y < 0 || width <= 0 || height <= 0 {
        return None;
    }
    let (x, y, width, height) = (x as u32, y as u32, width as u32, height as u32);
    if width > 65_535
        || height > 65_535
        || u64::from(width).checked_mul(u64::from(height))? > MAX_PIXELS
        || x.checked_add(width).is_none()
        || y.checked_add(height).is_none()
    {
        return None;
    }
    Some((
        Rectangle {
            x,
            y,
            width,
            height,
        },
        &data[FRAME_HEADER_BYTES..],
    ))
}

/// Parse `desktop_format` metadata. Returns `None` for other JSON messages or
/// malformed metadata. Only `jpeg` and `h264` are accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopFormat {
    pub codec: String,
    pub encoder: String,
    pub video_protocol: u64,
    pub stream_id: Option<u64>,
    pub sequence: Option<u64>,
}

pub fn desktop_format(value: &Value) -> Option<DesktopFormat> {
    if value.get("type").and_then(Value::as_str) != Some("desktop_format") {
        return None;
    }
    let codec = value.get("codec").and_then(Value::as_str)?;
    if !matches!(codec, "jpeg" | "h264") {
        return None;
    }
    let encoder = value
        .get("encoder")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let video_protocol = value
        .get("video_protocol")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(DesktopFormat {
        codec: codec.to_owned(),
        encoder: encoder.to_owned(),
        video_protocol,
        stream_id: value.get("stream_id").and_then(Value::as_u64),
        sequence: value.get("sequence").and_then(Value::as_u64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frame_header_is_bounded_and_little_endian() {
        let mut data = Vec::new();
        for value in [1_i32, 2, 640, 480] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        data.extend_from_slice(&[0xff, 0xd8]);
        let (rect, payload) = decode_frame(&data).unwrap();
        assert_eq!(
            rect,
            Rectangle {
                x: 1,
                y: 2,
                width: 640,
                height: 480
            }
        );
        assert_eq!(payload, &[0xff, 0xd8]);
        assert!(decode_frame(&data[..16]).is_none());
        data[..4].copy_from_slice(&(-1_i32).to_le_bytes());
        assert!(decode_frame(&data).is_none());
        assert!(decode_frame(&[0; MAX_FRAME_BYTES + 1]).is_none());
    }

    #[test]
    fn metadata_rejects_unknown_codecs() {
        assert_eq!(
            desktop_format(&json!({"type":"desktop_format","codec":"h264","encoder":"libx264","video_protocol":1,"stream_id":4}))
                .unwrap()
                .codec,
            "h264"
        );
        assert!(desktop_format(&json!({"type":"desktop_format","codec":"vp9"})).is_none());
        assert!(desktop_format(&json!({"type":"desktop_size"})).is_none());
    }
}
