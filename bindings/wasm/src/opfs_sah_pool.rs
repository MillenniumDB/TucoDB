//! Synchronous OPFS `FileSystemSyncAccessHandle` Pool VFS (`OpfsSahPoolVfs`).
//!
//! Browsers expose synchronous random-access file I/O (`FileSystemSyncAccessHandle`) only inside
//! Dedicated Web Workers, and creating/opening handles is asynchronous while `read`/`write`/
//! `truncate`/`getSize`/`flush` are synchronous.
//!
//! To bridge that boundary without Asyncify overhead or `COOP`/`COEP` requirements, this VFS
//! pre-opens a pool of anonymous OPFS files (`sah_0000`, `sah_0001`, ...) asynchronously during
//! Worker initialization. Each slot begins with a 4096-byte page-aligned header storing its
//! checksummed virtual path (e.g. `/db/graph.db`, `/db/graph.db-journal`). All [`VfsBackend`]
//! and [`FileBackend`] operations are then 100%
//! synchronous and crash-safe across page reloads.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tucodb::{FileBackend, OpenMode, VfsBackend};
use wasm_bindgen::JsValue;

/// Page-aligned header reserved at byte 0 of every pooled OPFS slot file so payload offsets
/// remain 4 KB aligned.
#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
pub const SAH_HEADER_SIZE: u64 = 4096;
#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
const SAH_MAGIC: [u8; 8] = *b"HPLSAH01";
#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
const MAX_PATH_BYTES: usize = (SAH_HEADER_SIZE as usize) - 16;

#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for &b in bytes {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
fn encode_header(path: Option<&str>) -> io::Result<[u8; SAH_HEADER_SIZE as usize]> {
    let mut buf = [0u8; SAH_HEADER_SIZE as usize];
    buf[0..8].copy_from_slice(&SAH_MAGIC);
    if let Some(p) = path {
        let pb = p.as_bytes();
        if pb.is_empty() || pb.len() > MAX_PATH_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("virtual path length {} out of range", pb.len()),
            ));
        }
        buf[8..12].copy_from_slice(&(pb.len() as u32).to_le_bytes());
        buf[12..12 + pb.len()].copy_from_slice(pb);
    }
    let cksum = fnv1a32(&buf[0..(SAH_HEADER_SIZE as usize) - 4]);
    buf[(SAH_HEADER_SIZE as usize) - 4..].copy_from_slice(&cksum.to_le_bytes());
    Ok(buf)
}

#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
fn decode_header(buf: &[u8; SAH_HEADER_SIZE as usize]) -> Option<Option<PathBuf>> {
    if buf[0..8] != SAH_MAGIC {
        return None;
    }
    let expected = fnv1a32(&buf[0..(SAH_HEADER_SIZE as usize) - 4]);
    let stored = u32::from_le_bytes(buf[(SAH_HEADER_SIZE as usize) - 4..].try_into().ok()?);
    if expected != stored {
        return None;
    }
    let path_len = u32::from_le_bytes(buf[8..12].try_into().ok()?) as usize;
    if path_len == 0 {
        return Some(None);
    }
    if path_len > MAX_PATH_BYTES {
        return None;
    }
    let path_str = std::str::from_utf8(&buf[12..12 + path_len]).ok()?;
    Some(Some(normalize_path(Path::new(path_str))))
}

