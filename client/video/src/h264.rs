use std::sync::Arc;
use std::time::{Duration, Instant};

use openh264::formats::YUVSource;

use crate::yuv::{self, Crop, Matrix, Plane};
use crate::{
    DecodeError, DecoderBackend, DecoderMode, DecoderPreference, FrameMetadata, PlatformContext,
    RenderedFrame, Shared, VideoPacket, lock, publish, rgba_len,
};

const MAX_PARAMETER_BYTES: usize = 64 * 1024;

pub(crate) struct Stream {
    preference: DecoderPreference,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    context: PlatformContext,
    shared: Arc<Shared>,
    backend: Option<Backend>,
    dimensions: Option<(u32, u32)>,
    metadata: Option<FrameMetadata>,
    parameters: Vec<u8>,
    valid_sps: bool,
    waiting_idr: bool,
    force_cpu: bool,
    started: Option<Instant>,
    output_seen: bool,
}

enum Backend {
    Cpu(openh264::decoder::Decoder),
    #[cfg(all(feature = "android-mediacodec", target_os = "android"))]
    Android(crate::android::MediaCodec),
    #[cfg(all(
        feature = "desktop-ffmpeg",
        any(target_os = "linux", target_os = "windows")
    ))]
    Ffmpeg(crate::ffmpeg::Ffmpeg),
}

impl Stream {
    pub(crate) fn new(
        preference: DecoderPreference,
        #[cfg_attr(not(target_os = "android"), allow(dead_code))] context: PlatformContext,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            preference,
            context,
            shared,
            backend: None,
            dimensions: None,
            metadata: None,
            parameters: Vec::new(),
            valid_sps: false,
            waiting_idr: true,
            force_cpu: false,
            started: None,
            output_seen: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.backend.take();
        self.dimensions = None;
        self.metadata = None;
        self.parameters.clear();
        self.valid_sps = false;
        self.waiting_idr = true;
        self.started = None;
        self.output_seen = false;
    }

    pub(crate) fn feed(&mut self, packet: &VideoPacket) -> Result<(), DecodeError> {
        let dimensions = (packet.metadata.width, packet.metadata.height);
        if self.dimensions.is_some_and(|d| d != dimensions) {
            self.reset();
        }
        self.dimensions = Some(dimensions);
        self.metadata = Some(packet.metadata);
        let inspection = inspect(&packet.data, dimensions)?;
        if inspection.has_sps {
            self.valid_sps = true;
            self.parameters.clear();
        }
        for nal in annex_b_nals(&packet.data)? {
            if matches!(nal[0] & 31, 7 | 8) {
                if self.parameters.len().saturating_add(nal.len() + 4) > MAX_PARAMETER_BYTES {
                    return Err(DecodeError::LimitExceeded(
                        "H.264 parameter sets exceed 64 KiB",
                    ));
                }
                self.parameters.extend_from_slice(&[0, 0, 0, 1]);
                self.parameters.extend_from_slice(nal);
            }
        }
        if !self.valid_sps {
            lock(&self.shared.status).needs_keyframe = true;
            return Err(DecodeError::InvalidData(
                "H.264 needs a validated SPS before slices".into(),
            ));
        }
        if self.waiting_idr && !inspection.has_idr {
            lock(&self.shared.status).needs_keyframe = true;
            // SPS/PPS can arrive separately. Keep them, but do not decode P/B frames.
            return Ok(());
        }
        if self.backend.is_none() {
            match self.initialize(dimensions) {
                Ok(backend) => self.backend = Some(backend),
                Err(error) => {
                    let mut status = lock(&self.shared.status);
                    status.mode = DecoderMode::Failed;
                    status.hardware_verified = false;
                    return Err(error);
                }
            }
            // Parameter sets may have arrived in separate messages or before fallback.
            if !inspection.has_sps && !self.parameters.is_empty() {
                let params = std::mem::take(&mut self.parameters);
                let result = self.decode(&params);
                self.parameters = params;
                result?;
            }
        }
        self.waiting_idr = false;
        lock(&self.shared.status).needs_keyframe = false;
        self.started.get_or_insert_with(Instant::now);
        match self.decode(&packet.data) {
            Ok(()) => Ok(()),
            Err(error) => {
                let hardware = !matches!(self.backend, Some(Backend::Cpu(_)));
                self.handle_failure(error.clone(), hardware)?;
                if hardware && self.preference == DecoderPreference::Auto && inspection.has_idr {
                    self.feed(packet)
                } else {
                    Err(error)
                }
            }
        }
    }

