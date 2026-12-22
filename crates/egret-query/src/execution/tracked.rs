//! [`TrackedQueryPort`] over the engine connectors: run a statement as the
//! viewer, remember which connection identity runs each engine query id, and
//! read state / cancel only those queries, as that same identity.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use egret_core::{Error, TabularResult, UserId};
use egret_query_api::{EngineQueryState, Param, TrackedQueryPort};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::execution::connector::{build_connector, ConnSpec};
use crate::execution::model::Limits;
use crate::execution::port_impl::{connect_as, execute_error};
use crate::execution::EngineState;

/// Engine query id → the connection that runs it, while it runs.
#[derive(Default, Clone)]
pub(crate) struct LiveQueries(Arc<Mutex<HashMap<String, ConnSpec>>>);

impl LiveQueries {
    fn insert(&self, id: String, spec: ConnSpec) {
        self.0
            .lock()
            .expect("live queries poisoned")
            .insert(id, spec);
    }
    pub(crate) fn get(&self, id: &str) -> Option<ConnSpec> {
        self.0
            .lock()
            .expect("live queries poisoned")
            .get(id)
            .cloned()
    }
    fn remove(&self, id: &str) {
        self.0.lock().expect("live queries poisoned").remove(id);
    }
}

/// Forgets the ids a run registered when the run ends, however it ends
/// (finished, failed, timed out, or its future dropped by a cancel).
struct Forget {
    live: LiveQueries,
    ids: Mutex<Vec<String>>,
}

impl Drop for Forget {
    fn drop(&mut self) {
        for id in self.ids.lock().expect("forget poisoned").drain(..) {
            self.live.remove(&id);
        }
    }
}

/// The production tracked-query port: the same `connect_as` prelude (workspace
/// scope check, delegation as the principal) as `QueryExecPort`.
#[derive(Clone)]
pub struct TrackedEngine {
    engine: Arc<EngineState>,
    live: LiveQueries,
}

impl TrackedEngine {
    pub fn new(engine: Arc<EngineState>) -> Self {
        Self {
            engine,
            live: LiveQueries::default(),
        }
    }
}

#[async_trait::async_trait]
impl TrackedQueryPort for TrackedEngine {
    async fn execute_tracked(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
        started: &(dyn Fn(String) + Send + Sync),
    ) -> Result<TabularResult, Error> {
        let spec = connect_as(&self.engine, ws, database_id, principal).await?;
        let forget = Forget {
            live: self.live.clone(),
            ids: Mutex::new(Vec::new()),
        };
        let record = |id: String| {
            self.live.insert(id.clone(), spec.clone());
            forget.ids.lock().expect("forget poisoned").push(id.clone());
            started(id);
        };
        let cancel = CancellationToken::new();
        let connector = build_connector(&spec);
        let fut = connector.execute_tracked(sql, params, &limits, cancel.clone(), &record);
        let out = match tokio::time::timeout(limits.timeout, fut).await {
            Ok(r) => r.map_err(execute_error),
            Err(_) => {
                cancel.cancel();
                Err(execute_error(crate::execution::EngineError::Timeout))
            }
        };
        drop(forget);
        out
    }

    async fn query_state(&self, query_id: &str) -> Result<EngineQueryState, Error> {
        let Some(spec) = self.live.get(query_id) else {
            return Ok(EngineQueryState::Finished);
        };
        build_connector(&spec)
            .query_state(query_id)
            .await
            .map_err(execute_error)
    }

    async fn query_progress(&self, query_id: &str) -> Result<Option<f32>, Error> {
        let Some(spec) = self.live.get(query_id) else {
            return Ok(None);
        };
        build_connector(&spec)
            .query_progress(query_id)
            .await
            .map_err(execute_error)
    }

    async fn cancel_query(&self, query_id: &str) -> Result<(), Error> {
        let Some(spec) = self.live.get(query_id) else {
            return Ok(());
        };
        build_connector(&spec)
            .cancel_query(query_id)
            .await
            .map_err(execute_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_query_api::{ConnOptions, Engine};

    fn spec() -> ConnSpec {
        ConnSpec {
            engine: Engine::Trino,
            host: "h".into(),
            port: 1,
            options: ConnOptions::default(),
            secret: None,
            session_user: Some("alice".into()),
            bearer_token: None,
        }
    }

    #[test]
    fn a_run_forgets_its_ids_however_it_ends() {
        let live = LiveQueries::default();
        {
            let forget = Forget {
                live: live.clone(),
                ids: Mutex::new(Vec::new()),
            };
            live.insert("q1".into(), spec());
            forget.ids.lock().unwrap().push("q1".into());
            live.insert("other".into(), spec());
            assert!(live.get("q1").is_some());
        }
        assert!(live.get("q1").is_none(), "dropped run forgets its id");
        assert!(live.get("other").is_some(), "only its own ids");
    }
}
