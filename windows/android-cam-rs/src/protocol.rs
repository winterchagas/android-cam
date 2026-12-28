pub const TCP_PORT: u16 = 4747;
pub const UDP_DISCOVERY_PORT: u16 = 4748;
pub const MAGIC: [u8; 4] = *b"CAM1";

pub const TYPE_JSON: u8 = 3;
pub const TYPE_JPEG: u8 = 4;
pub const TYPE_H264: u8 = 5;
pub const TYPE_HEVC: u8 = 6;

pub const HEADER_SIZE: usize = 17;
pub const VIDEO_SUBHEADER_SIZE: usize = 4;
pub const VIDEO_FLAG_KEY_FRAME: u8 = 1;
pub const VIDEO_FLAG_CODEC_CONFIG: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
}

#[derive(Debug, Clone, Copy)]
pub struct PacketHeader {
    pub pkt_type: u8,
    pub payload_size: usize,
    pub timestamp_us: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct VideoSubheader {
    pub is_key_frame: bool,
    pub is_config: bool,
    pub rotation_degrees: i32,
    pub seq: u16,
}

pub fn pack_json(json: &str) -> Vec<u8> {
    let payload = json.as_bytes();
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(TYPE_JSON);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[inline]
pub fn parse_header(buf: &[u8; HEADER_SIZE]) -> Option<PacketHeader> {
    if buf[0..4] != MAGIC {
        return None;
    }
    let pkt_type = buf[4];
    let raw_size = u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]);
    if raw_size > 16_000_000 {
        return None;
    }
    let timestamp_us = u64::from_le_bytes([
        buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15], buf[16],
    ]);
    Some(PacketHeader {
        pkt_type,
        payload_size: raw_size as usize,
        timestamp_us,
    })
}

#[inline]
pub fn parse_video_subheader(payload: &[u8]) -> Option<VideoSubheader> {
    if payload.len() < VIDEO_SUBHEADER_SIZE {
        return None;
    }
    let flags = payload[0];
    let is_key_frame = (flags & VIDEO_FLAG_KEY_FRAME) != 0;
    let is_config = (flags & VIDEO_FLAG_CODEC_CONFIG) != 0;
    let rotation_degrees = (((flags >> 2) & 0x3) as i32) * 90;
    let seq = u16::from_le_bytes([payload[2], payload[3]]);
    Some(VideoSubheader {
        is_key_frame,
        is_config,
        rotation_degrees,
        seq,
    })
}

/// Minimal zero-dependency JSON field extractors for simple flat protocol messages.
pub fn json_get_i32(json: &str, key: &str) -> Option<i32> {
    let needle = format!("\"{}\":", key);
    let idx = json.find(&needle)? + needle.len();
    let rest = json[idx..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(rest.len());
    rest[..end].parse::<i32>().ok()
}

pub fn json_get_str<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{}\":", key);
    let idx = json.find(&needle)? + needle.len();
    let rest = json[idx..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}
