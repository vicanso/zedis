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

//! Concrete adapters for [`CheckpointSink`], [`ReadableExportSink`], and
//! binary `.zedis-dump` streams (desktop files and in-memory browser buffers).

use super::*;
#[cfg(any(test, target_family = "wasm"))]
use crate::connection::{DUMP_FOOTER_LEN, ReadableDocument};
use crate::connection::{DumpReader, DumpWriter};
#[cfg(not(target_family = "wasm"))]
use crate::connection::{csv_header, entry_to_csv, entry_to_json, entry_to_redis_commands};
#[cfg(not(target_family = "wasm"))]
use std::fs::{File, OpenOptions};
#[cfg(any(test, target_family = "wasm"))]
use std::io::Cursor;
#[cfg(not(target_family = "wasm"))]
use std::io::{BufReader, BufWriter, Seek, SeekFrom, Write};
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;

/// Checkpoint sink that discards cursor updates (used when no resume is persisted).
#[cfg(any(test, target_family = "wasm"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopCheckpoint;

#[cfg(any(test, target_family = "wasm"))]
impl CheckpointSink for NoopCheckpoint {
    fn on_checkpoint(&mut self, _cursor: MigrationResumeCursor) {}
}

/// Checkpoint sink backed by a synchronous callback closure.
#[cfg(not(target_family = "wasm"))]
pub struct SyncCheckpoint<F>(pub F);

#[cfg(not(target_family = "wasm"))]
impl<F> CheckpointSink for SyncCheckpoint<F>
where
    F: FnMut(MigrationResumeCursor) + Send,
{
    fn on_checkpoint(&mut self, cursor: MigrationResumeCursor) {
        (self.0)(cursor);
    }
}

/// Finished output produced by [`MemoryReadableSink`].
#[cfg(any(test, target_family = "wasm"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryReadableOutput {
    pub exported: usize,
    pub text: String,
    pub stopped_early: bool,
}

/// In-memory readable export sink backed by [`ReadableDocument`], capped at
/// `max_bytes` so browser tabs and unit tests never exhaust memory.
#[cfg(any(test, target_family = "wasm"))]
pub struct MemoryReadableSink {
    document: ReadableDocument,
    max_bytes: usize,
    stopped_early: bool,
}

#[cfg(any(test, target_family = "wasm"))]
impl MemoryReadableSink {
    pub fn new(format: ReadableExportFormat, max_bytes: usize) -> Self {
        let document = match format {
            ReadableExportFormat::Json => ReadableDocument::json(),
            ReadableExportFormat::Csv => ReadableDocument::csv(),
            ReadableExportFormat::CommandScript => ReadableDocument::redis(),
        };
        Self {
            document,
            max_bytes,
            stopped_early: false,
        }
    }
}

#[cfg(any(test, target_family = "wasm"))]
impl ReadableExportSink for MemoryReadableSink {
    type Output = MemoryReadableOutput;

    fn write_batch<'a>(&'a mut self, entries: &'a [ReadableEntry]) -> BoxFuture<'a, Result<ReadableBatchWrite>> {
        Box::pin(async move {
            let mut write = ReadableBatchWrite {
                entry_bytes: Vec::with_capacity(entries.len()),
                accepted_entries: 0,
                stopped_early: self.stopped_early,
            };
            if self.stopped_early {
                return Ok(write);
            }
            for entry in entries {
                let before = self.document.byte_len();
                if !self.document.push(entry, self.max_bytes) {
                    self.stopped_early = true;
                    write.stopped_early = true;
                    break;
                }
                write.accepted_entries += 1;
                write.entry_bytes.push((self.document.byte_len() - before) as u64);
            }
            Ok(write)
        })
    }

    fn finish(self) -> BoxFuture<'static, Result<Self::Output>> {
        Box::pin(async move {
            Ok(MemoryReadableOutput {
                exported: self.document.entries(),
                text: self.document.finish(),
                stopped_early: self.stopped_early,
            })
        })
    }
}

