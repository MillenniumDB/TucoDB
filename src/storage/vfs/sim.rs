//! An in-memory file system for crash testing (`docs/dev/crash_simulator_plan.md` §3).
//!
//! It models what survives a crash under strict POSIX rules:
//! - File contents are durable only once the file is synced (`sync_data` / `sync_all`).
//! - A directory entry (a file's creation or removal, a new directory) is durable only once
//!   its parent directory is synced (`sync_dir`), even if the file itself was synced.
//! - Files are inodes, as on POSIX: an open handle keeps working after the file is removed,
//!   and syncing it makes its data durable for the (durable) entries that still point to it.
//!
//! Every mutating operation is numbered. [`SimFs::set_crash_at`] makes operation `n` and
//! everything after it fail (the process is dead); [`SimFs::crash_image`] then builds the file
//! system a reboot would find: the durable state plus a part of the pending operations chosen
//! by a [`CrashPolicy`]. [`SimFs::set_fail_at`] instead fails one operation with an I/O error
//! and lets later ones run.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Granularity of torn writes ([`CrashPolicy::Torn`]).
pub const SECTOR_SIZE: u64 = 512;

/// Which pending (unsynced) operations a crash image keeps. Seeded policies are reproducible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashPolicy {
    /// All of them: a process crash (the OS flushes its cache later).
    KeepAll,
    /// None: power loss with nothing written back.
    DropAll,
    /// A random prefix, per file and of the directory operations: ordered writeback.
    Prefix(u64),
    /// A random subset: reordered writeback.
    Subset(u64),
    /// A random subset, plus one dropped write applied only in some of its 512-byte sectors.
    Torn(u64),
}

impl CrashPolicy {
    /// Every policy, with the seeded ones using `seed`.
    pub fn all(seed: u64) -> [CrashPolicy; 5] {
        [
            CrashPolicy::KeepAll,
            CrashPolicy::DropAll,
            CrashPolicy::Prefix(seed),
            CrashPolicy::Subset(seed),
            CrashPolicy::Torn(seed),
        ]
    }
}

type Ino = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    File(Ino),
    Dir,
}

#[derive(Debug, Clone)]
enum FileOp {
    Write { offset: u64, data: Vec<u8> },
    SetLen(u64),
}

impl FileOp {
    fn apply(&self, bytes: &mut Vec<u8>) {
        match self {
            FileOp::Write { offset, data } => write_into(bytes, *offset, data),
            FileOp::SetLen(len) => bytes.resize(*len as usize, 0),
        }
    }
}

#[derive(Debug, Clone)]
enum DirOp {
    Create(PathBuf, Entry),
    Remove(PathBuf),
}

impl DirOp {
    fn path(&self) -> &Path {
        match self {
            DirOp::Create(p, _) | DirOp::Remove(p) => p,
        }
    }

