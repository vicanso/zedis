// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Decompression helpers for wrapper auto-detection and manual format decoding.
//!
//! Every stream and raw decoder enforces an explicit decompressed size cap
//! (`MAX_DECOMPRESSED_BYTES` by default) to prevent decompression bombs.

use std::io::{self, Read};

use super::format::{DataFormat, WrapperLayer};
use brotli_decompressor::Decompressor as BrotliDecompressor;
use flate2::read::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
use lz4_flex::block::decompress_size_prepended;
use lz4_flex::frame::FrameDecoder as Lz4FrameDecoder;
use ruzstd::decoding::StreamingDecoder;
use snap::raw::{Decoder as SnapRawDecoder, decompress_len as snap_raw_decompress_len};
use snap::read::FrameDecoder as SnappyFrameDecoder;

/// Default ceiling on decoded byte output (32 MiB) to stop decompression bombs.
pub const MAX_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

/// Magic header for `snappy-java` (xerial) framed streams (`0x82 "SNAPPY" 0x00`).
pub const XERIAL_SNAPPY_MAGIC: [u8; 8] = [0x82, 0x53, 0x4E, 0x41, 0x50, 0x50, 0x59, 0x00];

/// Magic prefix for standard LZ4 frames (`0x184D2204` little-endian).
pub const LZ4_FRAME_MAGIC: [u8; 4] = [0x04, 0x22, 0x4D, 0x18];

/// Magic prefix for gzip members.
pub const GZIP_MAGIC: [u8; 2] = [0x1F, 0x8B];

/// Magic prefix for zstd frames (`0xFD2FB528` little-endian).
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Magic header for standard framed Snappy (`0xFF 0x06 0x00 0x00 "sNaPpY"`).
pub const SNAPPY_FRAME_MAGIC: [u8; 10] = [0xFF, 0x06, 0x00, 0x00, b's', b'N', b'a', b'P', b'p', b'Y'];

const XERIAL_HEADER_LEN: usize = 16;

/// Supported compression wrappers and manual codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionKind {
    Gzip,
    Zlib,
    Deflate,
    Brotli,
    Zstd,
    SnappyFramed,
    SnappyRaw,
    SnappyXerial,
    Lz4Block,
    Lz4Frame,
}

impl CompressionKind {
    /// Short badge/chain label used by wrapper breadcrumbs (e.g. `"gzip → json"`).
    pub fn chain_label(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Zlib => "zlib",
            Self::Deflate => "deflate",
            Self::Brotli => "brotli",
            Self::Zstd => "zstd",
            Self::SnappyFramed | Self::SnappyRaw | Self::SnappyXerial => "snappy",
            Self::Lz4Block | Self::Lz4Frame => "lz4",
        }
    }

    pub fn data_format(self) -> DataFormat {
        match self {
            Self::Gzip => DataFormat::Gzip,
            Self::Zlib => DataFormat::Zlib,
            Self::Deflate => DataFormat::Deflate,
            Self::Brotli => DataFormat::Brotli,
            Self::Zstd => DataFormat::Zstd,
            Self::SnappyFramed | Self::SnappyRaw | Self::SnappyXerial => DataFormat::Snappy,
            Self::Lz4Block | Self::Lz4Frame => DataFormat::Lz4,
        }
    }
}

/// Fast magic check for gzip streams.
pub fn looks_like_gzip(bytes: &[u8]) -> bool {
    bytes.len() >= 10 && bytes.starts_with(&GZIP_MAGIC)
}

/// RFC 1950 header check (`CMF & 0x0F == 8`, `CINFO <= 7`, `(CMF * 256 + FLG) % 31 == 0`).
pub fn looks_like_zlib(bytes: &[u8]) -> bool {
    if bytes.len() < 2 {
        return false;
    }
    let cmf = bytes[0];
    let flg = bytes[1];
    let method = cmf & 0x0F;
    let cinfo = cmf >> 4;
    method == 8 && cinfo <= 7 && (u16::from(cmf) * 256 + u16::from(flg)).is_multiple_of(31)
}

