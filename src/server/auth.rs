use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::error::ApiError;

/// Authorization role attached to a scoped API token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TokenRole {
    Admin,
    ReadWrite,
    ReadOnly,
}

/// Public metadata for a minted API token (never includes the secret or hash).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenMetadata {
    pub id: String,
    pub label: String,
    pub role: TokenRole,
    /// Graph names allowed by this token, or `["*"]` for all graphs.
    pub graphs: Vec<String>,
    pub created_at_unix_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredToken {
    #[serde(flatten)]
    metadata: TokenMetadata,
    hash_hex: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TokenFile {
    tokens: Vec<StoredToken>,
}

/// Resolved caller identity attached to each authenticated request.
#[derive(Debug, Clone)]
pub enum AuthIdentity {
    /// Auth is disabled (only permitted on loopback or with explicit opt-in).
    Unauthenticated,
    /// Matched the configured bootstrap admin token.
    BootstrapAdmin,
    /// Matched a minted scoped token.
    Scoped(TokenMetadata),
}

impl AuthIdentity {
    pub fn can_admin(&self) -> bool {
        match self {
            Self::Unauthenticated | Self::BootstrapAdmin => true,
            Self::Scoped(m) => m.role == TokenRole::Admin,
        }
    }

    pub fn can_read_graph(&self, db_name: &str) -> bool {
        match self {
            Self::Unauthenticated | Self::BootstrapAdmin => true,
            Self::Scoped(m) => m.role == TokenRole::Admin || graph_allowed(&m.graphs, db_name),
        }
    }

    pub fn can_see_namespace(&self, ns: &str) -> bool {
        match self {
            Self::Unauthenticated | Self::BootstrapAdmin => true,
            Self::Scoped(m) => m.role == TokenRole::Admin || namespace_visible(&m.graphs, ns),
        }
    }

    pub fn can_write_graph(&self, db_name: &str) -> bool {
        match self {
            Self::Unauthenticated | Self::BootstrapAdmin => true,
            Self::Scoped(m) => match m.role {
                TokenRole::Admin => true,
                TokenRole::ReadWrite => graph_allowed(&m.graphs, db_name),
                TokenRole::ReadOnly => false,
            },
        }
    }

    pub fn require_admin(&self) -> Result<(), ApiError> {
        if self.can_admin() {
            Ok(())
        } else {
            Err(ApiError::forbidden(
                "FORBIDDEN",
                "This operation requires an admin token",
            ))
        }
    }

    pub fn require_read(&self, db_name: &str) -> Result<(), ApiError> {
        if self.can_read_graph(db_name) {
            Ok(())
        } else {
            Err(ApiError::forbidden(
                "FORBIDDEN",
                format!("Token does not have read access to database '{db_name}'"),
            ))
        }
    }

    pub fn require_write(&self, db_name: &str) -> Result<(), ApiError> {
        if self.can_write_graph(db_name) {
            Ok(())
        } else {
            Err(ApiError::forbidden(
                "FORBIDDEN",
                format!("Token does not have write access to database '{db_name}'"),
            ))
        }
    }

    /// Returns a conservative logical graph-path prefix covering every graph readable by this
    /// identity (e.g. `Some("acme/")` for `["acme/*"]` or `Some("acme/kb")` for `["acme/kb"]`),
    /// or `None` when the identity may read across unrelated root prefixes.
    ///
    /// Used by listing endpoints (`GET /v1/dbs`, MCP `list_databases`) to push tenant scoping
    /// down into [`super::GraphStore::list_graphs_with_prefix`].
    pub fn list_prefix_hint(&self) -> Option<String> {
        let Self::Scoped(m) = self else {
            return None;
        };
        if m.role == TokenRole::Admin || m.graphs.is_empty() {
            return None;
        }
        let mut iter = m.graphs.iter().map(|p| {
            if p == "*" {
                ""
            } else {
                p.strip_suffix('*').unwrap_or(p.as_str())
            }
        });
        let first = iter.next()?;
        if first.is_empty() {
            return None;
        }
        let mut common = first;
        for next in iter {
            if next.is_empty() {
                return None;
            }
            let shared_len = common
                .bytes()
                .zip(next.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            common = &common[..shared_len];
            // If patterns diverge mid-segment (e.g. "acme-1/a" vs "acme-2/b"), clamp back to the
            // last namespace boundary so we only return a valid prefix.
            if shared_len < first.len()
                && !common.ends_with('/')
                && let Some(slash) = common.rfind('/')
            {
                common = &common[..=slash];
            } else if shared_len < first.len() && !common.ends_with('/') {
                return None;
            }
            if common.is_empty() {
                return None;
            }
        }
        Some(common.to_string())
    }
}

fn graph_allowed(graphs: &[String], db_name: &str) -> bool {
    graphs.iter().any(|pattern| {
        if pattern == "*" || pattern == db_name {
            return true;
        }
        if let Some(prefix) = pattern.strip_suffix("/*") {
            return db_name
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'));
        }
        false
    })
}

fn namespace_visible(graphs: &[String], ns: &str) -> bool {
    let ns_prefix = format!("{ns}/");
    graphs.iter().any(|pattern| {
        if pattern == "*" {
            return true;
        }
        if let Some(prefix) = pattern.strip_suffix("/*") {
            // Visible if pattern covers `ns` (exact or ancestor) or lies inside `ns`.
            return prefix == ns
                || ns.strip_prefix(prefix).is_some_and(|r| r.starts_with('/'))
                || prefix.starts_with(&ns_prefix);
        }
        pattern.starts_with(&ns_prefix)
    })
}

/// Pluggable authentication and optional token-management backend for the HTTP & MCP server.
///
/// The built-in [`TokenStore`] implements this trait using a bootstrap admin secret and a local
/// `_server/tokens.json` file. Multi-pod cloud deployments can provide a custom implementation
/// (e.g. verifying JWTs, API-gateway identities, or Firestore/Spanner-backed API keys).
pub trait AuthProvider: Send + Sync {
    /// Returns `true` when authentication is active (requests without valid credentials are rejected).
    fn is_auth_enabled(&self) -> bool;

    /// Authenticates an optional bearer token extracted from the `Authorization` header.
    fn authenticate(&self, bearer: Option<&str>) -> Result<AuthIdentity, ApiError>;

    /// Lists metadata for minted tokens (`GET /v1/tokens`).
    /// External identity providers may leave the default `501 NOT_IMPLEMENTED` response.
    fn list(&self) -> Result<Vec<TokenMetadata>, ApiError> {
        Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "NOT_SUPPORTED",
            "Token management is handled externally by the configured AuthProvider",
        ))
    }

    /// Mints a new scoped token (`POST /v1/tokens`).
    fn mint(
        &self,
        _label: String,
        _role: TokenRole,
        _graphs: Vec<String>,
    ) -> Result<(TokenMetadata, String), ApiError> {
        Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "NOT_SUPPORTED",
            "Token management is handled externally by the configured AuthProvider",
        ))
    }

    /// Revokes a minted token by ID (`DELETE /v1/tokens/{id}`).
    fn revoke(&self, _id: &str) -> Result<bool, ApiError> {
        Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "NOT_SUPPORTED",
            "Token management is handled externally by the configured AuthProvider",
        ))
    }
}