    fn apply(&self, entries: &mut BTreeMap<PathBuf, Entry>) {
        match self {
            DirOp::Create(p, e) => {
                entries.insert(p.clone(), *e);
            }
            DirOp::Remove(p) => {
                entries.remove(p);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Inode {
    durable: Vec<u8>,
    current: Vec<u8>,
    pending: Vec<FileOp>,
}

#[derive(Debug, Default)]
struct State {
    inodes: Vec<Inode>,
    /// The namespace as the running process sees it.
    entries: BTreeMap<PathBuf, Entry>,
    /// The namespace that survives a crash.
    durable_entries: BTreeMap<PathBuf, Entry>,
    /// Entry changes not yet made durable by a `sync_dir` of their parent, in order.
    pending_dir: Vec<DirOp>,
    ops: u64,
    crash_at: Option<u64>,
    crashed: bool,
    fail_at: Option<u64>,
    /// Descriptions of the mutating operations, when tracing.
    trace: Option<Vec<String>>,
}

impl State {
    fn path_of(&self, ino: Ino) -> String {
        self.entries
            .iter()
            .find(|(_, e)| **e == Entry::File(ino))
            .map_or_else(
                || format!("<removed inode {ino}>"),
                |(p, _)| p.display().to_string(),
            )
    }
}

/// The simulated file system. Shared through `Arc` by [`crate::storage::vfs::Vfs::Sim`] and
/// every [`SimFile`] opened on it.
#[derive(Default)]
pub struct SimFs {
    state: Mutex<State>,
}

impl std::fmt::Debug for SimFs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.lock();
        f.debug_struct("SimFs")
            .field("entries", &st.entries.len())
            .field("ops", &st.ops)
            .field("crashed", &st.crashed)
            .finish()
    }
}

fn crashed_error() -> io::Error {
    io::Error::other("simulated crash: the process is dead")
}

fn parent_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

/// Whether `dir` is a root that always exists ("", "/", ".").
fn is_root(dir: &Path) -> bool {
    dir.as_os_str().is_empty() || dir == Path::new("/") || dir == Path::new(".")
}

fn write_into(bytes: &mut Vec<u8>, offset: u64, data: &[u8]) {
    let start = offset as usize;
    let end = start + data.len();
    if bytes.len() < end {
        bytes.resize(end, 0);
    }
    bytes[start..end].copy_from_slice(data);
}

/// SplitMix64: a small, seedable generator (crash images must be reproducible).
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
}

/// Which of `n` pending operations `policy` keeps.
fn choose(policy: CrashPolicy, n: usize, rng: &mut SplitMix) -> Vec<bool> {
    match policy {
        CrashPolicy::KeepAll => vec![true; n],
        CrashPolicy::DropAll => vec![false; n],
        CrashPolicy::Prefix(_) => {
            let k = rng.below(n as u64 + 1) as usize;
            (0..n).map(|i| i < k).collect()
        }
        CrashPolicy::Subset(_) | CrashPolicy::Torn(_) => {
            (0..n).map(|_| rng.next() & 1 == 1).collect()
        }
    }
}

impl SimFs {
    /// An empty file system.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Mutating operations performed so far.
    pub fn ops(&self) -> u64 {
        self.lock().ops
    }

    /// Crash at mutating operation `n` (1-based): it and every later operation fail.
    pub fn set_crash_at(&self, n: Option<u64>) {
        self.lock().crash_at = n;
    }

    /// Fail mutating operation `n` (1-based) with an I/O error; later operations proceed.
    pub fn set_fail_at(&self, n: Option<u64>) {
        self.lock().fail_at = n;
    }

    /// Starts (or stops) recording a description of each mutating operation.
    pub fn set_trace(&self, on: bool) {
        self.lock().trace = on.then(Vec::new);
    }

    /// The recorded operations, numbered as [`Self::ops`] counts them from the start of tracing.
    pub fn trace(&self) -> Vec<String> {
        self.lock().trace.clone().unwrap_or_default()
    }

    /// Whether the simulated process has crashed.
    pub fn is_crashed(&self) -> bool {
        self.lock().crashed
    }

    /// Makes everything durable, as if all files and directories had been synced (a setup
    /// step: a scenario's starting state is on disk).
    pub fn make_durable(&self) {
        let mut st = self.lock();
        for inode in &mut st.inodes {
            inode.durable = inode.current.clone();
            inode.pending.clear();
        }
        st.durable_entries = st.entries.clone();
        st.pending_dir.clear();
    }

    /// The file system a reboot would find: durable state plus the pending operations
    /// `policy` keeps. Everything in it is durable; nothing is shared with `self`.
    pub fn crash_image(&self, policy: CrashPolicy) -> Arc<SimFs> {
        let st = self.lock();
        let seed = match policy {
            CrashPolicy::Prefix(s) | CrashPolicy::Subset(s) | CrashPolicy::Torn(s) => s,
            CrashPolicy::KeepAll | CrashPolicy::DropAll => 0,
        };
        let mut rng = SplitMix(seed);

        let mut entries = st.durable_entries.clone();
        let keep = choose(policy, st.pending_dir.len(), &mut rng);
        for (op, kept) in st.pending_dir.iter().zip(keep) {
            if kept {
                op.apply(&mut entries);
            }
        }
        // An entry is reachable only through its directory chain: a durable entry inside a
        // directory whose own entry was lost is lost too. (Paths order parents first.)
        let mut reachable = BTreeMap::new();
        for (path, entry) in entries {
            let parent = parent_of(&path);
            if is_root(parent) || reachable.get(parent) == Some(&Entry::Dir) {
                reachable.insert(path, entry);
            }
        }
        let entries = reachable;

        let mut inodes = Vec::with_capacity(st.inodes.len());
        for inode in &st.inodes {
            let mut data = inode.durable.clone();
            let keep = choose(policy, inode.pending.len(), &mut rng);
            let mut dropped_writes = Vec::new();
            for (op, kept) in inode.pending.iter().zip(&keep) {
                if *kept {
                    op.apply(&mut data);
                } else if let FileOp::Write { offset, data } = op {
                    dropped_writes.push((*offset, data));
                }
            }
            if matches!(policy, CrashPolicy::Torn(_)) && !dropped_writes.is_empty() {
                let (offset, bytes) =
                    dropped_writes[rng.below(dropped_writes.len() as u64) as usize];
                // Apply the write sector by sector (sectors aligned to absolute offsets),
                // keeping each one with probability 1/2.
                let end = offset + bytes.len() as u64;
                let mut pos = offset;
                while pos < end {
                    let sector_end = ((pos / SECTOR_SIZE) + 1) * SECTOR_SIZE;
                    let chunk_end = sector_end.min(end);
                    if rng.next() & 1 == 1 {
                        let src = &bytes[(pos - offset) as usize..(chunk_end - offset) as usize];
                        write_into(&mut data, pos, src);
                    }
                    pos = chunk_end;
                }
            }
            inodes.push(Inode {
                durable: data.clone(),
                current: data,
                pending: Vec::new(),
            });
        }

        Arc::new(SimFs {
            state: Mutex::new(State {
                inodes,
                durable_entries: entries.clone(),
                entries,
                ..State::default()
            }),
        })
    }