/// Fast magic check for zstd frames.
pub fn looks_like_zstd(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes.starts_with(&ZSTD_MAGIC)
}

/// Fast magic check for standard Snappy framed streams.
pub fn looks_like_snappy_framed(bytes: &[u8]) -> bool {
    bytes.starts_with(&SNAPPY_FRAME_MAGIC)
}

/// Fast magic check for xerial `snappy-java` framed streams.
pub fn looks_like_xerial_snappy(bytes: &[u8]) -> bool {
    bytes.len() >= XERIAL_HEADER_LEN + 4 && bytes.starts_with(&XERIAL_SNAPPY_MAGIC)
}

/// Fast magic check for standard LZ4 frames.
pub fn looks_like_lz4_frame(bytes: &[u8]) -> bool {
    bytes.starts_with(&LZ4_FRAME_MAGIC)
}

/// Decompresses `bytes` according to `kind`, enforcing `max_decompressed`.
pub fn decompress(kind: CompressionKind, bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    if bytes.is_empty() {
        return Err("empty input".to_string());
    }
    match kind {
        CompressionKind::Gzip => decompress_gzip(bytes, max_decompressed),
        CompressionKind::Zlib => decompress_zlib(bytes, max_decompressed),
        CompressionKind::Deflate => decompress_deflate(bytes, max_decompressed),
        CompressionKind::Brotli => decompress_brotli(bytes, max_decompressed),
        CompressionKind::Zstd => decompress_zstd(bytes, max_decompressed),
        CompressionKind::SnappyFramed => decompress_snappy_framed(bytes, max_decompressed),
        CompressionKind::SnappyRaw => decompress_snappy_raw(bytes, max_decompressed),
        CompressionKind::SnappyXerial => decompress_snappy_xerial(bytes, max_decompressed),
        CompressionKind::Lz4Block => decompress_lz4_block(bytes, max_decompressed),
        CompressionKind::Lz4Frame => decompress_lz4_frame(bytes, max_decompressed),
    }
}

/// Attempts wrapper auto-detection and decompression for compression formats with
/// self-identifying headers/checksums (`gzip`, `zlib`, `zstd`, `snappy` framed,
/// `snappy` xerial, `lz4` frame, and size-prepended `lz4` block fallback).
pub fn try_peel_wrapper(bytes: &[u8], max_decompressed: usize) -> Option<(CompressionKind, Vec<u8>)> {
    if looks_like_gzip(bytes)
        && let Ok(out) = decompress_gzip(bytes, max_decompressed)
    {
        return Some((CompressionKind::Gzip, out));
    }
    if looks_like_zlib(bytes)
        && let Ok(out) = decompress_zlib(bytes, max_decompressed)
    {
        return Some((CompressionKind::Zlib, out));
    }
    if looks_like_zstd(bytes)
        && let Ok(out) = decompress_zstd(bytes, max_decompressed)
    {
        return Some((CompressionKind::Zstd, out));
    }
    if looks_like_snappy_framed(bytes)
        && let Ok(out) = decompress_snappy_framed(bytes, max_decompressed)
    {
        return Some((CompressionKind::SnappyFramed, out));
    }
    if looks_like_xerial_snappy(bytes)
        && let Ok(out) = decompress_snappy_xerial(bytes, max_decompressed)
    {
        return Some((CompressionKind::SnappyXerial, out));
    }
    if looks_like_lz4_frame(bytes)
        && let Ok(out) = decompress_lz4_frame(bytes, max_decompressed)
    {
        return Some((CompressionKind::Lz4Frame, out));
    }
    None
}

/// Reads up to `max_bytes` from `reader`, trimming any truncated trailing UTF-8
/// codepoint so head previews of huge compressed streams stay valid text.
/// Returns `(bytes, truncated)` where `truncated` is `true` when at least one
/// byte exists beyond `max_bytes`.
pub fn inflate_head_capped<R: Read>(reader: R, max_bytes: usize) -> Option<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let probe_limit = (max_bytes as u64).saturating_add(1);
    reader.take(probe_limit).read_to_end(&mut out).ok()?;
    let truncated = out.len() > max_bytes;
    if truncated {
        out.truncate(max_bytes);
        if let Err(e) = std::str::from_utf8(&out)
            && e.error_len().is_none()
        {
            out.truncate(e.valid_up_to());
        }
    }
    Some((out, truncated))
}

