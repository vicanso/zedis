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

//! The `.zdis` (`.zedis-dump`) framed codec: magic, header, framed entries,
//! CRC32 footer — generic over [`Read`] and [`Write`] on every target — plus
//! the conflict previews that read one. The layout is documented on the parent
//! module.

use super::*;
use std::io::{Cursor, Read, Write};
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;
use std::sync::LazyLock;

const MAGIC_FOOTER: &[u8; 4] = b"ZEND";

/// Length in bytes of the trailing `.zedis-dump` footer (`"ZEND"` + `u32` CRC32).
pub const DUMP_FOOTER_LEN: usize = MAGIC_FOOTER.len() + std::mem::size_of::<u32>();

const FORMAT_VERSION: u16 = 1;

const MAX_HEADER_LEN: u32 = 64 * 1024;

const MAX_KEY_LEN: u32 = 64 * 1024;

const MAX_PAYLOAD_LEN: u32 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DumpHeader {
    pub format_version: u16,
    pub source_server_name: String,
    pub source_redis_version: String,
    pub source_db: u32,
    /// 0 means unknown when streaming.
    pub key_count: u64,
    pub created_at_ms: i64,
}

// CRC32 (IEEE 802.3 polynomial 0xEDB88320), matching gzip / RFC 1952. Inline
// so we avoid an extra dependency.
static CRC32_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut table = [0u32; 256];
    let mut i: u32 = 0;
    while i < 256 {
        let mut c = i;
        let mut j = 0;
        while j < 8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
            j += 1;
        }
        table[i as usize] = c;
        i += 1;
    }
    table
});

#[derive(Clone, Copy)]
struct Crc32 {
    state: u32,
}

impl Crc32 {
    fn new() -> Self {
        Self { state: 0xFFFFFFFF }
    }

    fn from_state(initial_crc: u32) -> Self {
        Self {
            state: initial_crc ^ 0xFFFFFFFF,
        }
    }

    fn current(&self) -> u32 {
        self.state ^ 0xFFFFFFFF
    }

    fn update(&mut self, buf: &[u8]) {
        let table = &*CRC32_TABLE;
        let mut s = self.state;
        for &b in buf {
            s = (s >> 8) ^ table[((s ^ b as u32) & 0xFF) as usize];
        }
        self.state = s;
    }

    fn finalize(self) -> u32 {
        self.state ^ 0xFFFFFFFF
    }
}

pub struct DumpWriter<W: Write> {
    inner: W,
    crc: Crc32,
}

impl<W: Write> DumpWriter<W> {
    pub fn new(inner: W, header: &DumpHeader) -> Result<Self> {
        let mut writer = Self {
            inner,
            crc: Crc32::new(),
        };
        let header_json = serde_json::to_vec(header)?;
        let header_len = u32::try_from(header_json.len()).map_err(|_| Error::Invalid {
            message: "dump header is too large".to_string(),
        })?;
        if header_len > MAX_HEADER_LEN {
            return Err(Error::Invalid {
                message: format!("dump header exceeds {MAX_HEADER_LEN} bytes"),
            });
        }
        writer.write_all_crc(MAGIC_HEADER)?;
        writer.write_all_crc(&FORMAT_VERSION.to_le_bytes())?;
        writer.write_all_crc(&0u16.to_le_bytes())?; // flags
        writer.write_all_crc(&header_len.to_le_bytes())?;
        writer.write_all_crc(&header_json)?;
        Ok(writer)
    }

    /// Resumes writing entries onto an already-open `.zedis-dump` stream
    /// seeded with the IEEE CRC32 of the flushed prefix.
    pub fn resume(inner: W, initial_crc: u32) -> Self {
        Self {
            inner,
            crc: Crc32::from_state(initial_crc),
        }
    }

    pub fn current_crc(&self) -> u32 {
        self.crc.current()
    }

    pub fn flush(&mut self) -> Result<()> {
        self.inner.flush()?;
        Ok(())
    }

