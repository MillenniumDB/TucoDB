use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Component, Path};

use tar::{Archive, EntryType};
use tucodb::storage::{has_tucodb_magic, has_tucodb_magic_bytes};

use crate::error::ApiError;

fn is_ustar_tar(prefix: &[u8]) -> bool {
    prefix.len() >= 262 && &prefix[257..262] == b"ustar"
}

/// Validates and restores a graph snapshot stream directly into `dest_file`.
///
/// Accepts either:
/// - a raw TucoDB database file (default snapshot format, verified by magic number), or
/// - a legacy `.tar` snapshot archive containing a single regular TucoDB database file.
///
/// Streams directly to disk in bounded memory and enforces `max_bytes` when non-zero.
pub fn restore_snapshot_from_reader<R: Read>(
    reader: &mut R,
    dest_file: &Path,
    max_bytes: u64,
) -> Result<(), ApiError> {
    if let Some(parent) = dest_file.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            ApiError::internal(format!(
                "Failed to create snapshot parent directory '{}': {e}",
                parent.display()
            ))
        })?;
    }

    // Peek up to 512 bytes (a full tar header block) to detect raw DB file vs legacy `.tar`.
    let mut prefix = [0u8; 512];
    let mut prefix_len = 0usize;
    while prefix_len < prefix.len() {
        let n = reader.read(&mut prefix[prefix_len..]).map_err(|e| {
            ApiError::bad_request("INVALID_SNAPSHOT", format!("Failed to read snapshot: {e}"))
        })?;
        if n == 0 {
            break;
        }
        prefix_len += n;
    }
    let head = &prefix[..prefix_len];

    if has_tucodb_magic_bytes(head) {
        write_raw_db_file(head, reader, dest_file, max_bytes)
    } else if is_ustar_tar(head) {
        let mut chained = Cursor::new(head).chain(reader);
        extract_legacy_tar(&mut chained, dest_file, max_bytes)
    } else {
        Err(ApiError::bad_request(
            "INVALID_SNAPSHOT",
            "Snapshot must be a valid TucoDB database file (or legacy .tar snapshot)",
        ))
    }
}

fn write_raw_db_file<R: Read>(
    head: &[u8],
    rest: &mut R,
    dest_file: &Path,
    max_bytes: u64,
) -> Result<(), ApiError> {
    let mut out_file = File::create(dest_file).map_err(|e| {
        ApiError::internal(format!(
            "Failed to create snapshot file '{}': {e}",
            dest_file.display()
        ))
    })?;

    let mut total: u64 = head.len() as u64;
    if max_bytes > 0 && total > max_bytes {
        return Err(ApiError::payload_too_large(format!(
            "Snapshot exceeds maximum limit of {max_bytes} bytes"
        )));
    }
    out_file.write_all(head).map_err(|e| {
        ApiError::internal(format!(
            "Failed to write snapshot file '{}': {e}",
            dest_file.display()
        ))
    })?;

    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = rest.read(&mut buf).map_err(|e| {
            ApiError::bad_request("INVALID_SNAPSHOT", format!("Failed to read snapshot: {e}"))
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if max_bytes > 0 && total > max_bytes {
            return Err(ApiError::payload_too_large(format!(
                "Snapshot exceeds maximum limit of {max_bytes} bytes"
            )));
        }
        out_file.write_all(&buf[..n]).map_err(|e| {
            ApiError::internal(format!(
                "Failed to write snapshot file '{}': {e}",
                dest_file.display()
            ))
        })?;
    }

    out_file.sync_all().map_err(|e| {
        ApiError::internal(format!(
            "Failed to sync snapshot file '{}': {e}",
            dest_file.display()
        ))
    })?;
    Ok(())
}

/// Validates and extracts a legacy `.tar` graph snapshot into `dest_file`.
///
/// Accepts a single regular flat database file (e.g. `graph.db`) and verifies its magic number.
fn extract_legacy_tar<R: Read>(
    reader: &mut R,
    dest_file: &Path,
    max_bytes: u64,
) -> Result<(), ApiError> {
    let mut archive = Archive::new(reader);
    let entries = archive.entries().map_err(|e| {
        ApiError::bad_request("INVALID_SNAPSHOT", format!("Invalid tar archive: {e}"))
    })?;

    let mut saw_db_file = false;
    let mut total_bytes: u64 = 0;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| {
            ApiError::bad_request("INVALID_SNAPSHOT", format!("Corrupt tar entry: {e}"))
        })?;

        let entry_type = entry.header().entry_type();
        if entry_type != EntryType::Regular {
            return Err(ApiError::bad_request(
                "INVALID_SNAPSHOT",
                "Snapshot archive may only contain regular files",
            ));
        }

        let rel_path = entry
            .path()
            .map_err(|e| {
                ApiError::bad_request("INVALID_SNAPSHOT", format!("Invalid entry path: {e}"))
            })?
            .into_owned();

        let mut comps = rel_path.components();
        let file_name = match (comps.next(), comps.next()) {
            (Some(Component::Normal(name)), None) => name.to_str().map(str::to_string),
            _ => None,
        }
        .ok_or_else(|| {
            ApiError::bad_request(
                "INVALID_SNAPSHOT",
                format!(
                    "Snapshot entry '{}' must be a flat relative filename",
                    rel_path.display()
                ),
            )
        })?;

        if saw_db_file {
            return Err(ApiError::bad_request(
                "INVALID_SNAPSHOT",
                format!("Unexpected extra file '{file_name}' in graph snapshot archive"),
            ));
        }

        let size = entry.header().size().map_err(|e| {
            ApiError::bad_request("INVALID_SNAPSHOT", format!("Invalid entry size: {e}"))
        })?;
        total_bytes = total_bytes.saturating_add(size);
        if max_bytes > 0 && total_bytes > max_bytes {
            return Err(ApiError::payload_too_large(format!(
                "Snapshot exceeds maximum limit of {max_bytes} bytes"
            )));
        }

        let mut out_file = File::create(dest_file).map_err(|e| {
            ApiError::internal(format!(
                "Failed to write snapshot file '{}': {e}",
                dest_file.display()
            ))
        })?;

        let mut limited = (&mut entry).take(size);
        io::copy(&mut limited, &mut out_file).map_err(|e| {
            ApiError::internal(format!(
                "Failed to extract snapshot file '{file_name}': {e}"
            ))
        })?;
        out_file.sync_all().map_err(|e| {
            ApiError::internal(format!(
                "Failed to sync snapshot file '{}': {e}",
                dest_file.display()
            ))
        })?;

        if !has_tucodb_magic(dest_file).unwrap_or(false) {
            let _ = fs::remove_file(dest_file);
            return Err(ApiError::bad_request(
                "INVALID_SNAPSHOT",
                format!("Snapshot archive entry '{file_name}' is not a valid TucoDB database file"),
            ));
        }
        saw_db_file = true;
    }

    if !saw_db_file {
        return Err(ApiError::bad_request(
            "INVALID_SNAPSHOT",
            "Snapshot archive is empty",
        ));
    }

    Ok(())
}

