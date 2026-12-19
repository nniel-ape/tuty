//! Serialize each view's Git commands off the UI thread. Dropping a GPUI
//! request closes its reply channel, cancelling both running and queued reads.
use anyhow::{Context, Result};
use std::pin::Pin;
use tokio::sync::{mpsc, oneshot};

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Clone)]
pub(super) struct Worker(mpsc::Sender<Job>);

impl Worker {
    pub fn start() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (send, mut jobs) = mpsc::channel::<Job>(1);
        std::thread::Builder::new()
            .name("tuty-git".into())
            .spawn(move || {
                runtime.block_on(async move {
                    while let Some(job) = jobs.recv().await {
                        job.await;
                    }
                });
            })?;
        Ok(Self(send))
    }

    /// Accepted writes finish independently of the caller's reply channel.
    pub fn submit(&self, work: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        self.0
            .try_send(Box::pin(work))
            .ok()
            .context("Git worker unavailable")
    }

    pub async fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let (mut reply, result) = oneshot::channel();
        let job = Box::pin(async move {
            tokio::select! {
                biased;
                _ = reply.closed() => {}
                value = work => { let _ = reply.send(value); }
            }
        });
        self.0.send(job).await.ok().context("Git worker stopped")?;
        result.await.context("Git worker stopped")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::pending, time::Duration};

    #[tokio::test]
    async fn cancellation_releases_a_stalled_read_for_the_next_selection() {
        let worker = Worker::start().unwrap();
        let (began, started) = oneshot::channel();
        let first = tokio::spawn({
            let worker = worker.clone();
            async move {
                worker
                    .run(async move {
                        let _ = began.send(());
                        pending::<Result<()>>().await
                    })
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(3), started)
            .await
            .unwrap()
            .unwrap();
        first.abort();
        let second = tokio::time::timeout(Duration::from_secs(3), worker.run(async { Ok(2) }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second, 2);
    }
}