    /// The current contents of the file at `path` (tests and debugging).
    pub fn contents(&self, path: &Path) -> Option<Vec<u8>> {
        let st = self.lock();
        match st.entries.get(path) {
            Some(Entry::File(ino)) => Some(st.inodes[*ino].current.clone()),
            _ => None,
        }
    }

    /// The paths of all files, in order (tests and debugging).
    pub fn file_paths(&self) -> Vec<PathBuf> {
        let st = self.lock();
        st.entries
            .iter()
            .filter(|(_, e)| matches!(e, Entry::File(_)))
            .map(|(p, _)| p.clone())
            .collect()
    }

    // ---- operations behind `Vfs::Sim` ----

    /// Counts a mutating operation, failing it if it is the crash or failure point.
    fn mutate(st: &mut State, what: impl FnOnce(&State) -> String) -> io::Result<()> {
        if st.crashed {
            return Err(crashed_error());
        }
        st.ops += 1;
        if let Some(mut trace) = st.trace.take() {
            trace.push(format!("{}: {}", st.ops, what(st)));
            st.trace = Some(trace);
        }
        if st.crash_at == Some(st.ops) {
            st.crashed = true;
            return Err(crashed_error());
        }
        if st.fail_at == Some(st.ops) {
            return Err(io::Error::other("simulated I/O error"));
        }
        Ok(())
    }

    fn alive(st: &State) -> io::Result<()> {
        if st.crashed {
            Err(crashed_error())
        } else {
            Ok(())
        }
    }

