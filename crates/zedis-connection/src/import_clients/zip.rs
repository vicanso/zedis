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

//! Minimal pure-Rust ZIP reader for Tiny RDM `.zip` exports (and zipped
//! `.json` / `.ano` / `.yaml` exports), built on `flate2::read::DeflateDecoder`
//! so both desktop and browser (`wasm32`) decode uploads with zero new
//! dependencies.

use super::ImportError;
use flate2::{Crc, read::DeflateDecoder};
use std::io::{self, Read};

/// Local file header signature (`PK\x03\x04`).
const LOCAL_FILE_HEADER_MAGIC: [u8; 4] = [b'P', b'K', 0x03, 0x04];
/// Central directory file header signature (`PK\x01\x02`).
const CENTRAL_DIR_HEADER_MAGIC: u32 = 0x0201_4B50;
/// End of central directory signature (`PK\x05\x06`).
const EOCD_MAGIC: [u8; 4] = [b'P', b'K', 0x05, 0x06];

const EOCD_FIXED_LEN: usize = 22;
const LOCAL_HEADER_FIXED_LEN: usize = 30;
const CENTRAL_HEADER_FIXED_LEN: usize = 46;
const MAX_ZIP_COMMENT_LEN: usize = u16::MAX as usize;

const FLAG_ENCRYPTED: u16 = 0x0001;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

/// Maximum uncompressed payload extracted from an imported `.zip` entry (5 MiB)
/// to guard against decompression bombs.
pub const MAX_ZIP_EXTRACT_BYTES: usize = 5 * 1024 * 1024;

#[derive(Debug)]
struct CentralEntry {
    rank: u8,
    flags: u16,
    method: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, ImportError> {
    let slice: [u8; 2] = bytes
        .get(offset..offset + 2)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| ImportError::InvalidZip("truncated ZIP header".to_string()))?;
    Ok(u16::from_le_bytes(slice))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, ImportError> {
    let slice: [u8; 4] = bytes
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| ImportError::InvalidZip("truncated ZIP header".to_string()))?;
    Ok(u32::from_le_bytes(slice))
}

/// Rank a ZIP entry path by import preference (`None` = ignored/unsupported).
/// Ignores directory entries, `__MACOSX/` metadata, and AppleDouble `._*` files.
fn import_entry_rank(raw_name: &str) -> Option<u8> {
    let normalized = raw_name.replace('\\', "/");
    if normalized.is_empty() || normalized.ends_with('/') {
        return None;
    }
    if normalized.split('/').any(|part| part.eq_ignore_ascii_case("__MACOSX")) {
        return None;
    }
    let basename = normalized.rsplit('/').next().unwrap_or(&normalized);
    if basename.is_empty() || basename.starts_with("._") {
        return None;
    }
    if basename.eq_ignore_ascii_case("connections.yaml") {
        return Some(0);
    }
    if basename.eq_ignore_ascii_case("connections.yml") {
        return Some(1);
    }
    let ext = basename.rsplit_once('.').map(|(_, ext)| ext)?;
    if ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml") {
        return Some(2);
    }
    if ext.eq_ignore_ascii_case("json") {
        return Some(3);
    }
    if ext.eq_ignore_ascii_case("ano") {
        return Some(4);
    }
    None
}

/// Locate the End of Central Directory record (`PK\x05\x06`) from the tail of `bytes`,
/// returning `(eocd_offset, total_entries, cd_size, cd_offset)`.
fn find_eocd(bytes: &[u8]) -> Result<(usize, u16, usize, usize), ImportError> {
    if bytes.len() < EOCD_FIXED_LEN {
        return Err(ImportError::InvalidZip("not a ZIP archive".to_string()));
    }
    let min_pos = bytes.len().saturating_sub(EOCD_FIXED_LEN + MAX_ZIP_COMMENT_LEN);
    let max_pos = bytes.len() - EOCD_FIXED_LEN;

    for pos in (min_pos..=max_pos).rev() {
        if bytes.get(pos..pos + 4) != Some(&EOCD_MAGIC) {
            continue;
        }
        let comment_len = read_u16_le(bytes, pos + 20)? as usize;
        if pos + EOCD_FIXED_LEN + comment_len != bytes.len() {
            continue;
        }
        let disk_num = read_u16_le(bytes, pos + 4)?;
        let cd_disk = read_u16_le(bytes, pos + 6)?;
        let entries_on_disk = read_u16_le(bytes, pos + 8)?;
        let total_entries = read_u16_le(bytes, pos + 10)?;
        let cd_size = read_u32_le(bytes, pos + 12)?;
        let cd_offset = read_u32_le(bytes, pos + 16)?;
        if disk_num != 0 || cd_disk != 0 || entries_on_disk != total_entries {
            return Err(ImportError::InvalidZip(
                "multi-disk ZIP archives are not supported".to_string(),
            ));
        }
        if total_entries == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
            return Err(ImportError::InvalidZip("Zip64 archives are not supported".to_string()));
        }
        let cd_offset_usize = cd_offset as usize;
        let cd_size_usize = cd_size as usize;
        let cd_end = cd_offset_usize
            .checked_add(cd_size_usize)
            .ok_or_else(|| ImportError::InvalidZip("central directory overflow".to_string()))?;
        if cd_end > pos {
            return Err(ImportError::InvalidZip(
                "central directory extends past end of archive".to_string(),
            ));
        }
        return Ok((pos, total_entries, cd_size_usize, cd_offset_usize));
    }

    Err(ImportError::InvalidZip(
        "missing ZIP end-of-central-directory record".to_string(),
    ))
}