/// Finished output produced by [`MemoryBinarySink`].
#[cfg(any(test, target_family = "wasm"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryBinaryOutput {
    pub exported: usize,
    pub bytes: Vec<u8>,
    pub stopped_early: bool,
}

/// In-memory `.zedis-dump` export sink backed by [`DumpWriter<Vec<u8>>`],
/// capped at `max_bytes` (including the 8-byte `ZEND` + `CRC32` footer) so
/// browser tabs never exhaust memory and early-stopped archives remain valid.
#[cfg(any(test, target_family = "wasm"))]
pub struct MemoryBinarySink {
    writer: DumpWriter<Vec<u8>>,
    max_bytes: usize,
    exported: usize,
    stopped_early: bool,
}

#[cfg(any(test, target_family = "wasm"))]
impl MemoryBinarySink {
    pub fn new(header: &DumpHeader, max_bytes: usize) -> Result<Self> {
        let writer = DumpWriter::new(Vec::new(), header)?;
        if writer.inner_ref().len() + DUMP_FOOTER_LEN > max_bytes {
            return Err(Error::Invalid {
                message: format!("dump header exceeds {max_bytes}-byte cap"),
            });
        }
        Ok(Self {
            writer,
            max_bytes,
            exported: 0,
            stopped_early: false,
        })
    }
}

#[cfg(any(test, target_family = "wasm"))]
impl BinaryDumpSink for MemoryBinarySink {
    type Output = MemoryBinaryOutput;

    fn write_batch<'a>(&'a mut self, entries: &'a [DumpEntry]) -> BoxFuture<'a, Result<BinaryBatchWrite>> {
        Box::pin(async move {
            let mut write = BinaryBatchWrite {
                accepted_entries: 0,
                stopped_early: self.stopped_early,
            };
            if self.stopped_early {
                return Ok(write);
            }
            for entry in entries {
                let next_total = self
                    .writer
                    .inner_ref()
                    .len()
                    .saturating_add(entry.encoded_len())
                    .saturating_add(DUMP_FOOTER_LEN);
                if next_total > self.max_bytes {
                    self.stopped_early = true;
                    write.stopped_early = true;
                    break;
                }
                self.writer.write_entry(entry)?;
                self.exported += 1;
                write.accepted_entries += 1;
            }
            Ok(write)
        })
    }

    fn finish(self) -> BoxFuture<'static, Result<Self::Output>> {
        Box::pin(async move {
            Ok(MemoryBinaryOutput {
                exported: self.exported,
                bytes: self.writer.finish()?,
                stopped_early: self.stopped_early,
            })
        })
    }
}

/// In-memory `.zedis-dump` import source backed by [`DumpReader<Cursor<Vec<u8>>>`],
/// enforcing a `max_bytes` cap matching browser readable imports.
#[cfg(any(test, target_family = "wasm"))]
pub struct MemoryBinarySource {
    reader: DumpReader<Cursor<Vec<u8>>>,
    header: DumpHeader,
}

#[cfg(any(test, target_family = "wasm"))]
impl MemoryBinarySource {
    pub fn open(bytes: Vec<u8>, max_bytes: usize) -> Result<Self> {
        if bytes.len() > max_bytes {
            return Err(Error::Invalid {
                message: format!("dump file ({} bytes) exceeds {max_bytes}-byte limit", bytes.len()),
            });
        }
        let reader = DumpReader::open(Cursor::new(bytes))?;
        let header = reader.header().clone();
        Ok(Self { reader, header })
    }

    /// Validates an entire in-memory `.zedis-dump` buffer (magic, version,
    /// header, entry framing, and `ZEND` + `CRC32` footer) and returns the
    /// exact entry count stored inside it.
    pub fn validate_and_count(bytes: &[u8], max_bytes: usize) -> Result<(DumpHeader, usize)> {
        if bytes.len() > max_bytes {
            return Err(Error::Invalid {
                message: format!("dump file ({} bytes) exceeds {max_bytes}-byte limit", bytes.len()),
            });
        }
        let mut reader = DumpReader::open(Cursor::new(bytes))?;
        let header = reader.header().clone();
        let mut count = 0usize;
        while reader.read_entry()?.is_some() {
            count += 1;
        }
        Ok((header, count))
    }
}