/// Decompresses a size-prepended LZ4 block only when its 4-byte prefix falls
/// within both `max_bytes` and a realistic 255:1 block expansion bound.
pub fn try_peel_lz4_block_auto(data: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    let size_bytes: [u8; 4] = data.get(..4)?.try_into().ok()?;
    let size = usize::try_from(u32::from_le_bytes(size_bytes)).ok()?;
    let limit = max_bytes.min((data.len() - 4).saturating_mul(255));
    if size == 0 || size > limit {
        return None;
    }
    decompress_size_prepended(data).ok()
}

/// Peels one compression wrapper identified by `fmt`, capping head previews
/// at `max_bytes` and returning `(layer, bytes, truncated)`.
pub fn peel_auto_compression(fmt: DataFormat, data: &[u8], max_bytes: usize) -> Option<(WrapperLayer, Vec<u8>, bool)> {
    match fmt {
        DataFormat::Gzip => inflate_head_capped(MultiGzDecoder::new(data), max_bytes)
            .map(|(b, truncated)| (WrapperLayer::Gzip, b, truncated)),
        DataFormat::Zlib => decompress(CompressionKind::Zlib, data, max_bytes)
            .ok()
            .map(|b| (WrapperLayer::Zlib, b, false)),
        DataFormat::Zstd => StreamingDecoder::new(data)
            .ok()
            .and_then(|dec| inflate_head_capped(dec, max_bytes))
            .map(|(b, truncated)| (WrapperLayer::Zstd, b, truncated)),
        DataFormat::Snappy => {
            if looks_like_xerial_snappy(data) {
                decompress(CompressionKind::SnappyXerial, data, max_bytes)
                    .ok()
                    .map(|b| (WrapperLayer::SnappyXerial, b, false))
            } else {
                inflate_head_capped(SnappyFrameDecoder::new(data), max_bytes)
                    .map(|(b, truncated)| (WrapperLayer::SnappyFramed, b, truncated))
            }
        }
        DataFormat::Lz4 => decompress(CompressionKind::Lz4Frame, data, max_bytes)
            .ok()
            .map(|b| (WrapperLayer::Lz4Frame, b, false)),
        _ => None,
    }
}

fn decompress_gzip(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    if !looks_like_gzip(bytes) {
        return Err("missing gzip header".to_string());
    }
    read_capped(MultiGzDecoder::new(bytes), max_decompressed)
}

fn decompress_zlib(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    if !looks_like_zlib(bytes) {
        return Err("invalid zlib header".to_string());
    }
    let mut decoder = ZlibDecoder::new(bytes);
    let out = read_capped(&mut decoder, max_decompressed)?;
    if usize::try_from(decoder.total_in()).ok() != Some(bytes.len()) {
        return Err("trailing bytes after zlib stream".to_string());
    }
    Ok(out)
}

fn decompress_deflate(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    let mut decoder = DeflateDecoder::new(bytes);
    let out = read_capped(&mut decoder, max_decompressed)?;
    if usize::try_from(decoder.total_in()).ok() != Some(bytes.len()) {
        return Err("trailing bytes after deflate stream".to_string());
    }
    Ok(out)
}

fn decompress_brotli(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    let mut decoder = BrotliDecompressor::new(bytes, 4096);
    let out = read_capped(&mut decoder, max_decompressed)?;
    // Probe one more byte so trailing garbage after `ISLAST` reports an error
    // instead of succeeding silently (`reader.rs` surfaces leftover bytes on
    // the read after EOF).
    let mut probe = [0u8; 1];
    match decoder.read(&mut probe) {
        Ok(0) => Ok(out),
        Ok(_) => Err("trailing bytes after brotli stream".to_string()),
        Err(err) => Err(err.to_string()),
    }
}