/// Walk the Central Directory to pick the highest-priority supported import entry.
fn select_central_entry(
    bytes: &[u8],
    total_entries: u16,
    cd_offset: usize,
    cd_size: usize,
) -> Result<CentralEntry, ImportError> {
    let cd_end = cd_offset + cd_size;
    let mut cursor = cd_offset;
    let mut best: Option<CentralEntry> = None;

    for _ in 0..total_entries {
        if cursor + CENTRAL_HEADER_FIXED_LEN > cd_end {
            return Err(ImportError::InvalidZip("truncated central directory entry".to_string()));
        }
        if read_u32_le(bytes, cursor)? != CENTRAL_DIR_HEADER_MAGIC {
            return Err(ImportError::InvalidZip(
                "invalid central directory entry signature".to_string(),
            ));
        }
        let flags = read_u16_le(bytes, cursor + 8)?;
        let method = read_u16_le(bytes, cursor + 10)?;
        let crc32 = read_u32_le(bytes, cursor + 16)?;
        let compressed_size = read_u32_le(bytes, cursor + 20)?;
        let uncompressed_size = read_u32_le(bytes, cursor + 24)?;
        let name_len = read_u16_le(bytes, cursor + 28)? as usize;
        let extra_len = read_u16_le(bytes, cursor + 30)? as usize;
        let comment_len = read_u16_le(bytes, cursor + 32)? as usize;
        let local_header_offset = read_u32_le(bytes, cursor + 42)?;

        let name_start = cursor + CENTRAL_HEADER_FIXED_LEN;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| ImportError::InvalidZip("filename length overflow".to_string()))?;
        let next_cursor = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| ImportError::InvalidZip("central entry length overflow".to_string()))?;
        if next_cursor > cd_end {
            return Err(ImportError::InvalidZip(
                "central directory entry exceeds directory bounds".to_string(),
            ));
        }

        let name = String::from_utf8_lossy(&bytes[name_start..name_end]);
        if let Some(rank) = import_entry_rank(&name)
            && best.as_ref().is_none_or(|current| rank < current.rank)
        {
            best = Some(CentralEntry {
                rank,
                flags,
                method,
                crc32,
                compressed_size,
                uncompressed_size,
                local_header_offset,
            });
        }
        cursor = next_cursor;
    }

    best.ok_or(ImportError::EmptyZip)
}

fn inflate_deflate_capped(compressed: &[u8]) -> Result<Vec<u8>, ImportError> {
    let mut decoder = DeflateDecoder::new(compressed);
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match decoder.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len().saturating_add(n) > MAX_ZIP_EXTRACT_BYTES {
                    return Err(ImportError::ZipTooLarge);
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(ImportError::InvalidZip(err.to_string())),
        }
    }
}

