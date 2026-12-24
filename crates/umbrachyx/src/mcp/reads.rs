//! Reads made in the session, recorded; and `reads`, the tool that asks
//! who read what.
//!
//! Every read a tool answers is noted with the token's holder, as the
//! server notes the reads of a connection that sent `AUTH`: `get` and
//! `history` with their key, `diff` with the revisions it compared and how
//! many keys it returned, and a write's `only_if`, whose answer says what
//! the key held. The records are written after the reply goes out, by
//! [`Session::serve`](super::Session::serve), so the agent is answered
//! without waiting for them; a read whose record could not be kept is
//! refused instead.
//!
//! `reads` answers only a token that may approve every key, which an
//! agent's never does: an agent's token writes, and a token that writes
//! is never issued the right to approve.

use serde_json::{Value, json};

use super::Session;
use super::tools::refused;
use crate::log::Storage;
use crate::reads_report::{self, Asked, Question, ReadOf};
use crate::store::{Clock, SystemClock};

/// How a question about the reads is recorded: what it asked by.
const READS_BY_KEY: &str = "reads key";
const READS_BY_HOLDER: &str = "reads holder";

/// What a token that may not ask is told.
pub(super) const NOT_AN_APPROVER: &str =
    "refused: only a token that may approve every key may ask who read what";

const ARGUMENTS: [&str; 5] = ["key", "holder", "since", "after", "limit"];

type Outcome = Result<Value, String>;

/// What `tools/list` returns for the tool.
pub(super) fn list() -> Vec<Value> {
    vec![json!({
        "name": "reads",
        "description": "Who read what, for a person who may approve every key: the reads \
                        made under tokens, of one key or by one holder, oldest first, a \
                        page at a time. Each says who read, when, on which branch, with \
                        which operation, and the key, or for a listing what it asked and \
                        how many keys it returned; never a value. A key's reads include \
                        the listings that may have returned it. When `next` is not null, \
                        call again with `after` set to it. Refused to any other token.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "key": {"type": "string", "description": "Give this or holder"},
                "holder": {"type": "string", "description": "Who the token names"},
                "since": {"type": "integer", "minimum": 0, "description": "Microseconds since the Unix epoch"},
                "after": {"type": "integer", "minimum": 0, "description": "The `next` of the page before"},
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": reads_report::MAX_LIMIT,
                    "default": reads_report::DEFAULT_LIMIT,
                },
            },
            "additionalProperties": false,
        },
    })]
}

/// Runs the tool, or `None` if `name` is not it.
pub(super) fn call<S: Storage, C: Clock>(
    session: &mut Session<S, C>,
    name: &str,
    arguments: &Value,
) -> Option<Outcome> {
    (name == "reads").then(|| reads(session, arguments))
}

fn reads<S: Storage, C: Clock>(session: &mut Session<S, C>, arguments: &Value) -> Outcome {
    let question = question(arguments)?;
    let (operation, key) = match &question.asked {
        Asked::Key(key) => (READS_BY_KEY, key.clone()),
        Asked::Holder(who) => (READS_BY_HOLDER, who.as_bytes().to_vec()),
    };
    let refusal = match session.reads().approves_everything() {
        Ok(true) => None,
        Ok(false) => Some(NOT_AN_APPROVER.to_owned()),
        Err(denied) => Some(refused(denied)),
    };
    if let Some(refusal) = refusal {
        return Err(session.denied(ReadOf::key(operation, "", &key), refusal));
    }
    // The reads answered before are in the log first, so the answer
    // holds them.
    session.store.sync_reads().map_err(|e| e.to_string())?;
    let page = reads_report::page(&question, &session.store.reads()).map_err(|e| e.to_string())?;
    let listed = page["reads"].as_array().map_or(0, Vec::len);
    session.note(ReadOf::listing(operation, "", &key, listed))?;
    Ok(page)
}

fn question(arguments: &Value) -> Result<Question, String> {
    if let Some(other) = arguments.as_object().and_then(|fields| {
        fields
            .keys()
            .find(|name| !ARGUMENTS.contains(&name.as_str()))
    }) {
        return Err(format!("reads takes no {other:?}"));
    }
    let text = |name: &str| arguments.get(name).map(|value| value.as_str());
    let asked = match (text("key"), text("holder")) {
        (Some(Some(key)), None) => Asked::Key(key.as_bytes().to_vec()),
        (None, Some(Some(holder))) => Asked::Holder(holder.to_owned()),
        _ => return Err("give key or holder, as a string, not both".to_owned()),
    };
    let number = |name: &str| -> Result<Option<u64>, String> {
        match arguments.get(name) {
            None => Ok(None),
            Some(value) => value
                .as_u64()
                .map(Some)
                .ok_or_else(|| format!("{name} must be a whole number")),
        }
    };
    let limit = match number("limit")? {
        None => reads_report::DEFAULT_LIMIT,
        Some(limit) if (1..=reads_report::MAX_LIMIT as u64).contains(&limit) => limit as usize,
        Some(_) => return Err(format!("limit is 1 to {}", reads_report::MAX_LIMIT)),
    };
    Ok(Question {
        asked,
        since: number("since")?.unwrap_or(0),
        after: number("after")?,
        limit,
    })
}

impl<S: Storage, C: Clock> Session<S, C> {
    /// Notes `what` as read by the token's holder, to be written after
    /// the reply. The refusal, if it could not be.
    pub(super) fn note(&mut self, what: ReadOf<'_>) -> Result<(), String> {
        let read = what.by(&self.holder.subject, SystemClock.now_micros());
        self.store
            .note_read(&read)
            .map_err(|error| format!("refused: {error}"))
    }

    /// `refusal`, unchanged, once `what` is noted as refused by the
    /// token: probing leaves a trace, and the agent is told nothing more.
    pub(super) fn denied(&mut self, what: ReadOf<'_>, refusal: String) -> String {
        // Its failure changes nothing the agent is told.
        let _ = self.note(what.refused());
        refusal
    }
}
