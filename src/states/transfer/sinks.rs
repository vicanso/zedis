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
//! desktop binary dump streams.

use super::*;
#[cfg(any(test, target_family = "wasm"))]
use crate::connection::ReadableDocument;
#[cfg(not(target_family = "wasm"))]
use crate::connection::{DumpReader, DumpWriter, csv_header};
use crate::connection::{entry_to_csv, entry_to_json, entry_to_redis_commands};
#[cfg(not(target_family = "wasm"))]
use std::fs::File;
#[cfg(not(target_family = "wasm"))]
use std::io::{BufReader, BufWriter, Write};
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
    format: ReadableExportFormat,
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
            format,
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
                let first = self.document.entries() == 0;
                if !self.document.push(entry, self.max_bytes) {
                    self.stopped_early = true;
                    write.stopped_early = true;
                    break;
                }
                write.accepted_entries += 1;
                write.entry_bytes.push(formatted_entry_len(self.format, entry, first));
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

#[cfg(any(test, target_family = "wasm"))]
fn formatted_entry_len(format: ReadableExportFormat, entry: &ReadableEntry, first: bool) -> u64 {
    match format {
        ReadableExportFormat::Json => {
            let sep = if first { 1 } else { 2 };
            (sep + entry_to_json(entry).to_string().len()) as u64
        }
        ReadableExportFormat::Csv => entry_to_csv(entry).len() as u64,
        ReadableExportFormat::CommandScript => entry_to_redis_commands(entry).len() as u64,
    }
}

/// Streaming desktop file sink for readable JSON / CSV / Redis-script exports.
#[cfg(not(target_family = "wasm"))]
pub struct DesktopFileReadableSink {
    writer: Option<BufWriter<File>>,
    format: ReadableExportFormat,
    first_entry: bool,
}

#[cfg(not(target_family = "wasm"))]
impl DesktopFileReadableSink {
    pub fn open(path: PathBuf, format: ReadableExportFormat) -> BoxFuture<'static, Result<Self>> {
        Box::pin(async move {
            let writer = smol::unblock(move || -> Result<BufWriter<File>> {
                let mut writer = BufWriter::new(File::create(&path)?);
                match format {
                    ReadableExportFormat::Json => writer.write_all(b"[")?,
                    ReadableExportFormat::Csv => writer.write_all(csv_header().as_bytes())?,
                    ReadableExportFormat::CommandScript => {}
                }
                Ok(writer)
            })
            .await?;
            Ok(Self {
                writer: Some(writer),
                format,
                first_entry: true,
            })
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
            for entry in entries {
                let before = payload.len();
                match self.format {
                    ReadableExportFormat::Json => {
                        let sep = if self.first_entry { "\n" } else { ",\n" };
                        self.first_entry = false;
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
            writer = smol::unblock(move || -> Result<BufWriter<File>> {
                writer.write_all(payload.as_bytes())?;
                Ok(writer)
            })
            .await?;
            self.writer = Some(writer);
            Ok(ReadableBatchWrite {
                entry_bytes,
                accepted_entries: entries.len(),
                stopped_early: false,
            })
        })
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
}

#[cfg(not(target_family = "wasm"))]
impl DesktopFileBinarySink {
    pub fn open(path: PathBuf, header: DumpHeader) -> BoxFuture<'static, Result<Self>> {
        Box::pin(async move {
            let writer = smol::unblock(move || -> Result<DumpWriter<BufWriter<File>>> {
                let file = File::create(&path)?;
                Ok(DumpWriter::new(BufWriter::new(file), &header)?)
            })
            .await?;
            Ok(Self { writer: Some(writer) })
        })
    }
}

#[cfg(not(target_family = "wasm"))]
impl BinaryDumpSink for DesktopFileBinarySink {
    type Output = ();

    fn write_batch<'a>(&'a mut self, entries: &'a [DumpEntry]) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut writer = self.writer.take().ok_or_else(|| Error::Invalid {
                message: "export writer missing".to_string(),
            })?;
            let entries = entries.to_vec();
            writer = smol::unblock(move || -> Result<DumpWriter<BufWriter<File>>> {
                for entry in &entries {
                    writer.write_entry(entry)?;
                }
                Ok(writer)
            })
            .await?;
            self.writer = Some(writer);
            Ok(())
        })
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