    fn initialize(&mut self, dimensions: (u32, u32)) -> Result<Backend, DecodeError> {
        if self.preference != DecoderPreference::Cpu && !self.force_cpu {
            match self.hardware(dimensions) {
                Ok(backend) => return Ok(backend),
                Err(error) if self.preference == DecoderPreference::Auto => {
                    lock(&self.shared.status).last_error =
                        Some(format!("hardware fallback: {error}"));
                    self.force_cpu = true;
                }
                Err(error) => return Err(error),
            }
        }
        let decoder = openh264::decoder::Decoder::new()
            .map_err(|e| DecodeError::Codec(format!("OpenH264 initialization: {e}")))?;
        let mut status = lock(&self.shared.status);
        status.backend = DecoderBackend::OpenH264;
        status.mode = DecoderMode::Cpu;
        status.decoder_name = "OpenH264 (bundled CPU)".into();
        status.hardware_verified = false;
        Ok(Backend::Cpu(decoder))
    }

    fn hardware(&self, dimensions: (u32, u32)) -> Result<Backend, DecodeError> {
        #[cfg(all(feature = "android-mediacodec", target_os = "android"))]
        {
            let vm = self.context.java_vm.as_ref().ok_or_else(|| {
                DecodeError::Unsupported(
                    "Android hardware discovery requires with_android_vm".into(),
                )
            })?;
            let decoder = crate::android::MediaCodec::new(vm, dimensions)?;
            let mut status = lock(&self.shared.status);
            status.backend = DecoderBackend::AndroidMediaCodec;
            status.mode = DecoderMode::Pending;
            status.hardware_verified = false;
            status.decoder_name = decoder.name().to_owned();
            Ok(Backend::Android(decoder))
        }
        #[cfg(all(
            feature = "desktop-ffmpeg",
            any(target_os = "linux", target_os = "windows")
        ))]
        {
            let decoder = crate::ffmpeg::Ffmpeg::new(dimensions, Arc::clone(&self.shared))?;
            let mut status = lock(&self.shared.status);
            status.backend = decoder.backend();
            status.mode = DecoderMode::Pending;
            status.hardware_verified = false;
            status.decoder_name = decoder.name().to_owned();
            Ok(Backend::Ffmpeg(decoder))
        }
        #[cfg(not(any(
            all(feature = "android-mediacodec", target_os = "android"),
            all(
                feature = "desktop-ffmpeg",
                any(target_os = "linux", target_os = "windows")
            )
        )))]
        {
            let _ = dimensions;
            Err(DecodeError::Unsupported(
                "hardware decoder feature is disabled on this target".into(),
            ))
        }
    }

    fn decode(&mut self, data: &[u8]) -> Result<(), DecodeError> {
        let Some(backend) = self.backend.as_mut() else {
            return Ok(());
        };
        let output = match backend {
            Backend::Cpu(decoder) => {
                let decoded = decoder
                    .decode(data)
                    .map_err(|e| DecodeError::Codec(format!("OpenH264: {e}")))?;
                if let Some(frame) = decoded {
                    let (width, height) = frame.dimensions();
                    if Some((width as u32, height as u32)) != self.dimensions {
                        return Err(DecodeError::InvalidData(
                            "decoded H.264 dimensions differ from metadata".into(),
                        ));
                    }
                    let (ys, us, vs) = frame.strides();
                    Some(yuv::convert(
                        Plane {
                            data: frame.y(),
                            row_stride: ys,
                            pixel_stride: 1,
                        },
                        Plane {
                            data: frame.u(),
                            row_stride: us,
                            pixel_stride: 1,
                        },
                        Plane {
                            data: frame.v(),
                            row_stride: vs,
                            pixel_stride: 1,
                        },
                        Crop {
                            left: 0,
                            top: 0,
                            width: width as u32,
                            height: height as u32,
                        },
                        Matrix::Bt601Limited,
                    )?)
                } else {
                    None
                }
            }
            #[cfg(all(feature = "android-mediacodec", target_os = "android"))]
            Backend::Android(decoder) => {
                decoder.feed(data)?;
                decoder.poll()?
            }
            #[cfg(all(
                feature = "desktop-ffmpeg",
                any(target_os = "linux", target_os = "windows")
            ))]
            Backend::Ffmpeg(decoder) => {
                decoder.feed(data)?;
                decoder.poll()?
            }
        };
        if let Some(frame) = output {
            self.output(frame);
        }
        Ok(())
    }

    pub(crate) fn poll(&mut self) -> Result<(), DecodeError> {
        let result = match self.backend.as_mut() {
            None | Some(Backend::Cpu(_)) => return Ok(()),
            #[cfg(all(feature = "android-mediacodec", target_os = "android"))]
            Some(Backend::Android(decoder)) => decoder.poll(),
            #[cfg(all(
                feature = "desktop-ffmpeg",
                any(target_os = "linux", target_os = "windows")
            ))]
            Some(Backend::Ffmpeg(decoder)) => decoder.poll(),
        };
        match result {
            Ok(Some(frame)) => {
                self.output(frame);
                Ok(())
            }
            Ok(None)
                if !self.output_seen
                    && self
                        .started
                        .is_some_and(|s| s.elapsed() > Duration::from_secs(3)) =>
            {
                self.handle_failure(
                    DecodeError::Codec("hardware decoder produced no frame within 3 s".into()),
                    true,
                )
            }
            Ok(None) => Ok(()),
            Err(error) => self.handle_failure(error, true),
        }
    }

    fn output(&mut self, frame: RenderedFrame) {
        self.output_seen = true;
        let hardware = !matches!(self.backend, Some(Backend::Cpu(_)));
        {
            let mut status = lock(&self.shared.status);
            status.mode = if hardware {
                DecoderMode::Hardware
            } else {
                DecoderMode::Cpu
            };
            status.hardware_verified = hardware;
            status.needs_keyframe = false;
        }
        if let Some(metadata) = self.metadata {
            publish(&self.shared, metadata, frame);
        }
    }

    fn handle_failure(&mut self, error: DecodeError, hardware: bool) -> Result<(), DecodeError> {
        self.backend.take();
        self.waiting_idr = true;
        self.started = None;
        self.output_seen = false;
        let mut status = lock(&self.shared.status);
        status.hardware_verified = false;
        status.needs_keyframe = true;
        status.last_error = Some(error.to_string());
        if hardware && self.preference == DecoderPreference::Auto {
            self.force_cpu = true;
            status.backend = DecoderBackend::OpenH264;
            status.mode = DecoderMode::Pending;
            status.decoder_name = "OpenH264 (waiting for fallback IDR)".into();
            Ok(())
        } else {
            status.mode = DecoderMode::Failed;
            Err(error)
        }
    }
}