fn decompress_zstd(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    if bytes.len() < 4 {
        return Err("truncated zstd frame".to_string());
    }
    let decoder = StreamingDecoder::new(bytes).map_err(|err| err.to_string())?;
    read_capped(decoder, max_decompressed)
}

fn decompress_snappy_framed(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    if !looks_like_snappy_framed(bytes) {
        return Err("missing snappy stream identifier".to_string());
    }
    read_capped(SnappyFrameDecoder::new(bytes), max_decompressed)
}

fn decompress_snappy_raw(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    let expected = snap_raw_decompress_len(bytes).map_err(|err| err.to_string())?;
    if expected > max_decompressed {
        return Err(limit_error(max_decompressed));
    }
    let mut out = vec![0u8; expected];
    let written = SnapRawDecoder::new()
        .decompress(bytes, &mut out)
        .map_err(|err| err.to_string())?;
    out.truncate(written);
    Ok(out)
}

fn decompress_snappy_xerial(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    if bytes.len() < XERIAL_HEADER_LEN || !bytes.starts_with(&XERIAL_SNAPPY_MAGIC) {
        return Err("missing xerial snappy header".to_string());
    }
    let mut pos = XERIAL_HEADER_LEN;
    let mut out = Vec::new();
    let mut chunks = 0usize;
    let mut decoder = SnapRawDecoder::new();
    while pos < bytes.len() {
        let len_bytes: [u8; 4] = bytes
            .get(pos..pos + 4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| "truncated xerial chunk length".to_string())?;
        pos += 4;
        let chunk_len = u32::from_be_bytes(len_bytes) as usize;
        if chunk_len == 0 {
            return Err("empty xerial snappy chunk".to_string());
        }
        let chunk = bytes
            .get(pos..pos + chunk_len)
            .ok_or_else(|| "truncated xerial snappy chunk".to_string())?;
        pos += chunk_len;

        let expected = snap_raw_decompress_len(chunk).map_err(|err| err.to_string())?;
        if out.len().saturating_add(expected) > max_decompressed {
            return Err(limit_error(max_decompressed));
        }
        let offset = out.len();
        out.resize(offset + expected, 0);
        let written = decoder
            .decompress(chunk, &mut out[offset..])
            .map_err(|err| err.to_string())?;
        out.truncate(offset + written);
        chunks += 1;
    }
    if chunks == 0 {
        return Err("no xerial snappy chunks".to_string());
    }
    Ok(out)
}

/// Decompresses an LZ4 block carrying a 4-byte little-endian uncompressed size prefix.
pub fn decompress_lz4_block(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    let header: [u8; 4] = bytes
        .get(..4)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| "truncated LZ4 block size header".to_string())?;
    let declared = u32::from_le_bytes(header) as usize;
    if declared > max_decompressed {
        return Err(limit_error(max_decompressed));
    }
    decompress_size_prepended(bytes).map_err(|err| err.to_string())
}

fn decompress_lz4_frame(bytes: &[u8], max_decompressed: usize) -> Result<Vec<u8>, String> {
    if !looks_like_lz4_frame(bytes) {
        return Err("missing LZ4 frame magic".to_string());
    }
    read_capped(Lz4FrameDecoder::new(bytes), max_decompressed)
}

