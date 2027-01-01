use std::convert::Infallible;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use crate::{Database, GraphWorkspace, IpcBatchBuffer, IpcStreamWriter, Params, ValueResolver};
use axum::body::{Body, Bytes};
use serde_json::{Value as JsonValue, json};
use tokio::runtime::Handle;
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;

use super::codec::{OutputFormat, encode_resolved_value, format_csv_cell, write_csv_row};
use super::error::ApiError;

/// Stream wrapper that signals query cancellation immediately when dropped (e.g. client disconnect).
struct CancelOnDropStream<E = Infallible> {
    inner: ReceiverStream<Result<Bytes, E>>,
    cancel_token: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    timeout_handle: Option<tokio::task::JoinHandle<()>>,
}

impl<E> Drop for CancelOnDropStream<E> {
    fn drop(&mut self) {
        self.cancel_token.store(true, Ordering::Relaxed);
        self.cancel_notify.notify_waiters();
        if let Some(handle) = self.timeout_handle.take() {
            handle.abort();
        }
    }
}

impl<E> Stream for CancelOnDropStream<E> {
    type Item = Result<Bytes, E>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// Spawns an NDJSON streaming query driven entirely within a single `spawn_blocking` task.
///
/// Driving `RowStream` to completion/drop inside its owning blocking thread guarantees we uphold
/// TucoDB's `RwGate` invariant (an open `RowStream`'s `ThreadId` is never returned to Tokio's
/// blocking pool while still holding an `OwnedReadPermit`).
#[allow(clippy::too_many_arguments)]
pub fn spawn_ndjson_query_stream(
    db: Arc<Database>,
    mql: String,
    params: Params,
    format: OutputFormat,
    batch_size: usize,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let batch_size = batch_size.clamp(1, 4096);
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);

