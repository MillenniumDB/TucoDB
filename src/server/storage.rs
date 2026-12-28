//! Pluggable remote durable storage abstraction for separating compute from storage.
//!
//! Cloud deployments (e.g. GCP GKE with Local NVMe cache + Google Cloud Storage + Firestore
//! single-writer leases) implement [`GraphStore`] and pass it via [`super::MultiDbOptions`].
//! TucoDB stays dependency-free of cloud SDKs while driving the full hydrate → serve → push →
//! evict lifecycle automatically.

use std::path::Path;

use super::error::ApiError;

/// Metadata returned when hydrating a graph snapshot from remote durable storage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PulledGraph {
    /// Opaque optimistic-concurrency version token (e.g. a GCS object generation or ETag) passed
    /// back to [`GraphStore::push_graph`] as `expected_generation` on the next sync.
    pub generation: Option<String>,
}

/// Pluggable remote durable storage backend for [`super::DatabaseManager`].
///
/// All methods are synchronous and invoked from blocking worker threads (never directly on an
/// async runtime worker). Implementations that talk to remote services (GCS, S3, Firestore, etc.)
/// can use blocking clients or bridge onto a Tokio handle cleanly.
pub trait GraphStore: Send + Sync + std::fmt::Debug {
    /// Lists all logical graph paths present in remote storage (e.g. `["social", "org/team/kb"]`).
    fn list_graphs(&self) -> Result<Vec<String>, ApiError>;

    /// Lists logical graph paths in remote storage matching an optional logical prefix
    /// (e.g. `Some("acme/")` for a tenant namespace or `Some("acme/kb")` for a single graph).
    ///
    /// Object-store implementations (such as GCS `prefix=graphs/acme/`) should override this to
    /// push filtering down to the storage API and avoid full-bucket scans. The default
    /// implementation filters [`Self::list_graphs`].
    fn list_graphs_with_prefix(&self, prefix: Option<&str>) -> Result<Vec<String>, ApiError> {
        let all = self.list_graphs()?;
        match prefix.filter(|p| !p.is_empty()) {
            Some(p) => Ok(all.into_iter().filter(|g| g.starts_with(p)).collect()),
            None => Ok(all),
        }
    }

    /// Returns `true` if `name` exists in remote storage.
    fn exists(&self, name: &str) -> Result<bool, ApiError>;

    /// Acquires (or verifies) an appropriate compute lease for `name` (exclusive write lease when
    /// `!read_only`, shared/no lease when `read_only`) and downloads the remote `.db` file to
    /// `local_dest` if it exists.
    ///
    /// Returns:
    /// - `Ok(Some(PulledGraph))` when the remote graph existed and was written to `local_dest`.
    /// - `Ok(None)` when no graph named `name` exists in remote storage.
    /// - `Err(ApiError)` if lease acquisition or download failed.
    fn pull_graph(
        &self,
        name: &str,
        local_dest: &Path,
        read_only: bool,
    ) -> Result<Option<PulledGraph>, ApiError>;

    /// Uploads a consistent `.db` snapshot from `local_src` to remote storage for `name`.
    ///
    /// `expected_generation` is the last generation observed by this compute node (`None` for a
    /// newly created graph), allowing conditional writes (such as GCS `if-generation-match`) to
    /// prevent split-brain overwrites.
    ///
    /// Returns the new remote generation token upon success.
    fn push_graph(
        &self,
        name: &str,
        local_src: &Path,
        expected_generation: Option<&str>,
    ) -> Result<Option<String>, ApiError>;

    /// Permanently deletes `name` from remote storage.
    fn delete_graph(&self, name: &str) -> Result<(), ApiError>;

    /// Releases any active compute lease held for `name` after the local handle has been flushed,
    /// synced, and closed. Defaults to a no-op.
    fn release_lease(&self, _name: &str) -> Result<(), ApiError> {
        Ok(())
    }
}
