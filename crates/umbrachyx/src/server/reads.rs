//! Reads made under a token, recorded; and `UMBRA.READS`, which asks who
//! read what.
//!
//! A connection that sent `AUTH` has every read it is answered recorded:
//! the token's holder, the time, the branch or revisions, the command,
//! and the key, or for a listing what it asked and how many keys it
//! returned. The holder is the token's, never anything the client sends.
//! The record is noted before the answer goes out and written with the
//! next group, or within [`READS_SYNC_WITHIN`](crate::store::READS_SYNC_WITHIN)
//! by the thread that writes; a read whose record cannot be kept is
//! refused rather than answered. A connection without `AUTH` holds no
//! token and nothing it reads is recorded.
//!
//! `UMBRA.READS KEY <key> | HOLDER <holder> [SINCE <time_us>] [AFTER <n>]
//! [LIMIT <n>]` answers with the reads of a key, or a holder's, oldest
//! first, as JSON ([`crate::reads_report`]). A page's `next` is sent back
//! as `AFTER`. Only a token that may approve every key asks it; any other
//! token is refused, in the same words whatever it asks. A connection
//! without `AUTH` is answered, unless the server requires
//! authentication: it reads everything already.

use super::event::Queued;
use super::resp::Reply;
use super::session::{Session, approves_everything, no_permission};
use crate::capability::Reads;
use crate::reads_report::{self, Asked, Question};
use crate::store::{KeptReads, SystemClock, Writer};

use crate::reads_report::{READS, ReadOf};

/// How a question about the reads is recorded: what it asked by, so that
/// the key or the holder in it reads as what it is.
const READS_BY_KEY: &str = "UMBRA.READS KEY";
const READS_BY_HOLDER: &str = "UMBRA.READS HOLDER";

/// What a token that may not ask is told.
pub(super) const NOT_AN_APPROVER: &str =
    "NOPERM only a token that may approve every key may ask who read what";

/// Notes the reads of a connection, for the log.
pub(super) struct Recorder<'a> {
    pub(super) writer: &'a Writer,
    pub(super) queued: &'a Queued,
    /// The reads the log holds, asked without the store.
    pub(super) reads: &'a KeptReads,
}

impl Recorder<'_> {
    /// Notes `what` as read by `token`'s holder, if the connection has
    /// one. A read that cannot be recorded is answered with the refusal
    /// instead.
    pub(super) fn note(&self, token: Option<&Reads<'_>>, what: ReadOf<'_>) -> Result<(), Reply> {
        let Some(token) = token else {
            return Ok(());
        };
        let read = what.by(&token.holder().subject, now_micros());
        match self.writer.note_read(&read) {
            Ok(true) => {
                // The thread that writes keeps the time it is due.
                self.queued.tell();
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(error) => Err(Reply::Error(format!("ERR {error}"))),
        }
    }

    /// As [`Recorder::note`], for a session.
    pub(super) fn note_for(&self, session: &Session, what: ReadOf<'_>) -> Result<(), Reply> {
        match session.token() {
            Some((token, holder)) => self.note(Some(&Reads::new(token, holder)), what),
            None => Ok(()),
        }
    }

    /// `reply`, once the read it answers is noted; the refusal if it
    /// could not be.
    pub(super) fn answered(&self, session: &Session, what: ReadOf<'_>, reply: Reply) -> Reply {
        match self.note_for(session, what) {
            Ok(()) => reply,
            Err(refused) => refused,
        }
    }

    /// `refusal`, unchanged, once the read the token refused is noted as
    /// refused: probing leaves a trace. If it cannot be noted the caller
    /// is still told only that the token refused it.
    pub(super) fn refused(
        &self,
        token: Option<&Reads<'_>>,
        what: ReadOf<'_>,
        refusal: Reply,
    ) -> Reply {
        // Its failure changes nothing the caller is told.
        let _ = self.note(token, what.refused());
        refusal
    }

    /// As [`Recorder::refused`], for a session.
    pub(super) fn refused_for(&self, session: &Session, what: ReadOf<'_>, refusal: Reply) -> Reply {
        let _ = self.note_for(session, what.refused());
        refusal
    }
}