#[derive(Default)]
struct Inspection {
    has_sps: bool,
    has_idr: bool,
}

fn inspect(data: &[u8], dimensions: (u32, u32)) -> Result<Inspection, DecodeError> {
    let mut result = Inspection::default();
    let mut pictures = 0_u32;
    for nal in annex_b_nals(data)? {
        if nal[0] & 0x80 != 0 {
            return Err(invalid("forbidden H.264 NAL bit"));
        }
        match nal[0] & 31 {
            7 => {
                validate_sps(nal, dimensions)?;
                result.has_sps = true;
            }
            5 => {
                result.has_idr = true;
                pictures += 1;
            }
            1 | 6 | 8 | 9 | 10 | 11 | 12 => {}
            _ => return Err(invalid("unsupported H.264 NAL unit type")),
        }
        if pictures > 256 {
            return Err(DecodeError::LimitExceeded("too many H.264 slices"));
        }
    }
    Ok(result)
}

fn invalid(message: &str) -> DecodeError {
    DecodeError::InvalidData(message.into())
}

/// A bounded NAL list; no decoding or native allocation occurs before SPS checks.
fn annex_b_nals(data: &[u8]) -> Result<Vec<&[u8]>, DecodeError> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..].starts_with(&[0, 0, 1]) {
            starts.push((i, i + 3));
            i += 3;
        } else if data[i..].starts_with(&[0, 0, 0, 1]) {
            starts.push((i, i + 4));
            i += 4;
        } else {
            i += 1;
        }
        if starts.len() > 512 {
            return Err(DecodeError::LimitExceeded("too many H.264 NAL units"));
        }
    }
    let Some(&(first, _)) = starts.first() else {
        return Err(invalid("expected Annex B start code"));
    };
    if data[..first].iter().any(|b| *b != 0) {
        return Err(invalid("bytes before Annex B start code"));
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (index, &(_, start)) in starts.iter().enumerate() {
        let end = starts.get(index + 1).map_or(data.len(), |&(pos, _)| pos);
        let mut nal = &data[start..end];
        while nal.last() == Some(&0) {
            nal = &nal[..nal.len() - 1];
        }
        if nal.is_empty() {
            return Err(invalid("empty H.264 NAL unit"));
        }
        nals.push(nal);
    }
    Ok(nals)
}

