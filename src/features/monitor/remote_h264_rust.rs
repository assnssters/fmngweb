//! Persistent, in-process Rust H.264 encoder; the parent owns framing/metadata.
//!
//! Input is tightly packed visible BGRA. Odd right/bottom edges are repeated to
//! even dimensions before BT.601 limited-range I420 conversion. The CQP session
//! does not signal colour VUI: the parent must configure the matching decoder
//! colour space and correct SPS level signalling for its frame rate.

use oxideav_h264::encoder::session::{EncoderSession, SessionConfig};

const MAX_DIMENSION: u32 = 8192;
const MAX_CODED_PIXELS: usize = 8_388_608;
const MAX_PAYLOAD: usize = 24 * 1024 * 1024 - 16;

pub(super) struct NativeEncoder {
    session: EncoderSession,
    frame: I420Frame,
}

impl NativeEncoder {
    pub(super) fn new(
        width: u32,
        height: u32,
        fps: u32,
        quality: u8,
        effort: u8,
    ) -> Result<Self, String> {
        if effort > 2 {
            return Err("Rust H.264 effort must be in 0..=2".to_owned());
        }
        let frame = I420Frame::new(width, height)?;
        let mut config = SessionConfig::constant_qp(
            frame.dimensions.coded_width as u32,
            frame.dimensions.coded_height as u32,
            quality_qp(quality),
        )
        .with_effort(effort)
        .with_refs(1)
        .with_i_qp_offset(Some(0));
        config.b_frames = 0;
        config.cabac = false;
        config.gop_length = fps.clamp(1, 120) * 2;

        // oxideav's constructor/input APIs assert their preconditions. Geometry,
        // QP, effort, GOP and plane lengths are validated here, not catch_unwind:
        // release builds may abort on panic. This cannot mask a codec bug or OOM.
        let mut session = EncoderSession::new(config);
        // The standalone encoder starts no decoder or Rayon pool. Its scoped
        // encode/interpolation workers obey this budget and join before return.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(2));
        session.set_threads(threads);
        Ok(Self { session, frame })
    }

    pub(super) fn encode(&mut self, pixels: &[u8]) -> Result<Vec<u8>, String> {
        // Reject malformed input before conversion or advancing reference state.
        self.frame.convert(pixels)?;
        let encoded = self
            .session
            .encode_frame(&self.frame.y, &self.frame.u, &self.frame.v);
        // An output-limit error occurs after reference advancement: the parent
        // must discard this encoder rather than send a later dependent P frame.
        validate_payload_length(encoded.annex_b.len())?;
        // No lookahead/flush is needed with b_frames=0. Keep this session for P
        // prediction; the parent recreates it on quality/preset/geometry changes.
        Ok(encoded.annex_b)
    }
}

fn quality_qp(quality: u8) -> i32 {
    // Keep the existing H.264 slider scale: Quality 10 -> QP 40, 100 -> QP 12.
    let quality = i32::from(quality.clamp(10, 100));
    40 - (quality - 10) * 28 / 90
}

fn validate_payload_length(length: usize) -> Result<(), String> {
    if length == 0 || length > MAX_PAYLOAD {
        return Err("Rust H.264 access unit is empty or exceeds the packet limit".to_owned());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct Dimensions {
    width: usize,
    height: usize,
    coded_width: usize,
    coded_height: usize,
    input_bytes: usize,
    luma_bytes: usize,
}

impl Dimensions {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err("Rust H.264 dimensions must be in 1..=8192".to_owned());
        }
        // Addition is bounded above by 8193. This is the parent's even padding,
        // not the codec's internal macroblock grid (which it pads/crops itself).
        let coded_width = ((width + 1) & !1) as usize;
        let coded_height = ((height + 1) & !1) as usize;
        let luma_bytes = coded_width
            .checked_mul(coded_height)
            .filter(|&pixels| pixels <= MAX_CODED_PIXELS)
            .ok_or("Rust H.264 coded dimensions exceed the pixel limit")?;
        let (width, height) = (width as usize, height as usize);
        let input_bytes = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or("Rust H.264 BGRA size overflow")?;
        Ok(Self {
            width,
            height,
            coded_width,
            coded_height,
            input_bytes,
            luma_bytes,
        })
    }
}

