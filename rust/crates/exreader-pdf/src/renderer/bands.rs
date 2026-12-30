// SPDX-License-Identifier: MIT
//! Synchronous workers for independent bands of a large image.
//! Callers charge the operation and partition its storage before dispatch.

use exreader_core::error::Result;
use std::thread;

pub(super) fn workers(limit: usize) -> usize {
    if limit < 2
        || !cfg!(any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos"
        ))
    {
        return 1;
    }
    limit
        .min(4)
        .min(thread::available_parallelism().map_or(1, usize::from))
}

/// The calling thread owns the first band. If a worker cannot start,
/// its band remains in the queue and runs on this thread after joining.
pub(super) fn draw<T: Send>(
    first: T,
    others: Vec<T>,
    paint: impl Fn(T) -> Result<()> + Sync,
) -> Result<()> {
    if others.is_empty() {
        return paint(first);
    }
    let mut pending: Vec<_> = others.into_iter().map(Some).collect();
    thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::with_capacity(pending.len());
        for slot in &mut pending {
            if let Ok(worker) = thread::Builder::new()
                .spawn_scoped(scope, || paint(slot.take().expect("one painter per band")))
            {
                handles.push(worker);
            }
        }
        paint(first)?;
        for worker in handles {
            match worker.join() {
                Ok(result) => result?,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    })?;
    for band in pending.into_iter().flatten() {
        paint(band)?;
    }
    Ok(())
}
