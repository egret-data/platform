//! Mail to a person who was mentioned in, assigned to or asked to review an issue or a pull
//! request (slice A10 T6) and has not opened it.
//!
//! The mail says who did it and names the issue or pull request by its key, with the workspace
//! and a link. It holds **no title and no text**, and the logs hold counts and kinds only.
//!
//! When a notice is due, to whom it may go and how two mailers stay apart is in
//! `egret_dbt::planning::notice_mail`. No lock is held while a mail is on its way, so a mail
//! can still arrive after its mention was taken out of the text.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egret_automation::deliver::smtp_config::SmtpConfigRepo;
use egret_core::authz::Pdp;
use egret_dbt::planning::notice_mail::{self, Claim, Letter, Look};
use egret_dbt::planning::people::display_name;
use egret_metastore::Db;
use futures_util::StreamExt as _;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::dbt_notify::{email_message, StepTransport};

/// How often the task runs.
pub const EVERY: Duration = Duration::from_secs(60);
/// Notices looked at per workspace and round.
const BATCH: i64 = 50;
/// Workspaces mailed side by side, so a slow mail server holds up only its own.
const WORKSPACES_AT_ONCE: usize = 4;
/// The longest one send may take, from the password lookup to the server's last answer. Far
/// below the age at which a claim counts as abandoned.
pub const SEND_LIMIT: Duration = Duration::from_secs(30);
/// How long one workspace's turn goes on starting sends, so a server that answers slowly does
/// not hold the round, and every other workspace's next turn, for `BATCH` sends.
pub const TURN_BUDGET: Duration = Duration::from_secs(60);
/// Retention reads old rows without an index, so a replica runs it this seldom.
pub const PRUNE_EVERY: Duration = Duration::from_secs(3600);
/// The longest a name is shown.
const NAME_CHARS: usize = 80;

/// What a round did: counts only.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Round {
    pub sent: u64,
    pub skipped: u64,
    /// Tried and failed; after the third time the notice is given up.
    pub failed: u64,
    /// Left for a later round.
    pub deferred: u64,
    /// Notices removed by retention.
    pub pruned: u64,
}

pub struct PlanMailer {
    pub db: Db,
    pub pdp: Arc<dyn Pdp>,
    pub smtp: SmtpConfigRepo,
    pub transport: Arc<dyn StepTransport>,
    /// Where a person's browser reaches Egret.
    pub base_url: String,
    /// [`SEND_LIMIT`]; shorter in tests.
    pub send_limit: Duration,
    /// [`TURN_BUDGET`]; shorter in tests.
    pub turn_budget: Duration,
    pub pruned_at: PruneClock,
}

/// When this replica last ran retention.
#[derive(Debug, Default)]
pub struct PruneClock(Mutex<Option<Instant>>);

impl PruneClock {
    /// Whether [`PRUNE_EVERY`] has passed since the last time this said yes.
    pub fn due(&self, now: Instant) -> bool {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|at| now.duration_since(at) >= PRUNE_EVERY);
        if due {
            *last = Some(now);
        }
        due
    }
}

/// A name for one line of a mail: no control, format or bidi characters, spaces folded, cut at
/// [`NAME_CHARS`]. `fallback` when nothing is left.
fn clean(name: &str, fallback: &str) -> String {
    let kept: String = name
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !crate::sheets_mention_mail::is_invisible(*c))
        .collect();
    let folded = kept
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let cut: String = folded.chars().take(NAME_CHARS).collect();
    if cut.is_empty() {
        fallback.to_string()
    } else {
        cut
    }
}

/// The subject and plain-text body. There is no parameter for a title or a text.
pub fn message(
    reason: &str,
    actor: &str,
    key: &str,
    workspace: &str,
    link: &str,
) -> (String, String) {
    let actor = clean(actor, "Former user");
    let key = clean(key, "an item");
    let workspace = clean(workspace, "Untitled");
    let did = match reason {
        "assigned" => format!("{actor} assigned you to {key}"),
        "review_requested" => format!("{actor} asked you to review {key}"),
        _ => format!("{actor} mentioned you in {key}"),
    };
    let body = format!(
        "{did} in the workspace \"{workspace}\".\n\n\
         Open it in Egret: {link}\n\n\
         You get at most one mail like this per issue or pull request every 10 minutes.\n"
    );
    (did, body)
}

enum Outcome {
    Sent,
    Skipped,
    Failed,
    Deferred,
    Nothing,
}

