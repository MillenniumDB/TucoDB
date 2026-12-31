use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tucodb::DatabaseError;

/// Parsed HTTP target for `tucodb query --url ...`.
#[derive(Debug, Clone)]
pub struct RemoteClient {
    host_header: String,
    connect_addr: String,
    base_path: String,
    database: String,
    token: Option<String>,
    timeout_ms: Option<u64>,
}

/// Incremental, cancellable NDJSON row stream returned by `POST /v1/dbs/{db}/query/stream`.
pub struct RemoteRowStream {
    columns: Vec<String>,
    reader: BufReader<HttpBodyReader>,
    cancel_token: Arc<AtomicBool>,
    done: bool,
}

impl RemoteRowStream {
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Reads and parses the next batch of rows from the NDJSON stream, returning `Ok(None)` when
    /// exhausted or `Err(DatabaseError::Interrupted)` immediately when `Ctrl+C` is pressed.
    pub fn next_batch(&mut self) -> Result<Option<Vec<Vec<JsonVal>>>, DatabaseError> {
        if self.done {
            return Ok(None);
        }
        let mut line = String::new();
        loop {
            if self.cancel_token.load(Ordering::Relaxed) {
                self.done = true;
                return Err(DatabaseError::Interrupted);
            }
            line.clear();
            let n = self.reader.read_line(&mut line).map_err(|e| {
                if self.cancel_token.load(Ordering::Relaxed) {
                    DatabaseError::Interrupted
                } else {
                    DatabaseError::Io(e)
                }
            })?;
            if n == 0 {
                self.done = true;
                return Ok(None);
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let frame = parse_json_cancellable(trimmed, Some(&self.cancel_token))?;
            match frame.get("type").and_then(JsonVal::as_str) {
                Some("rows") => {
                    let rows: Vec<Vec<JsonVal>> = frame
                        .get("rows")
                        .and_then(JsonVal::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|r| r.as_array().cloned().unwrap_or_default())
                                .collect()
                        })
                        .unwrap_or_default();
                    return Ok(Some(rows));
                }
                Some("done") => {
                    self.done = true;
                    return Ok(None);
                }
                Some("error") => {
                    self.done = true;
                    let code = frame
                        .get("code")
                        .and_then(JsonVal::as_str)
                        .unwrap_or("SERVER_ERROR");
                    let message = frame
                        .get("message")
                        .and_then(JsonVal::as_str)
                        .unwrap_or("Query failed");
                    if code == "CANCELLED" {
                        return Err(DatabaseError::Interrupted);
                    }
                    return Err(DatabaseError::QueryExecution(format!("{code}: {message}")));
                }
                _ => continue,
            }
        }
    }
}

