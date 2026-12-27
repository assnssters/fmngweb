//! State owned by exactly one viewer. Capture, encode, send and decode all
//! share the same frame credit; idle ticks return theirs immediately.
use super::{
    CaptureConfig, DesktopFrame, JpegEncoder, OwnedSemaphorePermit, Rect, capture_rect,
    damage_rect, full_frame_damage, remote_h264,
};
use std::time::{Duration, Instant};

enum Video {
    Untried,
    Active(remote_h264::Encoder),
    // A fresh IDR needs a new encoder, but GPU selection may have already
    // ruled out several candidates before finding one that works.
    Restart(remote_h264::EncoderChoice),
    Rejected,
}

pub(super) struct StreamEncoder {
    jpeg: JpegEncoder,
    video: Video,
    previous: Vec<u8>,
    size: (u32, u32),
    started: Instant,
    last_change: Instant,
    last_full: Instant,
    stream: u64,
    sequence: u64,
}

impl StreamEncoder {
    pub(super) fn new() -> Result<Self, String> {
        let now = Instant::now();
        Ok(Self {
            jpeg: JpegEncoder::new()?,
            video: Video::Untried,
            previous: Vec::new(),
            size: (0, 0),
            started: now,
            last_change: now,
            last_full: now,
            stream: 1,
            sequence: 0,
        })
    }

    pub(super) fn reset(&mut self, retry_codec: bool) {
        if retry_codec {
            self.video = Video::Untried;
        } else if let Video::Active(encoder) = &self.video {
            self.video = Video::Restart(encoder.choice());
        }
        self.previous.clear();
        self.stream += 1;
        self.last_change = Instant::now();
    }

    pub(super) fn interval(&self, cfg: &CaptureConfig) -> Duration {
        let (mut fps, _, _) = cfg.encoding_settings();
        if self.last_change.elapsed() >= Duration::from_secs(2) {
            fps = fps.min(12);
        }
        Duration::from_secs_f64(1.0 / f64::from(fps))
    }

    async fn video_frame(
        &mut self,
        cfg: &CaptureConfig,
        choice: remote_h264::EncoderChoice,
        pixels: &[u8],
    ) -> Result<remote_h264::Encoded, String> {
        self.sequence += 1;
        let timestamp = self.started.elapsed().as_micros() as u64;
        if let Video::Active(encoder) = &mut self.video {
            return tokio::time::timeout(
                remote_h264::ENCODE_TIMEOUT,
                encoder.encode(pixels, self.stream, self.sequence, timestamp),
            )
            .await
            .map_err(|_| "H.264 encoder timed out".to_string())?;
        }
        let (fps, quality, preset) = cfg.encoding_settings();
        let options = remote_h264::EncodeConfig {
            choice,
            width: self.size.0,
            height: self.size.1,
            fps,
            quality,
            preset: preset.to_owned(),
        };
        let (encoder, frame) =
            remote_h264::Encoder::start(options, pixels, self.stream, self.sequence, timestamp)
                .await?;
        self.video = Video::Active(encoder);
        Ok(frame)
    }

    pub(super) async fn encode(
        &mut self,
        cfg: &CaptureConfig,
        (pixels, width, height): (&[u8], u32, u32),
        credit: OwnedSemaphorePermit,
    ) -> Result<Option<DesktopFrame>, String> {
        let full = capture_rect(pixels, width, height).ok_or("Invalid desktop frame")?;
        let size = (self.size != (width, height)).then_some((width, height));
        if let Some(dimensions) = size {
            self.reset(false);
            // A resolution change invalidates the entire reference image.
            // Avoid Vec's geometric growth past the raw frame limit and let a
            // long-lived thumbnail drop its old full-resolution scratch.
            if self.previous.capacity() > 2 * pixels.len() {
                self.previous = Vec::new();
                self.jpeg.buffer = Vec::new();
            }
            self.previous
                .try_reserve_exact(pixels.len())
                .map_err(|e| e.to_string())?;
            self.size = dimensions;
        }
        let refresh = self.last_full.elapsed() >= Duration::from_secs(10);
        let video = match self.video {
            Video::Rejected => None,
            Video::Restart(choice) => Some(choice),
            _ => cfg.h264,
        };
        // A heartbeat always sends the whole screen. Use the same RGB-only
        // change detection as video, stopping at the first changed pixel.
        let scan = if video.is_some() || refresh {
            full_frame_damage
        } else {
            damage_rect
        };
        let damage = scan(pixels, &self.previous, width, height, false);
        let Some(rect) = damage.or(refresh.then_some(full)) else {
            return Ok(None);
        };
        let (_, quality, _) = cfg.encoding_settings();
        let mut format = None;
        let mut fallback = None;
        let packet = if let Some(choice) = video {
            if matches!(self.video, Video::Untried) {
                self.jpeg.buffer = Vec::new();
            }
            match self.video_frame(cfg, choice, pixels).await {
                Ok(frame) => {
                    format = Some(frame.format);
                    frame.packet // Already framed by the H.264 encoder.
                }
                Err(error) => {
                    if let Video::Active(mut encoder) =
                        std::mem::replace(&mut self.video, Video::Rejected)
                    {
                        encoder.stop().await;
                    }
                    // The first JPEG after a failed delta must replace the whole
                    // image. Only a codec or encoder change allows a retry.
                    fallback = Some(error);
                    self.jpeg.encode_rect(pixels, width, full, quality)?
                }
            }
        } else {
            self.jpeg.encode_rect(pixels, width, rect, quality)?
        };
        if let Some(changed) = damage {
            self.remember(pixels, changed);
        } else {
            // A padding-only or identical heartbeat needs neither a second
            // comparison nor a frame copy, and must keep idle pacing.
            self.last_full = Instant::now();
        }
        Ok(Some(DesktopFrame {
            credit,
            packet,
            size,
            format,
            fallback,
        }))
    }