    pub fn inner_ref(&self) -> &W {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut W {
        &mut self.inner
    }

    pub fn write_entry(&mut self, entry: &DumpEntry) -> Result<()> {
        let key_len = u32::try_from(entry.key.len()).map_err(|_| Error::Invalid {
            message: "key length overflows u32".to_string(),
        })?;
        if key_len > MAX_KEY_LEN {
            return Err(Error::Invalid {
                message: format!("key exceeds {MAX_KEY_LEN} bytes"),
            });
        }
        let payload_len = u32::try_from(entry.payload.len()).map_err(|_| Error::Invalid {
            message: "payload length overflows u32".to_string(),
        })?;
        if payload_len > MAX_PAYLOAD_LEN {
            return Err(Error::Invalid {
                message: format!("payload exceeds {MAX_PAYLOAD_LEN} bytes"),
            });
        }
        self.write_all_crc(&key_len.to_le_bytes())?;
        self.write_all_crc(&entry.key)?;
        self.write_all_crc(&entry.pttl_ms.to_le_bytes())?;
        self.write_all_crc(&[entry.type_hint as u8])?;
        self.write_all_crc(&payload_len.to_le_bytes())?;
        self.write_all_crc(&entry.payload)?;
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        let crc_value = self.crc.finalize();
        self.inner.write_all(MAGIC_FOOTER)?;
        self.inner.write_all(&crc_value.to_le_bytes())?;
        self.inner.flush()?;
        Ok(self.inner)
    }

    fn write_all_crc(&mut self, buf: &[u8]) -> Result<()> {
        self.inner.write_all(buf)?;
        self.crc.update(buf);
        Ok(())
    }
}

pub struct DumpReader<R: Read> {
    inner: R,
    crc: Crc32,
    header: DumpHeader,
    finished: bool,
}

impl<R: Read> DumpReader<R> {
    pub fn open(inner: R) -> Result<Self> {
        let mut reader = Self {
            inner,
            crc: Crc32::new(),
            header: DumpHeader {
                format_version: 0,
                source_server_name: String::new(),
                source_redis_version: String::new(),
                source_db: 0,
                key_count: 0,
                created_at_ms: 0,
            },
            finished: false,
        };
        let mut magic = [0u8; 4];
        reader.read_exact_crc(&mut magic)?;
        if &magic != MAGIC_HEADER {
            return Err(Error::Invalid {
                message: "not a zedis dump file".to_string(),
            });
        }
        let mut version_buf = [0u8; 2];
        reader.read_exact_crc(&mut version_buf)?;
        let version = u16::from_le_bytes(version_buf);
        if version > FORMAT_VERSION {
            return Err(Error::Invalid {
                message: format!("unsupported dump format version {version}"),
            });
        }
        let mut flags_buf = [0u8; 2];
        reader.read_exact_crc(&mut flags_buf)?;
        let mut header_len_buf = [0u8; 4];
        reader.read_exact_crc(&mut header_len_buf)?;
        let header_len = u32::from_le_bytes(header_len_buf);
        if header_len > MAX_HEADER_LEN {
            return Err(Error::Invalid {
                message: format!("dump header exceeds {MAX_HEADER_LEN} bytes"),
            });
        }
        let mut header_bytes = vec![0u8; header_len as usize];
        reader.read_exact_crc(&mut header_bytes)?;
        reader.header = serde_json::from_slice(&header_bytes)?;
        Ok(reader)
    }

    pub fn header(&self) -> &DumpHeader {
        &self.header
    }

    /// Reads the next entry. Returns `Ok(None)` when the footer was consumed and CRC verified.
    pub fn read_entry(&mut self) -> Result<Option<DumpEntry>> {
        if self.finished {
            return Ok(None);
        }
        let mut head = [0u8; 4];
        self.inner.read_exact(&mut head)?;
        if &head == MAGIC_FOOTER {
            // Footer bytes are not part of the CRC payload.
            let mut crc_buf = [0u8; 4];
            self.inner.read_exact(&mut crc_buf)?;
            let stored = u32::from_le_bytes(crc_buf);
            let computed = self.crc.finalize();
            if stored != computed {
                return Err(Error::Invalid {
                    message: "dump file CRC mismatch".to_string(),
                });
            }
            self.finished = true;
            return Ok(None);
        }
        // Not a footer; treat as the key_len of the next entry.
        self.crc.update(&head);
        let key_len = u32::from_le_bytes(head);
        if key_len > MAX_KEY_LEN {
            return Err(Error::Invalid {
                message: format!("key length {key_len} exceeds limit"),
            });
        }
        let mut key = vec![0u8; key_len as usize];
        self.read_exact_crc(&mut key)?;
        let mut pttl_buf = [0u8; 8];
        self.read_exact_crc(&mut pttl_buf)?;
        let pttl_ms = i64::from_le_bytes(pttl_buf);
        let mut type_buf = [0u8; 1];
        self.read_exact_crc(&mut type_buf)?;
        let type_hint = TypeHint::from_u8(type_buf[0]);
        let mut payload_len_buf = [0u8; 4];
        self.read_exact_crc(&mut payload_len_buf)?;
        let payload_len = u32::from_le_bytes(payload_len_buf);
        if payload_len > MAX_PAYLOAD_LEN {
            return Err(Error::Invalid {
                message: format!("payload length {payload_len} exceeds limit"),
            });
        }
        let mut payload = vec![0u8; payload_len as usize];
        self.read_exact_crc(&mut payload)?;
        Ok(Some(DumpEntry {
            key,
            pttl_ms,
            type_hint,
            payload,
        }))
    }