/// Extract the best-matching server config file (`connections.yaml`,
/// `connections.yml`, `*.yaml`, `*.yml`, `*.json`, or `*.ano`) from a ZIP archive.
pub fn extract_import_text_from_zip(bytes: &[u8]) -> Result<String, ImportError> {
    let (_eocd_pos, total_entries, cd_size, cd_offset) = find_eocd(bytes)?;
    let entry = select_central_entry(bytes, total_entries, cd_offset, cd_size)?;

    if entry.flags & FLAG_ENCRYPTED != 0 {
        return Err(ImportError::InvalidZip(
            "encrypted ZIP entries are not supported".to_string(),
        ));
    }
    if (entry.uncompressed_size as usize) > MAX_ZIP_EXTRACT_BYTES {
        return Err(ImportError::ZipTooLarge);
    }

    let local_offset = entry.local_header_offset as usize;
    let local_fixed_end = local_offset
        .checked_add(LOCAL_HEADER_FIXED_LEN)
        .ok_or_else(|| ImportError::InvalidZip("local header offset overflow".to_string()))?;
    if local_fixed_end > cd_offset {
        return Err(ImportError::InvalidZip(
            "local header extends into central directory".to_string(),
        ));
    }
    if bytes.get(local_offset..local_offset + 4) != Some(&LOCAL_FILE_HEADER_MAGIC) {
        return Err(ImportError::InvalidZip(
            "invalid local file header signature".to_string(),
        ));
    }

    let local_name_len = read_u16_le(bytes, local_offset + 26)? as usize;
    let local_extra_len = read_u16_le(bytes, local_offset + 28)? as usize;
    let data_start = local_fixed_end
        .checked_add(local_name_len)
        .and_then(|v| v.checked_add(local_extra_len))
        .ok_or_else(|| ImportError::InvalidZip("local entry data offset overflow".to_string()))?;
    let data_end = data_start
        .checked_add(entry.compressed_size as usize)
        .ok_or_else(|| ImportError::InvalidZip("compressed entry length overflow".to_string()))?;
    if data_end > cd_offset {
        return Err(ImportError::InvalidZip(
            "compressed entry data extends past central directory".to_string(),
        ));
    }

    let compressed = &bytes[data_start..data_end];
    let extracted = match entry.method {
        METHOD_STORED => {
            if entry.compressed_size != entry.uncompressed_size {
                return Err(ImportError::InvalidZip(
                    "stored entry compressed/uncompressed size mismatch".to_string(),
                ));
            }
            if compressed.len() > MAX_ZIP_EXTRACT_BYTES {
                return Err(ImportError::ZipTooLarge);
            }
            compressed.to_vec()
        }
        METHOD_DEFLATE => inflate_deflate_capped(compressed)?,
        other => {
            return Err(ImportError::InvalidZip(format!(
                "unsupported ZIP compression method: {other}"
            )));
        }
    };

    if extracted.len() != entry.uncompressed_size as usize {
        return Err(ImportError::InvalidZip(
            "extracted size does not match central directory".to_string(),
        ));
    }
    let mut crc = Crc::new();
    crc.update(&extracted);
    if crc.sum() != entry.crc32 {
        return Err(ImportError::InvalidZip("ZIP entry CRC32 mismatch".to_string()));
    }

    String::from_utf8(extracted).map_err(|_| ImportError::NotUtf8)
}