#[cfg(any(test, all(target_arch = "wasm32", not(target_feature = "atomics"))))]
fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
fn parent_of(norm: &Path) -> PathBuf {
    norm.parent().map(Path::to_path_buf).unwrap_or_default()
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
fn is_root(norm: &Path) -> bool {
    norm.as_os_str().is_empty() || norm == Path::new("/") || norm == Path::new(".")
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
fn slot_filename(index: u32) -> String {
    format!("sah_{:04}", index)
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
mod wasm_impl {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use js_sys::Reflect;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemGetDirectoryOptions,
        FileSystemGetFileOptions, FileSystemReadWriteOptions, FileSystemSyncAccessHandle,
        WorkerGlobalScope,
    };

    use crate::errors::{invalid_arg, io_err};

    /// Wraps a JS handle so it satisfies `Send + Sync` inside a single-threaded `wasm32`
    /// Web Worker (guarded by `cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))`).
    struct WorkerLocal<T>(T);

    // SAFETY: Compiled exclusively on single-threaded `wasm32` without atomics; no second thread
    // can ever access the wrapped JS handle.
    unsafe impl<T> Send for WorkerLocal<T> {}
    unsafe impl<T> Sync for WorkerLocal<T> {}

    impl<T> fmt::Debug for WorkerLocal<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("WorkerLocal(..)")
        }
    }

    fn js_message(err: &JsValue) -> String {
        err.as_string()
            .or_else(|| {
                Reflect::get(err, &JsValue::from_str("message"))
                    .ok()
                    .and_then(|v| v.as_string())
            })
            .unwrap_or_else(|| format!("{:?}", err))
    }

    fn js_to_io_err(ctx: &str, err: JsValue) -> io::Error {
        io::Error::other(format!("OPFS {}: {}", ctx, js_message(&err)))
    }

    fn is_not_found_err(err: &JsValue) -> bool {
        Reflect::get(err, &JsValue::from_str("name"))
            .ok()
            .and_then(|v| v.as_string())
            .is_some_and(|name| name == "NotFoundError")
    }

    fn read_raw(
        sah: &FileSystemSyncAccessHandle,
        buf: &mut [u8],
        physical_offset: u64,
    ) -> io::Result<usize> {
        let opts = FileSystemReadWriteOptions::new();
        opts.set_at(physical_offset as f64);
        let n = sah
            .read_with_u8_array_and_options(buf, &opts)
            .map_err(|e| js_to_io_err("read", e))?;
        Ok(n as usize)
    }

    fn write_raw(
        sah: &FileSystemSyncAccessHandle,
        buf: &[u8],
        physical_offset: u64,
    ) -> io::Result<usize> {
        let opts = FileSystemReadWriteOptions::new();
        opts.set_at(physical_offset as f64);
        let n = sah
            .write_with_u8_array_and_options(buf, &opts)
            .map_err(|e| js_to_io_err("write", e))?;
        Ok(n as usize)
    }

    fn write_raw_js(
        sah: &FileSystemSyncAccessHandle,
        buf: &js_sys::Uint8Array,
        physical_offset: u64,
    ) -> io::Result<u32> {
        let opts = FileSystemReadWriteOptions::new();
        opts.set_at(physical_offset as f64);
        let n = sah
            .write_with_js_u8_array_and_options(buf, &opts)
            .map_err(|e| js_to_io_err("write", e))?;
        Ok(n as u32)
    }

    fn write_header_and_flush(
        sah: &FileSystemSyncAccessHandle,
        path: Option<&str>,
    ) -> io::Result<()> {
        let hdr = encode_header(path)?;
        let n = write_raw(sah, &hdr, 0)?;
        if n != hdr.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "OPFS short write on slot header",
            ));
        }
        sah.flush().map_err(|e| js_to_io_err("flush header", e))?;
        Ok(())
    }

    struct SahSlot {
        handle: WorkerLocal<FileSystemSyncAccessHandle>,
        open_handles: usize,
        unlinked: bool,
    }

    impl fmt::Debug for SahSlot {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("SahSlot")
                .field("open_handles", &self.open_handles)
                .field("unlinked", &self.unlinked)
                .finish()
        }
    }

    struct PoolState {
        pool_dir: WorkerLocal<FileSystemDirectoryHandle>,
        slots: Vec<SahSlot>,
        path_to_slot: BTreeMap<PathBuf, usize>,
        free_slots: Vec<usize>,
        dirs: BTreeSet<PathBuf>,
        closed: bool,
    }

    impl fmt::Debug for PoolState {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("PoolState")
                .field("slot_count", &self.slots.len())
                .field("active_files", &self.path_to_slot.len())
                .field("free_slots", &self.free_slots.len())
                .field("closed", &self.closed)
                .finish()
        }
    }

    /// Synchronous OPFS `FileSystemSyncAccessHandle` Pool VFS.
    #[derive(Debug)]
    pub struct OpfsSahPoolVfs {
        state: Mutex<PoolState>,
    }

    impl OpfsSahPoolVfs {
        /// Opens or creates an OPFS SAH pool directory inside `navigator.storage.getDirectory()`.
        /// Must be called from a Dedicated Web Worker.
        pub async fn open(pool_dir_name: &str, min_capacity: u32) -> Result<Arc<Self>, JsValue> {
            if pool_dir_name.is_empty()
                || pool_dir_name.contains(['/', '\\'])
                || pool_dir_name == "."
                || pool_dir_name == ".."
            {
                return Err(invalid_arg(
                    "OPFS pool directory name must be a plain non-empty directory name",
                ));
            }
            let min_capacity = min_capacity.max(4);

            let worker: WorkerGlobalScope = js_sys::global().dyn_into().map_err(|_| {
                io_err(
                    "OPFS SyncAccessHandle pool is only available inside a Dedicated Web Worker",
                )
            })?;
            let storage = worker.navigator().storage();
            // WebKit rejects `getDirectory()` with a generic `UnknownError` in private browsing
            // (and in Playwright's default, ephemeral WebKit contexts).
            let root_dir: FileSystemDirectoryHandle = JsFuture::from(storage.get_directory())
                .await
                .map_err(|e| {
                    io_err(format!(
                        "OPFS is not available in this browser context (Safari blocks it in \
                         private browsing): {}",
                        js_message(&e)
                    ))
                })?
                .unchecked_into();

            let dir_opts = FileSystemGetDirectoryOptions::new();
            dir_opts.set_create(true);
            let pool_dir: FileSystemDirectoryHandle = JsFuture::from(
                root_dir.get_directory_handle_with_options(pool_dir_name, &dir_opts),
            )
            .await?
            .unchecked_into();

            let mut slots = Vec::new();
            let mut path_to_slot = BTreeMap::new();
            let mut free_slots = Vec::new();
            let mut dirs = BTreeSet::new();

            // 1. Open slots 0..min_capacity (creating if absent), then discover any additional
            //    slots created by a prior session that expanded the pool.
            let mut idx = 0u32;
            loop {
                let name = slot_filename(idx);
                let create = idx < min_capacity;
                let file_opts = FileSystemGetFileOptions::new();
                file_opts.set_create(create);
                let file_res = JsFuture::from(
                    pool_dir.get_file_handle_with_options(&name, &file_opts),
                )
                .await;
                let file_handle: FileSystemFileHandle = match file_res {
                    Ok(v) => v.unchecked_into(),
                    Err(e) if !create && is_not_found_err(&e) => break,
                    Err(e) => return Err(e),
                };

                let sah: FileSystemSyncAccessHandle =
                    JsFuture::from(file_handle.create_sync_access_handle())
                        .await?
                        .unchecked_into();

                let raw_size = sah
                    .get_size()
                    .map_err(|e| io_err(format!("getSize failed on {}: {:?}", name, e)))?
                    as u64;
                let mut hdr = [0u8; SAH_HEADER_SIZE as usize];
                let decoded_path = if raw_size >= SAH_HEADER_SIZE
                    && read_raw(&sah, &mut hdr, 0)
                        .map_err(|e| io_err(e.to_string()))?
                        == SAH_HEADER_SIZE as usize
                {
                    decode_header(&hdr).flatten()
                } else {
                    None
                };

                let slot_id = slots.len();
                match decoded_path {
                    Some(vpath) if !path_to_slot.contains_key(&vpath) => {
                        register_ancestors(&mut dirs, &vpath);
                        path_to_slot.insert(vpath, slot_id);
                    }
                    _ => {
                        // Initialize/reset invalid, empty, or duplicate slot cleanly.
                        sah.truncate_with_f64(SAH_HEADER_SIZE as f64)
                            .map_err(|e| io_err(format!("truncate failed: {:?}", e)))?;
                        write_header_and_flush(&sah, None)
                            .map_err(|e| io_err(e.to_string()))?;
                        free_slots.push(slot_id);
                    }
                }

                slots.push(SahSlot {
                    handle: WorkerLocal(sah),
                    open_handles: 0,
                    unlinked: false,
                });
                idx += 1;
            }

            Ok(Arc::new(Self {
                state: Mutex::new(PoolState {
                    pool_dir: WorkerLocal(pool_dir),
                    slots,
                    path_to_slot,
                    free_slots,
                    dirs,
                    closed: false,
                }),
            }))
        }

        fn lock(&self) -> MutexGuard<'_, PoolState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Ensures at least `min_free` free OPFS handles are available in the pool by opening
        /// additional slot files asynchronously (intended to be called by the Worker between RPCs).
        pub async fn replenish(self: &Arc<Self>, min_free: u32) -> Result<u32, JsValue> {
            let (pool_dir, start_idx, to_add) = {
                let st = self.lock();
                if st.closed {
                    return Err(io_err("OPFS pool is closed"));
                }
                let free = st.free_slots.len() as u32;
                if free >= min_free {
                    return Ok(0);
                }
                (
                    st.pool_dir.0.clone(),
                    st.slots.len() as u32,
                    min_free - free,
                )
            };

            let mut created = Vec::with_capacity(to_add as usize);
            for offset in 0..to_add {
                let name = slot_filename(start_idx + offset);
                let file_opts = FileSystemGetFileOptions::new();
                file_opts.set_create(true);
                let file_handle: FileSystemFileHandle = JsFuture::from(
                    pool_dir.get_file_handle_with_options(&name, &file_opts),
                )
                .await?
                .unchecked_into();
                let sah: FileSystemSyncAccessHandle =
                    JsFuture::from(file_handle.create_sync_access_handle())
                        .await?
                        .unchecked_into();
                sah.truncate_with_f64(SAH_HEADER_SIZE as f64)
                    .map_err(|e| io_err(format!("truncate failed: {:?}", e)))?;
                write_header_and_flush(&sah, None).map_err(|e| io_err(e.to_string()))?;
                created.push(sah);
            }

            let added = created.len() as u32;
            let mut st = self.lock();
            if st.closed {
                for sah in created {
                    sah.close();
                }
                return Err(io_err("OPFS pool was closed during replenish"));
            }
            for sah in created {
                let slot_id = st.slots.len();
                st.slots.push(SahSlot {
                    handle: WorkerLocal(sah),
                    open_handles: 0,
                    unlinked: false,
                });
                st.free_slots.push(slot_id);
            }
            Ok(added)
        }

        pub fn capacity(&self) -> u32 {
            self.lock().slots.len() as u32
        }

        pub fn free_count(&self) -> u32 {
            self.lock().free_slots.len() as u32
        }

        pub fn list_files(&self) -> Vec<PathBuf> {
            self.lock().path_to_slot.keys().cloned().collect()
        }

        /// Exports all files directly inside `dir` as `(file_name, bytes)` pairs.
        pub fn export_dir(&self, dir: &Path) -> io::Result<Vec<(String, Vec<u8>)>> {
            let norm_dir = normalize_path(dir);
            let names = self.read_dir_names(&norm_dir)?;
            let mut out = Vec::new();
            for os_name in names {
                let Some(name) = os_name.to_str() else {
                    continue;
                };
                let full = norm_dir.join(name);
                if self.is_file(&full) {
                    let bytes = self.read(&full)?;
                    out.push((name.to_string(), bytes));
                }
            }
            Ok(out)
        }

        /// Flushes and closes every `FileSystemSyncAccessHandle` owned by this pool, releasing
        /// OPFS locks cleanly.
        pub fn close(&self) {
            let mut st = self.lock();
            if st.closed {
                return;
            }
            st.closed = true;
            for slot in &st.slots {
                let _ = slot.handle.0.flush();
                slot.handle.0.close();
            }
            st.slots.clear();
            st.path_to_slot.clear();
            st.free_slots.clear();
            st.dirs.clear();
        }

        fn ensure_open(st: &PoolState) -> io::Result<()> {
            if st.closed {
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "OPFS SAH pool has been closed",
                ))
            } else {
                Ok(())
            }
        }

        fn recycle_slot_locked(st: &mut PoolState, slot_id: usize) -> io::Result<()> {
            let sah = &st.slots[slot_id].handle.0;
            sah.truncate_with_f64(SAH_HEADER_SIZE as f64)
                .map_err(|e| js_to_io_err("truncate recycle", e))?;
            write_header_and_flush(sah, None)?;
            st.slots[slot_id].unlinked = false;
            st.free_slots.push(slot_id);
            Ok(())
        }

        pub(crate) fn open_bound(
            self: &Arc<Self>,
            path: &Path,
            mode: OpenMode,
        ) -> io::Result<Box<dyn FileBackend>> {
            let norm = normalize_path(path);
            let (create, truncate, writable) = match mode {
                OpenMode::Read => (false, false, false),
                OpenMode::ReadWrite => (false, false, true),
                OpenMode::ReadWriteCreate => (true, false, true),
                OpenMode::CreateTruncate => (true, true, true),
            };
            let mut st = self.lock();
            Self::ensure_open(&st)?;

            if st.dirs.contains(&norm) || is_root(&norm) {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    format!("{} is a directory", norm.display()),
                ));
            }

            let slot_id = if let Some(&existing) = st.path_to_slot.get(&norm) {
                if truncate {
                    st.slots[existing]
                        .handle
                        .0
                        .truncate_with_f64(SAH_HEADER_SIZE as f64)
                        .map_err(|e| js_to_io_err("truncate", e))?;
                }
                existing
            } else if create {
                let parent = parent_of(&norm);
                if !is_root(&parent) && !st.dirs.contains(&parent) {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("parent directory {} does not exist", parent.display()),
                    ));
                }
                let Some(free_id) = st.free_slots.pop() else {
                    return Err(io::Error::new(
                        io::ErrorKind::OutOfMemory,
                        "OPFS SAH pool exhausted: increase pool capacity or call replenish()",
                    ));
                };
                let norm_str = norm.to_str().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 virtual path")
                })?;
                let init_res = (|| -> io::Result<()> {
                    let sah = &st.slots[free_id].handle.0;
                    sah.truncate_with_f64(SAH_HEADER_SIZE as f64)
                        .map_err(|e| js_to_io_err("truncate new", e))?;
                    write_header_and_flush(sah, Some(norm_str))
                })();
                if let Err(err) = init_res {
                    st.free_slots.push(free_id);
                    return Err(err);
                }
                st.slots[free_id].unlinked = false;
                st.path_to_slot.insert(norm, free_id);
                free_id
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} does not exist in OPFS pool", norm.display()),
                ));
            };

            st.slots[slot_id].open_handles += 1;
            Ok(Box::new(BoundSahFile {
                pool: Arc::clone(self),
                slot_id,
                writable,
                cursor: Mutex::new(0),
            }))
        }
    }

    /// `VfsBackend` wrapper holding `Arc<OpfsSahPoolVfs>` so opened [`BoundSahFile`] handles keep
    /// the pool alive and decrement `open_handles` / recycle unlinked slots on `Drop`.
    #[derive(Debug, Clone)]
    pub struct OpfsSahPoolBackend {
        pub(crate) pool: Arc<OpfsSahPoolVfs>,
    }

    impl OpfsSahPoolBackend {
        pub fn new(pool: Arc<OpfsSahPoolVfs>) -> Self {
            Self { pool }
        }
    }

    /// `FileBackend` handle holding a strong `Arc<OpfsSahPoolVfs>`.
    #[derive(Debug)]
    struct BoundSahFile {
        pool: Arc<OpfsSahPoolVfs>,
        slot_id: usize,
        writable: bool,
        cursor: Mutex<u64>,
    }

    impl BoundSahFile {
        fn check_writable(&self) -> io::Result<()> {
            if self.writable {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "OPFS file opened read-only",
                ))
            }
        }
    }

    impl FileBackend for BoundSahFile {
        fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
            let st = self.pool.lock();
            OpfsSahPoolVfs::ensure_open(&st)?;
            let sah = &st.slots[self.slot_id].handle.0;
            let n = read_raw(sah, buf, SAH_HEADER_SIZE + offset)?;
            if n != buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "OPFS short read at offset {}: expected {} bytes, got {}",
                        offset,
                        buf.len(),
                        n
                    ),
                ));
            }
            Ok(())
        }

        fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
            self.check_writable()?;
            let st = self.pool.lock();
            OpfsSahPoolVfs::ensure_open(&st)?;
            let sah = &st.slots[self.slot_id].handle.0;
            let n = write_raw(sah, buf, SAH_HEADER_SIZE + offset)?;
            if n != buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    format!(
                        "OPFS short write at offset {}: expected {} bytes, wrote {}",
                        offset,
                        buf.len(),
                        n
                    ),
                ));
            }
            Ok(())
        }

        fn write_all(&self, buf: &[u8]) -> io::Result<()> {
            self.check_writable()?;
            let mut cur = self.cursor.lock().unwrap_or_else(PoisonError::into_inner);
            self.write_all_at(buf, *cur)?;
            *cur = cur.saturating_add(buf.len() as u64);
            Ok(())
        }

        fn sync_data(&self) -> io::Result<()> {
            let st = self.pool.lock();
            OpfsSahPoolVfs::ensure_open(&st)?;
            st.slots[self.slot_id]
                .handle
                .0
                .flush()
                .map_err(|e| js_to_io_err("flush", e))
        }

        fn sync_all(&self) -> io::Result<()> {
            self.sync_data()
        }

        fn set_len(&self, len: u64) -> io::Result<()> {
            self.check_writable()?;
            let st = self.pool.lock();
            OpfsSahPoolVfs::ensure_open(&st)?;
            st.slots[self.slot_id]
                .handle
                .0
                .truncate_with_f64((SAH_HEADER_SIZE + len) as f64)
                .map_err(|e| js_to_io_err("truncate", e))
        }

        fn len(&self) -> io::Result<u64> {
            let st = self.pool.lock();
            OpfsSahPoolVfs::ensure_open(&st)?;
            let raw = st.slots[self.slot_id]
                .handle
                .0
                .get_size()
                .map_err(|e| js_to_io_err("getSize", e))? as u64;
            Ok(raw.saturating_sub(SAH_HEADER_SIZE))
        }
    }

    impl Drop for BoundSahFile {
        fn drop(&mut self) {
            let mut st = self.pool.lock();
            if st.closed {
                return;
            }
            if let Some(slot) = st.slots.get_mut(self.slot_id) {
                slot.open_handles = slot.open_handles.saturating_sub(1);
                if slot.open_handles == 0 && slot.unlinked {
                    let _ = OpfsSahPoolVfs::recycle_slot_locked(&mut st, self.slot_id);
                }
            }
        }
    }

    impl OpfsSahPoolVfs {
        pub fn exists(&self, path: &Path) -> bool {
            let norm = normalize_path(path);
            if is_root(&norm) {
                return true;
            }
            let st = self.lock();
            st.path_to_slot.contains_key(&norm) || st.dirs.contains(&norm)
        }

        pub fn is_dir(&self, path: &Path) -> bool {
            let norm = normalize_path(path);
            is_root(&norm) || self.lock().dirs.contains(&norm)
        }

        pub fn is_file(&self, path: &Path) -> bool {
            let norm = normalize_path(path);
            self.lock().path_to_slot.contains_key(&norm)
        }

        pub fn file_len(&self, path: &Path) -> io::Result<u64> {
            let norm = normalize_path(path);
            let st = self.lock();
            Self::ensure_open(&st)?;
            if let Some(&slot_id) = st.path_to_slot.get(&norm) {
                let raw = st.slots[slot_id]
                    .handle
                    .0
                    .get_size()
                    .map_err(|e| js_to_io_err("getSize", e))? as u64;
                Ok(raw.saturating_sub(SAH_HEADER_SIZE))
            } else if st.dirs.contains(&norm) || is_root(&norm) {
                Ok(0)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("path {} does not exist", norm.display()),
                ))
            }
        }

        pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            let norm = normalize_path(path);
            let st = self.lock();
            Self::ensure_open(&st)?;
            let Some(&slot_id) = st.path_to_slot.get(&norm) else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} does not exist", norm.display()),
                ));
            };
            let sah = &st.slots[slot_id].handle.0;
            let raw = sah
                .get_size()
                .map_err(|e| js_to_io_err("getSize", e))? as u64;
            let len = raw.saturating_sub(SAH_HEADER_SIZE) as usize;
            let mut out = vec![0u8; len];
            if len > 0 {
                let n = read_raw(sah, &mut out, SAH_HEADER_SIZE)?;
                if n != len {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "OPFS short read",
                    ));
                }
            }
            Ok(out)
        }

        pub fn remove_file(&self, path: &Path) -> io::Result<()> {
            let norm = normalize_path(path);
            let mut st = self.lock();
            Self::ensure_open(&st)?;
            let Some(slot_id) = st.path_to_slot.remove(&norm) else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} does not exist", norm.display()),
                ));
            };
            if st.slots[slot_id].open_handles == 0 {
                Self::recycle_slot_locked(&mut st, slot_id)?;
            } else {
                // Keep open handle valid until dropped; clear header now so a crash will not
                // resurrect the deleted file path.
                write_header_and_flush(&st.slots[slot_id].handle.0, None)?;
                st.slots[slot_id].unlinked = true;
            }
            Ok(())
        }

        pub fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
            let norm = normalize_path(dir);
            if is_root(&norm) {
                return Ok(());
            }
            let mut st = self.lock();
            Self::ensure_open(&st)?;
            if st.path_to_slot.contains_key(&norm) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is an existing file", norm.display()),
                ));
            }
            for ancestor in norm.ancestors() {
                if is_root(ancestor) {
                    break;
                }
                if st.path_to_slot.contains_key(ancestor) {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{} is an existing file", ancestor.display()),
                    ));
                }
                st.dirs.insert(ancestor.to_path_buf());
            }
            Ok(())
        }

        pub fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
            let norm = normalize_path(dir);
            let st = self.lock();
            Self::ensure_open(&st)?;
            if !is_root(&norm) && !st.dirs.contains(&norm) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("directory {} does not exist", norm.display()),
                ));
            }
            let mut names = BTreeSet::new();
            for p in st.path_to_slot.keys().chain(st.dirs.iter()) {
                if parent_of(p) == norm
                    && let Some(name) = p.file_name()
                {
                    names.insert(name.to_os_string());
                }
            }
            Ok(names.into_iter().collect())
        }
    }

    impl VfsBackend for OpfsSahPoolBackend {
        fn open(&self, path: &Path, mode: OpenMode) -> io::Result<Box<dyn FileBackend>> {
            self.pool.open_bound(path, mode)
        }

        fn exists(&self, path: &Path) -> bool {
            self.pool.exists(path)
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.pool.is_dir(path)
        }

        fn is_file(&self, path: &Path) -> bool {
            self.pool.is_file(path)
        }

        fn file_len(&self, path: &Path) -> io::Result<u64> {
            self.pool.file_len(path)
        }

        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.pool.read(path)
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.pool.remove_file(path)
        }

        fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
            self.pool.create_dir_all(dir)
        }

        fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
            self.pool.read_dir_names(dir)
        }

        fn sync_dir(&self, _dir: &Path) -> io::Result<()> {
            // Slot header creations and removals are flushed synchronously on `open` / `remove_file`.
            Ok(())
        }
    }

    fn register_ancestors(dirs: &mut BTreeSet<PathBuf>, path: &Path) {
        let mut cur = parent_of(path);
        while !is_root(&cur) {
            dirs.insert(cur.clone());
            cur = parent_of(&cur);
        }
    }

    impl OpfsSahPoolVfs {
        /// Imports `bytes` at `path` (helper delegating to `open_bound`).
        pub fn import_file(self: &Arc<Self>, path: &Path, bytes: &[u8]) -> io::Result<()> {
            let norm = normalize_path(path);
            let parent = parent_of(&norm);
            if !is_root(&parent) {
                self.create_dir_all(&parent)?;
            }
            let file = self.open_bound(&norm, OpenMode::CreateTruncate)?;
            file.write_all_at(bytes, 0)?;
            file.sync_all()
        }

        /// Writes a JS `Uint8Array` directly into OPFS at `offset` without copying into WASM
        /// linear memory, enabling multi-gigabyte `graph.db` imports in constant memory.
        pub fn import_file_chunk(
            self: &Arc<Self>,
            path: &Path,
            offset: u64,
            chunk: &js_sys::Uint8Array,
            create_truncate: bool,
        ) -> io::Result<()> {
            let norm = normalize_path(path);
            if create_truncate {
                let parent = parent_of(&norm);
                if !is_root(&parent) {
                    self.create_dir_all(&parent)?;
                }
            }
            let mode = if create_truncate {
                OpenMode::CreateTruncate
            } else {
                OpenMode::ReadWriteCreate
            };
            // Ensure slot exists (and is truncated if requested), then write directly from JS.
            let _guard = self.open_bound(&norm, mode)?;
            let expected = chunk.length();
            if expected == 0 {
                return Ok(());
            }
            let st = self.lock();
            Self::ensure_open(&st)?;
            let Some(&slot_id) = st.path_to_slot.get(&norm) else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} disappeared during chunked import", norm.display()),
                ));
            };
            let sah = &st.slots[slot_id].handle.0;
            let written = write_raw_js(sah, chunk, SAH_HEADER_SIZE + offset)?;
            if written != expected {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    format!(
                        "OPFS short chunk write at offset {}: expected {} bytes, wrote {}",
                        offset, expected, written
                    ),
                ));
            }
            Ok(())
        }

        /// Imports a JS `Uint8Array` directly into OPFS without allocating in WASM linear memory.
        pub fn import_file_js(
            self: &Arc<Self>,
            path: &Path,
            bytes: &js_sys::Uint8Array,
        ) -> io::Result<()> {
            self.import_file_chunk(path, 0, bytes, true)?;
            self.flush_file(path)
        }

        /// Flushes the OPFS `FileSystemSyncAccessHandle` backing `path`.
        pub fn flush_file(self: &Arc<Self>, path: &Path) -> io::Result<()> {
            let norm = normalize_path(path);
            let st = self.lock();
            Self::ensure_open(&st)?;
            let Some(&slot_id) = st.path_to_slot.get(&norm) else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} does not exist", norm.display()),
                ));
            };
            st.slots[slot_id]
                .handle
                .0
                .flush()
                .map_err(|e| js_to_io_err("flush", e))
        }
    }
}