    /// True after `read_entry` returned `None` (footer consumed and verified).
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    fn read_exact_crc(&mut self, buf: &mut [u8]) -> Result<()> {
        self.inner.read_exact(buf)?;
        self.crc.update(buf);
        Ok(())
    }
}

/// Dry-run import conflict scan over an in-memory `.zedis-dump` archive:
/// streams key names out of `bytes` via [`DumpReader`] and checks `EXISTS` on
/// `at` without writing.
pub async fn preview_dump_bytes_conflicts(
    at: &ServerDb,
    bytes: &[u8],
    sample_limit: usize,
    cancel: &AtomicBool,
) -> Result<ConflictPreview> {
    let client = at.client().await?;
    let mut reader = DumpReader::open(Cursor::new(bytes))?;
    let mut preview = ConflictPreview::default();
    const BATCH: usize = 64;

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let mut batch = Vec::with_capacity(BATCH);
        let mut eof = false;
        while batch.len() < BATCH {
            match reader.read_entry()? {
                Some(entry) => batch.push(entry.key),
                None => {
                    eof = true;
                    break;
                }
            }
        }
        if batch.is_empty() {
            break;
        }
        let exists = keys_exist(&client, &batch).await?;
        for (key, is_there) in batch.into_iter().zip(exists) {
            preview.total += 1;
            if is_there {
                preview.conflicting += 1;
                if preview.sample_keys.len() < sample_limit {
                    preview.sample_keys.push(String::from_utf8_lossy(&key).into_owned());
                }
            } else {
                preview.free += 1;
            }
        }
        if eof {
            break;
        }
    }

    preview.cancelled = cancel.load(Ordering::Acquire);
    Ok(preview)
}