    let timed_out = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let timed_out_flag = Arc::clone(&timed_out);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            timed_out_flag.store(true, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_timed_out = Arc::clone(&timed_out);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        // Hold the concurrency semaphore permit until the stream and its read permit are dropped.
        let _concurrency_permit = permit;
        let started = Instant::now();

        // Sends a JSON line with cooperative cancellation so a stalled client can never keep
        // this worker (and its OwnedReadPermit) wedged past timeout or disconnect.
        let send_json = |value: JsonValue, allow_after_cancel: bool| -> bool {
            let mut line = match serde_json::to_vec(&value) {
                Ok(v) => v,
                Err(_) => return false,
            };
            line.push(b'\n');
            let bytes = Bytes::from(line);
            if allow_after_cancel {
                return rt.block_on(async {
                    tokio::time::timeout(Duration::from_millis(500), tx.send(Ok(bytes)))
                        .await
                        .is_ok_and(|r| r.is_ok())
                });
            }
            rt.block_on(async {
                if worker_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                tokio::select! {
                    biased;
                    _ = worker_notify.notified() => false,
                    res = tx.send(Ok(bytes)) => res.is_ok(),
                }
            })
        };

        let mut stream =
            match db.query_stream_with_cancel(&mql, &params, Arc::clone(&worker_cancel)) {
                Ok(s) => s,
                Err(err) => {
                    let api_err = ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                    let _ = send_json(
                        json!({
                            "type": "error",
                            "code": api_err.code,
                            "message": api_err.message,
                        }),
                        true,
                    );
                    timeout_abort.abort();
                    return;
                }
            };

        if !send_json(
            json!({
                "type": "meta",
                "columns": stream.columns(),
            }),
            false,
        ) {
            drop(stream);
            timeout_abort.abort();
            return;
        }

        let mut resolver = ValueResolver::new(db.catalog());
        let mut batch: Vec<Vec<JsonValue>> = Vec::with_capacity(batch_size);
        let mut total_rows: u64 = 0;

        loop {
            if worker_cancel.load(Ordering::Relaxed) {
                drop(stream);
                if worker_timed_out.load(Ordering::Relaxed) {
                    let _ = send_json(
                        json!({
                            "type": "error",
                            "code": "TIMEOUT",
                            "message": "Query timed out",
                        }),
                        true,
                    );
                }
                timeout_abort.abort();
                return;
            }
            match stream.next_row() {
                Ok(Some(row)) => {
                    let resolved = match resolver.resolve_vec(row.into_values()) {
                        Ok(vals) => vals,
                        Err(err) => {
                            drop(stream);
                            let api_err =
                                ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                            let _ = send_json(
                                json!({
                                    "type": "error",
                                    "code": api_err.code,
                                    "message": api_err.message,
                                }),
                                true,
                            );
                            timeout_abort.abort();
                            return;
                        }
                    };
                    let encoded: Vec<JsonValue> = resolved
                        .iter()
                        .map(|v| encode_resolved_value(v, format))
                        .collect();
                    batch.push(encoded);
                    total_rows += 1;

                    if batch.len() >= batch_size {
                        let chunk = std::mem::replace(&mut batch, Vec::with_capacity(batch_size));
                        if !send_json(json!({ "type": "rows", "rows": chunk }), false) {
                            drop(stream);
                            if worker_timed_out.load(Ordering::Relaxed) {
                                let _ = send_json(
                                    json!({
                                        "type": "error",
                                        "code": "TIMEOUT",
                                        "message": "Query timed out",
                                    }),
                                    true,
                                );
                            }
                            timeout_abort.abort();
                            return;
                        }
                    }
                }
                Ok(None) => {
                    if !batch.is_empty()
                        && !send_json(json!({ "type": "rows", "rows": batch }), false)
                    {
                        drop(stream);
                        timeout_abort.abort();
                        return;
                    }
                    // Drop the stream (releasing OwnedReadPermit) before emitting done.
                    drop(stream);
                    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let _ = send_json(
                        json!({
                            "type": "done",
                            "row_count": total_rows,
                            "elapsed_ms": elapsed_ms,
                        }),
                        true,
                    );
                    timeout_abort.abort();
                    return;
                }
                Err(err) => {
                    drop(stream);
                    let api_err = ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                    let _ = send_json(
                        json!({
                            "type": "error",
                            "code": api_err.code,
                            "message": api_err.message,
                        }),
                        true,
                    );
                    timeout_abort.abort();
                    return;
                }
            }
        }
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

/// Spawns a streaming RFC 4180 CSV query driven within a single `spawn_blocking` task.
#[allow(clippy::too_many_arguments)]
pub fn spawn_csv_query_stream(
    db: Arc<Database>,
    mql: String,
    params: Params,
    batch_size: usize,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let batch_size = batch_size.clamp(1, 4096);
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);

    let timed_out = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let timed_out_flag = Arc::clone(&timed_out);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            timed_out_flag.store(true, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        let _concurrency_permit = permit;

        let send_chunk = |text: String| -> bool {
            let bytes = Bytes::from(text);
            rt.block_on(async {
                if worker_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                tokio::select! {
                    biased;
                    _ = worker_notify.notified() => false,
                    res = tx.send(Ok(bytes)) => res.is_ok(),
                }
            })
        };

        let mut stream =
            match db.query_stream_with_cancel(&mql, &params, Arc::clone(&worker_cancel)) {
                Ok(s) => s,
                Err(_) => {
                    timeout_abort.abort();
                    return;
                }
            };

        let mut buf = String::with_capacity(16 * 1024);
        write_csv_row(&mut buf, stream.columns());

        let mut resolver = ValueResolver::new(db.catalog());
        let mut buffered_rows: usize = 0;

        loop {
            if worker_cancel.load(Ordering::Relaxed) {
                drop(stream);
                timeout_abort.abort();
                return;
            }
            match stream.next_row() {
                Ok(Some(row)) => {
                    let resolved = match resolver.resolve_vec(row.into_values()) {
                        Ok(vals) => vals,
                        Err(_) => {
                            drop(stream);
                            timeout_abort.abort();
                            return;
                        }
                    };
                    let cells: Vec<String> = resolved.iter().map(format_csv_cell).collect();
                    write_csv_row(&mut buf, &cells);
                    buffered_rows += 1;

                    if buffered_rows >= batch_size {
                        let chunk = std::mem::replace(&mut buf, String::with_capacity(16 * 1024));
                        buffered_rows = 0;
                        if !send_chunk(chunk) {
                            drop(stream);
                            timeout_abort.abort();
                            return;
                        }
                    }
                }
                Ok(None) => {
                    drop(stream);
                    if !buf.is_empty() {
                        let _ = send_chunk(buf);
                    }
                    timeout_abort.abort();
                    return;
                }
                Err(_) => {
                    drop(stream);
                    timeout_abort.abort();
                    return;
                }
            }
        }
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

/// Spawns a streaming TIPC (`application/vnd.tucodb.ipc`) columnar binary query driven within a
/// single `spawn_blocking` task.
///
/// Emits the 8-byte stream header + `Schema` frame immediately, followed by 8-byte aligned
/// `RecordBatch` frames as batches fill, and terminates with `EndOfStream` (or an in-stream
/// `Error` frame if execution fails or times out).
#[allow(clippy::too_many_arguments)]
pub fn spawn_ipc_query_stream(
    db: Arc<Database>,
    graph_name: String,
    mql: String,
    params: Params,
    batch_size: usize,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let batch_size = batch_size.clamp(1, 65_536);
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);

    let timed_out = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let timed_out_flag = Arc::clone(&timed_out);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            timed_out_flag.store(true, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_timed_out = Arc::clone(&timed_out);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        let _concurrency_permit = permit;
        let started = Instant::now();
        let mut ipc = IpcStreamWriter::new(Vec::with_capacity(16 * 1024));

        let send_chunk = |chunk: Vec<u8>, allow_after_cancel: bool| -> bool {
            if chunk.is_empty() {
                return true;
            }
            let bytes = Bytes::from(chunk);
            if allow_after_cancel {
                return rt.block_on(async {
                    tokio::time::timeout(Duration::from_millis(500), tx.send(Ok(bytes)))
                        .await
                        .is_ok_and(|r| r.is_ok())
                });
            }
            rt.block_on(async {
                if worker_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                tokio::select! {
                    biased;
                    _ = worker_notify.notified() => false,
                    res = tx.send(Ok(bytes)) => res.is_ok(),
                }
            })
        };

        let send_error = |ipc: &mut IpcStreamWriter<Vec<u8>>, code: &str, msg: &str| {
            ipc.get_mut().clear();
            if ipc.write_error(code, msg).is_ok() {
                let chunk = std::mem::take(ipc.get_mut());
                let _ = send_chunk(chunk, true);
            }
        };

        let mut stream =
            match db.query_stream_with_cancel(&mql, &params, Arc::clone(&worker_cancel)) {
                Ok(s) => s,
                Err(err) => {
                    let api_err = ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                    send_error(&mut ipc, api_err.code, &api_err.message);
                    timeout_abort.abort();
                    return;
                }
            };

        let num_cols = stream.columns().len();
        if let Err(err) = ipc.write_schema(stream.columns()) {
            drop(stream);
            let api_err = ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
            send_error(&mut ipc, api_err.code, &api_err.message);
            timeout_abort.abort();
            return;
        }
        let schema_chunk = std::mem::take(ipc.get_mut());
        if !send_chunk(schema_chunk, false) {
            drop(stream);
            timeout_abort.abort();
            return;
        }

        let mut resolver = ValueResolver::with_graph_name(db.catalog(), Arc::from(graph_name));
        let mut batch = IpcBatchBuffer::new(num_cols, batch_size);
        let mut total_rows: u64 = 0;

        loop {
            if worker_cancel.load(Ordering::Relaxed) {
                drop(stream);
                if worker_timed_out.load(Ordering::Relaxed) {
                    send_error(&mut ipc, "TIMEOUT", "Query timed out");
                }
                timeout_abort.abort();
                return;
            }
            match stream.next_row() {
                Ok(Some(row)) => {
                    if let Err(err) = batch.push_row(row.into_values(), &mut resolver) {
                        drop(stream);
                        let api_err =
                            ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                        send_error(&mut ipc, api_err.code, &api_err.message);
                        timeout_abort.abort();
                        return;
                    }
                    total_rows += 1;

                    if batch.num_rows() >= batch_size {
                        if let Err(err) = ipc.write_batch_buffer(&batch) {
                            drop(stream);
                            let api_err =
                                ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                            send_error(&mut ipc, api_err.code, &api_err.message);
                            timeout_abort.abort();
                            return;
                        }
                        batch.clear();
                        let chunk = std::mem::take(ipc.get_mut());
                        if !send_chunk(chunk, false) {
                            drop(stream);
                            if worker_timed_out.load(Ordering::Relaxed) {
                                send_error(&mut ipc, "TIMEOUT", "Query timed out");
                            }
                            timeout_abort.abort();
                            return;
                        }
                    }
                }
                Ok(None) => {
                    if !batch.is_empty() {
                        if let Err(err) = ipc.write_batch_buffer(&batch) {
                            drop(stream);
                            let api_err =
                                ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                            send_error(&mut ipc, api_err.code, &api_err.message);
                            timeout_abort.abort();
                            return;
                        }
                        batch.clear();
                        let chunk = std::mem::take(ipc.get_mut());
                        if !send_chunk(chunk, false) {
                            drop(stream);
                            timeout_abort.abort();
                            return;
                        }
                    }
                    // Release OwnedReadPermit before writing EndOfStream.
                    drop(stream);
                    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                    if ipc.write_eos(total_rows, elapsed_ms).is_ok() {
                        let chunk = std::mem::take(ipc.get_mut());
                        let _ = send_chunk(chunk, true);
                    }
                    timeout_abort.abort();
                    return;
                }
                Err(err) => {
                    drop(stream);
                    let api_err = ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                    send_error(&mut ipc, api_err.code, &api_err.message);
                    timeout_abort.abort();
                    return;
                }
            }
        }
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

/// Chunk size (64 KB) used for streaming `.qm` exports and raw `graph.db` snapshots.
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Synchronous [`Write`] adapter that streams buffered chunks into a bounded Tokio `mpsc` channel,
/// aborting immediately on client disconnect or timeout.
struct ChannelWriter {
    tx: mpsc::Sender<io::Result<Bytes>>,
    rt: Handle,
    cancel: Arc<AtomicBool>,
    notify: Arc<Notify>,
    buf: Vec<u8>,
}

impl ChannelWriter {
    fn new(
        tx: mpsc::Sender<io::Result<Bytes>>,
        rt: Handle,
        cancel: Arc<AtomicBool>,
        notify: Arc<Notify>,
    ) -> Self {
        Self {
            tx,
            rt,
            cancel,
            notify,
            buf: Vec::with_capacity(STREAM_CHUNK_BYTES),
        }
    }

    fn send_buf(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(STREAM_CHUNK_BYTES));
        let sent = self.rt.block_on(async {
            if self.cancel.load(Ordering::Relaxed) {
                return false;
            }
            tokio::select! {
                biased;
                _ = self.notify.notified() => false,
                res = self.tx.send(Ok(Bytes::from(chunk))) => res.is_ok(),
            }
        });
        if sent {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "export stream closed or cancelled",
            ))
        }
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "export stream cancelled",
            ));
        }
        self.buf.extend_from_slice(data);
        if self.buf.len() >= STREAM_CHUNK_BYTES {
            self.send_buf()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_buf()
    }
}

