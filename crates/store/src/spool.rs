//! The durable ballot spool on disk (plan 9.2, M6 decisions 6 and 7).
//!
//! The spool is a set of append-only segment files, one directory per running
//! session: `spool/session-<id>/<n>.seg`. Only the writer task appends to it.
//! A record never names a voter (see [`election_core::spool`]). Durable means
//! `write` then `fdatasync` on the file, and an `fsync` of the directory once
//! when a file or directory is created.
//!
//! The writer reaches the files only through [`SpoolFiles`], so tests can make
//! the disk fail at any point without touching a real disk.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Where the writer appends spooled ballots.
pub trait SpoolFiles: Send + 'static {
    /// Appends whole records to the session's current segment and makes them
    /// durable before returning. On any error the segment is left as it was
    /// before the call (a torn tail is cut off), so a failed call writes
    /// nothing a later call could build on.
    ///
    /// # Errors
    ///
    /// Any I/O error, including a full disk or a failed sync.
    fn append_durable(&mut self, position_session_id: i64, records: &[Vec<u8>]) -> io::Result<()>;

    /// Checks whether the session already contains an inclusion hash. This
    /// lets the writer recognize a same-code retry without associating the
    /// code with a voter in durable storage.
    fn contains_inclusion_hash(
        &mut self,
        position_session_id: i64,
        inclusion_hash: &[u8; 32],
    ) -> io::Result<bool>;

    /// The inclusion hash of every record the session still has in the spool,
    /// in file order. The writer counts them (`D` in plan 9.2) and never reads a
    /// payload or a voter, because the spool holds none.
    ///
    /// The default is for test doubles that keep nothing.
    ///
    /// # Errors
    ///
    /// Any I/O error while reading the segments.
    fn hashes(&mut self, position_session_id: i64) -> io::Result<Vec<[u8; 32]>> {
        let _ = position_session_id;
        Ok(Vec::new())
    }

    /// The sessions that have spool files on disk, lowest id first. Replay at
    /// start-up visits each one (M6 decision 15).
    ///
    /// The default is for test doubles that keep nothing.
    ///
    /// # Errors
    ///
    /// Any I/O error while listing the spool directory.
    fn sessions(&mut self) -> io::Result<Vec<i64>> {
        Ok(Vec::new())
    }

    /// Starts a batch (M6 decision 10): closes the session's current segment and
    /// opens the next one, so new submits land in the new segment, then reads
    /// every closed segment. A segment left behind by an earlier failed batch is
    /// read again. Nothing is deleted yet.
    ///
    /// The default is for test doubles that keep nothing.
    ///
    /// # Errors
    ///
    /// Any I/O error. The spool is unchanged in content: nothing was deleted.
    fn begin_batch(&mut self, position_session_id: i64) -> io::Result<SpoolBatch> {
        let _ = position_session_id;
        Ok(SpoolBatch::default())
    }

    /// Ends a batch: deletes its segments, then syncs the directory. The writer
    /// calls it only after the ballots of the batch are committed to
    /// `ballots.db`.
    ///
    /// # Errors
    ///
    /// Any I/O error. A segment that could not be deleted stays; replay drops
    /// its records, which are already in `ballots.db` (`inclusion_hash` is
    /// unique).
    fn finish_batch(&mut self, position_session_id: i64, batch: &SpoolBatch) -> io::Result<()> {
        let _ = (position_session_id, batch);
        Ok(())
    }
}

/// The closed segments of one session, read for a batch.
#[derive(Debug, Default)]
pub struct SpoolBatch {
    /// Every whole record, in file order (submit order, so the writer shuffles
    /// them before they reach `ballots.db`).
    pub records: Vec<election_core::spool::SpoolRecord>,
    /// Bytes after the last whole record of a segment: a write that a crash cut
    /// off. Its submit was never answered, so it is dropped with the segment.
    pub torn_bytes: usize,
    segments: Vec<u64>,
}

impl SpoolBatch {
    /// Whether the batch read any segment at all, even an empty or torn one.
    #[must_use]
    pub fn has_segments(&self) -> bool {
        !self.segments.is_empty()
    }
}

/// The real spool under `EVOTE_DATA_DIR/spool`.
pub struct DiskSpool {
    root: PathBuf,
    open: HashMap<i64, OpenSegment>,
}

struct OpenSegment {
    file: File,
    len: u64,
}

impl DiskSpool {
    /// A spool rooted at `root`. Nothing is created until the first append.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            open: HashMap::new(),
        }
    }

    fn session_dir(&self, position_session_id: i64) -> PathBuf {
        self.root.join(format!("session-{position_session_id}"))
    }

    /// The segment the writer appends to: the highest numbered one, or the
    /// first one if the session has none yet. Rolling to a new segment belongs
    /// to the batch writer (M6.6).
    fn current_segment_path(dir: &Path) -> io::Result<PathBuf> {
        let highest = segment_numbers(dir)?.last().copied().unwrap_or(0);
        Ok(dir.join(format!("{highest}.seg")))
    }

    fn open_segment(&self, position_session_id: i64) -> io::Result<OpenSegment> {
        let dir = self.session_dir(position_session_id);
        let mut created = false;
        if !dir.exists() {
            fs::create_dir_all(&dir)?;
            created = true;
        }
        let path = Self::current_segment_path(&dir)?;
        let existed = path.exists();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        if created || !existed {
            // Make the new directory entries durable once, on creation.
            file.sync_all()?;
            sync_dir(&dir)?;
            if let Some(parent) = dir.parent() {
                sync_dir(parent)?;
            }
        }
        let len = file.metadata()?.len();
        Ok(OpenSegment { file, len })
    }
}