/// Manages bootstrap admin authentication and persistent scoped API tokens.
pub struct TokenStore {
    bootstrap_hash: Option<[u8; 32]>,
    store_path: Option<PathBuf>,
    tokens: RwLock<Vec<StoredToken>>,
}

impl TokenStore {
    /// Initializes a token store with an optional bootstrap admin secret and optional disk path
    /// (used in `--data-dir` mode to persist minted scoped tokens).
    pub fn new(
        bootstrap_admin_token: Option<&str>,
        store_path: Option<PathBuf>,
    ) -> Result<Self, ApiError> {
        let bootstrap_hash = bootstrap_admin_token
            .filter(|t| !t.is_empty())
            .map(sha256_bytes);

        let initial_tokens = match &store_path {
            Some(path) if path.exists() => {
                let raw = fs::read_to_string(path).map_err(|e| {
                    ApiError::internal(format!(
                        "Failed to read token store '{}': {e}",
                        path.display()
                    ))
                })?;
                let parsed: TokenFile = serde_json::from_str(&raw).map_err(|e| {
                    ApiError::internal(format!(
                        "Failed to parse token store '{}': {e}",
                        path.display()
                    ))
                })?;
                parsed.tokens
            }
            _ => Vec::new(),
        };

        Ok(Self {
            bootstrap_hash,
            store_path,
            tokens: RwLock::new(initial_tokens),
        })
    }

    /// Returns `true` when authentication is active (`--admin-token` / `TUCODB_ADMIN_TOKEN` is
    /// configured). Leftover entries in `_server/tokens.json` never silently lock out a local
    /// server started without an admin token.
    pub fn is_auth_enabled(&self) -> bool {
        self.bootstrap_hash.is_some()
    }

    /// Authenticates an optional bearer token from the `Authorization` header.
    pub fn authenticate(&self, bearer: Option<&str>) -> Result<AuthIdentity, ApiError> {
        if !self.is_auth_enabled() {
            return Ok(AuthIdentity::Unauthenticated);
        }
        let token = bearer
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ApiError::unauthorized("Missing bearer token"))?;
        let candidate = sha256_bytes(token);