/// Result of executing a single MQL statement against a remote TucoDB server.
pub enum RemoteOutcome {
    Query(RemoteRowStream),
    Update {
        summary_text: String,
        elapsed_ms: f64,
    },
    Explain {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StatementKind {
    Query,
    Execute,
    Explain { analyze: bool },
}

impl RemoteClient {
    pub fn new(
        url: &str,
        database: String,
        token: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Result<Self, String> {
        let trimmed = url.trim().trim_end_matches('/');
        let rest = if let Some(r) = trimmed.strip_prefix("http://") {
            r
        } else if trimmed.starts_with("https://") {
            return Err("HTTPS is not supported directly by the built-in CLI client; use http:// or a local TLS proxy".into());
        } else {
            return Err(format!(
                "Invalid --url '{url}': expected an http://host[:port] URL"
            ));
        };

        let (authority, base_path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], rest[idx..].trim_end_matches('/').to_string()),
            None => (rest, String::new()),
        };

        if authority.is_empty() {
            return Err(format!("Invalid --url '{url}': missing host"));
        }

        let (connect_addr, host_header) = if authority.starts_with('[') {
            let close = authority
                .find(']')
                .ok_or_else(|| format!("Invalid IPv6 address in --url '{url}'"))?;
            let after = &authority[close + 1..];
            if after.is_empty() {
                (format!("{authority}:80"), authority.to_string())
            } else if after.starts_with(':') {
                (authority.to_string(), authority.to_string())
            } else {
                return Err(format!("Invalid authority '{authority}' in --url '{url}'"));
            }
        } else if authority.contains(':') {
            (authority.to_string(), authority.to_string())
        } else {
            (format!("{authority}:80"), authority.to_string())
        };

        Ok(Self {
            host_header,
            connect_addr,
            base_path,
            database,
            token,
            timeout_ms,
        })
    }

    pub fn display_target(&self) -> String {
        format!(
            "http://{}{} (db={})",
            self.host_header, self.base_path, self.database
        )
    }

    /// Executes an MQL query (via incremental NDJSON streaming), update, or `EXPLAIN` statement
    /// over HTTP/1.1 with cooperative `Ctrl+C` cancellation.
    pub fn execute_statement(
        &self,
        mql: &str,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<RemoteOutcome, DatabaseError> {
        let kind = classify_statement(mql);
        match kind {
            StatementKind::Query => self.execute_streaming_query(mql, cancel_token),
            StatementKind::Explain { analyze } => {
                let mut json = format!(
                    r#"{{"mql":{},"analyze":{}"#,
                    json_escape(mql),
                    if analyze { "true" } else { "false" }
                );
                if let Some(ms) = self.timeout_ms {
                    let _ = write!(json, r#","timeout_ms":{ms}"#);
                }
                json.push('}');
                let path = format!("{}/v1/dbs/{}/explain", self.base_path, self.database);
                let parsed = self.post_json_buffered(&path, json.as_bytes(), &cancel_token)?;
                let text = parsed
                    .get("text")
                    .and_then(JsonVal::as_str)
                    .unwrap_or("")
                    .to_string();
                Ok(RemoteOutcome::Explain { text })
            }
            StatementKind::Execute => {
                let mut json = format!(r#"{{"mql":{}"#, json_escape(mql));
                if let Some(ms) = self.timeout_ms {
                    let _ = write!(json, r#","timeout_ms":{ms}"#);
                }
                json.push('}');
                let path = format!("{}/v1/dbs/{}/execute", self.base_path, self.database);
                let parsed = self.post_json_buffered(&path, json.as_bytes(), &cancel_token)?;
                let elapsed_ms = parsed
                    .get("elapsed_ms")
                    .and_then(JsonVal::as_f64)
                    .unwrap_or(0.0);
                let summary_text = format_mutation_summary(parsed.get("summary"));
                Ok(RemoteOutcome::Update {
                    summary_text,
                    elapsed_ms,
                })
            }
        }
    }

    fn execute_streaming_query(
        &self,
        mql: &str,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<RemoteOutcome, DatabaseError> {
        let mut json = format!(
            r#"{{"mql":{},"format":"plain","batch_size":256"#,
            json_escape(mql)
        );
        if let Some(ms) = self.timeout_ms {
            let _ = write!(json, r#","timeout_ms":{ms}"#);
        }
        json.push('}');

        let path = format!("{}/v1/dbs/{}/query/stream", self.base_path, self.database);
        let (status, body_reader) =
            self.open_post_stream(&path, json.as_bytes(), Arc::clone(&cancel_token))?;

        if !(200..300).contains(&status) {
            let raw = read_all_cancellable(body_reader, &cancel_token)?;
            return Err(parse_http_error(status, &raw, &cancel_token));
        }

        let mut reader = BufReader::with_capacity(16 * 1024, body_reader);
        let mut first_line = String::new();
        loop {
            if cancel_token.load(Ordering::Relaxed) {
                return Err(DatabaseError::Interrupted);
            }
            first_line.clear();
            let n = reader.read_line(&mut first_line).map_err(|e| {
                if cancel_token.load(Ordering::Relaxed) {
                    DatabaseError::Interrupted
                } else {
                    DatabaseError::Io(e)
                }
            })?;
            if n == 0 {
                return Ok(RemoteOutcome::Query(RemoteRowStream {
                    columns: Vec::new(),
                    reader,
                    cancel_token,
                    done: true,
                }));
            }
            let trimmed = first_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let frame = parse_json_cancellable(trimmed, Some(&cancel_token))?;
            match frame.get("type").and_then(JsonVal::as_str) {
                Some("meta") => {
                    let columns: Vec<String> = frame
                        .get("columns")
                        .and_then(JsonVal::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(JsonVal::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    return Ok(RemoteOutcome::Query(RemoteRowStream {
                        columns,
                        reader,
                        cancel_token,
                        done: false,
                    }));
                }
                Some("error") => {
                    let code = frame
                        .get("code")
                        .and_then(JsonVal::as_str)
                        .unwrap_or("SERVER_ERROR");
                    let message = frame
                        .get("message")
                        .and_then(JsonVal::as_str)
                        .unwrap_or("Query failed");
                    if code == "CANCELLED" {
                        return Err(DatabaseError::Interrupted);
                    }
                    return Err(DatabaseError::QueryExecution(format!("{code}: {message}")));
                }
                _ => continue,
            }
        }
    }

    fn post_json_buffered(
        &self,
        path: &str,
        body: &[u8],
        cancel_token: &Arc<AtomicBool>,
    ) -> Result<JsonVal, DatabaseError> {
        let (status, body_reader) = self.open_post_stream(path, body, Arc::clone(cancel_token))?;
        let raw = read_all_cancellable(body_reader, cancel_token)?;
        if !(200..300).contains(&status) {
            return Err(parse_http_error(status, &raw, cancel_token));
        }
        let body_str = std::str::from_utf8(&raw).map_err(|e| {
            DatabaseError::QueryExecution(format!("Server returned invalid UTF-8: {e}"))
        })?;
        parse_json_cancellable(body_str, Some(cancel_token))
    }

    fn open_post_stream(
        &self,
        path: &str,
        body: &[u8],
        cancel_token: Arc<AtomicBool>,
    ) -> Result<(u16, HttpBodyReader), DatabaseError> {
        if cancel_token.load(Ordering::Relaxed) {
            return Err(DatabaseError::Interrupted);
        }

        let addrs: Vec<_> = self
            .connect_addr
            .to_socket_addrs()
            .map_err(|e| {
                DatabaseError::QueryExecution(format!(
                    "Failed to resolve {}: {e}",
                    self.connect_addr
                ))
            })?
            .collect();
        let mut last_err = None;
        let mut connected = None;
        for addr in addrs {
            if cancel_token.load(Ordering::Relaxed) {
                return Err(DatabaseError::Interrupted);
            }
            match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
                Ok(s) => {
                    connected = Some(s);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let mut stream = connected.ok_or_else(|| {
            DatabaseError::QueryExecution(format!(
                "Failed to connect to {}: {}",
                self.connect_addr,
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "no addresses resolved".into())
            ))
        })?;

        let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let mut req = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json, application/x-ndjson\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.host_header,
            body.len()
        );
        if let Some(tok) = &self.token {
            let _ = write!(req, "Authorization: Bearer {tok}\r\n");
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes())?;
        stream.write_all(body)?;
        stream.flush()?;

        // Read HTTP response headers incrementally, polling `cancel_token` every 100ms.
        let mut header_buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            if cancel_token.load(Ordering::Relaxed) {
                return Err(DatabaseError::Interrupted);
            }
            if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if header_buf.len() > 64 * 1024 {
                return Err(DatabaseError::QueryExecution(
                    "HTTP response headers too large".into(),
                ));
            }
            match stream.read(&mut tmp) {
                Ok(0) => {
                    return Err(DatabaseError::QueryExecution(
                        "Server closed connection before sending HTTP headers".into(),
                    ));
                }
                Ok(n) => header_buf.extend_from_slice(&tmp[..n]),
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut
                        || e.kind() == io::ErrorKind::Interrupted =>
                {
                    continue;
                }
                Err(e) => return Err(DatabaseError::Io(e)),
            }
        };

        let header_str = std::str::from_utf8(&header_buf[..header_end]).map_err(|e| {
            DatabaseError::QueryExecution(format!("Malformed HTTP response headers: {e}"))
        })?;
        let mut lines = header_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| {
                DatabaseError::QueryExecution(format!(
                    "Malformed HTTP status line: '{status_line}'"
                ))
            })?;

        let mut is_chunked = false;
        let mut content_length: Option<usize> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim();
                let v = v.trim();
                if k.eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
                {
                    is_chunked = true;
                } else if k.eq_ignore_ascii_case("content-length") {
                    content_length = v.parse::<usize>().ok();
                }
            }
        }

        let leftover = header_buf[header_end + 4..].to_vec();
        let reader =
            HttpBodyReader::new(stream, leftover, is_chunked, content_length, cancel_token);
        Ok((status, reader))
    }
}

fn parse_http_error(status: u16, raw_body: &[u8], cancel_token: &AtomicBool) -> DatabaseError {
    let body_str = String::from_utf8_lossy(raw_body);
    if let Ok(parsed) = parse_json_cancellable(&body_str, Some(cancel_token)) {
        let code = parsed
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonVal::as_str)
            .unwrap_or("SERVER_ERROR");
        let message = parsed
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(JsonVal::as_str)
            .unwrap_or(body_str.as_ref());
        if code == "CANCELLED" {
            return DatabaseError::Interrupted;
        }
        return DatabaseError::QueryExecution(format!("HTTP {status} ({code}): {message}"));
    }
    DatabaseError::QueryExecution(format!("HTTP {status}: {}", body_str.trim()))
}

fn read_all_cancellable(
    mut reader: HttpBodyReader,
    cancel_token: &AtomicBool,
) -> Result<Vec<u8>, DatabaseError> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if cancel_token.load(Ordering::Relaxed) {
            return Err(DatabaseError::Interrupted);
        }
        match reader.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if cancel_token.load(Ordering::Relaxed) => {
                let _ = e;
                return Err(DatabaseError::Interrupted);
            }
            Err(e) => return Err(DatabaseError::Io(e)),
        }
    }
}

/// Incremental HTTP/1.1 body reader supporting both `Transfer-Encoding: chunked` and plain
/// `Content-Length` / close-delimited streams while polling `cancel_token` every 100ms.
struct HttpBodyReader {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
    mode: BodyMode,
    cancel_token: Arc<AtomicBool>,
}

enum BodyMode {
    Plain { remaining: Option<usize> },
    Chunked { chunk_remaining: usize, eof: bool },
}

impl HttpBodyReader {
    fn new(
        stream: TcpStream,
        leftover: Vec<u8>,
        is_chunked: bool,
        content_length: Option<usize>,
        cancel_token: Arc<AtomicBool>,
    ) -> Self {
        let mode = if is_chunked {
            BodyMode::Chunked {
                chunk_remaining: 0,
                eof: false,
            }
        } else {
            BodyMode::Plain {
                remaining: content_length,
            }
        };
        Self {
            stream,
            buf: leftover,
            pos: 0,
            mode,
            cancel_token,
        }
    }

