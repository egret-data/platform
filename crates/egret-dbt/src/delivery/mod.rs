//! Where a merged pull request's change is running (A10 spec section 6).
//!
//! A release stores the set of merged pull requests whose commit it contains; the stage is
//! worked out from the pins of the environments, those sets and the reverts when a page is read.
//! A failure here never fails a release, a deployment or the sync of a pull request, with one
//! exception: a database error inside `apply_pr` fails that write.

pub mod contents;
pub mod deployment_issues;
pub mod graph;
pub mod read;
pub mod reverts;
pub mod stage;
pub mod worker;