/// Decode uploaded or read import bytes into text: detects ZIP archives
/// (`PK\x03\x04` or empty `PK\x05\x06`) and extracts their config payload, or
/// validates plain bytes as UTF-8 text.
pub fn decode_import_bytes(bytes: &[u8]) -> Result<String, ImportError> {
    if bytes.starts_with(&LOCAL_FILE_HEADER_MAGIC) || bytes.starts_with(&EOCD_MAGIC) {
        return extract_import_text_from_zip(bytes);
    }
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| ImportError::NotUtf8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RedisServer;
    use flate2::{Compression, write::DeflateEncoder};
    use std::io::Write;

    struct ZipEntrySpec<'a> {
        name: &'a str,
        data: &'a [u8],
        method: u16,
        data_descriptor: bool,
        flags: u16,
        declared_uncompressed_override: Option<u32>,
        corrupt_crc: bool,
    }

    impl<'a> ZipEntrySpec<'a> {
        fn stored(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                method: METHOD_STORED,
                data_descriptor: false,
                flags: 0,
                declared_uncompressed_override: None,
                corrupt_crc: false,
            }
        }

        fn deflate(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                method: METHOD_DEFLATE,
                data_descriptor: false,
                flags: 0,
                declared_uncompressed_override: None,
                corrupt_crc: false,
            }
        }
    }

    fn build_zip(specs: &[ZipEntrySpec<'_>]) -> Vec<u8> {
        struct BuiltEntry {
            name: Vec<u8>,
            flags: u16,
            method: u16,
            crc: u32,
            compressed_size: u32,
            uncompressed_size: u32,
            offset: u32,
        }

        let mut out = Vec::new();
        let mut built = Vec::with_capacity(specs.len());

        for spec in specs {
            let mut crc = Crc::new();
            crc.update(spec.data);
            let mut crc_sum = crc.sum();
            if spec.corrupt_crc {
                crc_sum ^= 0xFFFF_FFFF;
            }
            let compressed = match spec.method {
                METHOD_STORED => spec.data.to_vec(),
                METHOD_DEFLATE => {
                    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                    encoder.write_all(spec.data).expect("write deflate");
                    encoder.finish().expect("finish deflate")
                }
                _ => spec.data.to_vec(),
            };
            let compressed_size = compressed.len() as u32;
            let uncompressed_size = spec.declared_uncompressed_override.unwrap_or(spec.data.len() as u32);
            let flags = spec.flags | if spec.data_descriptor { 0x0008 } else { 0 };
            let offset = out.len() as u32;
            let name_bytes = spec.name.as_bytes();

            // Local file header
            out.extend_from_slice(&LOCAL_FILE_HEADER_MAGIC);
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&spec.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // time
            out.extend_from_slice(&0u16.to_le_bytes()); // date
            if spec.data_descriptor {
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
            } else {
                out.extend_from_slice(&crc_sum.to_le_bytes());
                out.extend_from_slice(&compressed_size.to_le_bytes());
                out.extend_from_slice(&uncompressed_size.to_le_bytes());
            }
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&2u16.to_le_bytes()); // local extra len (differs from central)
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&[0xAA, 0xBB]);
            out.extend_from_slice(&compressed);

            if spec.data_descriptor {
                out.extend_from_slice(&0x0807_4B50u32.to_le_bytes()); // PK\x07\x08
                out.extend_from_slice(&crc_sum.to_le_bytes());
                out.extend_from_slice(&compressed_size.to_le_bytes());
                out.extend_from_slice(&uncompressed_size.to_le_bytes());
            }

            built.push(BuiltEntry {
                name: name_bytes.to_vec(),
                flags,
                method: spec.method,
                crc: crc_sum,
                compressed_size,
                uncompressed_size,
                offset,
            });
        }

        let cd_offset = out.len() as u32;
        for entry in &built {
            out.extend_from_slice(&CENTRAL_DIR_HEADER_MAGIC.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // made by
            out.extend_from_slice(&20u16.to_le_bytes()); // needed
            out.extend_from_slice(&entry.flags.to_le_bytes());
            out.extend_from_slice(&entry.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // time
            out.extend_from_slice(&0u16.to_le_bytes()); // date
            out.extend_from_slice(&entry.crc.to_le_bytes());
            out.extend_from_slice(&entry.compressed_size.to_le_bytes());
            out.extend_from_slice(&entry.uncompressed_size.to_le_bytes());
            out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // central extra len
            out.extend_from_slice(&0u16.to_le_bytes()); // comment len
            out.extend_from_slice(&0u16.to_le_bytes()); // disk start
            out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            out.extend_from_slice(&entry.offset.to_le_bytes());
            out.extend_from_slice(&entry.name);
        }
        let cd_size = out.len() as u32 - cd_offset;

        out.extend_from_slice(&EOCD_MAGIC);
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&(built.len() as u16).to_le_bytes());
        out.extend_from_slice(&(built.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    const SAMPLE_TINYRDM_YAML: &[u8] = br#"
- name: local-dev
  addr: 127.0.0.1
  port: 6379
- name: Team
  type: group
  connections:
    - name: prod-cache
      addr: redis.internal
      port: 6380
      password: "secret"
"#;

    #[test]
    fn stored_and_deflate_tinyrdm_zips_import_end_to_end() {
        for zip_bytes in [
            build_zip(&[ZipEntrySpec::stored("connections.yaml", SAMPLE_TINYRDM_YAML)]),
            build_zip(&[ZipEntrySpec::deflate("connections.yaml", SAMPLE_TINYRDM_YAML)]),
        ] {
            let text = decode_import_bytes(&zip_bytes).expect("decode zip");
            let servers = RedisServer::from_import_multi(&text).expect("import tinyrdm");
            assert_eq!(servers.len(), 2);
            assert_eq!(servers[0].name, "local-dev");
            assert_eq!(servers[0].host, "127.0.0.1");
            assert_eq!(servers[1].name, "prod-cache");
            assert_eq!(servers[1].group.as_deref(), Some("Team"));
            assert_eq!(servers[1].password.as_deref(), Some("secret"));
        }
    }

    #[test]
    fn data_descriptor_zip_with_zeroed_local_header_extracts_via_central_directory() {
        let mut spec = ZipEntrySpec::deflate("nested/connections.yaml", SAMPLE_TINYRDM_YAML);
        spec.data_descriptor = true;
        let zip_bytes = build_zip(&[spec]);

        let text = decode_import_bytes(&zip_bytes).expect("decode data-descriptor zip");
        let servers = RedisServer::from_import_multi(&text).expect("import tinyrdm");
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[1].host, "redis.internal");
    }

    #[test]
    fn ignores_macosx_and_prioritizes_connections_yaml() {
        let zip_bytes = build_zip(&[
            ZipEntrySpec::stored("__MACOSX/._connections.yaml", b"\x00\x05\x16\x07binary-junk"),
            ZipEntrySpec::stored("._connections.yaml", b"\x00\x05\x16\x07appledouble"),
            ZipEntrySpec::stored("preferences.yaml", b"theme: dark\n"),
            ZipEntrySpec::stored("other.json", br#"{"name":"other","host":"1.2.3.4","port":6379}"#),
            ZipEntrySpec::deflate("tiny-rdm/connections.yaml", SAMPLE_TINYRDM_YAML),
        ]);

        let text = decode_import_bytes(&zip_bytes).expect("decode zip");
        let servers = RedisServer::from_import_multi(&text).expect("import tinyrdm");
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "local-dev");

        let json_only = build_zip(&[ZipEntrySpec::deflate(
            "servers.json",
            br#"{"name":"zip-json","host":"10.0.0.9","port":6379}"#,
        )]);
        let json_text = decode_import_bytes(&json_only).expect("decode json zip");
        let servers = RedisServer::from_import_multi(&json_text).expect("import json");
        assert_eq!(servers[0].name, "zip-json");
    }

    #[test]
    fn rejects_zip_bomb_by_header_and_decompressed_stream_cap() {
        // 1) Header claims > 5 MiB.
        let mut header_bomb = ZipEntrySpec::deflate("connections.yaml", b"small");
        header_bomb.declared_uncompressed_override = Some((MAX_ZIP_EXTRACT_BYTES + 1) as u32);
        assert_eq!(
            decode_import_bytes(&build_zip(&[header_bomb])),
            Err(ImportError::ZipTooLarge)
        );

        // 2) Deceiving header claims 10 bytes, actual deflate stream exceeds 5 MiB.
        let huge = vec![b'a'; MAX_ZIP_EXTRACT_BYTES + 1024];
        let mut stream_bomb = ZipEntrySpec::deflate("connections.yaml", &huge);
        stream_bomb.declared_uncompressed_override = Some(10);
        assert_eq!(
            decode_import_bytes(&build_zip(&[stream_bomb])),
            Err(ImportError::ZipTooLarge)
        );
    }

    #[test]
    fn rejects_invalid_empty_encrypted_and_corrupt_zips() {
        // Truncated PK\x03\x04
        assert!(matches!(
            decode_import_bytes(b"PK\x03\x04broken"),
            Err(ImportError::InvalidZip(_))
        ));
        // Non-ZIP passed straight to extract_import_text_from_zip
        assert!(matches!(
            extract_import_text_from_zip(b"not a zip at all"),
            Err(ImportError::InvalidZip(_))
        ));
        // Empty archive (only EOCD)
        assert_eq!(decode_import_bytes(&build_zip(&[])), Err(ImportError::EmptyZip));
        // Only __MACOSX and non-config file
        let no_match = build_zip(&[
            ZipEntrySpec::stored("__MACOSX/._connections.yaml", b"junk"),
            ZipEntrySpec::stored("readme.txt", b"hello"),
        ]);
        assert_eq!(decode_import_bytes(&no_match), Err(ImportError::EmptyZip));
        // Encrypted entry
        let mut encrypted = ZipEntrySpec::stored("connections.yaml", SAMPLE_TINYRDM_YAML);
        encrypted.flags = FLAG_ENCRYPTED;
        assert!(matches!(
            decode_import_bytes(&build_zip(&[encrypted])),
            Err(ImportError::InvalidZip(_))
        ));
        // Unsupported compression method
        let mut bzip2 = ZipEntrySpec::stored("connections.yaml", SAMPLE_TINYRDM_YAML);
        bzip2.method = 12;
        assert!(matches!(
            decode_import_bytes(&build_zip(&[bzip2])),
            Err(ImportError::InvalidZip(_))
        ));
        // CRC mismatch
        let mut bad_crc = ZipEntrySpec::deflate("connections.yaml", SAMPLE_TINYRDM_YAML);
        bad_crc.corrupt_crc = true;
        assert!(matches!(
            decode_import_bytes(&build_zip(&[bad_crc])),
            Err(ImportError::InvalidZip(_))
        ));
    }

    #[test]
    fn decode_import_bytes_handles_utf8_and_invalid_utf8() {
        let json = r#"{"name":"a","host":"127.0.0.1","port":6379}"#;
        assert_eq!(decode_import_bytes(json.as_bytes()), Ok(json.to_string()));
        assert_eq!(decode_import_bytes(b"\xff\xfe\xfd"), Err(ImportError::NotUtf8));
    }
}