    fn fill_more(&mut self) -> io::Result<usize> {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let mut tmp = [0u8; 8192];
        loop {
            if self.cancel_token.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "cancelled",
                ));
            }
            match self.stream.read(&mut tmp) {
                Ok(n) => {
                    self.buf.extend_from_slice(&tmp[..n]);
                    return Ok(n);
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut
                        || e.kind() == io::ErrorKind::Interrupted =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn read_crlf_line(&mut self) -> io::Result<Option<String>> {
        loop {
            if let Some(rel) = self.buf[self.pos..].windows(2).position(|w| w == b"\r\n") {
                let line = std::str::from_utf8(&self.buf[self.pos..self.pos + rel])
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                    .to_string();
                self.pos += rel + 2;
                return Ok(Some(line));
            }
            if self.fill_more()? == 0 {
                return Ok(None);
            }
        }
    }

    fn consume_exact(&mut self, mut count: usize) -> io::Result<()> {
        while count > 0 {
            let avail = self.buf.len() - self.pos;
            if avail == 0 {
                if self.fill_more()? == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated chunked body",
                    ));
                }
                continue;
            }
            let take = avail.min(count);
            self.pos += take;
            count -= take;
        }
        Ok(())
    }
}

impl Read for HttpBodyReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.cancel_token.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "cancelled",
            ));
        }
        if out.is_empty() {
            return Ok(0);
        }

        match self.mode {
            BodyMode::Plain { remaining } => {
                if remaining == Some(0) {
                    return Ok(0);
                }
                while self.pos == self.buf.len() {
                    if self.fill_more()? == 0 {
                        return Ok(0);
                    }
                }
                let avail = self.buf.len() - self.pos;
                let max_take = remaining.map_or(out.len(), |r| r.min(out.len()));
                let n = avail.min(max_take);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                if let BodyMode::Plain {
                    remaining: Some(ref mut rem),
                } = self.mode
                {
                    *rem -= n;
                }
                Ok(n)
            }
            BodyMode::Chunked {
                chunk_remaining,
                eof,
            } => {
                if eof {
                    return Ok(0);
                }
                let mut rem = chunk_remaining;
                if rem == 0 {
                    let Some(size_line) = self.read_crlf_line()? else {
                        self.mode = BodyMode::Chunked {
                            chunk_remaining: 0,
                            eof: true,
                        };
                        return Ok(0);
                    };
                    let size_hex = size_line.trim().split(';').next().unwrap_or("");
                    let size = usize::from_str_radix(size_hex, 16).map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid chunk size '{size_hex}'"),
                        )
                    })?;
                    if size == 0 {
                        self.mode = BodyMode::Chunked {
                            chunk_remaining: 0,
                            eof: true,
                        };
                        return Ok(0);
                    }
                    rem = size;
                }

                while self.pos == self.buf.len() {
                    if self.fill_more()? == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated chunked HTTP body",
                        ));
                    }
                }
                let avail = self.buf.len() - self.pos;
                let n = avail.min(rem).min(out.len());
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                rem -= n;
                if rem == 0 {
                    // Consume trailing "\r\n" after chunk payload.
                    self.consume_exact(2)?;
                }
                self.mode = BodyMode::Chunked {
                    chunk_remaining: rem,
                    eof: false,
                };
                Ok(n)
            }
        }
    }
}