impl PlanMailer {
    /// One round: retention when it is due, then a turn for every workspace with due notices,
    /// [`WORKSPACES_AT_ONCE`] side by side.
    pub async fn run_once(&self) -> Round {
        let mut round = Round::default();
        if self.pruned_at.due(Instant::now()) {
            match notice_mail::prune(&self.db).await {
                Ok(n) => round.pruned = n,
                Err(_) => tracing::warn!(kind = "prune_failed", "plan mail"),
            }
        }
        let Ok(workspaces) = notice_mail::due_workspaces(&self.db).await else {
            tracing::warn!(kind = "lookup_failed", "plan mail");
            return round;
        };
        let turns: Vec<Round> = futures_util::stream::iter(workspaces)
            .map(|workspace| self.turn(workspace))
            .buffer_unordered(WORKSPACES_AT_ONCE)
            .collect()
            .await;
        for turn in turns {
            round.sent += turn.sent;
            round.skipped += turn.skipped;
            round.failed += turn.failed;
            round.deferred += turn.deferred;
        }
        if round.sent + round.skipped + round.failed + round.deferred > 0 {
            tracing::info!(
                sent = round.sent,
                skipped = round.skipped,
                failed = round.failed,
                deferred = round.deferred,
                "plan mail"
            );
        }
        round
    }

    /// One workspace's due notices, oldest first, one after the other. A mail server that
    /// does not answer ends the turn, and so does the turn's budget; the rest stays due.
    async fn turn(&self, workspace: Uuid) -> Round {
        let mut turn = Round::default();
        let Ok(ids) = notice_mail::due(&self.db, workspace, BATCH).await else {
            tracing::warn!(kind = "lookup_failed", "plan mail");
            return turn;
        };
        let started = Instant::now();
        for id in ids {
            if started.elapsed() >= self.turn_budget {
                break;
            }
            let mut silent = false;
            match self.one(id, &mut silent).await {
                Ok(Outcome::Sent) => turn.sent += 1,
                Ok(Outcome::Skipped) => turn.skipped += 1,
                Ok(Outcome::Failed) => turn.failed += 1,
                Ok(Outcome::Deferred) => turn.deferred += 1,
                Ok(Outcome::Nothing) => {}
                Err(_) => tracing::warn!(kind = "mark_failed", "plan mail"),
            }
            if silent {
                break;
            }
        }
        turn
    }

    /// `silent` is set when the mail server did not answer in time.
    async fn one(&self, id: Uuid, silent: &mut bool) -> Result<Outcome, sqlx::Error> {
        let letter = match notice_mail::inspect(&self.db, &self.pdp, id).await {
            Look::Send(letter) => letter,
            Look::Skip => {
                notice_mail::skip(&self.db, id).await?;
                return Ok(Outcome::Skipped);
            }
            Look::Later => {
                notice_mail::later(&self.db, id).await?;
                return Ok(Outcome::Deferred);
            }
            Look::Gone => return Ok(Outcome::Nothing),
        };
        let config = match self.smtp.get(letter.workspace_id).await {
            Ok(Some(config)) => config,
            Ok(None) => {
                notice_mail::skip(&self.db, id).await?;
                return Ok(Outcome::Skipped);
            }
            Err(_) => {
                notice_mail::later(&self.db, id).await?;
                return Ok(Outcome::Deferred);
            }
        };
        let token = Uuid::new_v4();
        match notice_mail::claim(&self.db, id, token, &letter).await? {
            Claim::Mine => {}
            Claim::Window => return Ok(Outcome::Skipped),
            Claim::Busy => return Ok(Outcome::Deferred),
            Claim::Gone => return Ok(Outcome::Nothing),
        }
        let send = self.send(&config, &letter);
        // Dropping the send at the limit closes its connection.
        let sent = match tokio::time::timeout(self.send_limit, send).await {
            Ok(sent) => sent,
            Err(_) => {
                tracing::warn!(
                    kind = "send_timed_out",
                    workspace = %letter.workspace_id,
                    "plan mail"
                );
                *silent = true;
                false
            }
        };
        notice_mail::settle(&self.db, id, token, &letter, sent).await?;
        Ok(if sent { Outcome::Sent } else { Outcome::Failed })
    }

    async fn send(
        &self,
        config: &egret_automation::deliver::smtp_config::SmtpConfig,
        letter: &Letter,
    ) -> bool {
        let Ok(password) = self.smtp.resolve_password(config).await else {
            return false;
        };
        let link = format!("{}{}", self.base_url.trim_end_matches('/'), letter.path);
        let (subject, body) = message(
            &letter.reason,
            // Nobody, a deleted user, reads "Former user".
            &letter
                .actor_name
                .as_deref()
                .map(display_name)
                .unwrap_or_default(),
            &letter.key,
            &letter.workspace_name,
            &link,
        );
        let to = [letter.to.clone()];
        self.transport
            .send_email(config, password, &email_message(&to, &subject, body))
            .await
            .is_ok()
    }
}

/// Runs [`PlanMailer::run_once`] every [`EVERY`] until `cancel`.
pub fn spawn(mailer: PlanMailer, cancel: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tick.tick() => {}
            }
            mailer.run_once().await;
        }
    })
}