#[cfg(any(test, target_family = "wasm"))]
impl BinaryDumpSource for MemoryBinarySource {
    fn header(&self) -> &DumpHeader {
        &self.header
    }

    fn read_batch(&mut self, max_entries: usize) -> BoxFuture<'_, Result<(Vec<DumpEntry>, bool)>> {
        Box::pin(async move {
            let mut batch = Vec::with_capacity(max_entries);
            let mut eof = false;
            while batch.len() < max_entries {
                match self.reader.read_entry()? {
                    Some(entry) => batch.push(entry),
                    None => {
                        eof = true;
                        break;
                    }
                }
            }
            Ok((batch, eof))
        })
    }
}

/// Streaming desktop file sink for readable JSON / CSV / Redis-script exports.
#[cfg(not(target_family = "wasm"))]
pub struct DesktopFileReadableSink {
    writer: Option<BufWriter<File>>,
    format: ReadableExportFormat,
    first_entry: bool,
    bytes_written: u64,
}

#[cfg(not(target_family = "wasm"))]
impl DesktopFileReadableSink {
    pub fn open(path: PathBuf, format: ReadableExportFormat) -> BoxFuture<'static, Result<Self>> {
        Box::pin(async move {
            let (sink, _) = Self::open_with_resume(path, format, None).await?;
            Ok(sink)
        })
    }

    /// Opens `path` for readable export, truncating back to and appending at
    /// `resume.file_offset` when present on disk, or recreating from scratch.
    /// Returns `(sink, resumed)`.
    pub fn open_with_resume(
        path: PathBuf,
        format: ReadableExportFormat,
        resume: Option<&MigrationResumeCursor>,
    ) -> BoxFuture<'static, Result<(Self, bool)>> {
        let resume = resume.cloned();
        Box::pin(async move {
            smol::unblock(move || -> Result<(Self, bool)> {
                if let Some(cursor) = resume.as_ref()
                    && let Some(offset) = cursor.file_offset.filter(|&n| n > 0)
                    && (format != ReadableExportFormat::Json || offset == 1 || cursor.json_has_entries)
                    && let Ok(meta) = std::fs::metadata(&path)
                    && meta.len() >= offset
                {
                    let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
                    file.set_len(offset)?;
                    file.seek(SeekFrom::Start(offset))?;
                    let first_entry = match format {
                        ReadableExportFormat::Json => !cursor.json_has_entries,
                        ReadableExportFormat::Csv | ReadableExportFormat::CommandScript => false,
                    };
                    return Ok((
                        Self {
                            writer: Some(BufWriter::new(file)),
                            format,
                            first_entry,
                            bytes_written: offset,
                        },
                        true,
                    ));
                }

                let mut writer = BufWriter::new(File::create(&path)?);
                let header_bytes = match format {
                    ReadableExportFormat::Json => {
                        writer.write_all(b"[")?;
                        1
                    }
                    ReadableExportFormat::Csv => {
                        let header = csv_header();
                        writer.write_all(header.as_bytes())?;
                        header.len() as u64
                    }
                    ReadableExportFormat::CommandScript => 0,
                };
                writer.flush()?;
                Ok((
                    Self {
                        writer: Some(writer),
                        format,
                        first_entry: true,
                        bytes_written: header_bytes,
                    },
                    false,
                ))
            })
            .await
        })
    }
}

#[cfg(not(target_family = "wasm"))]
impl ReadableExportSink for DesktopFileReadableSink {
    type Output = ();