fn format_mutation_summary(summary: Option<&JsonVal>) -> String {
    let get_u64 = |k: &str| -> u64 {
        summary
            .and_then(|s| s.get(k))
            .and_then(JsonVal::as_u64)
            .unwrap_or(0)
    };
    let mut out = format!(
        "nodes_created={}, nodes_deleted={}, edges_created={}, edges_deleted={}, labels_added={}, labels_removed={}, properties_set={}, properties_removed={}",
        get_u64("nodes_created"),
        get_u64("nodes_deleted"),
        get_u64("edges_created"),
        get_u64("edges_deleted"),
        get_u64("labels_added"),
        get_u64("labels_removed"),
        get_u64("properties_set"),
        get_u64("properties_removed"),
    );
    let idx_created = get_u64("indexes_created");
    let idx_dropped = get_u64("indexes_dropped");
    if idx_created > 0 || idx_dropped > 0 {
        let _ = write!(
            out,
            ", indexes_created={idx_created}, indexes_dropped={idx_dropped}"
        );
    }
    out
}

/// Formats a plain-mode JSON cell returned by `POST .../query/stream` for CLI Table or CSV output.
pub fn format_remote_cell(val: &JsonVal) -> String {
    match val {
        JsonVal::Null => "null".to_string(),
        JsonVal::Bool(b) => b.to_string(),
        JsonVal::Number(n) => n.clone(),
        JsonVal::String(s) => s.clone(),
        JsonVal::Array(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format_remote_cell(item));
            }
            out.push(']');
            out
        }
        JsonVal::Object(entries) => {
            let mut out = String::from("{");
            for (i, (k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push('"');
                out.push_str(k);
                out.push_str("\": ");
                out.push_str(&format_remote_cell(v));
            }
            out.push('}');
            out
        }
    }
}

