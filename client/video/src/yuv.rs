//! Checked YUV420 conversion shared with the Android ByteBuffer path.
use crate::{DecodeError, RenderedFrame, rgba_len};

pub(crate) struct Plane<'a> {
    pub data: &'a [u8],
    pub row_stride: usize,
    pub pixel_stride: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Crop {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum Matrix {
    Bt601Limited,
    Bt709Limited,
    Bt601Full,
    Bt709Full,
}

impl Plane<'_> {
    fn validate(&self, x: usize, y: usize) -> Result<(), DecodeError> {
        let row_width = x
            .checked_mul(self.pixel_stride)
            .and_then(|n| n.checked_add(1));
        let end = y
            .checked_mul(self.row_stride)
            .and_then(|n| n.checked_add(row_width?));
        if self.pixel_stride == 0
            || row_width.is_none_or(|n| n > self.row_stride)
            || end.is_none_or(|n| n > self.data.len())
        {
            return Err(DecodeError::InvalidData(
                "YUV plane stride/crop exceeds buffer".into(),
            ));
        }
        Ok(())
    }

    fn at(&self, x: usize, y: usize) -> i32 {
        i32::from(self.data[y * self.row_stride + x * self.pixel_stride])
    }
}

pub(crate) fn convert(
    y: Plane<'_>,
    u: Plane<'_>,
    v: Plane<'_>,
    crop: Crop,
    matrix: Matrix,
) -> Result<RenderedFrame, DecodeError> {
    let len = rgba_len(crop.width, crop.height)?;
    let last_x =
        crop.left
            .checked_add(crop.width - 1)
            .ok_or_else(|| DecodeError::InvalidData("YUV crop overflow".into()))? as usize;
    let last_y =
        crop.top
            .checked_add(crop.height - 1)
            .ok_or_else(|| DecodeError::InvalidData("YUV crop overflow".into()))? as usize;
    y.validate(last_x, last_y)?;
    u.validate(last_x / 2, last_y / 2)?;
    v.validate(last_x / 2, last_y / 2)?;
    let mut rgba = vec![0; len];
    for row in 0..crop.height as usize {
        let sy = row + crop.top as usize;
        for col in 0..crop.width as usize {
            let sx = col + crop.left as usize;
            let luma = y.at(sx, sy);
            let cb = u.at(sx / 2, sy / 2) - 128;
            let cr = v.at(sx / 2, sy / 2) - 128;
            let (r, g, b) = match matrix {
                Matrix::Bt601Limited => {
                    let c = (luma - 16).max(0) * 298;
                    (
                        (c + 409 * cr + 128) >> 8,
                        (c - 100 * cb - 208 * cr + 128) >> 8,
                        (c + 516 * cb + 128) >> 8,
                    )
                }
                Matrix::Bt709Limited => {
                    let c = (luma - 16).max(0) * 298;
                    (
                        (c + 459 * cr + 128) >> 8,
                        (c - 55 * cb - 136 * cr + 128) >> 8,
                        (c + 541 * cb + 128) >> 8,
                    )
                }
                Matrix::Bt601Full => (
                    luma + ((359 * cr + 128) >> 8),
                    luma - ((88 * cb + 183 * cr + 128) >> 8),
                    luma + ((454 * cb + 128) >> 8),
                ),
                Matrix::Bt709Full => (
                    luma + ((403 * cr + 128) >> 8),
                    luma - ((48 * cb + 120 * cr + 128) >> 8),
                    luma + ((475 * cb + 128) >> 8),
                ),
            };
            let offset = (row * crop.width as usize + col) * 4;
            rgba[offset..offset + 4].copy_from_slice(&[
                r.clamp(0, 255) as u8,
                g.clamp(0, 255) as u8,
                b.clamp(0, 255) as u8,
                255,
            ]);
        }
    }
    Ok(RenderedFrame {
        width: crop.width,
        height: crop.height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_semiplanar_crop_and_odd_dimensions() {
        let y = [
            16, 16, 16, 16, 0, 0, 235, 235, 235, 235, 0, 0, 235, 235, 235, 235, 0, 0,
        ];
        let uv = [128; 12];
        let frame = convert(
            Plane {
                data: &y,
                row_stride: 6,
                pixel_stride: 1,
            },
            Plane {
                data: &uv,
                row_stride: 6,
                pixel_stride: 2,
            },
            Plane {
                data: &uv[1..],
                row_stride: 6,
                pixel_stride: 2,
            },
            Crop {
                left: 1,
                top: 0,
                width: 3,
                height: 3,
            },
            Matrix::Bt601Limited,
        )
        .unwrap();
        assert_eq!((frame.width, frame.height, frame.rgba.len()), (3, 3, 36));
        assert_eq!(&frame.rgba[..4], &[0, 0, 0, 255]);
        assert_eq!(&frame.rgba[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn truncated_planes_and_malicious_stride_are_errors() {
        for stride in [0, 1, usize::MAX] {
            assert!(
                convert(
                    Plane {
                        data: &[16; 4],
                        row_stride: stride,
                        pixel_stride: 1
                    },
                    Plane {
                        data: &[128],
                        row_stride: 1,
                        pixel_stride: 1
                    },
                    Plane {
                        data: &[128],
                        row_stride: 1,
                        pixel_stride: 1
                    },
                    Crop {
                        left: 0,
                        top: 0,
                        width: 2,
                        height: 2
                    },
                    Matrix::Bt601Limited,
                )
                .is_err()
            );
        }
    }
}