    fn remember(&mut self, pixels: &[u8], rect: Rect) {
        let now = Instant::now();
        if (rect.width, rect.height) == self.size {
            self.last_full = now;
            self.previous.clear();
            self.previous.extend_from_slice(pixels);
        } else {
            for y in rect.y..rect.y + rect.height {
                let start = ((y * self.size.0 + rect.x) * 4) as usize;
                let end = start + rect.width as usize * 4;
                self.previous[start..end].copy_from_slice(&pixels[start..end]);
            }
        }
        self.last_change = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Semaphore;

    async fn frame(
        stream: &mut StreamEncoder,
        cfg: &CaptureConfig,
        image: (&[u8], u32, u32),
    ) -> DesktopFrame {
        let credit = Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap();
        stream.encode(cfg, image, credit).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn turbo_reuses_buffers_skips_idle_and_releases_credit() {
        let mut cfg = CaptureConfig::default();
        cfg.update(&json!({"turbo_mode":true}));
        assert_eq!(cfg.json()["turbo_mode"], true);
        let mut stream = StreamEncoder::new().unwrap();
        let slots = Arc::new(Semaphore::new(1));
        let credit = || slots.clone().try_acquire_owned().unwrap();
        let mut pixels = vec![0; 64 * 32 * 4];
        let frame = stream
            .encode(&cfg, (&pixels, 64, 32), credit())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.size, Some((64, 32)));
        assert_eq!(slots.available_permits(), 0);
        drop(frame);
        let buffer = stream.previous.as_ptr();
        for _ in 0..100 {
            assert!(
                stream
                    .encode(&cfg, (&pixels, 64, 32), credit())
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        stream.last_change -= Duration::from_secs(3);
        stream.last_full -= Duration::from_secs(11);
        let heartbeat = stream
            .encode(&cfg, (&pixels, 64, 32), credit())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(heartbeat.packet[8..12], 64u32.to_le_bytes());
        drop(heartbeat);
        assert_eq!(stream.interval(&cfg), Duration::from_secs_f64(1. / 12.));
        pixels[4] = 255;
        let delta = stream
            .encode(&cfg, (&pixels, 64, 32), credit())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(delta.packet[0..4], 1u32.to_le_bytes());
        assert_eq!(delta.packet[8..12], 1u32.to_le_bytes());
        assert_eq!(stream.interval(&cfg), Duration::from_secs_f64(1. / 60.));
        assert_eq!(stream.previous.as_ptr(), buffer);
        drop(delta);
        stream.reset(false);
        let fresh = stream
            .encode(&cfg, (&pixels, 64, 32), credit())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fresh.packet[8..12], 64u32.to_le_bytes());
    }

    #[tokio::test]
    async fn resizing_and_changing_codec_release_oversized_scratch() {
        let mut cfg = CaptureConfig::default();
        let mut stream = StreamEncoder::new().unwrap();
        let pixels = vec![0; 512 * 512 * 4];
        frame(&mut stream, &cfg, (&pixels, 512, 512)).await;
        let scratch = stream.jpeg.buffer.capacity();
        assert!(scratch >= 512 * 512 / 4);

        let small = (&pixels[..64 * 64 * 4], 64, 64);
        frame(&mut stream, &cfg, small).await;
        assert!(stream.previous.capacity() <= small.0.len() * 2);
        assert!(stream.jpeg.buffer.capacity() < scratch);

        let bigger = (&pixels[..80 * 64 * 4], 80, 64);
        frame(&mut stream, &cfg, bigger).await;
        assert_eq!(stream.previous.capacity(), bigger.0.len());
        assert!(!stream.jpeg.buffer.is_empty());
        cfg.update(&json!({"codec":"h264","encoder":"rust","video_protocol":1}));
        stream.reset(true);
        let video = frame(&mut stream, &cfg, bigger).await;
        assert!(video.format.unwrap()["key"].as_bool().unwrap());
        assert_eq!(stream.jpeg.buffer.capacity(), 0);
        cfg.update(&json!({"codec":"jpeg"}));
        stream.reset(true);
        let jpeg = frame(&mut stream, &cfg, bigger).await;
        assert!(turbojpeg::read_header(&jpeg.packet[16..]).is_ok());
    }

    #[tokio::test]
    async fn heartbeat_ignores_padding_but_detects_visible_changes_for_both_codecs() {
        for codec in ["jpeg", "h264"] {
            let mut cfg = CaptureConfig::default();
            cfg.update(&json!({"codec":codec,"encoder":"rust","video_protocol":1}));
            let mut stream = StreamEncoder::new().unwrap();
            let mut pixels = [20, 40, 60, 0].repeat(33 * 35);
            frame(&mut stream, &cfg, (&pixels, 33, 35)).await;
            stream.last_change -= Duration::from_secs(3);
            let idle_since = stream.last_change;
            stream.last_full -= Duration::from_secs(11);

            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            let heartbeat = frame(&mut stream, &cfg, (&pixels, 33, 35)).await;
            assert_eq!(heartbeat.format.is_some(), codec == "h264");
            assert_eq!(stream.last_change, idle_since);
            assert!(stream.last_full > idle_since);
            assert_eq!(stream.previous[3], 0, "padding-only frame was copied");
            assert_eq!(stream.interval(&cfg), Duration::from_secs_f64(1. / 12.));

            // A real change at the very last pixel still needs a full refresh.
            stream.last_full -= Duration::from_secs(11);
            pixels.as_chunks_mut::<4>().0.last_mut().unwrap()[2] += 1;
            let changed = frame(&mut stream, &cfg, (&pixels, 33, 35)).await;
            assert_eq!(changed.packet[8..12], 33u32.to_le_bytes());
            assert_eq!(changed.packet[12..16], 35u32.to_le_bytes());
            assert_eq!(stream.previous, pixels);
            assert!(stream.last_change > idle_since);
            assert_eq!(stream.interval(&cfg), Duration::from_secs_f64(1. / 30.));
        }
    }

    #[tokio::test]
    async fn rejected_h264_stays_on_jpeg_across_refresh_and_resize_until_explicit_retry() {
        let mut cfg = CaptureConfig::default();
        cfg.update(&json!({"codec":"h264","encoder":"rust","video_protocol":1}));
        let mut stream = StreamEncoder::new().unwrap();
        // Valid for JPEG but wider than H.264's limit, independent of FFmpeg.
        let pixels = vec![0; 8193 * 4];
        let wide = (&pixels[..], 8193, 1);
        let rejected = frame(&mut stream, &cfg, wide).await;
        assert!(rejected.fallback.is_some());
        assert!(rejected.format.is_none());

        stream.reset(false);
        let refreshed = frame(&mut stream, &cfg, wide).await;
        assert!(refreshed.fallback.is_none());
        assert!(refreshed.format.is_none());
        assert_eq!(refreshed.packet[8..12], 8193u32.to_le_bytes());

        let small = (&pixels[..32 * 32 * 4], 32, 32);
        let resized = frame(&mut stream, &cfg, small).await;
        assert_eq!(resized.size, Some((32, 32)));
        assert!(resized.fallback.is_none());
        assert!(resized.format.is_none());
        assert_eq!(stream.sequence, 1, "rejected encoder was retried");

        stream.reset(true);
        let retried = frame(&mut stream, &cfg, small).await;
        assert_eq!(retried.format.unwrap()["key"], true);
        assert_eq!(stream.sequence, 2);
    }

    #[tokio::test]
    async fn h264_reuses_stream_with_one_header_and_restarts_on_refresh_and_resize() {
        let mut cfg = CaptureConfig::default();
        cfg.update(&json!({"codec":"h264","encoder":"auto","video_protocol":1}));
        let mut stream = StreamEncoder::new().unwrap();
        let mut last = 0;
        for (index, (width, height, color, refresh)) in [
            (64, 32, 0, false),
            (64, 32, 60, false),
            (64, 32, 60, true),
            (32, 64, 60, false),
        ]
        .into_iter()
        .enumerate()
        {
            if refresh {
                stream.reset(false);
                assert!(matches!(
                    stream.video,
                    Video::Restart(remote_h264::EncoderChoice::Rust)
                ));
            }
            let pixels = vec![color; (width * height * 4) as usize];
            let frame = frame(&mut stream, &cfg, (&pixels, width, height)).await;
            assert!(frame.fallback.is_none(), "{:?}", frame.fallback);
            let meta = frame.format.unwrap();
            assert_eq!(meta["key"], index != 1);
            assert_eq!(meta["packet_bytes"], frame.packet.len());
            assert_eq!(meta["sequence"], index + 1);
            assert!(
                frame.packet[16..].starts_with(&[0, 0, 0, 1])
                    || frame.packet[16..].starts_with(&[0, 0, 1])
            );
            let current = meta["stream_id"].as_u64().unwrap();
            assert_eq!(current == last, index == 1);
            last = current;
        }
    }
}
