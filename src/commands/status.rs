//! A deferred answer that shows what a slow fetch is doing, so it does not look stuck.

use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, interval_at};

use crate::sockseek::FetchStatus;
use crate::ui::Responder;

/// Fetches that end sooner show no status
const STATUS_DELAY: Duration = Duration::from_secs(1);
/// Discord limits how often a message can be edited
const STATUS_INTERVAL: Duration = Duration::from_secs(2);

/// Runs `work`, showing its status (from `updates`) in the answer while it runs
pub async fn with_status<T>(
    responder: &Responder<'_>,
    title: &str,
    mut updates: watch::Receiver<FetchStatus>,
    work: impl Future<Output = T>,
) -> T {
    let mut work = std::pin::pin!(work);
    let mut ticks = interval_at(Instant::now() + STATUS_DELAY, STATUS_INTERVAL);
    updates.mark_changed();
    loop {
        tokio::select! {
            biased;
            output = &mut work => return output,
            _ = ticks.tick() => show_change(responder, title, &mut updates).await,
        }
    }
}

async fn show_change(responder: &Responder<'_>, title: &str, updates: &mut watch::Receiver<FetchStatus>) {
    if updates.has_changed().unwrap_or(false) {
        let status = updates.borrow_and_update().describe();
        responder.show_status(title, &status).await;
    }
}