/// Ends a file download that could not finish with an error, which breaks the connection: a clean end
/// would make the client take a cut file for a whole one. Sent from a task of its own, so a client that
/// stopped reading holds no thread.
fn break_download(tx: mpsc::Sender<io::Result<Bytes>>, rt: &Handle) {
    rt.spawn(async move {
        let _ = tx
            .send(Err(io::Error::other("the download could not finish")))
            .await;
    });
}

/// Spawns a bounded-memory streaming `.qm` export driven inside a `spawn_blocking` task while
/// holding a shared read permit on `db`.
pub fn spawn_qm_export_stream(
    db: Arc<Database>,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(16);
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        let _concurrency_permit = permit;
        let mut writer = ChannelWriter::new(
            tx.clone(),
            rt.clone(),
            Arc::clone(&worker_cancel),
            worker_notify,
        );
        let done = db
            .export_qm_to_writer_with_cancel(&mut writer, worker_cancel)
            .is_ok()
            && writer.flush().is_ok();
        if !done {
            break_download(tx, &rt);
        }
        timeout_abort.abort();
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

/// Spawns a bounded-memory streaming raw `graph.db` snapshot download while holding a shared
/// read permit on `db`.
pub fn spawn_snapshot_stream(
    db: Arc<Database>,
    graph_db_path: PathBuf,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(16);
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        let _concurrency_permit = permit;
        if !db.config().read_only && db.flush().is_err() {
            break_download(tx, &rt);
            timeout_abort.abort();
            return;
        }

        // Whether the whole file was sent.
        let sent_all = db.with_read_lock(|| {
            let mut file = File::open(&graph_db_path)?;
            let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
            loop {
                if worker_cancel.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                let n = file.read(&mut buf)?;
                if n == 0 {
                    return Ok(true);
                }
                let chunk = Bytes::copy_from_slice(&buf[..n]);
                let sent = rt.block_on(async {
                    if worker_cancel.load(Ordering::Relaxed) {
                        return false;
                    }
                    tokio::select! {
                        biased;
                        _ = worker_notify.notified() => false,
                        res = tx.send(Ok(chunk)) => res.is_ok(),
                    }
                });
                if !sent {
                    return Ok(false);
                }
            }
        });
        if !matches!(sent_all, Ok(true)) {
            break_download(tx, &rt);
        }

        timeout_abort.abort();
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

/// Spawns an NDJSON streaming query against a multi-graph [`GraphWorkspace`].
#[allow(clippy::too_many_arguments)]
pub fn spawn_workspace_ndjson_stream(
    workspace: Arc<GraphWorkspace>,
    mql: String,
    params: Params,
    format: OutputFormat,
    batch_size: usize,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let batch_size = batch_size.clamp(1, 4096);
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    let timed_out = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let timed_out_flag = Arc::clone(&timed_out);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            timed_out_flag.store(true, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_timed_out = Arc::clone(&timed_out);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        let _concurrency_permit = permit;
        let started = Instant::now();

        let send_json = |value: JsonValue, allow_after_cancel: bool| -> bool {
            let mut line = match serde_json::to_vec(&value) {
                Ok(v) => v,
                Err(_) => return false,
            };
            line.push(b'\n');
            let bytes = Bytes::from(line);
            if allow_after_cancel {
                return rt.block_on(async {
                    tokio::time::timeout(Duration::from_millis(500), tx.send(Ok(bytes)))
                        .await
                        .is_ok_and(|r| r.is_ok())
                });
            }
            rt.block_on(async {
                if worker_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                tokio::select! {
                    biased;
                    _ = worker_notify.notified() => false,
                    res = tx.send(Ok(bytes)) => res.is_ok(),
                }
            })
        };

        let result =
            match workspace.query_with_params_and_cancel(&mql, &params, Arc::clone(&worker_cancel))
            {
                Ok(r) => r,
                Err(err) => {
                    let api_err = ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                    let _ = send_json(
                        json!({
                            "type": "error",
                            "code": api_err.code,
                            "message": api_err.message,
                        }),
                        true,
                    );
                    timeout_abort.abort();
                    return;
                }
            };

        if !send_json(
            json!({
                "type": "meta",
                "columns": result.columns(),
            }),
            false,
        ) {
            timeout_abort.abort();
            return;
        }

        let total_rows = result.len() as u64;
        let mut batch: Vec<Vec<JsonValue>> = Vec::with_capacity(batch_size);
        for row in result.into_rows() {
            batch.push(
                row.iter()
                    .map(|v| encode_resolved_value(v, format))
                    .collect(),
            );
            if batch.len() >= batch_size {
                let rows = std::mem::replace(&mut batch, Vec::with_capacity(batch_size));
                if !send_json(json!({ "type": "rows", "rows": rows }), false) {
                    timeout_abort.abort();
                    return;
                }
            }
        }
        if !batch.is_empty() && !send_json(json!({ "type": "rows", "rows": batch }), false) {
            timeout_abort.abort();
            return;
        }

        let _ = send_json(
            json!({
                "type": "done",
                "total_rows": total_rows,
                "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
            }),
            false,
        );
        timeout_abort.abort();
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

/// Spawns a CSV streaming query against a multi-graph [`GraphWorkspace`].
#[allow(clippy::too_many_arguments)]
pub fn spawn_workspace_csv_stream(
    workspace: Arc<GraphWorkspace>,
    mql: String,
    params: Params,
    batch_size: usize,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let batch_size = batch_size.clamp(1, 4096);
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    let timed_out = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let timed_out_flag = Arc::clone(&timed_out);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            timed_out_flag.store(true, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        let _concurrency_permit = permit;
        let send_bytes = |chunk: String| -> bool {
            let bytes = Bytes::from(chunk.into_bytes());
            rt.block_on(async {
                if worker_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                tokio::select! {
                    biased;
                    _ = worker_notify.notified() => false,
                    res = tx.send(Ok(bytes)) => res.is_ok(),
                }
            })
        };

        let Ok(result) =
            workspace.query_with_params_and_cancel(&mql, &params, Arc::clone(&worker_cancel))
        else {
            timeout_abort.abort();
            return;
        };

        let mut buf = String::new();
        write_csv_row(&mut buf, result.columns());
        for (i, row) in result.into_rows().into_iter().enumerate() {
            let cells: Vec<String> = row.iter().map(format_csv_cell).collect();
            write_csv_row(&mut buf, &cells);
            if (i + 1) % batch_size == 0 {
                let chunk = std::mem::take(&mut buf);
                if !send_bytes(chunk) {
                    timeout_abort.abort();
                    return;
                }
            }
        }
        if !buf.is_empty() {
            let _ = send_bytes(buf);
        }
        timeout_abort.abort();
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

/// Spawns a TIPC binary columnar stream against a multi-graph [`GraphWorkspace`].
#[allow(clippy::too_many_arguments)]
pub fn spawn_workspace_ipc_stream(
    workspace: Arc<GraphWorkspace>,
    mql: String,
    params: Params,
    batch_size: usize,
    timeout: Duration,
    cancel_token: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Body {
    let batch_size = batch_size.clamp(1, 65_536);
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    let timed_out = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());

    let timeout_handle = {
        let cancel = Arc::clone(&cancel_token);
        let timed_out_flag = Arc::clone(&timed_out);
        let notify = Arc::clone(&cancel_notify);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            timed_out_flag.store(true, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            notify.notify_waiters();
        })
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_timed_out = Arc::clone(&timed_out);
    let worker_notify = Arc::clone(&cancel_notify);
    let timeout_abort = timeout_handle.abort_handle();
    let rt = Handle::current();

    tokio::task::spawn_blocking(move || {
        let _concurrency_permit = permit;
        let send_bytes = |bytes: Vec<u8>, allow_after_cancel: bool| -> bool {
            let bytes = Bytes::from(bytes);
            if allow_after_cancel {
                return rt.block_on(async {
                    tokio::time::timeout(Duration::from_millis(500), tx.send(Ok(bytes)))
                        .await
                        .is_ok_and(|r| r.is_ok())
                });
            }
            rt.block_on(async {
                if worker_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                tokio::select! {
                    biased;
                    _ = worker_notify.notified() => false,
                    res = tx.send(Ok(bytes)) => res.is_ok(),
                }
            })
        };

        match workspace.query_ipc_with_params_and_cancel(
            &mql,
            &params,
            batch_size,
            Arc::clone(&worker_cancel),
        ) {
            Ok(bytes) => {
                let _ = send_bytes(bytes, false);
            }
            Err(err) => {
                let api_err = ApiError::from_db(err, worker_timed_out.load(Ordering::Relaxed));
                let mut err_buf = Vec::new();
                let mut w = IpcStreamWriter::new(&mut err_buf);
                let _ = w.write_error(api_err.code, &api_err.message);
                let _ = send_bytes(err_buf, true);
            }
        }
        timeout_abort.abort();
    });

    let stream = CancelOnDropStream {
        inner: ReceiverStream::new(rx),
        cancel_token,
        cancel_notify,
        timeout_handle: Some(timeout_handle),
    };
    Body::from_stream(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_stream::StreamExt;

    /// The downloaded bytes, or the error that cut it.
    async fn read(body: Body) -> Result<usize, axum::Error> {
        let mut stream = body.into_data_stream();
        let mut total = 0;
        while let Some(chunk) = stream.next().await {
            total += chunk?.len();
        }
        Ok(total)
    }

    /// A download that runs out of time must not look like a whole file.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cut_download_ends_with_an_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("g.db");
        let db = Arc::new(Database::create(&path).unwrap());
        db.execute("INSERT (a :Person {name: \"Ada\"})").unwrap();
        let permits = Arc::new(tokio::sync::Semaphore::new(4));
        let whole = Duration::from_secs(60);

        for cut in [false, true] {
            // Cancelled from the start: as when the time is over.
            let cancel = || Arc::new(AtomicBool::new(cut));
            let permit = || Arc::clone(&permits).try_acquire_owned().unwrap();
            let qm = spawn_qm_export_stream(Arc::clone(&db), whole, cancel(), permit());
            let file =
                spawn_snapshot_stream(Arc::clone(&db), path.clone(), whole, cancel(), permit());
            let (qm, file) = (read(qm).await, read(file).await);
            if cut {
                assert!(qm.is_err() && file.is_err());
            } else {
                assert!(qm.unwrap() > 0);
                assert_eq!(
                    file.unwrap() as u64,
                    std::fs::metadata(&path).unwrap().len()
                );
            }
        }
    }
}