/// Classifies an MQL statement into Explain, Execute (mutation/DDL), or Query (read-only) by
/// scanning top-level keywords outside string literals and comments.
fn classify_statement(mql: &str) -> StatementKind {
    let words = scan_top_level_keywords(mql);
    let Some(first) = words.first().map(String::as_str) else {
        return StatementKind::Query;
    };
    if first.eq_ignore_ascii_case("EXPLAIN") {
        let analyze = words
            .get(1)
            .is_some_and(|w| w.eq_ignore_ascii_case("ANALYZE"));
        return StatementKind::Explain { analyze };
    }
    if first.eq_ignore_ascii_case("INSERT")
        || first.eq_ignore_ascii_case("CREATE")
        || first.eq_ignore_ascii_case("DROP")
    {
        return StatementKind::Execute;
    }
    for w in &words {
        if w.eq_ignore_ascii_case("SET")
            || w.eq_ignore_ascii_case("REMOVE")
            || w.eq_ignore_ascii_case("DELETE")
            || w.eq_ignore_ascii_case("DETACH")
            || w.eq_ignore_ascii_case("INSERT")
            || w.eq_ignore_ascii_case("CREATE")
            || w.eq_ignore_ascii_case("DROP")
            || w.eq_ignore_ascii_case("REINDEX")
        {
            return StatementKind::Execute;
        }
    }
    StatementKind::Query
}

