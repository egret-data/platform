//! Mail to a person who was @mentioned in a Sheets comment (S5 spec §7.4, plan B7b).
//!
//! A periodic task takes the mentions whose mail is `due` and settles each one: sent, skipped or
//! failed. The mail says who mentioned the person and in which workbook, with a link; it holds
//! **no comment text**, and neither do the logs: a round reports counts, and an error is a kind,
//! never a transport message, an address or a name.
//!
//! * Not before 60 s after the mention was written (a comment edited or deleted in that time does
//!   not mail); each failed try waits 2 minutes more.
//! * Access is asked **at sending time** (`read_access`, the policy as that person). A person who
//!   cannot read the workbook now, a deactivated one, a read mention, a deleted comment, a
//!   trashed workbook and a workspace without a mail server are `skipped` and never mailed
//!   later, even if the cause ends. A lookup that *fails* is neither access nor refusal: the
//!   mention stays `due`, costs no try, and is looked at again next round.
//! * A mention on a row of a connected table is mailed only to a person who sees that row now,
//!   asked of the engine as that person. A row they do not see is `skipped`. A check
//!   that fails counts as a failed try, so a table that stays broken ends as `failed`, with no
//!   mail. An engine that says nothing for [`ROW_LIMIT`] costs a failed try, and the workspace's
//!   other mentions on such rows wait for the next round, with no try counted. Its mentions on
//!   plain cells ask no engine and are mailed.
//! * One mail per person and thread in 10 minutes, counted from the time the last one left, also
//!   when an edit took the person out of the comment and put them back; the others are `skipped`.
//! * A failed send is tried 3 times, then `failed`. A send that takes longer than [`SEND_LIMIT`]
//!   is a failed one, and the workspace's other mails stay `due`, with no try counted, until the
//!   next round: a mail server that hangs costs its workspace one limit, not one per mail; the
//!   round handles workspaces side by side, so it does not hold up the others.
//! * Every mention is handled in its own transaction holding the row `FOR UPDATE SKIP LOCKED`,
//!   so two servers send it once. The mail is sent while the lock is held and the mark commits
//!   after: a crash in between rolls the mark back and the next round mails it again, and so does
//!   a server that took the mail but did not answer in time. **The failure mode is "twice", never
//!   "not at all".**

use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_automation::deliver::{email::EmailError, smtp_config::SmtpConfigRepo};
use egret_sheets::collab::mentions::{
    self, due_mails, due_workspaces, lock_person_thread, mailed_lately, mark_mail, prune_mentions,
    DueMail, MailState, ReadAccess, MAIL_MAX_TRIES,
};
use egret_sheets::collab::row_threads::row_access;
use egret_sheets::SheetsApiState;
use futures_util::StreamExt as _;
use sqlx::PgConnection;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::dbt_notify::{email_message, StepTransport};

/// How often the task runs.
pub const EVERY: Duration = Duration::from_secs(60);
/// Mentions handled per round, so a long backlog does not hold a round for ever.
const BATCH: usize = 50;
/// How many workspaces one round handles side by side: small and fixed, like the alert runner,
/// so a silent mail server holds up only its own workspace.
const WORKSPACES_AT_ONCE: usize = 4;
/// The longest one send may take, from the password lookup to the server's last answer. The mail
/// library limits only the connect, so without this a server that goes silent, or drips bytes,
/// holds the row lock, the person's lock and the transaction for ever.
pub const SEND_LIMIT: Duration = Duration::from_secs(30);
/// The longest the check of one row may take. Below the 15 s after which a lookup ends by itself
/// (`row_threads::LOOKUP_TIMEOUT`): that end is an ordinary error, and a silent engine must not
/// be taken for one.
pub const ROW_LIMIT: Duration = Duration::from_secs(10);
/// The longest a name is shown.
const NAME_CHARS: usize = 80;

/// What a round did: counts only.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Round {
    pub sent: u64,
    pub skipped: u64,
    pub failed: u64,
    /// Tried and failed, will be tried again.
    pub retry: u64,
    /// Left for the next round: a lookup failed.
    pub deferred: u64,
    /// Mentions removed by retention.
    pub pruned: u64,
}

pub struct MentionMailer {
    pub st: SheetsApiState,
    pub smtp: SmtpConfigRepo,
    pub transport: Arc<dyn StepTransport>,
    /// Where a person's browser reaches Egret, no trailing slash.
    pub base_url: String,
    /// [`SEND_LIMIT`]; shorter in tests.
    pub send_limit: Duration,
    /// [`ROW_LIMIT`]; shorter in tests.
    pub row_limit: Duration,
}

/// A name for one line of a mail: no control, format or bidi characters (so no line break, no
/// header, no text turned around), spaces folded, cut at [`NAME_CHARS`]. `fallback` when nothing is
/// left.
fn clean(name: &str, fallback: &str) -> String {
    let kept: String = name
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !is_invisible(*c))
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