struct I420Frame {
    dimensions: Dimensions,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl I420Frame {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        let dimensions = Dimensions::new(width, height)?;
        let plane = |length| -> Result<Vec<u8>, String> {
            let mut buffer = Vec::new();
            buffer
                .try_reserve_exact(length)
                .map_err(|_| "Unable to allocate Rust H.264 conversion buffer".to_owned())?;
            buffer.resize(length, 0);
            Ok(buffer)
        };
        Ok(Self {
            dimensions,
            y: plane(dimensions.luma_bytes)?,
            u: plane(dimensions.luma_bytes / 4)?,
            v: plane(dimensions.luma_bytes / 4)?,
        })
    }

    fn convert(&mut self, pixels: &[u8]) -> Result<(), String> {
        let d = self.dimensions;
        if pixels.len() != d.input_bytes {
            return Err(format!(
                "Rust H.264 expected {} tightly packed BGRA bytes, received {}",
                d.input_bytes,
                pixels.len()
            ));
        }
        let stride = d.width * 4;
        // Process each 2x2 group once. Repeating source coordinates handles odd
        // edges without allocating an intermediate padded BGRA frame. Every Y,
        // U and V sample is overwritten, so no stale scratch can leak into output.
        for row in (0..d.coded_height).step_by(2) {
            let top = row * stride;
            let bottom = (row + 1).min(d.height - 1) * stride;
            let y_top = row * d.coded_width;
            let y_bottom = y_top + d.coded_width;
            for col in (0..d.coded_width).step_by(2) {
                let left = col * 4;
                let right = (col + 1).min(d.width - 1) * 4;
                let (mut r_sum, mut g_sum, mut b_sum) = (0i32, 0i32, 0i32);
                for (source, target) in [
                    (top + left, y_top + col),
                    (top + right, y_top + col + 1),
                    (bottom + left, y_bottom + col),
                    (bottom + right, y_bottom + col + 1),
                ] {
                    let b = i32::from(pixels[source]);
                    let g = i32::from(pixels[source + 1]);
                    let r = i32::from(pixels[source + 2]);
                    // Integer BT.601 limited range, rounded to an 8-bit sample.
                    self.y[target] =
                        (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8;
                    r_sum += r;
                    g_sum += g;
                    b_sum += b;
                }
                let (r, g, b) = ((r_sum + 2) / 4, (g_sum + 2) / 4, (b_sum + 2) / 4);
                let chroma = (row / 2) * (d.coded_width / 2) + col / 2;
                self.u[chroma] =
                    (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                self.v[chroma] =
                    (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nal_types(bytes: &[u8]) -> Vec<u8> {
        let mut types = Vec::new();
        let mut index = 0;
        while index + 3 < bytes.len() {
            let prefix = if bytes[index..].starts_with(&[0, 0, 0, 1]) {
                4
            } else if bytes[index..].starts_with(&[0, 0, 1]) {
                3
            } else {
                index += 1;
                continue;
            };
            index += prefix;
            if index < bytes.len() {
                types.push(bytes[index] & 31);
            }
        }
        types
    }

    fn assert_idr(bytes: &[u8]) {
        let types = nal_types(bytes);
        assert!(types.contains(&7), "SPS missing: {types:?}");
        assert!(types.contains(&8), "PPS missing: {types:?}");
        assert!(types.contains(&5), "IDR missing: {types:?}");
    }

    fn scratch_identity(frame: &I420Frame) -> [(*const u8, usize, usize); 3] {
        [&frame.y, &frame.u, &frame.v].map(|plane| (plane.as_ptr(), plane.len(), plane.capacity()))
    }

    #[test]
    fn converter_matches_bt601_limited_primaries_and_ignores_alpha() {
        for (bgr, expected) in [
            ([0, 0, 0], [16, 128, 128]),
            ([255, 255, 255], [235, 128, 128]),
            ([0, 0, 255], [82, 90, 240]),
            ([0, 255, 0], [144, 54, 34]),
            ([255, 0, 0], [41, 240, 110]),
        ] {
            let mut frame = I420Frame::new(2, 2).unwrap();
            for alpha in [0, 127, 255] {
                frame
                    .convert(&[bgr[0], bgr[1], bgr[2], alpha].repeat(4))
                    .unwrap();
                assert_eq!(frame.y, [expected[0]; 4]);
                assert_eq!(frame.u, [expected[1]]);
                assert_eq!(frame.v, [expected[2]]);
            }
        }
    }

    #[test]
    fn converter_averages_all_four_pixels_for_chroma() {
        let mut frame = I420Frame::new(2, 2).unwrap();
        frame
            .convert(&[0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 0, 0, 0, 255])
            .unwrap();
        assert_eq!(frame.y, [82, 144, 41, 16]);
        assert_eq!(frame.u, [128]);
        assert_eq!(frame.v, [128]);
    }

    #[test]
    fn odd_dimensions_match_explicit_bgra_edge_repetition() {
        for (width, height) in [(1, 1), (1, 3), (3, 1), (3, 3), (5, 7), (4, 6)] {
            let mut frame = I420Frame::new(width, height).unwrap();
            let d = frame.dimensions;
            let pixels: Vec<u8> = (0..d.input_bytes)
                .map(|index| (index * 37 + 19) as u8)
                .collect();
            let mut padded = Vec::new();
            for row in 0..d.coded_height {
                for col in 0..d.coded_width {
                    let source = (row.min(d.height - 1) * d.width + col.min(d.width - 1)) * 4;
                    padded.extend_from_slice(&pixels[source..source + 4]);
                }
            }
            let mut reference =
                I420Frame::new(d.coded_width as u32, d.coded_height as u32).unwrap();
            frame.convert(&pixels).unwrap();
            reference.convert(&padded).unwrap();
            assert_eq!(frame.y, reference.y, "luma: {width}x{height}");
            assert_eq!(frame.u, reference.u, "Cb: {width}x{height}");
            assert_eq!(frame.v, reference.v, "Cr: {width}x{height}");
        }
    }

    #[test]
    fn dimensions_reject_overflow_and_oversized_even_padding_before_allocation() {
        for (width, height) in [
            (0, 1),
            (1, 0),
            (8193, 1),
            (1, 8193),
            (u32::MAX, u32::MAX),
            (8192, 8192),
            (8192, 1025),
            (1025, 8192),
        ] {
            assert!(Dimensions::new(width, height).is_err(), "{width}x{height}");
            assert!(NativeEncoder::new(width, height, 30, 50, 0).is_err());
        }
        for (width, height) in [(8192, 1024), (8191, 1023), (1024, 8192)] {
            let dimensions = Dimensions::new(width, height).unwrap();
            assert_eq!(dimensions.luma_bytes, MAX_CODED_PIXELS);
        }
        let smallest = Dimensions::new(1, 1).unwrap();
        assert_eq!((smallest.coded_width, smallest.coded_height), (2, 2));
        assert_eq!((smallest.input_bytes, smallest.luma_bytes), (4, 4));
    }

    #[test]
    fn invalid_input_does_not_change_or_reallocate_scratch() {
        let mut frame = I420Frame::new(3, 3).unwrap();
        frame.convert(&[0, 0, 255, 255].repeat(9)).unwrap();
        let before = (frame.y.clone(), frame.u.clone(), frame.v.clone());
        let identity = scratch_identity(&frame);
        for length in [0, 35, 37, 4096] {
            assert!(frame.convert(&vec![0; length]).is_err());
            assert_eq!(
                (&frame.y, &frame.u, &frame.v),
                (&before.0, &before.1, &before.2)
            );
            assert_eq!(scratch_identity(&frame), identity);
        }
    }

    #[test]
    fn conversion_reuses_and_overwrites_all_planes_including_padding() {
        let mut frame = I420Frame::new(3, 5).unwrap();
        let identity = scratch_identity(&frame);
        for (pixel, expected_y) in [([0, 0, 255, 255], 82), ([255, 255, 255, 0], 235)] {
            frame.convert(&pixel.repeat(15)).unwrap();
            assert_eq!(scratch_identity(&frame), identity);
            assert!(frame.y.iter().all(|&sample| sample == expected_y));
        }
        assert!(frame.u.iter().chain(&frame.v).all(|&sample| sample == 128));
    }

    #[test]
    fn quality_mapping_is_bounded_and_monotonic() {
        assert_eq!(quality_qp(0), 40);
        assert_eq!(quality_qp(10), 40);
        assert_eq!(quality_qp(55), 26);
        assert_eq!(quality_qp(100), 12);
        assert_eq!(quality_qp(255), 12);
        for quality in 0..u8::MAX {
            assert!(quality_qp(quality) >= quality_qp(quality + 1));
        }
        assert!(NativeEncoder::new(2, 2, 30, 50, 3).is_err());
        assert!(NativeEncoder::new(2, 2, 30, 50, 255).is_err());
    }

    #[test]
    fn payload_limit_leaves_room_for_parent_header() {
        assert!(validate_payload_length(0).is_err());
        assert!(validate_payload_length(1).is_ok());
        assert!(validate_payload_length(MAX_PAYLOAD).is_ok());
        assert!(validate_payload_length(MAX_PAYLOAD + 1).is_err());
        assert!(validate_payload_length(usize::MAX).is_err());
    }

    #[test]
    fn one_pixel_images_encode_at_every_supported_effort() {
        for effort in 0..=2 {
            let mut encoder = NativeEncoder::new(1, 1, 30, 70, effort).unwrap();
            assert_idr(&encoder.encode(&[0, 255, 0, 255]).unwrap());
            let delta = encoder.encode(&[0, 255, 0, 255]).unwrap();
            assert!(nal_types(&delta).contains(&1));
        }
    }

    #[test]
    fn encoding_reuses_conversion_scratch_and_rejects_bad_input_before_idr() {
        let mut encoder = NativeEncoder::new(3, 3, 30, 70, 0).unwrap();
        let identity = scratch_identity(&encoder.frame);
        assert!(encoder.encode(&[0; 35]).is_err());
        assert!(encoder.encode(&[0; 37]).is_err());
        assert_idr(&encoder.encode(&[0, 0, 255, 255].repeat(9)).unwrap());
        let delta = encoder.encode(&[255, 255, 255, 255].repeat(9)).unwrap();
        assert!(nal_types(&delta).contains(&1));
        assert_eq!(scratch_identity(&encoder.frame), identity);
        assert!(encoder.frame.y.iter().all(|&sample| sample == 235));
    }

    #[test]
    fn persistent_session_outputs_idr_then_compressed_p_then_periodic_idr() {
        let mut encoder = NativeEncoder::new(32, 32, 1, 70, 0).unwrap();
        let pixels = [80, 120, 160, 255].repeat(32 * 32);
        let first = encoder.encode(&pixels).unwrap();
        let delta = encoder.encode(&pixels).unwrap();
        let next_gop = encoder.encode(&pixels).unwrap();
        assert_idr(&first);
        assert_idr(&next_gop);
        let types = nal_types(&delta);
        assert!(types.contains(&1) && !types.contains(&5), "{types:?}");
        assert!(delta.len() < first.len());
        assert!(delta.len() < 32 * 32 * 3 / 2);
        assert_eq!(encoder.session.frames_encoded(), 3);
        assert!(encoder.session.finish().is_empty());
    }

    #[test]
    fn quality_changes_actual_compressed_bitstream_size_at_fastest_effort() {
        let mut pixels = Vec::new();
        for row in 0usize..48 {
            for col in 0usize..64 {
                let shade = (32 + (col * 17 + row * 29 + col * row % 67) % 192) as u8;
                pixels.extend_from_slice(&[shade, shade, shade, 255]);
            }
        }
        let mut low = NativeEncoder::new(64, 48, 30, 10, 0).unwrap();
        let mut high = NativeEncoder::new(64, 48, 30, 100, 0).unwrap();
        let low_bytes = low.encode(&pixels).unwrap();
        let high_bytes = high.encode(&pixels).unwrap();
        assert_idr(&low_bytes);
        assert_idr(&high_bytes);
        assert_ne!(low_bytes, high_bytes);
        // This deterministic textured fixture tests that Quality reaches real
        // quantization; not every individual live P packet must grow with it.
        assert!(
            high_bytes.len() > low_bytes.len(),
            "Quality must affect compression: low={}, high={}",
            low_bytes.len(),
            high_bytes.len()
        );
        assert!(nal_types(&low.encode(&pixels).unwrap()).contains(&1));
        assert!(nal_types(&high.encode(&pixels).unwrap()).contains(&1));
    }

    #[test]
    fn encoder_is_send_and_worker_budget_is_bounded() {
        fn assert_send<T: Send>() {}
        assert_send::<NativeEncoder>();
        let encoder = NativeEncoder::new(2, 2, u32::MAX, 50, 0).unwrap();
        let available = std::thread::available_parallelism().map_or(1, |n| n.get());
        assert!((1..=2).contains(&encoder.session.threads()));
        assert!(encoder.session.threads() <= available);
    }
}
