//! Reading the metrics tasks recorded (`workflow.metrics`, migration 0247;
//! package #15b). The write side is `worker::claim`'s `insert_metrics`.

pub mod repo;

pub use repo::{
    aggregate, find_by_execution, flow_metric_names, task_metric_names, tasks_with_metrics,
    Aggregation, MetricAggregation, MetricAggregations, MetricPage, MetricRow,
};