/// Makes new or removed directory entries durable.
#[cfg(not(windows))]
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Windows refuses to open a directory with `File::open`, so there is no
/// directory sync there. Segment files are still synced; NTFS journals the
/// directory entry. Power loss needs a real test (docs/react-migration-tasks.md).
#[cfg(windows)]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// The numbers of the `.seg` files in a session directory, lowest first. A
/// missing directory has none.
fn segment_numbers(dir: &Path) -> io::Result<Vec<u64>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut numbers = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        if let Some(number) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".seg"))
            .and_then(|stem| stem.parse::<u64>().ok())
        {
            numbers.push(number);
        }
    }
    numbers.sort_unstable();
    Ok(numbers)
}

impl SpoolFiles for DiskSpool {
    fn append_durable(&mut self, position_session_id: i64, records: &[Vec<u8>]) -> io::Result<()> {
        if !self.open.contains_key(&position_session_id) {
            let segment = self.open_segment(position_session_id)?;
            self.open.insert(position_session_id, segment);
        }
        let Some(segment) = self.open.get_mut(&position_session_id) else {
            return Err(io::Error::other("segment missing after open"));
        };
        let before = segment.len;
        let result = (|| {
            for record in records {
                segment.file.write_all(record)?;
            }
            segment.file.sync_data()
        })();
        match result {
            Ok(()) => {
                segment.len = before + records.iter().map(|r| r.len() as u64).sum::<u64>();
                Ok(())
            }
            Err(error) => {
                // Cut off whatever part of the group reached the file, so the
                // next group never lands behind a torn record. If even that
                // fails, drop the handle: the next call reopens the file and
                // measures it again.
                if segment.file.set_len(before).is_err() {
                    self.open.remove(&position_session_id);
                }
                Err(error)
            }
        }
    }

    fn contains_inclusion_hash(
        &mut self,
        position_session_id: i64,
        inclusion_hash: &[u8; 32],
    ) -> io::Result<bool> {
        let dir = self.session_dir(position_session_id);
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !name.ends_with(".seg") {
                continue;
            }
            let bytes = fs::read(entry.path())?;
            let decoded = election_core::spool::decode(&bytes);
            if decoded.has_torn_tail(bytes.len()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "spool segment has an invalid tail",
                ));
            }
            if decoded.records.iter().any(|record| {
                record.position_session_id == position_session_id
                    && &record.inclusion_hash == inclusion_hash
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn hashes(&mut self, position_session_id: i64) -> io::Result<Vec<[u8; 32]>> {
        let dir = self.session_dir(position_session_id);
        let mut hashes = Vec::new();
        for number in segment_numbers(&dir)? {
            let bytes = fs::read(dir.join(format!("{number}.seg")))?;
            hashes.extend(
                election_core::spool::decode(&bytes)
                    .records
                    .into_iter()
                    .map(|record| record.inclusion_hash),
            );
        }
        Ok(hashes)
    }

    fn sessions(&mut self) -> io::Result<Vec<i64>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_prefix("session-"))
                .and_then(|id| id.parse::<i64>().ok())
            {
                sessions.push(id);
            }
        }
        sessions.sort_unstable();
        Ok(sessions)
    }

    fn begin_batch(&mut self, position_session_id: i64) -> io::Result<SpoolBatch> {
        let dir = self.session_dir(position_session_id);
        let numbers = segment_numbers(&dir)?;
        let Some(&highest) = numbers.last() else {
            return Ok(SpoolBatch::default());
        };
        let mut closed: Vec<u64> = numbers
            .iter()
            .copied()
            .filter(|&number| number != highest)
            .collect();
        let highest_len = fs::metadata(dir.join(format!("{highest}.seg")))?.len();
        if highest_len > 0 {
            // Close the current segment and open the next, durably, before
            // anything is read: from here on, submits append to the new one.
            let next = dir.join(format!("{}.seg", highest + 1));
            let file = OpenOptions::new().create(true).append(true).open(&next)?;
            file.sync_all()?;
            sync_dir(&dir)?;
            self.open.remove(&position_session_id);
            closed.push(highest);
        }
        let mut batch = SpoolBatch::default();
        for number in &closed {
            let bytes = fs::read(dir.join(format!("{number}.seg")))?;
            let decoded = election_core::spool::decode(&bytes);
            batch.torn_bytes += bytes.len() - decoded.good_len;
            batch.records.extend(decoded.records);
        }
        batch.segments = closed;
        Ok(batch)
    }

    fn finish_batch(&mut self, position_session_id: i64, batch: &SpoolBatch) -> io::Result<()> {
        if batch.segments.is_empty() {
            return Ok(());
        }
        let dir = self.session_dir(position_session_id);
        for number in &batch.segments {
            match fs::remove_file(dir.join(format!("{number}.seg"))) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        sync_dir(&dir)
    }
}
