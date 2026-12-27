//! Places for the few cell writes whose body is over the normal limit (G6): the undo and redo of
//! a large extract send all of its values. One such body costs many times its size once parsed,
//! so each person has one at a time and a server takes [`MAX_AT_ONCE`].

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use uuid::Uuid;

/// Large writes this server reads and applies at once.
///
/// A made-up body of many small values takes about 1 GB while it is parsed and applied, and the
/// Helm chart gives the server 4 GiB for everything.
pub const MAX_AT_ONCE: usize = 2;

/// A large body must arrive within this: it holds a place while it does.
pub const READ_TIMEOUT: Duration = Duration::from_secs(120);

/// Why there is no place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPlace {
    /// The person's previous large write is not finished.
    Yours,
    /// The server has [`MAX_AT_ONCE`] going.
    Server,
}

/// The people whose large write is going on here.
#[derive(Debug, Clone, Default)]
pub struct LargeBodies(Arc<Mutex<HashSet<Uuid>>>);

impl LargeBodies {
    /// A place for `user`, free again when the last clone of the answer is dropped.
    pub fn take(&self, user: Uuid) -> Result<Arc<Place>, NoPlace> {
        let mut busy = self.0.lock().expect("large bodies lock");
        if busy.contains(&user) {
            return Err(NoPlace::Yours);
        }
        if busy.len() >= MAX_AT_ONCE {
            return Err(NoPlace::Server);
        }
        busy.insert(user);
        Ok(Arc::new(Place {
            all: self.clone(),
            user,
        }))
    }
}

/// See [`LargeBodies::take`].
#[derive(Debug)]
pub struct Place {
    all: LargeBodies,
    user: Uuid,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut busy = self.all.0.lock().expect("large bodies lock");
        busy.remove(&self.user);
    }
}