fn now_micros() -> u64 {
    crate::store::Clock::now_micros(&mut SystemClock)
}

/// The reply to `UMBRA.READS`, or `None` for any other command.
pub(super) fn answer(
    recorder: &Recorder<'_>,
    session: &Session,
    require_auth: bool,
    name: &str,
    args: &[Vec<u8>],
) -> Option<Reply> {
    if name != READS {
        return None;
    }
    let token = match session.reads(require_auth) {
        Ok(token) => token,
        Err(refused) => return Some(refused),
    };
    if let Some(token) = &token {
        let refusal = match approves_everything(token) {
            Ok(true) => None,
            Ok(false) => Some(Reply::Error(NOT_AN_APPROVER.to_owned())),
            Err(denied) => Some(no_permission(denied)),
        };
        if let Some(refusal) = refusal {
            let what = ReadOf::key(READS, "", args.get(1).map_or(&[][..], Vec::as_slice));
            return Some(recorder.refused(Some(token), what, refusal));
        }
    }
    let question = match question(args) {
        Ok(question) => question,
        Err(error) => return Some(Reply::Error(format!("ERR {error}"))),
    };
    Some(asked(recorder, token.as_ref(), &question))
}

/// Every read answered before the question is in the log first, so the
/// answer holds them.
fn asked(recorder: &Recorder<'_>, token: Option<&Reads<'_>>, question: &Question) -> Reply {
    // Asked on the serving thread, so it neither waits for a sync nor
    // takes the store: reads noted and not yet in the log, at most
    // `READS_SYNC_WITHIN` old, are not listed yet, and `waiting` says
    // that some are.
    let waiting = recorder.writer.has_pending_reads();
    let mut page = match reads_report::page(question, recorder.reads) {
        Ok(page) => page,
        Err(error) => return Reply::Error(format!("ERR {error}")),
    };
    page["waiting"] = serde_json::json!(waiting);
    let listed = page["reads"].as_array().map_or(0, Vec::len);
    let (operation, key) = match &question.asked {
        Asked::Key(key) => (READS_BY_KEY, key.as_slice()),
        Asked::Holder(who) => (READS_BY_HOLDER, who.as_bytes()),
    };
    match recorder.note(token, ReadOf::listing(operation, "", key, listed)) {
        Ok(()) => Reply::Bulk(Some(page.to_string().into_bytes())),
        Err(refused) => refused,
    }
}

fn question(args: &[Vec<u8>]) -> Result<Question, String> {
    let (asked, mut rest) = match args {
        [kind, value, rest @ ..] if kind.eq_ignore_ascii_case(b"KEY") => {
            (Asked::Key(value.clone()), rest)
        }
        [kind, value, rest @ ..] if kind.eq_ignore_ascii_case(b"HOLDER") => {
            let who = String::from_utf8(value.clone()).map_err(|_| "a holder is text")?;
            (Asked::Holder(who), rest)
        }
        _ => return Err("UMBRA.READS takes KEY <key> or HOLDER <holder>".to_owned()),
    };
    let mut question = Question {
        asked,
        since: 0,
        after: None,
        limit: reads_report::DEFAULT_LIMIT,
    };
    while let [option, value, tail @ ..] = rest {
        let number = number(value)?;
        match option.to_ascii_uppercase().as_slice() {
            b"SINCE" => question.since = number,
            b"AFTER" => question.after = Some(number),
            b"LIMIT" if (1..=reads_report::MAX_LIMIT as u64).contains(&number) => {
                question.limit = number as usize;
            }
            b"LIMIT" => {
                return Err(format!("LIMIT is 1 to {} reads", reads_report::MAX_LIMIT));
            }
            _ => return Err("syntax error".to_owned()),
        }
        rest = tail;
    }
    if !rest.is_empty() {
        return Err("syntax error".to_owned());
    }
    Ok(question)
}

fn number(value: &[u8]) -> Result<u64, String> {
    std::str::from_utf8(value)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| "not a number".to_owned())
}
