//! Writable Unix font collections. Read directories for discovery, then keep only the tables
//! belonging to a selected face. A table shared by multiple faces needs just one copy.

use std::fs::{File, Metadata};
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use skrifa::font::{Blob, TableFunction};
use skrifa::raw::tables::compute_checksum;
use skrifa::raw::{FontRef, TableRecord};
use skrifa::{Font, Tag};

use super::{FileTimes, FontData};
use crate::cache::FastMap;

type Tables = FastMap<(u32, u32), Weak<Vec<u8>>>;

pub(crate) struct Collection {
    pub(super) header: Vec<u8>,
    file: File,
    len: u64,
    times: FileTimes,
    tables: Mutex<Tables>,
}

impl Collection {
    pub(super) fn read(file: File, metadata: &Metadata) -> Option<FontData> {
        // TTC 1.1 and 2.1 have an extended list after the legacy offsets and (2.1) signature.
        let mut header = [0; 12];
        file.read_exact_at(&mut header, 0).ok()?;
        let count = u32::from_be_bytes(header[8..].try_into().ok()?);
        let mut end = 12 + u64::from(count) * 4;
        if matches!(header[4..6], [0, 1 | 2]) && header[6..8] != [0, 0] {
            end += if header[4..6] == [0, 2] { 12 } else { 0 };
            let mut bytes = [0; 4];
            file.read_exact_at(&mut bytes, end).ok()?;
            end += 4 + u64::from(u32::from_be_bytes(bytes)) * 4;
        }
        let len = metadata.len();
        let header = read_bytes(&file, len, 0, end)?;
        Some(FontData::Collection(Box::new(Self {
            header,
            file,
            len,
            times: FileTimes::of(metadata),
            tables: Mutex::default(),
        })))
    }

    pub(super) fn directory(&self, index: u32) -> Option<Vec<TableRecord>> {
        let count = super::font_count(&self.header);
        if index >= count {
            return None;
        }
        let at = self.header.len() - (count - index) as usize * 4;
        let offset = u32::from_be_bytes(self.header[at..at + 4].try_into().ok()?) as u64;
        let mut head = [0; 12];
        self.file.read_exact_at(&mut head, offset).ok()?;
        let tables = u16::from_be_bytes([head[4], head[5]]);
        let bytes = read_bytes(&self.file, self.len, offset, 12 + 16 * u64::from(tables))?;
        if self.was_modified()? {
            return None;
        }
        let font = FontRef::new(&bytes).ok()?;
        let records = font.table_directory().table_records();
        if records.len() != usize::from(tables)
            || records.iter().any(|r| u64::from(r.offset()) + u64::from(r.length()) > self.len)
        {
            return None;
        }
        Some(records.to_vec())
    }

    // An atomic replacement leaves this descriptor on the original file. Never use
    // offsets from a collection whose length has changed.
    fn was_modified(&self) -> Option<bool> {
        let metadata = self.file.metadata().ok()?;
        (metadata.len() == self.len).then(|| FileTimes::of(&metadata) != self.times)
    }

    fn table(&self, r: &TableRecord) -> Option<Blob> {
        let key = (r.offset(), r.length());
        // Only cold table requests take this per-file lock. Two windows opening the
        // same large outline table must not allocate it twice.
        let mut tables = self.tables.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = tables.get(&key).and_then(Weak::upgrade) {
            return Some(Blob::Shared(held));
        }
        let bytes = read_bytes(&self.file, self.len, u64::from(key.0), u64::from(key.1))?;
        // Touching a font between layout and painting must not lose its outlines.
        // Only after a change, check the bytes against the face's original directory.
        if self.was_modified()? && !matches_record(r, &bytes) {
            return None;
        }
        let bytes = Arc::new(bytes);
        tables.insert(key, Arc::downgrade(&bytes));
        Some(Blob::Shared(bytes))
    }

    /// `TableFunction` keeps each requested table alive. In particular, measuring a CJK
    /// character in a fallback does not need the collection's large outline table.
    pub(super) fn font(&self, data: &Arc<FontData>, index: u32) -> Option<Font> {
        let records = self.directory(index)?;
        let data = Arc::clone(data);
        let source = TableFunction::new(Arc::new(move |tag| {
            let FontData::Collection(collection) = &*data else {
                return None;
            };
            collection.table(records.iter().find(|r| r.tag() == tag)?)
        }));
        Font::new(source, index)
    }
}

fn matches_record(record: &TableRecord, bytes: &[u8]) -> bool {
    let sum = compute_checksum(bytes);
    if sum == record.checksum() {
        return true;
    }
    // OpenType sums `head` with checkSumAdjustment zeroed. Some collections
    // (including Menlo) include the adjustment in the checksum instead.
    record.tag() == Tag::new(b"head")
        && bytes.as_chunks::<4>().0.get(2).is_some_and(|&adjustment| {
            sum.wrapping_sub(u32::from_be_bytes(adjustment)) == record.checksum()
        })
}

/// Reject out-of-file ranges and lengths unrepresentable by a Vec on this target.
fn read_bytes(file: &File, len: u64, offset: u64, size: u64) -> Option<Vec<u8>> {
    if size > len.checked_sub(offset)? {
        return None;
    }
    let size = usize::try_from(size).ok()?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).ok()?;
    bytes.resize(size, 0);
    file.read_exact_at(&mut bytes, offset).ok()?;
    Some(bytes)
}
