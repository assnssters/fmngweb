use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::{DecodeError, FrameMetadata, RenderedFrame, rgba_len};

pub(crate) fn decode(data: &[u8], metadata: FrameMetadata) -> Result<RenderedFrame, DecodeError> {
    let len = rgba_len(metadata.width, metadata.height)?;
    let options = DecoderOptions::default()
        .set_max_width(metadata.width as usize)
        .set_max_height(metadata.height as usize)
        .jpeg_set_max_scans(64)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(data, options);
    decoder
        .decode_headers()
        .map_err(|e| DecodeError::Codec(format!("JPEG header: {e}")))?;
    if decoder.dimensions() != Some((metadata.width as usize, metadata.height as usize)) {
        return Err(DecodeError::InvalidData(
            "JPEG dimensions differ from rectangle".into(),
        ));
    }
    if decoder.output_buffer_size() != Some(len)
        || decoder.get_output_colorspace() != Some(ColorSpace::RGBA)
    {
        return Err(DecodeError::Unsupported(
            "JPEG cannot produce bounded RGBA8".into(),
        ));
    }
    let mut rgba = vec![0; len];
    decoder
        .decode_into(&mut rgba)
        .map_err(|e| DecodeError::Codec(format!("JPEG: {e}")))?;
    Ok(RenderedFrame {
        width: metadata.width,
        height: metadata.height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_jpeg_is_rejected() {
        for data in [&b""[..], &b"\xff\xd8\xff\xd9"[..], &b"not a jpeg"[..]] {
            assert!(decode(data, FrameMetadata::full_desktop(1, 1)).is_err());
        }
    }
}
