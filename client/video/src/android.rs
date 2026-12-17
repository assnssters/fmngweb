//! Android hardware H.264 decoding through MediaCodec via JNI.
//!
//! This backend is compiled for Android arm64 builds. It discovers a
//! hardware-accelerated AVC decoder, configures it from the SPS/PPS in the
//! first access unit, feeds complete Annex B access units, and copies decoded
//! output buffers into tightly packed RGBA. If any step is unavailable, the
//! error is returned to the caller so Auto can fall back to OpenH264 and GPU
//! mode can report an accurate failure instead of claiming hardware decode.

use std::sync::Arc;

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JByteBuffer, JObject, JObjectArray, JString, JValue},
    sys::{jint, jlong},
};

use crate::{DecodeError, RenderedFrame, rgba_len};

const DEQUEUE_TIMEOUT_US: jlong = 8_000;
const MAX_PARAMETER_BYTES: usize = 64 * 1024;
const BUFFER_FLAG_KEY_FRAME: i32 = 1;
const BUFFER_FLAG_CODEC_CONFIG: i32 = 2;
const BUFFER_FLAG_END_OF_STREAM: i32 = 4;
const COLOR_FORMAT_YUV420_FLEXIBLE: i32 = 0x7F00_0000;
const COLOR_FORMAT_YUV420_PLANAR: i32 = 19;
const COLOR_FORMAT_YUV420_SEMIPLANAR: i32 = 21;
const COLOR_FORMAT_RGBA: i32 = 1;
const CODEC_LIST_REGULAR: i32 = 0;

pub(crate) struct MediaCodec {
    vm: Arc<JavaVM>,
    codec: GlobalRef,
    name: String,
    width: u32,
    height: u32,
    input_index: Option<usize>,
    output_index: Option<usize>,
    output_format: Option<i32>,
    configured: bool,
    parameters: Vec<u8>,
    last_width: u32,
    last_height: u32,
}

struct ParameterSets {
    sps: Vec<u8>,
    pps: Vec<u8>,
    annex_b: Vec<u8>,
}