fn scan_top_level_keywords(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    let mut words = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if depth == 0 {
                    words.push(src[start..i].to_string());
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    words
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Minimal zero-dependency JSON DOM for parsing remote server responses in the CLI.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

impl JsonVal {
    pub fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            Self::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<JsonVal>> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) => n.parse().ok(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => n.parse().ok(),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
    steps: usize,
    cancel: Option<&'a AtomicBool>,
}

fn parse_json_cancellable(
    input: &str,
    cancel: Option<&AtomicBool>,
) -> Result<JsonVal, DatabaseError> {
    let mut p = JsonParser {
        src: input.as_bytes(),
        pos: 0,
        steps: 0,
        cancel,
    };
    let val = p.parse_value()?;
    p.skip_ws();
    if p.pos != p.src.len() {
        return Err(DatabaseError::QueryExecution(format!(
            "Invalid JSON response from server: trailing bytes at offset {}",
            p.pos
        )));
    }
    Ok(val)
}

impl<'a> JsonParser<'a> {
    fn check_cancel(&mut self) -> Result<(), DatabaseError> {
        self.steps = self.steps.wrapping_add(1);
        if (self.steps & 0x3FF) == 0 && self.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(DatabaseError::Interrupted);
        }
        Ok(())
    }

    fn err(&self, msg: impl Into<String>) -> DatabaseError {
        DatabaseError::QueryExecution(format!("Invalid JSON response from server: {}", msg.into()))
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.src.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonVal, DatabaseError> {
        self.check_cancel()?;
        match self.peek() {
            Some(b'n') => self.parse_literal(b"null", JsonVal::Null),
            Some(b't') => self.parse_literal(b"true", JsonVal::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", JsonVal::Bool(false)),
            Some(b'"') => self.parse_string().map(JsonVal::String),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(c) => Err(self.err(format!(
                "unexpected byte '{}' at offset {}",
                c as char, self.pos
            ))),
            None => Err(self.err("unexpected end of JSON input")),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, DatabaseError> {
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(self.err(format!("invalid literal at offset {}", self.pos)))
        }
    }

    fn parse_string(&mut self) -> Result<String, DatabaseError> {
        if self.src.get(self.pos) != Some(&b'"') {
            return Err(self.err(format!("expected '\"' at offset {}", self.pos)));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self
                        .src
                        .get(self.pos)
                        .ok_or_else(|| self.err("unterminated escape sequence"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if !self.src[self.pos..].starts_with(b"\\u") {
                                    return Err(self.err("unpaired high surrogate in JSON string"));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(self.err("invalid low surrogate in JSON string"));
                                }
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let ch = char::from_u32(cp)
                                    .ok_or_else(|| self.err("invalid Unicode scalar value"))?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(code as u32)
                                    .ok_or_else(|| self.err("invalid Unicode escape"))?;
                                out.push(ch);
                            }
                        }
                        other => {
                            return Err(self.err(format!("invalid escape '\\{}'", other as char)));
                        }
                    }
                }
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.src[start..])
                        .map_err(|_| self.err("invalid UTF-8 in JSON string"))?;
                    let ch = rest.chars().next().unwrap();
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(self.err("unterminated JSON string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, DatabaseError> {
        if self.pos + 4 > self.src.len() {
            return Err(self.err("truncated \\uXXXX escape"));
        }
        let s = std::str::from_utf8(&self.src[self.pos..self.pos + 4])
            .map_err(|_| self.err("invalid \\uXXXX escape"))?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| self.err(format!("invalid hex escape '\\u{s}'")))
    }

    fn parse_number(&mut self) -> Result<JsonVal, DatabaseError> {
        let start = self.pos;
        if self.src.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.src.len()
            && matches!(
                self.src[self.pos],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| self.err("invalid number"))?;
        Ok(JsonVal::Number(s.to_string()))
    }

    fn parse_array(&mut self) -> Result<JsonVal, DatabaseError> {
        self.pos += 1;
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(self.err(format!("expected ',' or ']' at offset {}", self.pos))),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonVal, DatabaseError> {
        self.pos += 1;
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return Err(self.err(format!("expected ':' at offset {}", self.pos)));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(entries));
                }
                _ => return Err(self.err(format!("expected ',' or '}}' at offset {}", self.pos))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statement_classification() {
        assert_eq!(
            classify_statement("MATCH (?p :Person) RETURN ?p.name"),
            StatementKind::Query
        );
        assert_eq!(
            classify_statement("  // comment\nEXPLAIN ANALYZE MATCH (?p) RETURN ?p"),
            StatementKind::Explain { analyze: true }
        );
        assert_eq!(
            classify_statement("EXPLAIN MATCH (?p) RETURN ?p"),
            StatementKind::Explain { analyze: false }
        );
        assert_eq!(
            classify_statement(r#"INSERT (N1 :Person {name: "Ada"})"#),
            StatementKind::Execute
        );
        assert_eq!(
            classify_statement(r#"MATCH (?p :Person {name: "SET"}) RETURN ?p"#),
            StatementKind::Query
        );
        assert_eq!(
            classify_statement(r#"MATCH (?p :Person) SET ?p.age = 31"#),
            StatementKind::Execute
        );
        assert_eq!(
            classify_statement(r#"CREATE BM25 INDEX "i" WITH { property: "bio" }"#),
            StatementKind::Execute
        );
    }

    #[test]
    fn json_parser_roundtrip() {
        let parsed = parse_json_cancellable(
            r#"{"columns":["?a","?b"],"rows":[["hi\n\"there\"",42,true,null,[1,2.5],{"k":"v"}]],"elapsed_ms":1.25}"#,
            None,
        )
        .unwrap();
        assert_eq!(
            parsed.get("columns").unwrap().as_array().unwrap()[0].as_str(),
            Some("?a")
        );
        let row = parsed.get("rows").unwrap().as_array().unwrap()[0]
            .as_array()
            .unwrap();
        assert_eq!(row[0].as_str(), Some("hi\n\"there\""));
        assert_eq!(row[1].as_u64(), Some(42));
        assert_eq!(row[2], JsonVal::Bool(true));
        assert_eq!(row[3], JsonVal::Null);
    }
}
