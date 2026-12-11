//! The tools an agent asks about itself with: what became of the change
//! on its branch, and what its token allows. Neither takes an argument,
//! so neither can be pointed at another agent: the branch and the token
//! are the session's own.
//!
//! `status` names no key and shows no value. `permissions` says only what
//! is in the token, which its holder can read anyway, and the declared
//! tables the token reaches.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::Session;
use super::tools::probes;
use crate::capability::{Denied, Operation, Scope};
use crate::log::Storage;
use crate::store::{Clock, Decided, Decision, PendingChange, short};

/// The most decisions `status` lists. An agent wants the latest one; the
/// rest tell it what was tried before.
const MAX_DECISIONS: usize = 20;

type Outcome = Result<Value, String>;

/// What `tools/list` returns for these tools.
pub(super) fn list() -> Vec<Value> {
    let no_arguments = json!({"type": "object", "properties": {}, "additionalProperties": false});
    vec![
        json!({
            "name": "status",
            "description": "What became of the change on your own branch: waiting, approved \
                            or rejected, and for each decision who made it and why. Call it \
                            when you return to work you committed earlier. A rejected change \
                            is not merged; read the reason, then commit again. Takes no \
                            arguments.",
            "inputSchema": no_arguments,
        }),
        json!({
            "name": "permissions",
            "description": "What your token allows, to ask before you try: who you are, the \
                            branch your writes go to, whether you may read and write, the key \
                            prefix and the columns (a column is the last part of a key), when \
                            the token expires, and for each declared table you reach whether \
                            to write it with commit or put. No tool here approves or merges: \
                            a person does. Takes no arguments.",
            "inputSchema": no_arguments,
        }),
    ]
}

/// Runs the tool called `name`, or `None` if it is not one of these.
pub(super) fn call<S: Storage, C: Clock>(
    session: &Session<S, C>,
    name: &str,
    arguments: &Value,
) -> Option<Outcome> {
    Some(match name {
        "status" => status(session, arguments),
        "permissions" => permissions(session, arguments),
        _ => return None,
    })
}

/// The change waiting on the token's branch and the decisions made on
/// that branch, newest first. Whoever holds a token for the branch may
/// ask, unless the token has expired.
fn status<S: Storage, C: Clock>(session: &Session<S, C>, arguments: &Value) -> Outcome {
    let branch = &session.holder.branch;
    takes_nothing(
        "status",
        arguments,
        &format!("it answers for the token's branch, {branch}"),
    )?;
    still_valid(session)?;
    let store = &session.store;
    let waiting = store
        .pending()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|change| change.branch == *branch);
    let decisions: Vec<&Decision> = store
        .decisions(usize::MAX)
        .into_iter()
        .filter(|decision| decision.branch == *branch)
        .take(MAX_DECISIONS + 1)
        .collect();
    let head = store.head(branch);
    let state = match (&waiting, decisions.first()) {
        (Some(_), _) => "waiting",
        (None, Some(latest)) if Some(latest.head) == head => word(latest.decided),
        (None, _) => "none",
    };
    Ok(json!({
        "branch": branch,
        "state": state,
        "waiting": waiting.as_ref().map(waiting_change),
        "decisions": decisions.iter().take(MAX_DECISIONS).map(|d| decision(d)).collect::<Vec<_>>(),
        "decisions_more": decisions.len() > MAX_DECISIONS,
    }))
}

fn waiting_change(change: &PendingChange) -> Value {
    json!({
        "head": short(&change.head),
        "why": change.why,
        "keys": change.tables.values().sum::<usize>(),
        "first_time_us": change.first,
        "last_time_us": change.last,
        // Merging it now would stop on keys main changed too.
        "conflicts": change.conflicts,
    })
}

