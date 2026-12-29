//! Turns to read a file (G7b). Reading one takes hundreds of megabytes, so a server reads only a
//! few at once, and one person must not be able to keep the others out.
//!
//! - One person reads one file at a time, in whatever workspace.
//! - A free place goes to the person waiting who was served longest ago (a person never served
//!   first), and of one person's queued requests to their oldest. A workspace that is reading
//!   nothing still comes before one that is reading, so another workspace gets the first place
//!   that comes back.
//!
//! There is no fixed limit per workspace: with two places it would be one, and then one person's
//! long file would refuse all their colleagues.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;
use uuid::Uuid;

/// How many people the "last served" record keeps. Once full, the person served longest ago is
/// forgotten, which treats them as never served: the fairer way to err.
const SERVED_MEMORY: usize = 1024;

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
    last_served: HashMap<Uuid, u64>,
    next_seq: u64,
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
            let Some(i) = self.next(st, true).or_else(|| self.next(st, false)) else {
                break;
            };
            let (reader, tx) = st.waiting.remove(i).expect("index from waiting");
            let turn = Turn {
                turns: Some(self.clone()),
                reader,
            };
            match tx.send(turn) {
                Ok(()) => {
                    st.reading.push(reader);
                    st.next_seq += 1;
                    let seq = st.next_seq;
                    st.last_served.insert(reader.user, seq);
                    if st.last_served.len() > SERVED_MEMORY {
                        if let Some(oldest) = st
                            .last_served
                            .iter()
                            .min_by_key(|(_, seq)| **seq)
                            .map(|(user, _)| *user)
                        {
                            st.last_served.remove(&oldest);
                        }
                    }
                }
                // Left between the check above and now. Not counted, and dropping it as it is
                // would lock the state again.
                Err(mut turn) => turn.turns = None,
            }
        }
    }

    /// The waiting request to serve next: of those a place allows, the person served longest ago
    /// (a person never served first), and within one person's queue their oldest request.
    fn next(&self, st: &State, idle_only: bool) -> Option<usize> {
        let State {
            reading,
            waiting,
            last_served,
            ..
        } = st;
        waiting
            .iter()
            .enumerate()
            .filter(|(_, (r, _))| {
                reading.iter().all(|x| x.user != r.user)
                    && (!idle_only || reading.iter().all(|x| x.workspace != r.workspace))
            })
            .min_by_key(|(i, (r, _))| (last_served.get(&r.user).copied().unwrap_or(0), *i))
            .map(|(i, _)| i)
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
        let before = t.lock().waiting.iter().filter(|(w, _)| *w == r).count();
        let h = tokio::spawn(async move { turns.take(r, LONG).await });
        for _ in 0..100 {
            if h.is_finished() || t.lock().waiting.iter().filter(|(w, _)| *w == r).count() > before
            {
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

    /// Let queued tasks run until `h` has its turn, or a bounded time without sleeping.
    async fn ready(h: &tokio::task::JoinHandle<Option<Turn>>) -> bool {
        for _ in 0..100 {
            if h.is_finished() {
                return true;
            }
            tokio::task::yield_now().await;
        }
        false
    }

    #[tokio::test]
    async fn two_queues_of_twelve_do_not_hold_back_a_third_person() {
        let t = ReadTurns::new(2);
        let held_a = t.take(reader(1, 1), NOW).await.expect("free");
        let held_b = t.take(reader(1, 2), NOW).await.expect("free");
        let mut a = Vec::new();
        for _ in 0..12 {
            a.push(queue(&t, reader(1, 1)).await);
        }
        let mut b = Vec::new();
        for _ in 0..12 {
            b.push(queue(&t, reader(1, 2)).await);
        }
        let third = queue(&t, reader(1, 3)).await;
        drop(held_a);
        assert!(
            ready(&third).await,
            "the person never served gets the next free turn"
        );
        assert!(third.await.unwrap().is_some());
        assert!(!a.iter().any(|h| h.is_finished()));
        assert!(!b.iter().any(|h| h.is_finished()));
        drop(held_b);
    }

    #[tokio::test]
    async fn a_person_never_served_goes_before_one_who_was() {
        let t = ReadTurns::new(1);
        let held = t.take(reader(1, 1), NOW).await.expect("free");
        let again = queue(&t, reader(1, 1)).await;
        let new = queue(&t, reader(1, 2)).await;
        drop(held);
        assert!(ready(&new).await, "the person never served goes first");
        assert!(new.await.unwrap().is_some());
        assert!(!again.is_finished(), "the one just served waits");
    }

    #[tokio::test]
    async fn one_persons_oldest_request_goes_before_their_newer_one() {
        let t = ReadTurns::new(1);
        let held = t.take(reader(1, 1), NOW).await.expect("free");
        let older = queue(&t, reader(2, 1)).await;
        let newer = queue(&t, reader(3, 1)).await;
        drop(held);
        assert!(ready(&older).await, "the oldest request goes first");
        let got = older.await.unwrap().expect("granted");
        assert_eq!(got.reader.workspace, Uuid::from_u128(2));
        assert!(!newer.is_finished());
    }

    #[tokio::test]
    async fn nobody_starves_over_a_long_run() {
        let t = ReadTurns::new(1);
        let held = t.take(reader(1, 1), NOW).await.expect("free");
        let mut waiting = Vec::new();
        for _ in 0..12 {
            waiting.push((1u128, queue(&t, reader(1, 1)).await));
        }
        waiting.push((2, queue(&t, reader(1, 2)).await));
        waiting.push((3, queue(&t, reader(1, 3)).await));
        let mut counts = [1usize, 0, 0];
        let mut turn = Some(held);
        for _ in 0..24 {
            drop(turn.take());
            let i = loop {
                if let Some(i) = waiting.iter().position(|(_, h)| h.is_finished()) {
                    break i;
                }
                tokio::task::yield_now().await;
            };
            let (user, handle) = waiting.remove(i);
            let got = handle.await.unwrap().expect("granted");
            counts[user as usize - 1] += 1;
            drop(got);
            waiting.push((user, queue(&t, reader(1, user)).await));
            turn = None;
        }
        drop(waiting);
        let (min, max) = (*counts.iter().min().unwrap(), *counts.iter().max().unwrap());
        assert!(max - min <= 1, "{counts:?}");
        assert!(min >= 8, "{counts:?}");
    }

    #[tokio::test]
    async fn a_cancelled_or_timed_out_request_leaves_no_trace() {
        let t = ReadTurns::new(1);
        let held = t.take(reader(1, 1), NOW).await.expect("free");
        assert!(t.take(reader(1, 2), NOW).await.is_none(), "timed out");
        let cancelled = queue(&t, reader(1, 3)).await;
        cancelled.abort();
        assert!(cancelled.await.is_err());
        let next = queue(&t, reader(1, 4)).await;
        drop(held);
        assert!(ready(&next).await, "the next person gets the turn");
        let got = next.await.unwrap();
        assert!(got.is_some());
        let st = t.lock();
        assert_eq!(st.reading.len(), 1);
        assert!(
            st.waiting.is_empty(),
            "a giver-up leaves no queue entry: {:?}",
            st.waiting.len()
        );
        assert!(!st.last_served.contains_key(&Uuid::from_u128(2)));
        assert!(!st.last_served.contains_key(&Uuid::from_u128(3)));
    }

    #[tokio::test]
    async fn the_last_served_record_is_bounded() {
        let t = ReadTurns::new(1);
        for user in 1..=(SERVED_MEMORY as u128 + 32) {
            let turn = t.take(reader(1, user), NOW).await.expect("free");
            drop(turn);
        }
        assert_eq!(t.lock().last_served.len(), SERVED_MEMORY);
    }
}