struct Bits {
    data: Vec<u8>,
    position: usize,
}

impl Bits {
    fn rbsp(nal: &[u8]) -> Result<Self, DecodeError> {
        if nal.len() > MAX_PARAMETER_BYTES {
            return Err(DecodeError::LimitExceeded("H.264 SPS exceeds 64 KiB"));
        }
        let mut data = Vec::with_capacity(nal.len());
        let mut zeros = 0;
        for &byte in &nal[1..] {
            if zeros >= 2 && byte == 3 {
                zeros = 0;
                continue;
            }
            data.push(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        Ok(Self { data, position: 0 })
    }

    fn bits(&mut self, count: usize) -> Result<u32, DecodeError> {
        if count > 32 || self.position.saturating_add(count) > self.data.len() * 8 {
            return Err(invalid("truncated H.264 SPS"));
        }
        let mut value = 0;
        for _ in 0..count {
            value = (value << 1)
                | u32::from((self.data[self.position / 8] >> (7 - self.position % 8)) & 1);
            self.position += 1;
        }
        Ok(value)
    }

    fn ue(&mut self) -> Result<u32, DecodeError> {
        let mut zeros = 0;
        while self.bits(1)? == 0 {
            zeros += 1;
            if zeros > 30 {
                return Err(invalid("oversized H.264 Exp-Golomb value"));
            }
        }
        Ok(((1_u32 << zeros) - 1) + self.bits(zeros)?)
    }

    fn se(&mut self) -> Result<i32, DecodeError> {
        let value = self.ue()?;
        Ok(if value & 1 == 0 {
            -(value as i32 / 2)
        } else {
            (value as i32 + 1) / 2
        })
    }
}

fn validate_sps(nal: &[u8], expected: (u32, u32)) -> Result<(), DecodeError> {
    let mut b = Bits::rbsp(nal)?;
    let profile = b.bits(8)?;
    b.bits(16)?; // constraints and level
    if b.ue()? > 31 {
        return Err(invalid("SPS id exceeds 31"));
    }
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        if b.ue()? != 1 {
            return Err(invalid("only H.264 4:2:0 is supported"));
        }
        if b.ue()? != 0 || b.ue()? != 0 {
            return Err(invalid("only 8-bit H.264 is supported"));
        }
        b.bits(1)?;
        if b.bits(1)? != 0 {
            for list in 0..8 {
                if b.bits(1)? != 0 {
                    let mut last = 8_i32;
                    let mut next = 8_i32;
                    for _ in 0..if list < 6 { 16 } else { 64 } {
                        if next != 0 {
                            next = (last + b.se()?.rem_euclid(256)).rem_euclid(256);
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    } else if !matches!(profile, 66 | 77 | 88) {
        return Err(invalid("unsupported H.264 profile"));
    }
    if b.ue()? > 12 {
        return Err(invalid("invalid H.264 frame number size"));
    }
    match b.ue()? {
        0 => {
            if b.ue()? > 12 {
                return Err(invalid("invalid H.264 POC size"));
            }
        }
        1 => {
            b.bits(1)?;
            b.se()?;
            b.se()?;
            let count = b.ue()?;
            if count > 255 {
                return Err(invalid("oversized H.264 POC cycle"));
            }
            for _ in 0..count {
                b.se()?;
            }
        }
        2 => {}
        _ => return Err(invalid("invalid H.264 POC type")),
    }
    if b.ue()? > 4 {
        return Err(DecodeError::LimitExceeded(
            "H.264 supports at most four reference frames",
        ));
    }
    b.bits(1)?;
    let width = b
        .ue()?
        .checked_add(1)
        .and_then(|v| v.checked_mul(16))
        .ok_or_else(|| invalid("H.264 coded width overflow"))?;
    let height = b
        .ue()?
        .checked_add(1)
        .and_then(|v| v.checked_mul(16))
        .ok_or_else(|| invalid("H.264 coded height overflow"))?;
    if b.bits(1)? != 1 {
        return Err(invalid("interlaced H.264 is not supported"));
    }
    rgba_len(width, height)?;
    b.bits(1)?;
    let mut crop_x = 0;
    let mut crop_y = 0;
    if b.bits(1)? != 0 {
        crop_x = b
            .ue()?
            .checked_add(b.ue()?)
            .and_then(|v| v.checked_mul(2))
            .ok_or_else(|| invalid("H.264 crop overflow"))?;
        crop_y = b
            .ue()?
            .checked_add(b.ue()?)
            .and_then(|v| v.checked_mul(2))
            .ok_or_else(|| invalid("H.264 crop overflow"))?;
    }
    let visible = (width.checked_sub(crop_x), height.checked_sub(crop_y));
    if visible != (Some(expected.0), Some(expected.1)) {
        return Err(invalid("SPS dimensions differ from frame metadata"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::encoder::Encoder;
    use openh264::formats::{RgbSliceU8, YUVBuffer};

    #[test]
    fn native_h264_roundtrip_preserves_stream_state() {
        let mut encoder = Encoder::new().unwrap();
        let shared = Arc::new(Shared::default());
        let mut stream = Stream::new(
            DecoderPreference::Cpu,
            PlatformContext::default(),
            Arc::clone(&shared),
        );
        let metadata = FrameMetadata::full_desktop(64, 48);
        for index in 0..3 {
            let rgb = vec![60 + index * 20; 64 * 48 * 3];
            let yuv = YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb, (64, 48)));
            let data = encoder.encode(&yuv).unwrap().to_vec();
            stream
                .feed(&VideoPacket {
                    codec: crate::VideoCodec::H264,
                    metadata,
                    data,
                })
                .unwrap();
            let output = lock(&shared.latest).take().expect("native H.264 frame");
            assert_eq!(output.frame.rgba.len(), 64 * 48 * 4);
            assert!(
                output
                    .frame
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[3] == 255)
            );
            assert!((i32::from(output.frame.rgba[0]) - i32::from(60 + index * 20)).abs() < 12);
        }
        assert_eq!(lock(&shared.status).mode, DecoderMode::Cpu);
        assert!(!lock(&shared.status).hardware_verified);
    }

    #[test]
    fn validates_sps_before_native_allocation() {
        let mut encoder = Encoder::new().unwrap();
        let rgb = vec![128; 64 * 48 * 3];
        let yuv = YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb, (64, 48)));
        let data = encoder.encode(&yuv).unwrap().to_vec();
        assert!(inspect(&data, (64, 48)).unwrap().has_sps);
        assert!(inspect(&data, (128, 48)).is_err());
        assert!(inspect(&[0, 0, 0, 1, 0x67, 0xff], (64, 48)).is_err());
        assert!(annex_b_nals(&[0, 0, 0, 1]).is_err());
        assert!(annex_b_nals(&[0, 0, 1, 0x65, 1]).is_ok());
        let mut bits = Bits {
            data: vec![0; 32],
            position: 0,
        };
        assert!(bits.ue().is_err());
    }

    #[test]
    fn reset_requires_fresh_sps_and_keyframe() {
        let shared = Arc::new(Shared::default());
        let mut stream = Stream::new(
            DecoderPreference::Cpu,
            PlatformContext::default(),
            Arc::clone(&shared),
        );
        let packet = VideoPacket {
            codec: crate::VideoCodec::H264,
            metadata: FrameMetadata::full_desktop(64, 48),
            data: vec![0, 0, 0, 1, 0x41, 0x80],
        };
        assert!(stream.feed(&packet).is_err());
        assert!(stream.backend.is_none());
        assert!(lock(&shared.status).needs_keyframe);
    }
}
