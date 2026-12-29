//! One write of a workbook at a time on this replica, from reading its head to the commit
//! (plan C5). Writers on other replicas are caught by the revision check under the row lock.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::{Mutex as Lane, OwnedMutexGuard};
use uuid::Uuid;

/// The write lanes, by workbook. A lane is free as soon as its guard is dropped, also when the
/// request that held it was cancelled.
#[derive(Clone, Default)]
pub struct Lanes(Arc<Mutex<HashMap<Uuid, Weak<Lane<()>>>>>);

impl Lanes {
    /// Waits, in the order of arrival, for the lane of `workbook`.
    pub async fn enter(&self, workbook: Uuid) -> OwnedMutexGuard<()> {
        self.lane(workbook).lock_owned().await
    }

    fn lane(&self, workbook: Uuid) -> Arc<Lane<()>> {
        // Poisoned only by a panic between two map calls, which leaves the map as it was.
        let mut lanes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lane) = lanes.get(&workbook).and_then(Weak::upgrade) {
            return lane;
        }
        lanes.retain(|_, l| l.strong_count() > 0);
        let lane = Arc::new(Lane::new(()));
        lanes.insert(workbook, Arc::downgrade(&lane));
        lane
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_lane_whose_holder_was_cancelled_is_free_at_once() {
        let lanes = Lanes::default();
        let wb = Uuid::new_v4();
        let held = lanes.clone();
        let holder = tokio::spawn(async move {
            let _lane = held.enter(wb).await;
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        let waits = tokio::time::timeout(Duration::from_millis(20), lanes.enter(wb)).await;
        assert!(waits.is_err(), "held");
        // Another workbook is not held up.
        drop(lanes.enter(Uuid::new_v4()).await);
        holder.abort();
        tokio::time::timeout(Duration::from_secs(1), lanes.enter(wb))
            .await
            .expect("free");
        // Lanes nobody holds are dropped when the next one is made.
        drop(lanes.enter(Uuid::new_v4()).await);
        assert_eq!(lanes.0.lock().unwrap().len(), 1);
    }
}
