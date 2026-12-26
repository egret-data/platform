//! Turns to read a file (G7b). Reading one takes hundreds of megabytes, so a server reads only a
//! few at once, and one person must not be able to keep the others out.
//!
//! - One person reads one file at a time, in whatever workspace.
//! - A free place goes to the oldest waiter of a workspace that is reading nothing, then to the
//!   oldest waiter. So a workspace may use every place while nobody else asks, and another
//!   workspace gets the first one that comes back.
//!
//! There is no fixed limit per workspace: with two places it would be one, and then one person's
//! long file would refuse all their colleagues.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;
use uuid::Uuid;

/// Who asks for a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reader {
    pub workspace: Uuid,
    pub user: Uuid,
}

#[derive(Default)]
struct State {
    reading: Vec<Reader>,
    waiting: VecDeque<(Reader, oneshot::Sender<Turn>)>,
}

/// The places of one server; clones share them.
#[derive(Clone)]
pub struct ReadTurns {
    places: usize,
    state: Arc<Mutex<State>>,
}

/// A place to read one file, given back on drop.
pub struct Turn {
    /// `None`: never handed over, so there is nothing to give back.
    turns: Option<ReadTurns>,
    reader: Reader,
}

impl ReadTurns {
    pub fn new(places: usize) -> Self {
        Self {
            places,
            state: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Files being read now.
    pub fn reading(&self) -> usize {
        self.lock().reading.len()
    }

    /// A turn for `reader` within `wait`, or `None`. Dropping the future gives up the place in
    /// the queue, or the turn if it was just given.
    pub async fn take(&self, reader: Reader, wait: Duration) -> Option<Turn> {
        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.lock();
            st.waiting.push_back((reader, tx));
            self.give(&mut st);
        }
        tokio::time::timeout(wait, rx).await.ok()?.ok()
    }

    /// Hand the free places to those waiting.
    fn give(&self, st: &mut State) {
        st.waiting.retain(|(_, tx)| !tx.is_closed());
        while st.reading.len() < self.places {
            let State { reading, waiting } = &mut *st;
            let may = |r: &Reader| reading.iter().all(|x| x.user != r.user);
            let idle = |r: &Reader| reading.iter().all(|x| x.workspace != r.workspace);
            let next = waiting
                .iter()
                .position(|(r, _)| may(r) && idle(r))
                .or_else(|| waiting.iter().position(|(r, _)| may(r)));
            let Some((reader, tx)) = next.and_then(|i| waiting.remove(i)) else {
                break;
            };
            let turn = Turn {
                turns: Some(self.clone()),
                reader,
            };
            match tx.send(turn) {
                Ok(()) => reading.push(reader),
                // Left between the check above and now. Not counted, and dropping it as it is
                // would lock the state again.
                Err(mut turn) => turn.turns = None,
            }
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let Some(turns) = self.turns.take() else {
            return;
        };
        let mut st = turns.lock();
        if let Some(i) = st.reading.iter().position(|r| *r == self.reader) {
            st.reading.swap_remove(i);
        }
        turns.give(&mut st);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Duration = Duration::from_millis(20);
    const LONG: Duration = Duration::from_secs(30);

    fn reader(workspace: u128, user: u128) -> Reader {
        Reader {
            workspace: Uuid::from_u128(workspace),
            user: Uuid::from_u128(user),
        }
    }

    /// Start waiting for a turn; it is in the queue when this returns.
    async fn queue(t: &ReadTurns, r: Reader) -> tokio::task::JoinHandle<Option<Turn>> {
        let turns = t.clone();
        let h = tokio::spawn(async move { turns.take(r, LONG).await });
        for _ in 0..100 {
            if t.lock().waiting.iter().any(|(w, _)| *w == r) {
                return h;
            }
            tokio::task::yield_now().await;
        }
        panic!("{r:?} is not in the queue")
    }

    #[tokio::test]
    async fn one_person_has_one_turn_in_any_workspace() {
        let t = ReadTurns::new(2);
        let first = t.take(reader(1, 1), NOW).await.expect("free");
        assert!(t.take(reader(1, 1), NOW).await.is_none());
        assert!(t.take(reader(2, 1), NOW).await.is_none());
        let other = t.take(reader(1, 2), NOW).await;
        assert!(other.is_some(), "a colleague is not kept out");
        drop(first);
        assert!(t.take(reader(2, 1), NOW).await.is_some());
    }

    #[tokio::test]
    async fn a_place_that_comes_back_goes_to_a_workspace_that_reads_nothing() {
        let t = ReadTurns::new(2);
        let a = t.take(reader(1, 1), NOW).await.expect("free");
        let _b = t.take(reader(1, 2), NOW).await.expect("free");
        let colleague = queue(&t, reader(1, 3)).await;
        let outsider = queue(&t, reader(2, 4)).await;
        drop(a);
        let got = outsider.await.unwrap();
        assert!(got.is_some(), "asked later, but its workspace had no turn");
        assert!(!colleague.is_finished());
        drop(got);
        assert!(colleague.await.unwrap().is_some());
    }

    #[tokio::test]
    async fn those_who_gave_up_take_no_place() {
        let t = ReadTurns::new(1);
        let held = t.take(reader(1, 1), NOW).await.expect("free");
        assert!(t.take(reader(1, 2), NOW).await.is_none(), "timed out");
        let dropped = queue(&t, reader(1, 3)).await;
        assert_eq!(t.lock().waiting.len(), 1, "the one who timed out left");
        dropped.abort();
        assert!(dropped.await.is_err());
        drop(held);
        assert_eq!(t.reading(), 0);
        assert!(t.take(reader(1, 1), NOW).await.is_some());
        assert_eq!(t.reading(), 0);
        assert!(t.lock().waiting.is_empty());
    }

    /// Given, but the request ended before it looked: the turn comes back by itself.
    #[tokio::test]
    async fn a_turn_nobody_picks_up_is_given_back() {
        let t = ReadTurns::new(1);
        let held = t.take(reader(1, 1), NOW).await.expect("free");
        let mut waits = Box::pin(t.take(reader(1, 2), LONG));
        assert!(futures_util::poll!(waits.as_mut()).is_pending());
        drop(held);
        assert_eq!(t.reading(), 1, "given to the one who waits");
        drop(waits);
        assert_eq!(t.reading(), 0);
    }
}