fn annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 <= data.len() {
        if data[index..].starts_with(&[0, 0, 1]) {
            starts.push((index, index + 3));
            index += 3;
        } else if data[index..].starts_with(&[0, 0, 0, 1]) {
            starts.push((index, index + 4));
            index += 4;
        } else {
            index += 1;
        }
        if starts.len() > 512 {
            break;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (position, &(_, start)) in starts.iter().enumerate() {
        let end = starts
            .get(position + 1)
            .map_or(data.len(), |&(next, _)| next);
        let mut nal = &data[start..end];
        while nal.last() == Some(&0) {
            nal = &nal[..nal.len() - 1];
        }
        if !nal.is_empty() {
            nals.push(nal);
        }
    }
    nals
}

fn split_parameter_sets(data: &[u8]) -> Result<Option<ParameterSets>, DecodeError> {
    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    for nal in annex_b_nals(data) {
        match nal[0] & 31 {
            7 if sps.is_none() => {
                if nal.len() > MAX_PARAMETER_BYTES {
                    return Err(DecodeError::LimitExceeded("H.264 SPS exceeds 64 KiB"));
                }
                sps = Some(nal.to_vec());
            }
            8 if pps.is_none() => {
                if nal.len() > MAX_PARAMETER_BYTES {
                    return Err(DecodeError::LimitExceeded("H.264 PPS exceeds 64 KiB"));
                }
                pps = Some(nal.to_vec());
            }
            _ => {}
        }
    }
    Ok(match (sps, pps) {
        (Some(sps), Some(pps)) => {
            let mut annex_b = Vec::with_capacity(sps.len() + pps.len() + 8);
            for parameter in [&sps, &pps] {
                annex_b.extend_from_slice(&[0, 0, 0, 1]);
                annex_b.extend_from_slice(parameter);
            }
            Some(ParameterSets { sps, pps, annex_b })
        }
        _ => None,
    })
}

fn has_idr(data: &[u8]) -> bool {
    annex_b_nals(data)
        .into_iter()
        .any(|nal| nal.first().is_some_and(|header| header & 31 == 5))
}

fn with_start_code(nal: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(nal.len() + 4);
    data.extend_from_slice(&[0, 0, 0, 1]);
    data.extend_from_slice(nal);
    data
}

fn clear_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

fn jni_error(context: &str, error: impl std::fmt::Display) -> DecodeError {
    DecodeError::Codec(format!("Android MediaCodec {context}: {error}"))
}

impl MediaCodec {
    pub(crate) fn new(vm: &Arc<JavaVM>, dimensions: (u32, u32)) -> Result<Self, DecodeError> {
        rgba_len(dimensions.0, dimensions.1)?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| jni_error("attach", e))?;
        let result = Self::create(&mut env, vm, dimensions);
        if result.is_err() {
            clear_exception(&mut env);
        }
        result
    }

    fn create(
        env: &mut JNIEnv<'_>,
        vm: &Arc<JavaVM>,
        dimensions: (u32, u32),
    ) -> Result<Self, DecodeError> {
        let name = find_hardware_decoder(env, "video/avc")?;
        let mime = env
            .new_string("video/avc")
            .map_err(|e| jni_error("mime", e))?;
        let mime = env.auto_local(mime);
        let codec = env
            .call_static_method(
                "android/media/MediaCodec",
                "createDecoderByType",
                "(Ljava/lang/String;)Landroid/media/MediaCodec;",
                &[JValue::Object(&*mime)],
            )
            .and_then(|value| value.l())
            .map_err(|e| jni_error("create", e))?;
        let codec = env
            .new_global_ref(&codec)
            .map_err(|e| jni_error("reference", e))?;
        Ok(Self {
            vm: Arc::clone(vm),
            codec,
            name,
            width: dimensions.0,
            height: dimensions.1,
            input_index: None,
            output_index: None,
            output_format: None,
            configured: false,
            parameters: Vec::new(),
            last_width: 0,
            last_height: 0,
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn feed(&mut self, data: &[u8]) -> Result<(), DecodeError> {
        let vm = Arc::clone(&self.vm);
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| jni_error("attach", e))?;
        let result = self.feed_with(&mut env, data);
        if result.is_err() {
            clear_exception(&mut env);
        }
        result
    }

    fn feed_with(&mut self, env: &mut JNIEnv<'_>, data: &[u8]) -> Result<(), DecodeError> {
        if !self.configured {
            if let Some(sets) = split_parameter_sets(data)? {
                configure(
                    env,
                    &self.codec,
                    &sets,
                    self.width as i32,
                    self.height as i32,
                )?;
                self.parameters = sets.annex_b;
                self.configured = true;
            } else {
                return Err(DecodeError::InvalidData(
                    "Android MediaCodec requires SPS and PPS before slices".into(),
                ));
            }
        }
        let input = queue_input(
            env,
            &self.codec,
            &mut self.input_index,
            data,
            self.parameters.as_slice(),
        )?;
        if !input {
            return Ok(());
        }
        Ok(())
    }

    pub(crate) fn poll(&mut self) -> Result<Option<RenderedFrame>, DecodeError> {
        let vm = Arc::clone(&self.vm);
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| jni_error("attach", e))?;
        let result = self.poll_with(&mut env);
        if result.is_err() {
            clear_exception(&mut env);
        }
        result
    }

    fn poll_with(&mut self, env: &mut JNIEnv<'_>) -> Result<Option<RenderedFrame>, DecodeError> {
        loop {
            let (index, flags) = dequeue_output(env, &self.codec, &mut self.output_index)?;
            let Some(index) = index else {
                return Ok(None);
            };
            if flags & BUFFER_FLAG_END_OF_STREAM != 0 {
                release_output(env, &self.codec, index, false)?;
                return Err(DecodeError::Codec(
                    "Android MediaCodec reached end of stream".into(),
                ));
            }
            let format = output_format(env, &self.codec)?;
            let color_format = format
                .get("color-format")
                .unwrap_or(COLOR_FORMAT_YUV420_FLEXIBLE);
            let width = format.get("width").unwrap_or(self.width as i32) as u32;
            let height = format.get("height").unwrap_or(self.height as i32) as u32;
            self.output_format = Some(color_format);
            let frame = read_output(env, &self.codec, index, width, height, color_format);
            release_output(env, &self.codec, index, false)?;
            match frame {
                Ok(frame) => {
                    self.last_width = frame.width;
                    self.last_height = frame.height;
                    return Ok(Some(frame));
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for MediaCodec {
    fn drop(&mut self) {
        if let Ok(mut env) = self.vm.attach_current_thread() {
            let _ = env.call_method(self.codec.as_obj(), "stop", "()V", &[]);
            clear_exception(&mut env);
            let _ = env.call_method(self.codec.as_obj(), "release", "()V", &[]);
        }
    }
}

fn find_hardware_decoder(env: &mut JNIEnv<'_>, mime: &str) -> Result<String, DecodeError> {
    let list = env
        .new_object(
            "android/media/MediaCodecList",
            "(I)V",
            &[JValue::Int(CODEC_LIST_REGULAR)],
        )
        .map_err(|e| jni_error("codec list", e))?;
    let list = env.auto_local(list);
    let infos = env
        .call_method(
            &*list,
            "getCodecInfos",
            "()[Landroid/media/MediaCodecInfo;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|e| jni_error("list codecs", e))?;
    let infos = env.auto_local(JObjectArray::from(infos));
    let length = env
        .get_array_length(&*infos)
        .map_err(|e| jni_error("list length", e))?;
    for index in 0..length.min(256) {
        let info = env
            .get_object_array_element(&*infos, index)
            .map_err(|e| jni_error("codec info", e))?;
        let info = env.auto_local(info);
        let encoder = env
            .call_method(&*info, "isEncoder", "()Z", &[])
            .and_then(|value| value.z())
            .unwrap_or(true);
        clear_exception(env);
        if encoder {
            continue;
        }
        let hardware = env
            .call_method(&*info, "isHardwareAccelerated", "()Z", &[])
            .and_then(|value| value.z())
            .unwrap_or(false);
        clear_exception(env);
        if !hardware {
            continue;
        }
        let types = env
            .call_method(&*info, "getSupportedTypes", "()[Ljava/lang/String;", &[])
            .and_then(|value| value.l())
            .map_err(|e| jni_error("supported types", e))?;
        let types = env.auto_local(JObjectArray::from(types));
        let type_count = env
            .get_array_length(&*types)
            .map_err(|e| jni_error("type count", e))?;
        let mut supported = false;
        for type_index in 0..type_count.min(64) {
            let item = env
                .get_object_array_element(&*types, type_index)
                .map_err(|e| jni_error("type", e))?;
            let item = env.auto_local(JString::from(item));
            if let Ok(value) = env.get_string(&*item) {
                if String::from(value).eq_ignore_ascii_case(mime) {
                    supported = true;
                    break;
                }
            } else {
                clear_exception(env);
            }
        }
        if !supported {
            continue;
        }
        let name = env
            .call_method(&*info, "getName", "()Ljava/lang/String;", &[])
            .and_then(|value| value.l())
            .map_err(|e| jni_error("name", e))?;
        let name = env.auto_local(JString::from(name));
        let text = env
            .get_string(&*name)
            .map(String::from)
            .map_err(|e| jni_error("name text", e))?;
        return Ok(text);
    }
    Err(DecodeError::Unsupported(
        "no hardware-accelerated AVC MediaCodec found".into(),
    ))
}

fn configure(
    env: &mut JNIEnv<'_>,
    codec: &GlobalRef,
    sets: &ParameterSets,
    width: i32,
    height: i32,
) -> Result<(), DecodeError> {
    let format = env
        .new_object("android/media/MediaFormat", "()V", &[])
        .map_err(|e| jni_error("format", e))?;
    let format = env.auto_local(format);
    let mime = env
        .new_string("video/avc")
        .map_err(|e| jni_error("mime", e))?;
    let mime = env.auto_local(mime);
    let key_mime = env.new_string("mime").map_err(|e| jni_error("key", e))?;
    let key_mime = env.auto_local(key_mime);
    let key_width = env.new_string("width").map_err(|e| jni_error("key", e))?;
    let key_width = env.auto_local(key_width);
    let key_height = env.new_string("height").map_err(|e| jni_error("key", e))?;
    let key_height = env.auto_local(key_height);
    let key_csd0 = env.new_string("csd-0").map_err(|e| jni_error("key", e))?;
    let key_csd0 = env.auto_local(key_csd0);
    let key_csd1 = env.new_string("csd-1").map_err(|e| jni_error("key", e))?;
    let key_csd1 = env.auto_local(key_csd1);
    env.call_method(
        &*format,
        "setString",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        &[JValue::Object(&*key_mime), JValue::Object(&*mime)],
    )
    .map_err(|e| jni_error("format mime", e))?;
    for (key, value) in [(&*key_width, width), (&*key_height, height)] {
        env.call_method(
            &*format,
            "setInteger",
            "(Ljava/lang/String;I)V",
            &[JValue::Object(key), JValue::Int(value)],
        )
        .map_err(|e| jni_error("format size", e))?;
    }
    for (key, value) in [(&*key_csd0, &sets.sps), (&*key_csd1, &sets.pps)] {
        let annex_b = with_start_code(value);
        let signed: Vec<i8> = annex_b.iter().map(|&byte| byte as i8).collect();
        let bytes = env
            .new_byte_array(signed.len() as jint)
            .map_err(|e| jni_error("parameter array", e))?;
        env.set_byte_array_region(&bytes, 0, &signed)
            .map_err(|e| jni_error("parameter bytes", e))?;
        let byte_buffer = env
            .call_static_method(
                "java/nio/ByteBuffer",
                "wrap",
                "([B)Ljava/nio/ByteBuffer;",
                &[JValue::Object(&bytes)],
            )
            .and_then(|value| value.l())
            .map_err(|e| jni_error("parameter buffer", e))?;
        let byte_buffer = env.auto_local(byte_buffer);
        env.call_method(
            &*format,
            "setByteBuffer",
            "(Ljava/lang/String;Ljava/nio/ByteBuffer;)V",
            &[JValue::Object(key), JValue::Object(&*byte_buffer)],
        )
        .map_err(|e| jni_error("format parameter", e))?;
    }
    let null = JObject::null();
    env.call_method(
        codec.as_obj(),
        "configure",
        "(Landroid/media/MediaFormat;Landroid/view/Surface;Landroid/media/MediaCrypto;I)V",
        &[
            JValue::Object(&*format),
            JValue::Object(&null),
            JValue::Object(&null),
            JValue::Int(0),
        ],
    )
    .map_err(|e| jni_error("configure", e))?;
    env.call_method(codec.as_obj(), "start", "()V", &[])
        .map_err(|e| jni_error("start", e))?;
    Ok(())
}

fn queue_input(
    env: &mut JNIEnv<'_>,
    codec: &GlobalRef,
    slot: &mut Option<usize>,
    data: &[u8],
    parameters: &[u8],
) -> Result<bool, DecodeError> {
    let index = match *slot {
        Some(index) => index,
        None => match dequeue_input(env, codec)? {
            Some(index) => index,
            None => return Ok(false),
        },
    };
    let input = env
        .call_method(
            codec.as_obj(),
            "getInputBuffer",
            "(I)Ljava/nio/ByteBuffer;",
            &[JValue::Int(index as jint)],
        )
        .and_then(|value| value.l())
        .map_err(|e| jni_error("input buffer", e))?;
    if input.is_null() {
        *slot = None;
        return Err(DecodeError::Codec(
            "Android MediaCodec returned no input buffer".into(),
        ));
    }
    let input = env.auto_local(JByteBuffer::from(input));
    let capacity = env
        .call_method(&*input, "capacity", "()I", &[])
        .and_then(|value| value.i())
        .map_err(|e| jni_error("input capacity", e))? as usize;
    let use_parameters = parameters.len() + data.len() <= capacity;
    let payload = if use_parameters {
        let mut joined = Vec::with_capacity(parameters.len() + data.len());
        joined.extend_from_slice(parameters);
        joined.extend_from_slice(data);
        joined
    } else {
        data.to_vec()
    };
    if payload.len() > capacity {
        *slot = None;
        return Err(DecodeError::LimitExceeded(
            "H.264 access unit exceeds MediaCodec input buffer",
        ));
    }
    env.call_method(&*input, "clear", "()Ljava/nio/ByteBuffer;", &[])
        .map_err(|e| jni_error("input clear", e))?;
    let written = env
        .get_direct_buffer_address(&*input)
        .map_err(|e| jni_error("input pointer", e))?;
    // SAFETY: MediaCodec returned a direct buffer of `capacity` bytes and we
    // copy no more than that many bytes before releasing it to the codec.
    unsafe {
        std::ptr::copy_nonoverlapping(payload.as_ptr(), written, payload.len());
    }
    let flags = if data.is_empty() && !parameters.is_empty() {
        BUFFER_FLAG_CODEC_CONFIG
    } else if has_idr(data) {
        BUFFER_FLAG_KEY_FRAME
    } else {
        0
    };
    env.call_method(
        codec.as_obj(),
        "queueInputBuffer",
        "(IIIJI)V",
        &[
            JValue::Int(index as jint),
            JValue::Int(0),
            JValue::Int(payload.len() as jint),
            JValue::Long(0),
            JValue::Int(flags),
        ],
    )
    .map_err(|e| jni_error("queue input", e))?;
    *slot = None;
    Ok(true)
}

fn dequeue_input(env: &mut JNIEnv<'_>, codec: &GlobalRef) -> Result<Option<usize>, DecodeError> {
    let index = env
        .call_method(
            codec.as_obj(),
            "dequeueInputBuffer",
            "(J)I",
            &[JValue::Long(DEQUEUE_TIMEOUT_US)],
        )
        .and_then(|value| value.i())
        .map_err(|e| jni_error("dequeue input", e))?;
    Ok((index >= 0).then_some(index as usize))
}

fn dequeue_output(
    env: &mut JNIEnv<'_>,
    codec: &GlobalRef,
    slot: &mut Option<usize>,
) -> Result<(Option<usize>, i32), DecodeError> {
    *slot = None;
    let info = env
        .new_object("android/media/MediaCodec$BufferInfo", "()V", &[])
        .map_err(|e| jni_error("buffer info", e))?;
    let info = env.auto_local(info);
    let index = env
        .call_method(
            codec.as_obj(),
            "dequeueOutputBuffer",
            "(Landroid/media/MediaCodec$BufferInfo;J)I",
            &[JValue::Object(&*info), JValue::Long(DEQUEUE_TIMEOUT_US)],
        )
        .and_then(|value| value.i())
        .map_err(|e| jni_error("dequeue output", e))?;
    if index >= 0 {
        let flags = env
            .get_field(&*info, "flags", "I")
            .and_then(|value| value.i())
            .map_err(|e| jni_error("output flags", e))?;
        Ok((Some(index as usize), flags))
    } else {
        Ok((None, 0))
    }
}

fn release_output(
    env: &mut JNIEnv<'_>,
    codec: &GlobalRef,
    index: usize,
    render: bool,
) -> Result<(), DecodeError> {
    env.call_method(
        codec.as_obj(),
        "releaseOutputBuffer",
        "(IZ)V",
        &[JValue::Int(index as jint), JValue::Bool(u8::from(render))],
    )
    .map_err(|e| jni_error("release output", e))?;
    Ok(())
}

fn output_format(env: &mut JNIEnv<'_>, codec: &GlobalRef) -> Result<FormatValues, DecodeError> {
    let format = env
        .call_method(
            codec.as_obj(),
            "getOutputFormat",
            "()Landroid/media/MediaFormat;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|e| jni_error("output format", e))?;
    let format = env.auto_local(format);
    let mut values = FormatValues::default();
    for (key, target) in [("color-format", 0), ("width", 1), ("height", 2)] {
        let name = env
            .new_string(key)
            .map_err(|e| jni_error("format key", e))?;
        let name = env.auto_local(name);
        let value = env
            .call_method(
                &*format,
                "getInteger",
                "(Ljava/lang/String;)I",
                &[JValue::Object(&*name)],
            )
            .and_then(|value| value.i());
        match value {
            Ok(value) => match target {
                0 => values.color_format = Some(value),
                1 => values.width = Some(value),
                _ => values.height = Some(value),
            },
            Err(_) => clear_exception(env),
        }
    }
    Ok(values)
}

#[derive(Default)]
struct FormatValues {
    color_format: Option<i32>,
    width: Option<i32>,
    height: Option<i32>,
}

impl FormatValues {
    fn get(&self, key: &str) -> Option<i32> {
        match key {
            "color-format" => self.color_format,
            "width" => self.width,
            "height" => self.height,
            _ => None,
        }
    }
}

fn read_output(
    env: &mut JNIEnv<'_>,
    codec: &GlobalRef,
    index: usize,
    width: u32,
    height: u32,
    color_format: i32,
) -> Result<RenderedFrame, DecodeError> {
    let buffer = env
        .call_method(
            codec.as_obj(),
            "getOutputBuffer",
            "(I)Ljava/nio/ByteBuffer;",
            &[JValue::Int(index as jint)],
        )
        .and_then(|value| value.l())
        .map_err(|e| jni_error("output buffer", e))?;
    if buffer.is_null() {
        return Err(DecodeError::Codec(
            "Android MediaCodec returned no output buffer".into(),
        ));
    }
    let buffer = env.auto_local(JByteBuffer::from(buffer));
    let capacity = env
        .call_method(&*buffer, "capacity", "()I", &[])
        .and_then(|value| value.i())
        .map_err(|e| jni_error("output capacity", e))? as usize;
    let position = env
        .call_method(&*buffer, "position", "()I", &[])
        .and_then(|value| value.i())
        .map_err(|e| jni_error("output position", e))? as usize;
    let limit = env
        .call_method(&*buffer, "limit", "()I", &[])
        .and_then(|value| value.i())
        .map_err(|e| jni_error("output limit", e))? as usize;
    let size = limit.saturating_sub(position);
    let expected = width as usize * height as usize * 3 / 2;
    if limit > capacity || size < expected {
        return Err(DecodeError::InvalidData(format!(
            "MediaCodec output has {size} bytes, expected at least {expected}"
        )));
    }
    let pointer = env
        .get_direct_buffer_address(&*buffer)
        .map_err(|e| jni_error("output pointer", e))?;
    // SAFETY: the codec returned a direct buffer with `size` readable bytes
    // starting at `position`, within its reported capacity.
    let data = unsafe { std::slice::from_raw_parts(pointer.add(position), size) };
    let rgba = convert(width, height, color_format, data)?;
    Ok(RenderedFrame {
        width,
        height,
        rgba,
    })
}

fn convert(
    width: u32,
    height: u32,
    color_format: i32,
    data: &[u8],
) -> Result<Vec<u8>, DecodeError> {
    let mut output = vec![0_u8; rgba_len(width, height)?];
    let pixels = width as usize * height as usize;
    match color_format {
        COLOR_FORMAT_RGBA => {
            let needed = pixels * 4;
            if data.len() < needed {
                return Err(DecodeError::InvalidData(
                    "RGBA output buffer is truncated".into(),
                ));
            }
            output.copy_from_slice(&data[..needed]);
            for pixel in output.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
        COLOR_FORMAT_YUV420_PLANAR => {
            let (y, uv) = data.split_at(pixels);
            if uv.len() < pixels / 2 {
                return Err(DecodeError::InvalidData(
                    "YUV420 planar output is truncated".into(),
                ));
            }
            let (u, v) = uv.split_at(pixels / 4);
            let mut out = output.chunks_exact_mut(4);
            for row in 0..height as usize {
                for col in 0..width as usize {
                    let luma = y[row * width as usize + col] as f32;
                    let chroma = (row / 2) * (width as usize / 2) + col / 2;
                    let cb = u[chroma] as f32 - 128.0;
                    let cr = v[chroma] as f32 - 128.0;
                    let r = (luma + 1.402 * cr).clamp(0.0, 255.0) as u8;
                    let g = (luma - 0.344136 * cb - 0.714136 * cr).clamp(0.0, 255.0) as u8;
                    let b = (luma + 1.772 * cb).clamp(0.0, 255.0) as u8;
                    out.next().expect("pixel").copy_from_slice(&[r, g, b, 255]);
                }
            }
        }
        COLOR_FORMAT_YUV420_SEMIPLANAR | COLOR_FORMAT_YUV420_FLEXIBLE => {
            let (y, uv) = data.split_at(pixels);
            if uv.len() < pixels / 2 {
                return Err(DecodeError::InvalidData(
                    "YUV420 semi-planar output is truncated".into(),
                ));
            }
            let mut out = output.chunks_exact_mut(4);
            for row in 0..height as usize {
                for col in 0..width as usize {
                    let luma = y[row * width as usize + col] as f32;
                    let chroma = (row / 2) * (width as usize & !1) + (col & !1);
                    let cb = uv[chroma] as f32 - 128.0;
                    let cr = uv[chroma + 1] as f32 - 128.0;
                    let r = (luma + 1.402 * cr).clamp(0.0, 255.0) as u8;
                    let g = (luma - 0.344136 * cb - 0.714136 * cr).clamp(0.0, 255.0) as u8;
                    let b = (luma + 1.772 * cb).clamp(0.0, 255.0) as u8;
                    out.next().expect("pixel").copy_from_slice(&[r, g, b, 255]);
                }
            }
        }
        _ => {
            return Err(DecodeError::Unsupported(format!(
                "Android MediaCodec output color format {color_format:#x} is unsupported"
            )));
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_sets_are_extracted_without_slices() {
        let data = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 4];
        let sets = split_parameter_sets(&data).unwrap().unwrap();
        assert_eq!(sets.sps, vec![0x67, 1, 2]);
        assert_eq!(sets.pps, vec![0x68, 3]);
        assert_eq!(
            sets.annex_b,
            vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]
        );
        assert!(split_parameter_sets(&[0, 0, 0, 1, 0x65]).unwrap().is_none());
    }
}