/// Zero-width, bidi and other format characters that are not control characters.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// The subject and plain-text body. It has no parameter for the comment text: the text never
/// reaches the mail. There is no HTML part, so a name is shown literally.
pub fn message(author: &str, workbook: &str, link: &str) -> (String, String) {
    let author = clean(author, "Former user");
    let workbook = clean(workbook, "Untitled");
    let subject = format!("{author} mentioned you in \"{workbook}\"");
    let body = format!(
        "{author} mentioned you in a comment on the workbook \"{workbook}\".\n\n\
         Open it in Egret Sheets: {link}\n\n\
         You get at most one mail like this per comment thread every 10 minutes. \
         Every mention is also in your mentions list in Egret Sheets.\n"
    );
    (subject, body)
}

#[derive(Clone, Copy)]
enum Silent {
    /// The mail server: none of the workspace's mails can leave.
    MailServer,
    /// An engine: only mentions on rows of connected tables need one.
    Engine,
}

impl Silent {
    /// The `kind` of the warning.
    fn kind(self) -> &'static str {
        match self {
            Self::MailServer => "send_timed_out",
            Self::Engine => "row_check_timed_out",
        }
    }
}

enum Verdict {
    /// Write this state and number of tries.
    Settle(MailState, i16),
    /// The same, and something of the workspace did not answer in time: what needs it waits for the
    /// next round.
    Stalled(MailState, i16, Silent),
    /// Leave the mention as it is.
    Defer,
}

impl MentionMailer {
    /// One round: retention, then up to [`BATCH`] due mentions, workspaces side by side.
    pub async fn run_once(&self) -> Round {
        let pruned = match prune_mentions(&self.st.db).await {
            Ok(n) => n,
            Err(_) => {
                tracing::warn!(kind = "prune_failed", "sheets mention mail");
                0
            }
        };
        let done = Arc::new(Mutex::new(Round {
            pruned,
            ..Round::default()
        }));
        let workspaces = {
            let Ok(mut conn) = self.st.db.pool.acquire().await else {
                tracing::warn!(kind = "no_connection", "sheets mention mail");
                return done.lock().expect("round counts").clone();
            };
            match due_workspaces(&mut conn).await {
                Ok(workspaces) => workspaces,
                Err(_) => {
                    tracing::warn!(kind = "lookup_failed", "sheets mention mail");
                    return done.lock().expect("round counts").clone();
                }
            }
        };
        let budget = Arc::new(tokio::sync::Semaphore::new(BATCH));
        futures_util::stream::iter(workspaces)
            .for_each_concurrent(WORKSPACES_AT_ONCE, |workspace| {
                let budget = Arc::clone(&budget);
                let done = Arc::clone(&done);
                async move {
                    self.round_workspace(workspace, &budget, &done).await;
                }
            })
            .await;
        let round = done.lock().expect("round counts").clone();
        if round.sent + round.skipped + round.failed + round.retry + round.deferred > 0 {
            tracing::info!(
                sent = round.sent,
                skipped = round.skipped,
                failed = round.failed,
                retry = round.retry,
                deferred = round.deferred,
                "sheets mention mail"
            );
        }
        round
    }

    /// One workspace's due mentions, oldest first, one at a time; a silent engine leaves its
    /// plain mentions, a silent mail server ends this workspace's part of the round.
    async fn round_workspace(
        &self,
        workspace: Uuid,
        budget: &tokio::sync::Semaphore,
        done: &Mutex<Round>,
    ) {
        let mut after = None;
        let mut no_rows = Vec::new();
        loop {
            if budget.available_permits() == 0 {
                break;
            }
            let Ok(mut tx) = self.st.db.pool.begin().await else {
                tracing::warn!(kind = "no_connection", "sheets mention mail");
                break;
            };
            let Ok(mut rows) = due_mails(&mut tx, after, &[], &no_rows, Some(workspace), 1).await
            else {
                tracing::warn!(kind = "lookup_failed", "sheets mention mail");
                let _ = tx.rollback().await;
                break;
            };
            let Some(mail) = rows.pop() else {
                let _ = tx.rollback().await;
                break;
            };
            let Ok(permit) = budget.try_acquire() else {
                let _ = tx.rollback().await;
                break;
            };
            permit.forget();
            after = Some((mail.created_at, mail.comment_id, mail.user_id));
            let mut stalled_mail = false;
            match self.decide(&mut tx, &mail).await {
                Verdict::Defer => {
                    add(done, |r| r.deferred += 1);
                    // Wait for the rollback: dropping the transaction only queues it on the
                    // connection, and the next round's `SKIP LOCKED` could miss the row still
                    // locked here, delaying its mail a full round.
                    if tx.rollback().await.is_err() {
                        tracing::warn!(kind = "rollback_failed", "sheets mention mail");
                        break;
                    }
                }
                verdict @ (Verdict::Settle(state, tries) | Verdict::Stalled(state, tries, _)) => {
                    if let Verdict::Stalled(_, _, silent) = verdict {
                        tracing::warn!(
                            kind = silent.kind(),
                            workspace = %mail.workspace_id,
                            "sheets mention mail"
                        );
                        match silent {
                            Silent::MailServer => stalled_mail = true,
                            Silent::Engine => no_rows.push(workspace),
                        }
                    }
                    let marked = mark_mail(&mut tx, &mail, state, tries).await;
                    if marked.is_err() {
                        tracing::warn!(kind = "mark_failed", "sheets mention mail");
                        let _ = tx.rollback().await;
                        break;
                    }
                    if tx.commit().await.is_err() {
                        tracing::warn!(kind = "mark_failed", "sheets mention mail");
                        break;
                    }
                    add(done, |r| match state {
                        MailState::Sent => r.sent += 1,
                        MailState::Skipped => r.skipped += 1,
                        MailState::Failed => r.failed += 1,
                        MailState::Due => r.retry += 1,
                    });
                }
            }
            if stalled_mail {
                break;
            }
        }
    }

