//! `only_if`, the argument that makes `commit` and `put` write only if
//! a key still holds the value the agent read.
//!
//! The comparison tells the agent whether the key holds a value, and a
//! refusal what it holds instead. Both are reads, so the token must be
//! allowed to read the key, as for `get`, before anything is compared.
//! The store makes the comparison, as it applies the write.

use serde_json::{Value, json};

use super::{Session, tools};
use crate::capability::Operation;
use crate::log::Storage;
use crate::report::shown;
use crate::store::{Clock, Expected, Holds, MAIN_BRANCH, Store, StoreError};

/// The name of the argument.
pub(super) const ARGUMENT: &str = "only_if";
const FIELDS: [&str; 2] = ["key", "value"];

/// What `tools/list` says the argument takes, under `description`.
pub(super) fn schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "key": {"type": "string"},
            "value": {"type": "string", "description": "The value the key was read holding"},
        },
        "required": FIELDS,
        "additionalProperties": false,
    })
}

/// What the arguments say a key must hold, if they say so.
pub(super) fn parse(arguments: &Value) -> Result<Option<Expected>, String> {
    let Some(given) = arguments.get(ARGUMENT) else {
        return Ok(None);
    };
    let malformed = || format!("{ARGUMENT} must be {{\"key\": ..., \"value\": ...}}, both strings");
    let fields = given.as_object().ok_or_else(malformed)?;
    if let Some(other) = fields.keys().find(|name| !FIELDS.contains(&name.as_str())) {
        return Err(format!("{ARGUMENT} takes no {other:?}, only key and value"));
    }
    let field = |name| {
        fields
            .get(name)
            .and_then(Value::as_str)
            .ok_or_else(malformed)
    };
    Ok(Some(Expected {
        key: field("key")?.as_bytes().to_vec(),
        holds: Holds::Value(field("value")?.as_bytes().to_vec()),
    }))
}

/// Refuses, as `get` would, a key the token may not read on `branch`.
pub(super) fn check_readable<S: Storage, C: Clock>(
    session: &Session<S, C>,
    branch: &str,
    expected: &Expected,
) -> Result<(), String> {
    session
        .check(Operation::Read, branch, &text(&expected.key))
        .map_err(tools::refused)
}

/// Refuses a put that expects a key of a table that keeps its history:
/// such a key holds a value on each branch, and a put names none.
pub(super) fn require_no_history<S: Storage, C: Clock>(
    store: &Store<S, C>,
    expected: &Expected,
) -> Result<(), String> {
    if store.engine_of(&expected.key).is_plain() {
        return Ok(());
    }
    Err(format!(
        "{ARGUMENT} names {:?}, which is in a table that keeps its history; put compares only \
         keys of tables that keep none",
        text(&expected.key)
    ))
}

/// Refuses unless the key holds on `branch` what was expected.
pub(super) fn require_held<S: Storage, C: Clock>(
    store: &Store<S, C>,
    branch: &str,
    expected: &Expected,
) -> Result<(), String> {
    let held = store.get(branch, &expected.key);
    if expected.holds.is_met_by(held.as_deref()) {
        return Ok(());
    }
    Err(refusal(store, Some(branch), &expected.key))
}

/// What the agent is told of a write the store refused: for a key that
/// did not hold what was expected, what it holds, read on `branch`, or
/// on any branch for a put.
pub(super) fn explained<S: Storage, C: Clock>(
    store: &Store<S, C>,
    branch: Option<&str>,
    error: &StoreError,
) -> String {
    match error {
        StoreError::NotEqual { key, .. } => refusal(store, branch, key),
        other => other.to_string(),
    }
}

/// Says that nothing was written, which key was compared, and what it
/// holds now: the value to start again from. Only for a key the token
/// was found to read ([`check_readable`]).
fn refusal<S: Storage, C: Clock>(store: &Store<S, C>, branch: Option<&str>, key: &[u8]) -> String {
    // A put's key holds the same on every branch.
    let holds = match store.current(branch.unwrap_or(MAIN_BRANCH), key) {
        (Some(value), _) => shown(Some(&value)).to_string(),
        (None, true) => "nothing (its value was erased)".to_owned(),
        (None, false) => "nothing".to_owned(),
    };
    let place = branch.map_or_else(String::new, |branch| format!(" on {branch}"));
    format!(
        "nothing was written: {:?} holds {holds}{place}, not the value {ARGUMENT} expected. \
         Read it again and retry from what it holds.",
        text(key)
    )
}

fn text(key: &[u8]) -> String {
    String::from_utf8_lossy(key).into_owned()
}