    fn write_batch<'a>(&'a mut self, entries: &'a [ReadableEntry]) -> BoxFuture<'a, Result<ReadableBatchWrite>> {
        Box::pin(async move {
            let mut payload = String::new();
            let mut entry_bytes = Vec::with_capacity(entries.len());
            let mut first_entry = self.first_entry;
            for entry in entries {
                let before = payload.len();
                match self.format {
                    ReadableExportFormat::Json => {
                        let sep = if first_entry { "\n" } else { ",\n" };
                        first_entry = false;
                        payload.push_str(sep);
                        payload.push_str(&entry_to_json(entry).to_string());
                    }
                    ReadableExportFormat::Csv => payload.push_str(&entry_to_csv(entry)),
                    ReadableExportFormat::CommandScript => payload.push_str(&entry_to_redis_commands(entry)),
                }
                entry_bytes.push((payload.len() - before) as u64);
            }
            let mut writer = self.writer.take().ok_or_else(|| Error::Invalid {
                message: "readable export writer missing".to_string(),
            })?;
            let (writer, offset) = smol::unblock(move || -> Result<(BufWriter<File>, u64)> {
                writer.write_all(payload.as_bytes())?;
                writer.flush()?;
                let offset = writer.stream_position()?;
                Ok((writer, offset))
            })
            .await?;
            self.writer = Some(writer);
            self.first_entry = first_entry;
            self.bytes_written = offset;
            Ok(ReadableBatchWrite {
                entry_bytes,
                accepted_entries: entries.len(),
                stopped_early: false,
            })
        })
    }

    fn resume_state(&self) -> SinkResumeState {
        SinkResumeState {
            file_offset: Some(self.bytes_written),
            file_crc32: None,
            json_has_entries: self.format == ReadableExportFormat::Json && !self.first_entry,
        }
    }

    fn finish(mut self) -> BoxFuture<'static, Result<Self::Output>> {
        Box::pin(async move {
            let format = self.format;
            if let Some(mut writer) = self.writer.take() {
                smol::unblock(move || -> Result<()> {
                    if format == ReadableExportFormat::Json {
                        writer.write_all(b"\n]\n")?;
                    }
                    writer.flush()?;
                    Ok(())
                })
                .await?;
            }
            Ok(())
        })
    }
}

/// Streaming desktop file sink for `.zedis-dump` binary archives.
#[cfg(not(target_family = "wasm"))]
pub struct DesktopFileBinarySink {
    writer: Option<DumpWriter<BufWriter<File>>>,
    file_offset: u64,
    file_crc32: u32,
}

#[cfg(not(target_family = "wasm"))]
impl DesktopFileBinarySink {
    pub fn open(path: PathBuf, header: DumpHeader) -> BoxFuture<'static, Result<Self>> {
        Box::pin(async move {
            let (sink, _) = Self::open_with_resume(path, header, None).await?;
            Ok(sink)
        })
    }

    /// Opens `path` for `.zedis-dump` export, truncating back to and resuming
    /// from `(file_offset, file_crc32)` when valid on disk, or recreating from
    /// scratch. Returns `(sink, resumed)`.
    pub fn open_with_resume(
        path: PathBuf,
        header: DumpHeader,
        resume: Option<&MigrationResumeCursor>,
    ) -> BoxFuture<'static, Result<(Self, bool)>> {
        let resume = resume.cloned();
        Box::pin(async move {
            smol::unblock(move || -> Result<(Self, bool)> {
                if let Some(cursor) = resume.as_ref()
                    && let Some(offset) = cursor.file_offset.filter(|&n| n > 0)
                    && let Some(crc) = cursor.file_crc32
                    && let Ok(meta) = std::fs::metadata(&path)
                    && meta.len() >= offset
                {
                    let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
                    file.set_len(offset)?;
                    file.seek(SeekFrom::Start(offset))?;
                    let writer = DumpWriter::resume(BufWriter::new(file), crc);
                    return Ok((
                        Self {
                            writer: Some(writer),
                            file_offset: offset,
                            file_crc32: crc,
                        },
                        true,
                    ));
                }

                let file = File::create(&path)?;
                let mut writer = DumpWriter::new(BufWriter::new(file), &header)?;
                writer.flush()?;
                let offset = writer.inner_mut().stream_position()?;
                let crc = writer.current_crc();
                Ok((
                    Self {
                        writer: Some(writer),
                        file_offset: offset,
                        file_crc32: crc,
                    },
                    false,
                ))
            })
            .await
        })
    }
}