/// Dry-run import conflict scan: read every key name from a dump file and
/// check `EXISTS` on the destination. Does **not** write. `sample_limit`
/// caps how many conflicting key names are retained for the UI list.
#[cfg(not(target_family = "wasm"))]
pub async fn preview_dump_conflicts(
    server_id: &str,
    db: usize,
    input_path: PathBuf,
    sample_limit: usize,
    cancel: &AtomicBool,
) -> Result<ConflictPreview> {
    use std::fs::File;
    use std::io::BufReader;

    let client = get_connection_manager().get_client(server_id, db).await?;

    let path_for_open = input_path.clone();
    let mut reader = smol::unblock(move || -> Result<DumpReader<BufReader<File>>> {
        let file = File::open(&path_for_open)?;
        DumpReader::open(BufReader::new(file))
    })
    .await?;

    let mut total = 0u64;
    let mut conflicting = 0u64;
    let mut free = 0u64;
    let mut sample: Vec<String> = Vec::new();
    const BATCH: usize = 64;
    type KeyBatch = (DumpReader<BufReader<File>>, Vec<Vec<u8>>, bool);

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let (returned, batch, eof) = smol::unblock(move || -> Result<KeyBatch> {
            let mut batch = Vec::with_capacity(BATCH);
            let mut eof = false;
            while batch.len() < BATCH {
                match reader.read_entry()? {
                    Some(entry) => batch.push(entry.key),
                    None => {
                        eof = true;
                        break;
                    }
                }
            }
            Ok((reader, batch, eof))
        })
        .await?;
        reader = returned;
        if batch.is_empty() {
            break;
        }
        let exists = keys_exist(&client, &batch).await?;
        for (key, is_there) in batch.into_iter().zip(exists) {
            total += 1;
            if is_there {
                conflicting += 1;
                if sample.len() < sample_limit {
                    sample.push(String::from_utf8_lossy(&key).into_owned());
                }
            } else {
                free += 1;
            }
        }
        if eof {
            break;
        }
    }

    Ok(ConflictPreview {
        total,
        conflicting,
        free,
        sample_keys: sample,
        cancelled: cancel.load(Ordering::Acquire),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn sample_header() -> DumpHeader {
        DumpHeader {
            format_version: FORMAT_VERSION,
            source_server_name: "local".to_string(),
            source_redis_version: "7.4.0".to_string(),
            source_db: 0,
            key_count: 2,
            created_at_ms: 1_700_000_000_000,
        }
    }

    fn sample_entries() -> Vec<DumpEntry> {
        vec![
            DumpEntry {
                key: b"hello".to_vec(),
                pttl_ms: -1,
                type_hint: TypeHint::String,
                payload: vec![0x00, 0x05, b'w', b'o', b'r', b'l', b'd'],
            },
            DumpEntry {
                key: vec![0xFF, 0x00, 0x10, 0x80], // non-utf8 raw bytes
                pttl_ms: 60_000,
                type_hint: TypeHint::Hash,
                payload: (0..1024u32).flat_map(|n| n.to_le_bytes()).collect(),
            },
        ]
    }

    fn write_to_buf(header: &DumpHeader, entries: &[DumpEntry]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut w = DumpWriter::new(&mut buf, header).expect("writer init");
        for e in entries {
            w.write_entry(e).expect("write entry");
        }
        let _ = w.finish().expect("finish");
        buf
    }

    fn read_from_buf(buf: &[u8]) -> (DumpHeader, Vec<DumpEntry>) {
        let mut r = DumpReader::open(Cursor::new(buf)).expect("reader open");
        let header = r.header().clone();
        let mut out = Vec::new();
        while let Some(entry) = r.read_entry().expect("read entry") {
            out.push(entry);
        }
        assert!(r.is_finished());
        (header, out)
    }

    #[test]
    fn roundtrip_basic() {
        let header = sample_header();
        let entries = sample_entries();
        let buf = write_to_buf(&header, &entries);
        let (got_header, got_entries) = read_from_buf(&buf);
        assert_eq!(got_header.format_version, header.format_version);
        assert_eq!(got_header.source_redis_version, header.source_redis_version);
        assert_eq!(got_header.key_count, header.key_count);
        assert_eq!(got_entries.len(), entries.len());
        for (a, b) in got_entries.iter().zip(entries.iter()) {
            assert_eq!(a.key, b.key);
            assert_eq!(a.pttl_ms, b.pttl_ms);
            assert_eq!(a.type_hint, b.type_hint);
            assert_eq!(a.payload, b.payload);
        }
    }

    #[test]
    fn roundtrip_empty() {
        let header = sample_header();
        let buf = write_to_buf(&header, &[]);
        let (_h, got) = read_from_buf(&buf);
        assert!(got.is_empty());
    }

    #[test]
    fn rejects_truncated_file() {
        let buf = write_to_buf(&sample_header(), &sample_entries());
        // Drop the last 8 bytes (CRC + part of magic).
        let truncated = &buf[..buf.len() - 8];
        let mut r = DumpReader::open(Cursor::new(truncated)).expect("header still intact");
        let mut hit_eof = false;
        loop {
            match r.read_entry() {
                Ok(Some(_)) => continue,
                Ok(None) => break,
                Err(_) => {
                    hit_eof = true;
                    break;
                }
            }
        }
        assert!(hit_eof, "truncated file must fail before footer is verified");
    }

    #[test]
    fn rejects_corrupted_payload() {
        let mut buf = write_to_buf(&sample_header(), &sample_entries());
        // Flip a byte in the middle (after the header, inside an entry payload).
        let mid = buf.len() / 2;
        buf[mid] ^= 0xFF;
        let mut r = DumpReader::open(Cursor::new(&buf)).expect("header is fine");
        let mut crc_failed = false;
        loop {
            match r.read_entry() {
                Ok(Some(_)) => continue,
                Ok(None) => break,
                Err(e) => {
                    crc_failed = e.to_string().contains("CRC") || e.to_string().contains("exceeds");
                    break;
                }
            }
        }
        assert!(crc_failed, "corrupted payload must surface as a CRC or bounds error");
    }

    #[test]
    fn rejects_wrong_magic() {
        let mut buf = write_to_buf(&sample_header(), &[]);
        buf[0] = b'X';
        match DumpReader::open(Cursor::new(&buf)) {
            Ok(_) => panic!("bad magic must fail"),
            Err(e) => assert!(e.to_string().to_lowercase().contains("zedis")),
        }
    }

    #[test]
    fn crc32_known_vector() {
        // CRC32-IEEE("123456789") == 0xCBF43926
        let mut c = Crc32::new();
        c.update(b"123456789");
        assert_eq!(c.finalize(), 0xCBF43926);

        let mut first = Crc32::new();
        first.update(b"1234");
        let saved = first.current();
        let mut resumed = Crc32::from_state(saved);
        resumed.update(b"56789");
        assert_eq!(resumed.finalize(), 0xCBF43926);
    }

    #[test]
    fn roundtrip_single_record_over_cursor_vec_and_encoded_len() {
        let header = DumpHeader {
            key_count: 1,
            ..sample_header()
        };
        let entry = DumpEntry {
            key: b"session:42".to_vec(),
            pttl_ms: 15_000,
            type_hint: TypeHint::String,
            payload: vec![0x00, 0x03, b'a', b'b', b'c'],
        };
        let mut writer = DumpWriter::new(Vec::new(), &header).expect("writer init");
        let header_prefix_len = writer.inner_ref().len();
        writer.write_entry(&entry).expect("write single entry");
        assert_eq!(writer.inner_ref().len() - header_prefix_len, entry.encoded_len());
        let bytes = writer.finish().expect("finish");
        assert_eq!(bytes.len(), header_prefix_len + entry.encoded_len() + DUMP_FOOTER_LEN);

        let mut reader = DumpReader::open(Cursor::new(bytes)).expect("open cursor vec");
        assert_eq!(reader.header().key_count, 1);
        assert_eq!(reader.read_entry().expect("first entry"), Some(entry));
        assert_eq!(reader.read_entry().expect("eof"), None);
        assert!(reader.is_finished());
    }

    #[test]
    fn rejects_truncated_and_corrupt_headers() {
        // 1. Truncated mid-header before header JSON completes.
        let valid = write_to_buf(&sample_header(), &[]);
        assert!(DumpReader::open(Cursor::new(&valid[..10])).is_err());

        // 2. Unsupported future format version.
        let mut future_ver = valid.clone();
        let next_ver = (FORMAT_VERSION + 1).to_le_bytes();
        future_ver[4..6].copy_from_slice(&next_ver);
        match DumpReader::open(Cursor::new(&future_ver)) {
            Ok(_) => panic!("unsupported version must fail"),
            Err(e) => assert!(e.to_string().contains("unsupported dump format version")),
        }

        // 3. Corrupt JSON inside the header envelope.
        let mut bad_json = valid;
        bad_json[12] = b'{';
        bad_json[13] = b'!';
        assert!(DumpReader::open(Cursor::new(&bad_json)).is_err());
    }

    #[test]
    fn roundtrip_resume_preserves_entries_and_crc() {
        let header = sample_header();
        let entries = sample_entries();

        let mut buf = Vec::new();
        let mut w = DumpWriter::new(&mut buf, &header).expect("writer init");
        w.write_entry(&entries[0]).expect("write first entry");
        w.flush().expect("flush first entry");
        let crc = w.current_crc();
        let offset = w.inner_mut().len();

        // Simulate a cancelled file with a footer written, then truncated back to `offset`.
        let _ = w.finish().expect("finish cancelled");
        buf.truncate(offset);

        let mut resumed = DumpWriter::resume(&mut buf, crc);
        resumed.write_entry(&entries[1]).expect("write second entry");
        let _ = resumed.finish().expect("finish resumed");

        let (got_header, got_entries) = read_from_buf(&buf);
        assert_eq!(got_header.source_server_name, header.source_server_name);
        assert_eq!(got_entries.len(), 2);
        assert_eq!(got_entries[0].key, entries[0].key);
        assert_eq!(got_entries[1].key, entries[1].key);
        assert_eq!(got_entries[1].payload, entries[1].payload);
    }
}