#[cfg(not(all(target_arch = "wasm32", not(target_feature = "atomics"))))]
mod wasm_impl {
    use super::*;
    use crate::errors::io_err;

    #[derive(Debug)]
    pub struct OpfsSahPoolVfs;

    #[derive(Debug, Clone)]
    pub struct OpfsSahPoolBackend;

    impl OpfsSahPoolBackend {
        pub fn new(_pool: Arc<OpfsSahPoolVfs>) -> Self {
            Self
        }
    }

    impl OpfsSahPoolVfs {
        pub async fn open(_pool_dir_name: &str, _min_capacity: u32) -> Result<Arc<Self>, JsValue> {
            Err(io_err(
                "OpfsSahPoolVfs is only supported on single-threaded wasm32 builds",
            ))
        }

        pub async fn replenish(self: &Arc<Self>, _min_free: u32) -> Result<u32, JsValue> {
            Err(io_err("OpfsSahPoolVfs is only supported on wasm32"))
        }

        pub fn capacity(&self) -> u32 {
            0
        }

        pub fn free_count(&self) -> u32 {
            0
        }

        pub fn list_files(&self) -> Vec<PathBuf> {
            Vec::new()
        }

        pub fn export_dir(&self, _dir: &Path) -> io::Result<Vec<(String, Vec<u8>)>> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "OpfsSahPoolVfs is only supported on wasm32",
            ))
        }

        pub fn import_file(self: &Arc<Self>, _path: &Path, _bytes: &[u8]) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "OpfsSahPoolVfs is only supported on wasm32",
            ))
        }

        pub fn import_file_chunk(
            self: &Arc<Self>,
            _path: &Path,
            _offset: u64,
            _chunk: &js_sys::Uint8Array,
            _create_truncate: bool,
        ) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "OpfsSahPoolVfs is only supported on wasm32",
            ))
        }

        pub fn import_file_js(
            self: &Arc<Self>,
            _path: &Path,
            _bytes: &js_sys::Uint8Array,
        ) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "OpfsSahPoolVfs is only supported on wasm32",
            ))
        }

        pub fn flush_file(self: &Arc<Self>, _path: &Path) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "OpfsSahPoolVfs is only supported on wasm32",
            ))
        }

        pub fn remove_file(&self, _path: &Path) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "OpfsSahPoolVfs is only supported on wasm32",
            ))
        }

        pub fn close(&self) {}
    }

    impl VfsBackend for OpfsSahPoolBackend {
        fn open(&self, _path: &Path, _mode: OpenMode) -> io::Result<Box<dyn FileBackend>> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "OpfsSahPoolVfs is only supported on wasm32",
            ))
        }

        fn exists(&self, _path: &Path) -> bool {
            false
        }

        fn is_dir(&self, _path: &Path) -> bool {
            false
        }

        fn file_len(&self, _path: &Path) -> io::Result<u64> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
        }

        fn read(&self, _path: &Path) -> io::Result<Vec<u8>> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
        }

        fn remove_file(&self, _path: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
        }

        fn create_dir_all(&self, _dir: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
        }

        fn read_dir_names(&self, _dir: &Path) -> io::Result<Vec<OsString>> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
        }

        fn sync_dir(&self, _dir: &Path) -> io::Result<()> {
            Ok(())
        }
    }
}

pub use wasm_impl::{OpfsSahPoolBackend, OpfsSahPoolVfs};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sah_header_roundtrip_and_corruption_detection() {
        let mut encoded = encode_header(Some("/db/graph.db")).unwrap();
        assert_eq!(decode_header(&encoded), Some(Some(PathBuf::from("/db/graph.db"))));

        let empty = encode_header(None).unwrap();
        assert_eq!(decode_header(&empty), Some(None));

        // Flip a byte in the path -> checksum mismatch rejects corrupt header
        encoded[14] ^= 0xFF;
        assert_eq!(decode_header(&encoded), None);
    }

    #[test]
    fn path_normalization_collapses_cur_and_parent() {
        assert_eq!(
            normalize_path(Path::new("./graphs//demo/../demo/graph.db")),
            PathBuf::from("graphs/demo/graph.db")
        );
    }
}