        if let Some(expected) = self.bootstrap_hash
            && ct_eq(&candidate, &expected)
        {
            return Ok(AuthIdentity::BootstrapAdmin);
        }

        let guard = self.tokens.read().unwrap_or_else(|e| e.into_inner());
        for stored in guard.iter() {
            if let Some(expected) = decode_hex_32(&stored.hash_hex)
                && ct_eq(&candidate, &expected)
            {
                return Ok(AuthIdentity::Scoped(stored.metadata.clone()));
            }
        }

        Err(ApiError::unauthorized("Invalid bearer token"))
    }

    /// Lists metadata for all minted tokens (excluding the bootstrap token and all secrets).
    pub fn list(&self) -> Vec<TokenMetadata> {
        let guard = self.tokens.read().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|t| t.metadata.clone()).collect()
    }

    /// Mints a new high-entropy scoped token, persists its SHA-256 hash, and returns
    /// `(metadata, plaintext_secret)`. The plaintext secret is never stored.
    pub fn mint(
        &self,
        label: String,
        role: TokenRole,
        graphs: Vec<String>,
    ) -> Result<(TokenMetadata, String), ApiError> {
        let label = label.trim().to_string();
        if label.is_empty() || label.len() > 128 {
            return Err(ApiError::bad_request(
                "INVALID_INPUT",
                "Token label must be 1..=128 characters",
            ));
        }
        let graphs = if graphs.is_empty() {
            vec!["*".to_string()]
        } else {
            graphs
        };

        let id = format!("tok_{}", random_b64_token(12)?);
        let secret = format!("tdb_{}", random_b64_token(32)?);
        let hash_hex = encode_hex(&sha256_bytes(&secret));
        let created_at_unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let metadata = TokenMetadata {
            id,
            label,
            role,
            graphs,
            created_at_unix_secs,
        };

        let mut guard = self.tokens.write().unwrap_or_else(|e| e.into_inner());
        guard.push(StoredToken {
            metadata: metadata.clone(),
            hash_hex,
        });
        if let Some(path) = &self.store_path {
            persist_tokens(path, &guard)?;
        }

        Ok((metadata, secret))
    }

    /// Revokes a minted token by ID. Returns `true` if a matching token was removed.
    pub fn revoke(&self, id: &str) -> Result<bool, ApiError> {
        let mut guard = self.tokens.write().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|t| t.metadata.id != id);
        let removed = guard.len() != before;
        if removed && let Some(path) = &self.store_path {
            persist_tokens(path, &guard)?;
        }
        Ok(removed)
    }
}

impl AuthProvider for TokenStore {
    fn is_auth_enabled(&self) -> bool {
        TokenStore::is_auth_enabled(self)
    }

    fn authenticate(&self, bearer: Option<&str>) -> Result<AuthIdentity, ApiError> {
        TokenStore::authenticate(self, bearer)
    }

    fn list(&self) -> Result<Vec<TokenMetadata>, ApiError> {
        Ok(TokenStore::list(self))
    }

    fn mint(
        &self,
        label: String,
        role: TokenRole,
        graphs: Vec<String>,
    ) -> Result<(TokenMetadata, String), ApiError> {
        TokenStore::mint(self, label, role, graphs)
    }

    fn revoke(&self, id: &str) -> Result<bool, ApiError> {
        TokenStore::revoke(self, id)
    }
}

/// Extracts the token from an `Authorization: Bearer <token>` header value.
pub fn extract_bearer(header_val: Option<&str>) -> Option<&str> {
    let val = header_val?.trim();
    val.strip_prefix("Bearer ")
        .or_else(|| val.strip_prefix("bearer "))
        .map(str::trim)
}

fn sha256_bytes(input: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn ct_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn random_b64_token(num_bytes: usize) -> Result<String, ApiError> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf)
        .map_err(|e| ApiError::internal(format!("OS RNG failure while generating token: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(&buf))
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex_32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[2 * i])?;
        let lo = hex_nibble(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn persist_tokens(path: &Path, tokens: &[StoredToken]) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            ApiError::internal(format!(
                "Failed to create token store directory '{}': {e}",
                parent.display()
            ))
        })?;
    }
    let payload = serde_json::to_string_pretty(&TokenFile {
        tokens: tokens.to_vec(),
    })
    .map_err(|e| ApiError::internal(format!("Failed to serialize token store: {e}")))?;

    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, payload).map_err(|e| {
        ApiError::internal(format!(
            "Failed to write temporary token store '{}': {e}",
            tmp_path.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }

    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        ApiError::internal(format!(
            "Failed to persist token store '{}': {e}",
            path.display()
        ))
    })?;

    Ok(())
}