    fn check_parent(st: &State, path: &Path) -> io::Result<()> {
        let parent = parent_of(path);
        if is_root(parent) || st.entries.get(parent) == Some(&Entry::Dir) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("simulated: no directory {}", parent.display()),
            ))
        }
    }

    pub(crate) fn open(
        self: &Arc<Self>,
        path: &Path,
        create: bool,
        truncate: bool,
        writable: bool,
    ) -> io::Result<SimFile> {
        let mut st = self.lock();
        Self::alive(&st)?;
        let ino = match st.entries.get(path).copied() {
            Some(Entry::File(ino)) => {
                if truncate && !st.inodes[ino].current.is_empty() {
                    Self::mutate(&mut st, |_| format!("truncate {}", path.display()))?;
                    let inode = &mut st.inodes[ino];
                    inode.current.clear();
                    inode.pending.push(FileOp::SetLen(0));
                }
                ino
            }
            Some(Entry::Dir) => {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    format!("simulated: {} is a directory", path.display()),
                ));
            }
            None if create => {
                Self::check_parent(&st, path)?;
                Self::mutate(&mut st, |_| format!("create {}", path.display()))?;
                let ino = st.inodes.len();
                st.inodes.push(Inode::default());
                st.entries.insert(path.to_path_buf(), Entry::File(ino));
                st.pending_dir
                    .push(DirOp::Create(path.to_path_buf(), Entry::File(ino)));
                ino
            }
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("simulated: no file {}", path.display()),
                ));
            }
        };
        Ok(SimFile {
            fs: Arc::clone(self),
            ino,
            writable,
            cursor: Mutex::new(0),
        })
    }

    pub(crate) fn exists(&self, path: &Path) -> bool {
        is_root(path) || self.lock().entries.contains_key(path)
    }

    pub(crate) fn is_dir(&self, path: &Path) -> bool {
        is_root(path) || self.lock().entries.get(path) == Some(&Entry::Dir)
    }

    pub(crate) fn file_len(&self, path: &Path) -> io::Result<u64> {
        let st = self.lock();
        Self::alive(&st)?;
        match st.entries.get(path) {
            Some(Entry::File(ino)) => Ok(st.inodes[*ino].current.len() as u64),
            Some(Entry::Dir) => Ok(0),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "simulated: not found",
            )),
        }
    }

    pub(crate) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let st = self.lock();
        Self::alive(&st)?;
        match st.entries.get(path) {
            Some(Entry::File(ino)) => Ok(st.inodes[*ino].current.clone()),
            _ => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "simulated: no file",
            )),
        }
    }

    pub(crate) fn remove_file(&self, path: &Path) -> io::Result<()> {
        let mut st = self.lock();
        Self::alive(&st)?;
        match st.entries.get(path) {
            Some(Entry::File(_)) => {
                Self::mutate(&mut st, |_| format!("remove {}", path.display()))?;
                st.entries.remove(path);
                st.pending_dir.push(DirOp::Remove(path.to_path_buf()));
                Ok(())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "simulated: no file",
            )),
        }
    }

    pub(crate) fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut st = self.lock();
        Self::alive(&st)?;
        let Some(entry) = st.entries.get(from).copied() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "simulated: no file",
            ));
        };
        if !matches!(entry, Entry::File(_)) {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                "simulated: is a directory",
            ));
        }
        Self::mutate(&mut st, |_| {
            format!("rename {} -> {}", from.display(), to.display())
        })?;
        st.entries.remove(from);
        st.entries.insert(to.to_path_buf(), entry);
        st.pending_dir.push(DirOp::Remove(from.to_path_buf()));
        st.pending_dir.push(DirOp::Create(to.to_path_buf(), entry));
        Ok(())
    }

    pub(crate) fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        let mut st = self.lock();
        Self::alive(&st)?;
        let mut missing: Vec<&Path> = dir
            .ancestors()
            .take_while(|a| !is_root(a))
            .filter(|a| !st.entries.contains_key(*a))
            .collect();
        missing.reverse();
        for a in missing {
            Self::mutate(&mut st, |_| format!("mkdir {}", a.display()))?;
            st.entries.insert(a.to_path_buf(), Entry::Dir);
            st.pending_dir
                .push(DirOp::Create(a.to_path_buf(), Entry::Dir));
        }
        match st.entries.get(dir) {
            Some(Entry::File(_)) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "simulated: a file has that name",
            )),
            _ => Ok(()),
        }
    }

    pub(crate) fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        let st = self.lock();
        Self::alive(&st)?;
        Ok(st
            .entries
            .keys()
            .filter(|p| parent_of(p) == dir)
            .filter_map(|p| p.file_name().map(|n| n.to_os_string()))
            .collect())
    }

    pub(crate) fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        let mut st = self.lock();
        Self::mutate(&mut st, |_| format!("sync_dir {}", dir.display()))?;
        let State {
            pending_dir,
            durable_entries,
            ..
        } = &mut *st;
        pending_dir.retain(|op| {
            if parent_of(op.path()) == dir {
                op.apply(durable_entries);
                false
            } else {
                true
            }
        });
        Ok(())
    }
}

/// An open file of a [`SimFs`] (an inode: it keeps working after the file is removed).
#[derive(Debug)]
pub struct SimFile {
    fs: Arc<SimFs>,
    ino: Ino,
    writable: bool,
    /// Position of sequential writes ([`SimFile::write_all`]).
    cursor: Mutex<u64>,
}