/// Restores a snapshot from an in-memory byte slice (raw database file or legacy `.tar`).
pub fn extract_snapshot(bytes: &[u8], dest_file: &Path) -> Result<(), ApiError> {
    restore_snapshot_from_reader(&mut Cursor::new(bytes), dest_file, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tar::Builder;
    use tucodb::{Database, DatabaseConfig};

    /// A raw database file (including a sparse 4 MiB hole) round-trips byte for byte.
    #[test]
    fn raw_db_file_snapshot_round_trips_including_sparse_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src_db = tmp.path().join("src_custom_name");
        let db = Database::create_with_config(&src_db, DatabaseConfig::default()).unwrap();
        db.execute("INSERT (A :Person {name: \"Ada\"})").unwrap();
        db.flush().unwrap();

        let len = fs::metadata(&src_db).unwrap().len();
        File::options()
            .write(true)
            .open(&src_db)
            .unwrap()
            .set_len(len + (4 << 20))
            .unwrap();

        let raw_bytes = fs::read(&src_db).unwrap();
        let dest = tmp.path().join("dest_raw.db");
        extract_snapshot(&raw_bytes, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), raw_bytes);
    }

    /// Legacy v0.1.0 `.tar` snapshots containing `graph.db` still restore cleanly.
    #[test]
    fn legacy_tar_snapshot_still_restores() {
        let tmp = tempfile::tempdir().unwrap();
        let src_db = tmp.path().join("src.db");
        let db = Database::create_with_config(&src_db, DatabaseConfig::default()).unwrap();
        db.execute("INSERT (A :Person {name: \"Ada\"})").unwrap();
        db.flush().unwrap();

        let mut tar_buf = Vec::new();
        {
            let mut builder = Builder::new(&mut tar_buf);
            builder.sparse(false);
            let mut f = File::open(&src_db).unwrap();
            builder.append_file("graph.db", &mut f).unwrap();
            builder.finish().unwrap();
        }

        let dest = tmp.path().join("dest_tar.db");
        extract_snapshot(&tar_buf, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), fs::read(&src_db).unwrap());
    }

    #[test]
    fn invalid_snapshot_bytes_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("dest_bad.db");
        let err = extract_snapshot(b"not a db or tar", &dest).unwrap_err();
        assert_eq!(err.code, "INVALID_SNAPSHOT");
    }
}