fn read_capped<R: Read>(mut reader: R, max_decompressed: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_decompressed {
                    return Err(limit_error(max_decompressed));
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
}

fn limit_error(max_decompressed: usize) -> String {
    let mib = max_decompressed / (1024 * 1024);
    if mib >= 1 {
        format!("decompressed output exceeds {mib} MiB limit")
    } else {
        format!("decompressed output exceeds {max_decompressed} B limit")
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use lz4_flex::block::compress_prepend_size;
    use lz4_flex::frame::FrameEncoder as Lz4FrameEncoder;
    use snap::raw::Encoder as SnapRawEncoder;
    use snap::write::FrameEncoder as SnapFrameEncoder;

    use super::*;

    #[test]
    fn zlib_auto_and_manual_reject_trailing_and_corrupt_streams() {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(br#"{"ok":true}"#).expect("write zlib");
        let compressed = enc.finish().expect("finish zlib");

        assert!(looks_like_zlib(&compressed));
        let (kind, out) = try_peel_wrapper(&compressed, MAX_DECOMPRESSED_BYTES).expect("peel zlib");
        assert_eq!(kind, CompressionKind::Zlib);
        assert_eq!(out, br#"{"ok":true}"#);

        // False-positive CMF/FLG checksum (`0x78 0x9C` == "x\x9c") must fail quietly in auto-peel.
        let fake = b"\x78\x9cnot actually zlib";
        assert!(looks_like_zlib(fake));
        assert!(try_peel_wrapper(fake, MAX_DECOMPRESSED_BYTES).is_none());

        // Trailing bytes after valid zlib stream are rejected.
        let mut with_tail = compressed;
        with_tail.extend_from_slice(b"tail");
        assert!(decompress(CompressionKind::Zlib, &with_tail, MAX_DECOMPRESSED_BYTES).is_err());
    }

    #[test]
    fn raw_deflate_manual_and_size_cap() {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(b"hello deflate").expect("write deflate");
        let compressed = enc.finish().expect("finish deflate");

        let out = decompress(CompressionKind::Deflate, &compressed, MAX_DECOMPRESSED_BYTES).expect("deflate");
        assert_eq!(out, b"hello deflate");
        assert!(decompress(CompressionKind::Deflate, &compressed, 4).is_err());

        let mut with_tail = compressed;
        with_tail.push(0xAA);
        assert!(decompress(CompressionKind::Deflate, &with_tail, MAX_DECOMPRESSED_BYTES).is_err());
    }

    #[test]
    fn lz4_frame_and_block_respect_size_cap() {
        let mut frame_buf = Vec::new();
        {
            let mut enc = Lz4FrameEncoder::new(&mut frame_buf);
            enc.write_all(br#"{"frame":1}"#).expect("write lz4 frame");
            enc.finish().expect("finish lz4 frame");
        }
        assert!(looks_like_lz4_frame(&frame_buf));
        let (kind, out) = try_peel_wrapper(&frame_buf, MAX_DECOMPRESSED_BYTES).expect("peel lz4 frame");
        assert_eq!(kind, CompressionKind::Lz4Frame);
        assert_eq!(out, br#"{"frame":1}"#);
        assert!(decompress(CompressionKind::Lz4Frame, &frame_buf, 3).is_err());

        let block = compress_prepend_size(b"hello lz4 block");
        let block_out = decompress(CompressionKind::Lz4Block, &block, MAX_DECOMPRESSED_BYTES).expect("lz4 block");
        assert_eq!(block_out, b"hello lz4 block");
        assert!(decompress(CompressionKind::Lz4Block, &block, 4).is_err());
    }

    #[test]
    fn brotli_manual_decodes_valid_stream_and_rejects_trailing_or_overflow() {
        // RFC 7932 uncompressed block (`WBITS=16`, `ISLAST=0`, `MLEN=14`) + empty final block (`0x03`)
        let valid_br: &[u8] = &[
            0xD0, 0x00, 0x10, b'h', b'e', b'l', b'l', b'o', b' ', b'b', b'r', b'o', b't', b'l', b'i', b'!', b'\n', 0x03,
        ];
        let out = decompress(CompressionKind::Brotli, valid_br, MAX_DECOMPRESSED_BYTES).expect("brotli");
        assert_eq!(out, b"hello brotli!\n");
        assert!(decompress(CompressionKind::Brotli, valid_br, 5).is_err());

        let mut with_tail = valid_br.to_vec();
        with_tail.extend_from_slice(&[0xFF, 0x00]);
        assert!(decompress(CompressionKind::Brotli, &with_tail, MAX_DECOMPRESSED_BYTES).is_err());
        assert!(decompress(CompressionKind::Brotli, b"not brotli at all", MAX_DECOMPRESSED_BYTES).is_err());
    }

    #[test]
    fn snappy_framed_raw_and_xerial_decode() {
        let mut framed = Vec::new();
        {
            let mut enc = SnapFrameEncoder::new(&mut framed);
            enc.write_all(b"snappy framed").expect("write snappy framed");
            enc.flush().expect("flush snappy framed");
        }
        let (kind, out) = try_peel_wrapper(&framed, MAX_DECOMPRESSED_BYTES).expect("peel snappy framed");
        assert_eq!(kind, CompressionKind::SnappyFramed);
        assert_eq!(out, b"snappy framed");

        let raw = SnapRawEncoder::new()
            .compress_vec(b"snappy raw payload")
            .expect("compress raw");
        let raw_out = decompress(CompressionKind::SnappyRaw, &raw, MAX_DECOMPRESSED_BYTES).expect("raw snappy");
        assert_eq!(raw_out, b"snappy raw payload");
        assert!(decompress(CompressionKind::SnappyRaw, &raw, 4).is_err());

        // Build xerial snappy stream with 2 chunks
        let c1 = SnapRawEncoder::new().compress_vec(b"hello ").expect("chunk 1");
        let c2 = SnapRawEncoder::new().compress_vec(b"xerial").expect("chunk 2");
        let mut xerial = Vec::new();
        xerial.extend_from_slice(&XERIAL_SNAPPY_MAGIC);
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&(c1.len() as u32).to_be_bytes());
        xerial.extend_from_slice(&c1);
        xerial.extend_from_slice(&(c2.len() as u32).to_be_bytes());
        xerial.extend_from_slice(&c2);

        let (x_kind, x_out) = try_peel_wrapper(&xerial, MAX_DECOMPRESSED_BYTES).expect("peel xerial");
        assert_eq!(x_kind, CompressionKind::SnappyXerial);
        assert_eq!(x_out, b"hello xerial");
        assert!(decompress(CompressionKind::SnappyXerial, &xerial, 8).is_err());
    }

    #[test]
    fn gzip_smoke_and_cap() {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(b"hello gzip").expect("write gzip");
        let gz = enc.finish().expect("finish gzip");
        let (kind, out) = try_peel_wrapper(&gz, MAX_DECOMPRESSED_BYTES).expect("peel gzip");
        assert_eq!(kind, CompressionKind::Gzip);
        assert_eq!(out, b"hello gzip");
        assert!(decompress(CompressionKind::Gzip, &gz, 4).is_err());

        // Head-capped inflation trims at UTF-8 scalar boundaries instead of splitting characters.
        let mut big = GzEncoder::new(Vec::new(), Compression::fast());
        let mut payload = vec![b'a'; 63];
        payload.extend_from_slice("é".repeat(8).as_bytes());
        big.write_all(&payload).expect("write split");
        let big_gz = big.finish().expect("finish split");
        let (head, truncated) = inflate_head_capped(MultiGzDecoder::new(big_gz.as_slice()), 64).expect("head");
        assert!(truncated);
        assert_eq!(head.len(), 63);

        let mut exact_gz = GzEncoder::new(Vec::new(), Compression::fast());
        exact_gz.write_all(&[b'x'; 64]).expect("write exact");
        let exact_gz = exact_gz.finish().expect("finish exact");
        let (exact_head, exact_truncated) =
            inflate_head_capped(MultiGzDecoder::new(exact_gz.as_slice()), 64).expect("exact");
        assert!(!exact_truncated);
        assert_eq!(exact_head.len(), 64);

        // Multi-member gzip concatenation decompresses every member in Auto mode.
        let mut m1 = GzEncoder::new(Vec::new(), Compression::fast());
        m1.write_all(b"first-").expect("m1");
        let mut multi_gz = m1.finish().expect("finish m1");
        let mut m2 = GzEncoder::new(Vec::new(), Compression::fast());
        m2.write_all(b"second").expect("m2");
        multi_gz.extend_from_slice(&m2.finish().expect("finish m2"));
        let (layer, inflated, multi_truncated) =
            peel_auto_compression(DataFormat::Gzip, &multi_gz, MAX_DECOMPRESSED_BYTES).expect("peel multi-member gzip");
        assert_eq!(layer, WrapperLayer::Gzip);
        assert!(!multi_truncated);
        assert_eq!(inflated, b"first-second");
    }
}