fn decision(decision: &Decision) -> Value {
    let provenance = &decision.provenance;
    let merge = match decision.decided {
        Decided::Approved(merge) => Some(short(&merge)),
        Decided::Rejected => None,
    };
    json!({
        "decision": word(decision.decided),
        "head": short(&decision.head),
        "by": provenance.approved_by.as_ref().unwrap_or(&provenance.who),
        "why": provenance.why,
        "time_us": decision.time,
        "commit": merge,
    })
}

const fn word(decided: Decided) -> &'static str {
    match decided {
        Decided::Approved(_) => "approved",
        Decided::Rejected => "rejected",
    }
}

/// What the token allows now. An expired token is answered too, since
/// that it expired is what its holder needs to learn, but it is told of
/// no table.
fn permissions<S: Storage, C: Clock>(session: &Session<S, C>, arguments: &Value) -> Outcome {
    takes_nothing(
        "permissions",
        arguments,
        "it answers for the token this session holds",
    )?;
    let scope = session.token.scope().map_err(refused)?;
    let holder = &session.holder;
    let seconds = |time: SystemTime| time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // Whole seconds, as the token's own check compares them.
    let now = seconds(SystemTime::now());
    let expires = scope.expires.map(seconds);
    let may = |operation| scope.operations.contains(&operation);
    Ok(json!({
        "subject": holder.subject,
        "purpose": holder.purpose,
        "writes_to": holder.branch,
        "read": may(Operation::Read),
        "write": may(Operation::Write),
        "approve": may(Operation::Approve),
        "key_prefix": scope.key_prefix,
        "columns": scope.columns,
        "expires_unix": expires,
        "expires_in_seconds": expires.map(|expires| expires.saturating_sub(now)),
        "expired": expires.is_some_and(|expires| now > expires),
        "other_checks": scope.other_checks,
        "tables": tables(session, &scope),
    }))
}

/// The declared tables the token reaches, each with how it is written. A
/// table is named only when the token itself, asked as for any read or
/// write, allows some key of it: what `scope` read out of the token only
/// chooses which keys to ask about. A token that allows nothing, such as
/// an expired one, is told of none.
fn tables<S: Storage, C: Clock>(session: &Session<S, C>, scope: &Scope) -> Vec<Value> {
    let Some(prefix) = &scope.key_prefix else {
        return Vec::new();
    };
    session
        .store
        .tables()
        .iter()
        .filter(|(table, _)| {
            probes(prefix, &scope.columns, table).iter().any(|key| {
                [Operation::Read, Operation::Write]
                    .into_iter()
                    .any(|operation| {
                        session
                            .check(operation, &session.holder.branch, key)
                            .is_ok()
                    })
            })
        })
        .map(|(table, engine)| {
            json!({
                "table": String::from_utf8_lossy(table),
                "engine": engine.name(),
                "write_with": if engine.is_plain() { "put" } else { "commit" },
            })
        })
        .collect()
}

/// Refuses a token that has expired or is not valid, and a check that
/// gave no answer, whatever the token would have reached. A request of no
/// key is otherwise out of scope, which says nothing against the token.
fn still_valid<S: Storage, C: Clock>(session: &Session<S, C>) -> Result<(), String> {
    match session.check(Operation::Read, &session.holder.branch, "") {
        Err(
            denied @ (Denied::Expired | Denied::Invalid | Denied::TooCostly | Denied::Unfinished),
        ) => Err(refused(denied)),
        Ok(()) | Err(Denied::OutOfScope | Denied::MainBranch) => Ok(()),
    }
}

/// An argument is refused rather than ignored, so an agent that names a
/// branch or a subject is not left thinking it was answered for that one.
fn takes_nothing(tool: &str, arguments: &Value, because: &str) -> Result<(), String> {
    match arguments
        .as_object()
        .and_then(|fields| fields.keys().next())
    {
        Some(other) => Err(format!("{tool} takes no {other:?}: {because}")),
        None => Ok(()),
    }
}

fn refused(denied: Denied) -> String {
    format!("refused: {denied}")
}
