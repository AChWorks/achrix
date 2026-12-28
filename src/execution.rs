// SPDX-License-Identifier: MPL-2.0
//! Shared capacity for CPU and memory intensive management work. Waiting
//! suspends the request; it does not occupy a blocking thread or a DB lease.
use std::{io::Write, sync::LazyLock, time::Instant};
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;

// Lock contention must never park a blocking worker needed by the holder.
// A cancelled future drops its open file instead of leaving a waiting task.
pub(crate) async fn wait_for_lock(
    mut attempt: impl FnMut() -> std::result::Result<(), std::fs::TryLockError>,
) -> laravel::Result<()> {
    use laravel::time::ToSpan;
    loop {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => laravel::task::sleep(25.milliseconds()).await,
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

static CAPACITY: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(std::thread::available_parallelism().map_or(1, usize::from)));

pub(crate) struct Work {
    _slot: SemaphorePermit<'static>,
    site: Uuid,
    operation: &'static str,
    queued: Instant,
    started: Instant,
}

pub(crate) async fn acquire(site: Uuid, operation: &'static str) -> Work {
    enter(&CAPACITY, site, operation).await
}

async fn enter(capacity: &'static Semaphore, site: Uuid, operation: &'static str) -> Work {
    let queued = Instant::now();
    let slot = capacity
        .acquire()
        .await
        .expect("private semaphore is never closed");
    Work {
        _slot: slot,
        site,
        operation,
        queued,
        started: Instant::now(),
    }
}

impl Work {
    // Keep the slot inside the native blocking task if its caller goes away.
    pub(crate) async fn run<T: Send + 'static>(
        self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> laravel::Result<T> {
        Ok(laravel::task::spawn_blocking(move || {
            let _work = self;
            job()
        })
        .await?)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        // Report lifetime even on errors or cancellation. This is not an
        // operation receipt and wall time is not CPU consumption.
        let _ = writeln!(
            std::io::stderr().lock(),
            "Shared work site={} operation={} wait_us={} held_us={}",
            self.site,
            self.operation,
            self.started.duration_since(self.queued).as_micros(),
            self.started.elapsed().as_micros()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::sync::oneshot;

    #[laravel::test]
    async fn detached_blocking_work_retains_capacity() {
        let app = laravel::Application::configure().create();
        app.scope(async || {
            static ONE: Semaphore = Semaphore::const_new(1);
            let (started, ready) = oneshot::channel();
            let (finish, done) = oneshot::channel();
            let caller = laravel::task::spawn(async move {
                enter(&ONE, Uuid::from_u128(1), "test")
                    .await
                    .run(move || {
                        started.send(()).unwrap();
                        done.blocking_recv().unwrap();
                    })
                    .await
                    .unwrap();
            });
            ready.await.unwrap();
            caller.abort();
            assert!(caller.await.unwrap_err().is_cancelled());
            assert!(ONE.try_acquire().is_err());
            finish.send(()).unwrap();
            let sibling = enter(&ONE, Uuid::from_u128(2), "test").await;
            drop(sibling);
            assert_eq!(ONE.available_permits(), 1);
        })
        .await;
    }
}
