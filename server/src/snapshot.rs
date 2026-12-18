use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Component, Path};

use tar::{Archive, Builder, EntryType};
use tucodb::{Database, DatabaseError};

use crate::error::ApiError;

/// Maximum uncompressed snapshot size accepted on restore (512 MB).
const MAX_RESTORE_BYTES: u64 = 512 * 1024 * 1024;

fn is_snapshot_graph_file(file_name: &str) -> bool {
    file_name == "graph.db"
}

/// Flushes dirty state and archives `graph.db` (tensors included)
/// into a consistent `.tar` byte buffer while holding a shared read permit on `db`.
pub fn export_snapshot_tar(db: &Database, graph_dir: &Path) -> Result<Vec<u8>, ApiError> {
    if !db.config().read_only {
        db.flush()?;
    }

    let tar_bytes = db.with_read_lock(|| {
        let mut buf = Vec::new();
        {
            let mut builder = Builder::new(&mut buf);
            // `tar` writes files with holes as `GNUSparse` entries by default (on Linux, where it
            // can detect them, and `graph.db` has holes). Store plain regular files instead: the
            // import below only accepts those, and every `tar` tool reads them.
            builder.sparse(false);
            let mut entries: Vec<(String, std::path::PathBuf)> = Vec::new();
            for entry in fs::read_dir(graph_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if is_snapshot_graph_file(&name) {
                    entries.push((name, path));
                }
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));

            if !entries.iter().any(|(name, _)| name == "graph.db") {
                return Err(DatabaseError::Io(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("graph.db not found in '{}'", graph_dir.display()),
                )));
            }

            for (name, path) in entries {
                let mut file = File::open(&path)?;
                builder.append_file(&name, &mut file)?;
            }
            builder.finish()?;
        }
        Ok(buf)
    })?;

    Ok(tar_bytes)
}

/// Validates and extracts a `.tar` graph snapshot into `dest_dir`.
///
/// Rejects path traversal, subdirectories, symlinks, non-graph files, and archives missing
/// `graph.db`.
pub fn extract_snapshot_tar(tar_bytes: &[u8], dest_dir: &Path) -> Result<(), ApiError> {
    fs::create_dir_all(dest_dir).map_err(|e| {
        ApiError::internal(format!(
            "Failed to create snapshot target directory '{}': {e}",
            dest_dir.display()
        ))
    })?;

    let mut archive = Archive::new(Cursor::new(tar_bytes));
    let entries = archive.entries().map_err(|e| {
        ApiError::bad_request("INVALID_SNAPSHOT", format!("Invalid tar archive: {e}"))
    })?;

    let mut saw_graph_db = false;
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

        if !is_snapshot_graph_file(&file_name) {
            return Err(ApiError::bad_request(
                "INVALID_SNAPSHOT",
                format!("Unexpected file '{file_name}' in graph snapshot"),
            ));
        }

        let size = entry.header().size().map_err(|e| {
            ApiError::bad_request("INVALID_SNAPSHOT", format!("Invalid entry size: {e}"))
        })?;
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > MAX_RESTORE_BYTES {
            return Err(ApiError::bad_request(
                "SNAPSHOT_TOO_LARGE",
                "Snapshot exceeds maximum allowed restore size",
            ));
        }

        let target_path = dest_dir.join(&file_name);
        let mut out_file = File::create(&target_path).map_err(|e| {
            ApiError::internal(format!(
                "Failed to write snapshot file '{}': {e}",
                target_path.display()
            ))
        })?;

        let mut limited = (&mut entry).take(size);
        io::copy(&mut limited, &mut out_file).map_err(|e| {
            ApiError::internal(format!(
                "Failed to extract snapshot file '{file_name}': {e}"
            ))
        })?;

        if file_name == "graph.db" {
            saw_graph_db = true;
        }
    }

    if !saw_graph_db {
        return Err(ApiError::bad_request(
            "INVALID_SNAPSHOT",
            "Snapshot archive is missing required 'graph.db' file",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tucodb::DatabaseConfig;

    /// A `graph.db` with a hole must still export as a regular entry and restore byte for byte.
    #[test]
    fn snapshot_of_sparse_graph_file_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let db = Database::create_with_config(&src, DatabaseConfig::default()).unwrap();
        db.execute("INSERT (A :Person {name: \"Ada\"})").unwrap();
        db.flush().unwrap();

        // Leave a 4 MiB hole at the end of the file, as unwritten extents do.
        let graph_db = src.join("graph.db");
        let len = fs::metadata(&graph_db).unwrap().len();
        File::options()
            .write(true)
            .open(&graph_db)
            .unwrap()
            .set_len(len + (4 << 20))
            .unwrap();

        let tar_bytes = export_snapshot_tar(&db, &src).unwrap();
        let mut archive = Archive::new(Cursor::new(&tar_bytes));
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            assert_eq!(entry.header().entry_type(), EntryType::Regular);
        }

        let dest = tmp.path().join("dest");
        extract_snapshot_tar(&tar_bytes, &dest).unwrap();
        assert_eq!(
            fs::read(dest.join("graph.db")).unwrap(),
            fs::read(&graph_db).unwrap()
        );
    }
}
