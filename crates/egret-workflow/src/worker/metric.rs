//! A task's metrics: what a handler measured while it ran.
//!
//! Kestra's `Metric` is a counter, a gauge or a timer with a name, a value and
//! tags. A timer is flattened to seconds at construction (Kestra's
//! `computeValue`), so every metric has one `f64` value and the storage column
//! is a single `double precision`.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;

/// Which of Kestra's three metric types this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MetricKind {
    Counter,
    Gauge,
    Timer,
}

impl MetricKind {
    /// The `workflow.metrics.type` column value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
            Self::Timer => "timer",
        }
    }
}

/// One metric a task emitted.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Metric {
    pub kind: MetricKind,
    pub name: String,
    /// Seconds for a [`MetricKind::Timer`].
    pub value: f64,
    pub tags: BTreeMap<String, String>,
    pub timestamp: DateTime<Utc>,
}

impl Metric {
    fn new(
        kind: MetricKind,
        name: impl Into<String>,
        value: f64,
        tags: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        Self {
            kind,
            name: name.into(),
            value,
            tags: tags.into_iter().collect(),
            timestamp: Utc::now(),
        }
    }

    pub fn counter(
        name: impl Into<String>,
        value: f64,
        tags: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        Self::new(MetricKind::Counter, name, value, tags)
    }

    pub fn gauge(
        name: impl Into<String>,
        value: f64,
        tags: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        Self::new(MetricKind::Gauge, name, value, tags)
    }

    /// A timer, flattened to seconds.
    pub fn timer(
        name: impl Into<String>,
        duration: Duration,
        tags: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        Self::new(MetricKind::Timer, name, duration.as_secs_f64(), tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_value_is_seconds() {
        let m = Metric::timer("query.duration", Duration::from_millis(1500), []);
        assert_eq!(m.kind, MetricKind::Timer);
        assert!((m.value - 1.5).abs() < 1e-9);
    }

    #[test]
    fn counter_keeps_value_and_tags() {
        let m = Metric::counter("rows", 42.0, [("engine".into(), "trino".into())]);
        assert_eq!(m.value, 42.0);
        assert_eq!(m.tags.get("engine").unwrap(), "trino");
    }

    #[test]
    fn kind_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&MetricKind::Gauge).unwrap(),
            "\"gauge\""
        );
        assert_eq!(MetricKind::Timer.as_str(), "timer");
    }
}
