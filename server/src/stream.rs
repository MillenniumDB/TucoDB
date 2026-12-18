use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use hupaludb::{Database, Params, ValueResolver};
use serde_json::{Value as JsonValue, json};
use tokio::runtime::Handle;
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;

use crate::codec::{OutputFormat, encode_resolved_value};
use crate::error::ApiError;

/// Stream wrapper that signals query cancellation immediately when dropped (e.g. client disconnect).
struct CancelOnDropStream {
    inner: ReceiverStream<Result<Bytes, Infallible>>,
    cancel_token: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    timeout_handle: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for CancelOnDropStream {
    fn drop(&mut self) {
        self.cancel_token.store(true, Ordering::Relaxed);
        self.cancel_notify.notify_waiters();
        if let Some(handle) = self.timeout_handle.take() {
            handle.abort();
        }
    }
}

impl Stream for CancelOnDropStream {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// Spawns an NDJSON streaming query driven entirely within a single `spawn_blocking` task.
///
/// Driving `RowStream` to completion/drop inside its owning blocking thread guarantees we uphold
/// HupaluDB's `RwGate` invariant (an open `RowStream`'s `ThreadId` is never returned to Tokio's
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

        let mut stream = match db.query_stream_with_cancel(&mql, &params, Arc::clone(&worker_cancel))
        {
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
                            let api_err = ApiError::from_db(
                                err,
                                worker_timed_out.load(Ordering::Relaxed),
                            );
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