#[cfg(not(target_family = "wasm"))]
impl BinaryDumpSink for DesktopFileBinarySink {
    type Output = ();

    fn write_batch<'a>(&'a mut self, entries: &'a [DumpEntry]) -> BoxFuture<'a, Result<BinaryBatchWrite>> {
        Box::pin(async move {
            let mut writer = self.writer.take().ok_or_else(|| Error::Invalid {
                message: "export writer missing".to_string(),
            })?;
            let entry_count = entries.len();
            let entries = entries.to_vec();
            let (writer, offset, crc) = smol::unblock(move || -> Result<(DumpWriter<BufWriter<File>>, u64, u32)> {
                for entry in &entries {
                    writer.write_entry(entry)?;
                }
                writer.flush()?;
                let offset = writer.inner_mut().stream_position()?;
                let crc = writer.current_crc();
                Ok((writer, offset, crc))
            })
            .await?;
            self.writer = Some(writer);
            self.file_offset = offset;
            self.file_crc32 = crc;
            Ok(BinaryBatchWrite {
                accepted_entries: entry_count,
                stopped_early: false,
            })
        })
    }

    fn resume_state(&self) -> SinkResumeState {
        SinkResumeState {
            file_offset: Some(self.file_offset),
            file_crc32: Some(self.file_crc32),
            json_has_entries: false,
        }
    }

    fn finish(mut self) -> BoxFuture<'static, Result<Self::Output>> {
        Box::pin(async move {
            if let Some(writer) = self.writer.take() {
                smol::unblock(move || writer.finish().map(|_| ())).await?;
            }
            Ok(())
        })
    }
}

/// Streaming desktop file reader for `.zedis-dump` binary imports.
#[cfg(not(target_family = "wasm"))]
pub struct DesktopFileBinarySource {
    reader: Option<DumpReader<BufReader<File>>>,
    header: DumpHeader,
}

#[cfg(not(target_family = "wasm"))]
impl DesktopFileBinarySource {
    pub fn open(path: PathBuf) -> BoxFuture<'static, Result<Self>> {
        Box::pin(async move {
            let reader = smol::unblock(move || -> Result<DumpReader<BufReader<File>>> {
                let file = File::open(&path)?;
                Ok(DumpReader::open(BufReader::new(file))?)
            })
            .await?;
            let header = reader.header().clone();
            Ok(Self {
                reader: Some(reader),
                header,
            })
        })
    }
}

#[cfg(not(target_family = "wasm"))]
impl BinaryDumpSource for DesktopFileBinarySource {
    fn header(&self) -> &DumpHeader {
        &self.header
    }

    fn read_batch(&mut self, max_entries: usize) -> BoxFuture<'_, Result<(Vec<DumpEntry>, bool)>> {
        Box::pin(async move {
            let mut reader = self.reader.take().ok_or_else(|| Error::Invalid {
                message: "dump reader missing".to_string(),
            })?;
            let (returned_reader, batch, eof) =
                smol::unblock(move || -> Result<(DumpReader<BufReader<File>>, Vec<DumpEntry>, bool)> {
                    let mut batch = Vec::with_capacity(max_entries);
                    let mut eof = false;
                    while batch.len() < max_entries {
                        match reader.read_entry()? {
                            Some(entry) => batch.push(entry),
                            None => {
                                eof = true;
                                break;
                            }
                        }
                    }
                    Ok((reader, batch, eof))
                })
                .await?;
            self.reader = Some(returned_reader);
            Ok((batch, eof))
        })
    }
}