    async fn decide(&self, tx: &mut PgConnection, mail: &DueMail) -> Verdict {
        use Verdict::{Defer, Settle, Stalled};
        let skip = Settle(MailState::Skipped, mail.tries);
        if mail.read || mail.comment_gone || mail.trashed {
            return skip;
        }
        match mentions::read_access(&self.st, mail.workspace_id, mail.user_id, mail.workbook_id)
            .await
        {
            ReadAccess::Yes => {}
            ReadAccess::No => return skip,
            ReadAccess::Unknown => return Defer,
        }
        let config = match self.smtp.get(mail.workspace_id).await {
            Ok(Some(config)) => config,
            Ok(None) => return skip,
            Err(_) => return Defer,
        };
        let to: Option<String> = match sqlx::query_scalar(
            "SELECT email::text FROM users WHERE id = $1 AND status = 'active'",
        )
        .bind(mail.user_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(to) => to,
            Err(_) => return Defer,
        };
        let Some(to) = to else { return skip };
        // The other senders of this person and thread wait here, then see this one's `sent`.
        if lock_person_thread(tx, mail.thread_id, mail.user_id)
            .await
            .is_err()
        {
            return Defer;
        }
        match mailed_lately(tx, mail).await {
            Ok(false) => {}
            Ok(true) => return skip,
            Err(_) => return Defer,
        }
        let tries = mail.tries + 1;
        let failed = if tries >= MAIL_MAX_TRIES {
            MailState::Failed
        } else {
            MailState::Due
        };
        // Last, because it may ask an engine: does the person see the row it is on?
        let sees = row_access(
            &self.st,
            mail.workspace_id,
            mail.user_id,
            mail.workbook_id,
            mail.thread_id,
        );
        match tokio::time::timeout(self.row_limit, sees).await {
            Ok(ReadAccess::Yes) => {}
            Ok(ReadAccess::No) => return skip,
            Ok(ReadAccess::Unknown) => return Settle(failed, tries),
            Err(_) => return Stalled(failed, tries, Silent::Engine),
        }
        // `Err(true)`: the transport's own limit ended the send, which is the same silent server.
        let send = async {
            let password = self
                .smtp
                .resolve_password(&config)
                .await
                .map_err(|_| false)?;
            let link = format!(
                "{}/explore/{}/sheets/{}",
                self.base_url.trim_end_matches('/'),
                mail.workspace_slug,
                mail.workbook_id
            );
            let (subject, body) = message(&mail.author_name, &mail.workbook_name, &link);
            let to = [to];
            self.transport
                .send_email(&config, password, &email_message(&to, &subject, body))
                .await
                .map_err(|e| matches!(e, EmailError::Timeout))
        };
        // Dropping the send at the limit closes its connection.
        match tokio::time::timeout(self.send_limit, send).await {
            Ok(Ok(())) => Settle(MailState::Sent, tries),
            Ok(Err(false)) => Settle(failed, tries),
            Ok(Err(true)) | Err(_) => Stalled(failed, tries, Silent::MailServer),
        }
    }
}

/// Add to the round's counts.
fn add(done: &Mutex<Round>, change: impl FnOnce(&mut Round)) {
    change(&mut done.lock().expect("round counts"));
}

/// Runs [`MentionMailer::run_once`] every [`EVERY`] until `cancel`.
pub fn spawn(mailer: MentionMailer, cancel: CancellationToken) -> tokio::task::JoinHandle<()> {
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