impl SimFile {
    fn check_writable(&self) -> io::Result<()> {
        if self.writable {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated: file opened read-only",
            ))
        }
    }

    pub(crate) fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let st = self.fs.lock();
        SimFs::alive(&st)?;
        let data = &st.inodes[self.ino].current;
        let start = offset as usize;
        let end = start + buf.len();
        if end > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "simulated: read past the end of the file",
            ));
        }
        buf.copy_from_slice(&data[start..end]);
        Ok(())
    }

    pub(crate) fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        self.check_writable()?;
        let mut st = self.fs.lock();
        let ino = self.ino;
        SimFs::mutate(&mut st, |st| {
            format!("write {} @{offset} +{}", st.path_of(ino), buf.len())
        })?;
        let inode = &mut st.inodes[self.ino];
        write_into(&mut inode.current, offset, buf);
        inode.pending.push(FileOp::Write {
            offset,
            data: buf.to_vec(),
        });
        Ok(())
    }

    pub(crate) fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        let mut cursor = self.cursor.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_all_at(buf, *cursor)?;
        *cursor += buf.len() as u64;
        Ok(())
    }

    pub(crate) fn sync(&self) -> io::Result<()> {
        let mut st = self.fs.lock();
        let ino = self.ino;
        SimFs::mutate(&mut st, |st| format!("sync {}", st.path_of(ino)))?;
        let inode = &mut st.inodes[self.ino];
        inode.durable = inode.current.clone();
        inode.pending.clear();
        Ok(())
    }

    pub(crate) fn set_len(&self, len: u64) -> io::Result<()> {
        self.check_writable()?;
        let mut st = self.fs.lock();
        let ino = self.ino;
        SimFs::mutate(&mut st, |st| format!("set_len {} {len}", st.path_of(ino)))?;
        let inode = &mut st.inodes[self.ino];
        inode.current.resize(len as usize, 0);
        inode.pending.push(FileOp::SetLen(len));
        Ok(())
    }

    pub(crate) fn len(&self) -> io::Result<u64> {
        let st = self.fs.lock();
        SimFs::alive(&st)?;
        Ok(st.inodes[self.ino].current.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// A directory `/d`, durable, with nothing else.
    fn fs_with_dir() -> Arc<SimFs> {
        let fs = SimFs::new();
        fs.create_dir_all(&p("/d")).unwrap();
        fs.make_durable();
        fs
    }

    #[test]
    fn unsynced_data_is_lost_under_drop_all_and_kept_under_keep_all() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        f.write_all_at(b"old", 0).unwrap();
        f.sync().unwrap();
        fs.sync_dir(&p("/d")).unwrap();
        f.write_all_at(b"new", 0).unwrap();

        assert_eq!(
            fs.crash_image(CrashPolicy::DropAll)
                .contents(&p("/d/f"))
                .unwrap(),
            b"old"
        );
        assert_eq!(
            fs.crash_image(CrashPolicy::KeepAll)
                .contents(&p("/d/f"))
                .unwrap(),
            b"new"
        );
    }

    #[test]
    fn entry_needs_a_directory_sync_even_when_the_file_is_synced() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        f.write_all_at(b"data", 0).unwrap();
        f.sync().unwrap();
        assert!(
            fs.crash_image(CrashPolicy::DropAll)
                .contents(&p("/d/f"))
                .is_none()
        );
        fs.sync_dir(&p("/d")).unwrap();
        assert_eq!(
            fs.crash_image(CrashPolicy::DropAll)
                .contents(&p("/d/f"))
                .unwrap(),
            b"data"
        );
    }

    #[test]
    fn removal_needs_a_directory_sync_and_open_handles_outlive_it() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        f.write_all_at(b"v1", 0).unwrap();
        f.sync().unwrap();
        fs.sync_dir(&p("/d")).unwrap();

        fs.remove_file(&p("/d/f")).unwrap();
        assert!(!fs.exists(&p("/d/f")));
        // The handle still works, and syncing it changes what a resurrected entry holds.
        f.write_all_at(b"v2", 0).unwrap();
        f.sync().unwrap();
        assert_eq!(
            fs.crash_image(CrashPolicy::DropAll)
                .contents(&p("/d/f"))
                .unwrap(),
            b"v2"
        );
        assert!(
            fs.crash_image(CrashPolicy::KeepAll)
                .contents(&p("/d/f"))
                .is_none()
        );
        fs.sync_dir(&p("/d")).unwrap();
        assert!(
            fs.crash_image(CrashPolicy::DropAll)
                .contents(&p("/d/f"))
                .is_none()
        );
    }

    #[test]
    fn torn_write_keeps_whole_sectors_only() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        f.write_all_at(&[0u8; 2048], 0).unwrap();
        f.sync().unwrap();
        fs.sync_dir(&p("/d")).unwrap();
        f.write_all_at(&[1u8; 2048], 0).unwrap();

        let mut seen_mixed = false;
        for seed in 0..64 {
            let data = fs
                .crash_image(CrashPolicy::Torn(seed))
                .contents(&p("/d/f"))
                .unwrap();
            assert_eq!(data.len(), 2048);
            let sectors: Vec<u8> = data
                .chunks(SECTOR_SIZE as usize)
                .map(|s| {
                    assert!(s.iter().all(|&b| b == s[0]), "a sector was split");
                    s[0]
                })
                .collect();
            seen_mixed |= sectors.contains(&0) && sectors.contains(&1);
        }
        assert!(seen_mixed, "no seed tore the write");
    }

    #[test]
    fn prefix_keeps_operations_in_order() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        f.sync().unwrap();
        fs.sync_dir(&p("/d")).unwrap();
        for i in 1..=8u8 {
            f.write_all_at(&[i], u64::from(i) - 1).unwrap();
        }
        for seed in 0..32 {
            let data = fs
                .crash_image(CrashPolicy::Prefix(seed))
                .contents(&p("/d/f"))
                .unwrap();
            assert!(
                data.iter().enumerate().all(|(i, &b)| b == i as u8 + 1),
                "{data:?}"
            );
        }
    }

    #[test]
    fn crash_point_fails_that_operation_and_everything_after() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        let base = fs.ops();
        fs.set_crash_at(Some(base + 2));
        f.write_all_at(b"a", 0).unwrap();
        assert!(f.write_all_at(b"b", 1).is_err());
        assert!(fs.is_crashed());
        assert!(f.sync().is_err());
        assert!(f.len().is_err());
        assert_eq!(
            fs.contents(&p("/d/f")).unwrap(),
            b"a",
            "the crashing write was applied"
        );
    }

    #[test]
    fn injected_failure_fails_one_operation_only() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        fs.set_fail_at(Some(fs.ops() + 1));
        assert!(f.write_all_at(b"x", 0).is_err());
        f.write_all_at(b"y", 0).unwrap();
        assert_eq!(fs.contents(&p("/d/f")).unwrap(), b"y");
    }

    #[test]
    fn crash_images_are_reproducible_and_independent() {
        let fs = fs_with_dir();
        let f = fs.open(&p("/d/f"), true, false, true).unwrap();
        for i in 0..16u8 {
            f.write_all_at(&[i; 600], u64::from(i) * 100).unwrap();
        }
        fs.sync_dir(&p("/d")).unwrap();
        for policy in CrashPolicy::all(7) {
            let a = fs.crash_image(policy);
            let b = fs.crash_image(policy);
            assert_eq!(a.contents(&p("/d/f")), b.contents(&p("/d/f")), "{policy:?}");
        }
        let img = fs.crash_image(CrashPolicy::KeepAll);
        let g = img.open(&p("/d/f"), false, false, true).unwrap();
        g.write_all_at(b"z", 0).unwrap();
        assert_ne!(fs.contents(&p("/d/f")).unwrap()[0], b'z');
    }

    #[test]
    fn opening_needs_the_parent_directory() {
        let fs = SimFs::new();
        assert!(fs.open(&p("/missing/f"), true, false, true).is_err());
        fs.create_dir_all(&p("/a/b")).unwrap();
        assert!(fs.open(&p("/a/b/f"), true, false, true).is_ok());
        assert_eq!(
            fs.read_dir_names(&p("/a/b")).unwrap(),
            vec![OsString::from("f")]
        );
        // New directories are entries too: lost without a sync of their parent.
        assert!(!fs.crash_image(CrashPolicy::DropAll).exists(&p("/a")));
    }

    #[test]
    fn entries_in_a_lost_directory_are_lost() {
        let fs = SimFs::new();
        fs.create_dir_all(&p("/a")).unwrap();
        let f = fs.open(&p("/a/f"), true, false, true).unwrap();
        f.sync().unwrap();
        fs.sync_dir(&p("/a")).unwrap();
        assert!(!fs.crash_image(CrashPolicy::DropAll).exists(&p("/a/f")));
        fs.sync_dir(&p("/")).unwrap();
        assert!(fs.crash_image(CrashPolicy::DropAll).exists(&p("/a/f")));
    }
}
