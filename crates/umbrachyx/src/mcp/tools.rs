//! The tools an agent can call. Each checks the token for every key it
//! touches before reading or writing it. `commit` writes only to the
//! token's branch, and `put` only to tables that keep no history.
//!
//! Keys must be text, since tokens name keys by text prefixes. Values are
//! returned as text when they are UTF-8 and as `{"hex": ...}` otherwise. A
//! value whose subject was erased is `null` with `"erased": true`. Erasing
//! is not a tool: a person does it.

use serde_json::{Value, json};

use super::paging::{self, DiffCursor, Page};
use super::{Session, only_if};
use crate::capability::{Denied, Operation};
use crate::log::{Edit, Storage};
use crate::report::{self, shown};
use crate::store::{Clock, MAIN_BRANCH, Provenance, ValueChange, short};

/// The arguments `commit` takes. There is no branch among them.
const COMMIT_ARGUMENTS: [&str; 4] = ["set", "remove", "why", only_if::ARGUMENT];
const PUT_ARGUMENTS: [&str; 3] = ["set", "remove", only_if::ARGUMENT];

type Outcome = Result<Value, String>;

/// What `tools/list` returns.
pub(super) fn list() -> Value {
    json!([
        {
            "name": "get",
            "description": "Read one key's value. Reads the agent's own branch once it exists, \
                            otherwise main, unless `branch` names another.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string", "description": "For example player/42/gems"},
                    "branch": {"type": "string"},
                },
                "required": ["key"],
            },
        },
        {
            "name": "history",
            "description": "The changes to one key, newest first: the value, the commit, \
                            who made it, why, and who approved it. Comes a page at a time, \
                            50 changes unless `limit` says otherwise: when `more` is true, \
                            call again with the same arguments and `after` set to the \
                            page's `next` for the older changes. A key of a table that \
                            keeps only its latest value has none, and is refused.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": {"type": "string"},
                    "branch": {"type": "string"},
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": paging::MAX_LIMIT,
                        "default": paging::DEFAULT_LIMIT,
                        "description": "The most changes in one page",
                    },
                    "after": {
                        "type": "string",
                        "description": "The `next` of the page before, unchanged",
                    },
                },
                "required": ["key"],
            },
        },
        {
            "name": "diff",
            "description": "The keys whose values differ between two commits or branches, \
                            in key order. Keys outside the agent's token are left out. Comes \
                            a page at a time, 50 keys unless `limit` says otherwise: when \
                            `more` is true, call again with the same arguments and `after` \
                            set to the page's `next`. Later pages compare the same two \
                            commits as the first, even if a branch has moved since. Tables \
                            that keep only latest values have no past on main; a diff that \
                            needs it leaves them out and names them in omitted_tables.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": {"type": "string", "description": "A branch, branch~N or a commit id"},
                    "to": {"type": "string"},
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": paging::MAX_LIMIT,
                        "default": paging::DEFAULT_LIMIT,
                        "description": "The most keys in one page",
                    },
                    "after": {
                        "type": "string",
                        "description": "The `next` of the page before, unchanged",
                    },
                },
                "required": ["from", "to"],
            },
        },
        {
            "name": "commit",
            "description": "Write values as one commit to the agent's own branch, made from main \
                            the first time. Nothing is written to main: a person reviews the \
                            branch and merges it. Every key must be inside the agent's token, \
                            or nothing is written.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "set": {
                        "type": "object",
                        "additionalProperties": {"type": "string"},
                        "description": "Keys and their new values",
                    },
                    "remove": {"type": "array", "items": {"type": "string"}},
                    "why": {"type": "string", "description": "The reason, kept with the commit"},
                    "only_if": only_if::schema(
                        "Commit only if this key still holds this value on the agent's branch \
                         (on main before the first commit), or, with absent, only if it holds \
                         nothing there: create it only if nobody has. Otherwise nothing is \
                         written and the result says what the key holds. A key that holds \
                         nothing matches no value.",
                    ),
                },
                "required": ["why"],
                "additionalProperties": false,
            },
        },
        {
            "name": "put",
            "description": "Write values to tables that keep no history (engine plain or \
                            plain-async; the tables are listed by the server's UMBRA.TABLES). \
                            Unlike commit this is not reviewed and cannot be undone: each key \
                            holds the new value on every branch at once, and nothing records \
                            who wrote it or what it held before. Every key must be inside the \
                            agent's token and in such a table, or nothing is written.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "set": {
                        "type": "object",
                        "additionalProperties": {"type": "string"},
                        "description": "Keys and their new values",
                    },
                    "remove": {"type": "array", "items": {"type": "string"}},
                    "only_if": only_if::schema(
                        "Write only if this key, of a table that keeps no history, still holds \
                         this value, or, with absent, only if it holds nothing: create it only \
                         if nobody has. Otherwise nothing is written and the result says what \
                         the key holds. A key that holds nothing matches no value.",
                    ),
                },
                "additionalProperties": false,
            },
        },
    ])
}

/// Runs the tool called `name`, or `None` if there is none.
pub(super) fn call<S: Storage, C: Clock>(
    session: &mut Session<S, C>,
    name: &str,
    arguments: &Value,
) -> Option<Outcome> {
    Some(match name {
        "get" => get(session, arguments),
        "history" => history(session, arguments),
        "diff" => diff(session, arguments),
        "commit" => commit(session, arguments),
        "put" => put(session, arguments),
        _ => return None,
    })
}

fn get<S: Storage, C: Clock>(session: &Session<S, C>, arguments: &Value) -> Outcome {
    let key = text(arguments, "key")?;
    let branch = read_branch(session, arguments)?;
    session
        .check(Operation::Read, &branch, key)
        .map_err(refused)?;
    let (value, erased) = session.store.current(&branch, key.as_bytes());
    Ok(json!({"branch": branch, "key": key, "value": shown(value.as_deref()), "erased": erased}))
}

fn history<S: Storage, C: Clock>(session: &Session<S, C>, arguments: &Value) -> Outcome {
    let key = text(arguments, "key")?;
    let branch = read_branch(session, arguments)?;
    session
        .check(Operation::Read, &branch, key)
        .map_err(refused)?;
    if let Some(table) = session.store.table_without_history_of(key.as_bytes()) {
        return Err(format!(
            "table '{}' keeps only the latest value",
            String::from_utf8_lossy(table)
        ));
    }
    let limit = paging::limit(arguments)?;
    let after = paging::history_after(arguments)?;
    // One more than the page holds, to know whether any remain. How many
    // remain is not said: counting them would walk the whole history.
    let cells = session
        .store
        .history_page(&branch, key.as_bytes(), after.as_ref(), limit + 1)
        .ok_or_else(paging::not_this_calls_cursor)?;
    let mut page = Page::new(limit);
    let mut taken = 0;
    for cell in &cells {
        if !page.has_room() {
            break;
        }
        if let Some(info) = session.store.commit_info(&cell.changed_by) {
            page.push(report::change(cell, info));
        }
        taken += 1;
    }
    let next = cells
        .get(taken)
        .and_then(|_| cells.get(taken.checked_sub(1)?))
        .map(|last| paging::history_cursor(&last.changed_by));
    Ok(json!({
        "branch": branch,
        "key": key,
        "changes": page.into_rows(),
        "more": next.is_some(),
        "next": next,
    }))
}

/// Keys the token cannot read are left out rather than refused, so a diff
/// across many keys shows the agent its own part. A token that allows
/// nothing at all, such as an expired one, is refused. `omitted_tables`
/// names the latest-value tables the diff could not cover, among those the
/// token may read.
///
/// A row holds a value from each side, `before` from `from` and `after`
/// from `to`, so the token is asked about the key on both, as `get` would
/// be. A key it may read on one side only is left out whole: half a row
/// would read as a key that was added or removed, and would still say
/// that the other side differs.
///
/// A page after the first compares the two commits its cursor names, the
/// ones the first page compared. They must be commits the names in this
/// call still lead back to: a cursor chooses where in a diff to go on, not
/// which commits are read. The branches the token is asked about come
/// from the names in the call on every page, never from the cursor, so a
/// page after the first is asked about the same branches as the first:
/// a side named by a branch reaches only commits of that branch's own
/// line, and a side named by a commit's id is asked on every branch.
fn diff<S: Storage, C: Clock>(session: &Session<S, C>, arguments: &Value) -> Outcome {
    let (from_name, to_name) = (text(arguments, "from")?, text(arguments, "to")?);
    let limit = paging::limit(arguments)?;
    let after = paging::diff_after(arguments)?;
    let store = &session.store;
    let named_from = store.resolve(from_name).map_err(|e| e.to_string())?;
    let named_to = store.resolve(to_name).map_err(|e| e.to_string())?;
    let (from, to) = match &after {
        None => (named_from, named_to),
        Some(cursor)
            if store.is_on_line_of(&cursor.from, &named_from)
                && store.is_on_line_of(&cursor.to, &named_to) =>
        {
            (cursor.from, cursor.to)
        }
        Some(_) => return Err(paging::not_this_calls_cursor()),
    };
    let mut sides = branches_of(session, from_name);
    for branch in branches_of(session, to_name) {
        if !sides.contains(&branch) {
            sides.push(branch);
        }
    }
    let changes = store
        .diff(Some(&from), Some(&to))
        .map_err(|e| e.to_string())?;
    let last_key = after.as_ref().map(|cursor| cursor.last_key.as_slice());
    let (page, next_key) = diff_page(session, &sides, &changes, last_key, limit)?;
    let next = next_key.map(|key| {
        let last_key = key.to_vec();
        DiffCursor { from, to, last_key }.text()
    });
    let mut omitted = Vec::new();
    for table in store.omitted_tables(Some(&from), Some(&to)) {
        if readable(session, &sides, &table)? {
            omitted.push(shown(Some(&table)));
        }
    }
    Ok(json!({
        "from": from_name,
        "to": to_name,
        "changes": page.into_rows(),
        "more": next.is_some(),
        "next": next,
        "omitted_tables": omitted,
    }))
}

/// The page of `changes`, which are in key order, after `last_key`: the
/// ones the token may read on every one of `branches`, each asked of the
/// token here. With it, the last key shown when a readable one remains
/// after the page.
///
/// How many remain is not said. Every key costs a question to the token
/// for each branch, and a count that skipped the question would tell the
/// agent how many keys it cannot read have changed.
fn diff_page<'c, S: Storage, C: Clock>(
    session: &Session<S, C>,
    branches: &[String],
    changes: &'c [ValueChange],
    last_key: Option<&[u8]>,
    limit: usize,
) -> Result<(Page, Option<&'c [u8]>), String> {
    let allowed = |change: &ValueChange| -> Result<bool, String> {
        match std::str::from_utf8(&change.key) {
            Ok(key) => may_read(session, branches, key),
            Err(_) => Ok(false),
        }
    };
    // Asked of one key wherever the page starts, so a token that allows
    // nothing is refused even when no change lies where it could read.
    let is_text = |change: &&ValueChange| std::str::from_utf8(&change.key).is_ok();
    if let Some(first) = changes.iter().find(is_text) {
        allowed(first)?;
    }
    // No key outside the prefix the token was issued for can be read, and
    // the keys inside it lie together: the rest are passed over unasked.
    // Without this a token for one player would be asked about every key
    // of a large diff to learn that nothing more is its own.
    let prefix = session.holder.key_prefix.as_bytes();
    let start = changes.partition_point(|change| {
        *change.key < *prefix || last_key.is_some_and(|last| *change.key <= *last)
    });
    let mut page = Page::new(limit);
    let mut last_shown = None;
    for change in changes[start..]
        .iter()
        .take_while(|change| change.key.starts_with(prefix))
    {
        if !allowed(change)? {
            continue;
        }
        if !page.has_room() {
            return Ok((page, last_shown));
        }
        page.push(report::value_change(change));
        last_shown = Some(&*change.key);
    }
    Ok((page, None))
}

/// The branches the token is asked about for a side of a diff named
/// `revision`, as [`Store::resolve`] reads the name: a branch, or a branch
/// and `~n`, is that branch. A commit's id names no branch, and a token
/// kept off a branch must not read that branch's commits by their ids, so
/// it is asked about every branch.
///
/// [`Store::resolve`]: crate::store::Store::resolve
fn branches_of<S: Storage, C: Clock>(session: &Session<S, C>, revision: &str) -> Vec<String> {
    let exists = |name: &str| session.store.branches().any(|branch| branch == name);
    let branch = match revision.rsplit_once('~') {
        Some((branch, back)) if back.parse::<usize>().is_ok() => branch,
        _ => revision,
    };
    if exists(branch) {
        vec![branch.to_owned()]
    } else {
        session.store.branches().map(str::to_owned).collect()
    }
}

/// Whether the token may read `key` on every one of `branches`. A token
/// that allows nothing is refused.
fn may_read<S: Storage, C: Clock>(
    session: &Session<S, C>,
    branches: &[String],
    key: &str,
) -> Result<bool, String> {
    for branch in branches {
        match session.check(Operation::Read, branch, key) {
            Ok(()) => {}
            Err(Denied::OutOfScope) => return Ok(false),
            Err(denied) => return Err(refused(denied)),
        }
    }
    Ok(true)
}

/// Whether the token may read some key of `table` on every one of
/// `branches`, asked as a read of each key [`probes`] makes, so every check
/// of the token counts: expiry, the operation, its narrowings. A token
/// narrowed below what its issuer granted may be told no for a table it
/// reaches; it is never told yes for one it does not. A token that allows
/// nothing is refused.
fn readable<S: Storage, C: Clock>(
    session: &Session<S, C>,
    branches: &[String],
    table: &[u8],
) -> Result<bool, String> {
    let holder = &session.holder;
    for key in probes(&holder.key_prefix, &holder.columns, table) {
        if may_read(session, branches, &key)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Keys of `table` that the issuer's `prefix` and `columns` allow: one per
/// column, under the prefix where it lies inside the table, under the
/// table where the table lies inside the prefix. None when the two do not
/// meet, or the table is not text, as keys a token names are.
pub(super) fn probes(prefix: &str, columns: &[String], table: &[u8]) -> Vec<String> {
    let Ok(table) = std::str::from_utf8(table) else {
        return Vec::new();
    };
    let root = format!("{table}/");
    let base = if root.starts_with(prefix) {
        root
    } else if prefix.starts_with(&root) {
        prefix.to_owned()
    } else {
        return Vec::new();
    };
    let separator = if base.ends_with('/') { "" } else { "/" };
    columns
        .iter()
        .map(|column| format!("{base}{separator}{column}"))
        .collect()
}

/// Every key is checked before anything is written, so a commit with one
/// key outside the token writes nothing, not even the branch.
fn commit<S: Storage, C: Clock>(session: &mut Session<S, C>, arguments: &Value) -> Outcome {
    let branch = session.holder.branch.clone();
    if let Some(other) = arguments.as_object().and_then(|fields| {
        fields
            .keys()
            .find(|name| !COMMIT_ARGUMENTS.contains(&name.as_str()))
    }) {
        return Err(format!(
            "commit takes no {other:?}: it writes to the token's branch, {branch}"
        ));
    }
    let why = text(arguments, "why")?.trim();
    if why.is_empty() {
        return Err("why must say why".to_owned());
    }
    let edits = edits(arguments)?;
    let expected = only_if::parse(arguments)?;
    for edit in &edits {
        let key = std::str::from_utf8(&edit.key).expect("keys are read from JSON text");
        session
            .check(Operation::Write, &branch, key)
            .map_err(refused)?;
    }
    let exists = session.store.branches().any(|name| name == branch);
    if let Some(expected) = &expected {
        // The branch holds nothing until it is made from main, so main
        // is what a first commit is compared with.
        let compared = if exists { branch.as_str() } else { MAIN_BRANCH };
        only_if::check_readable(session, compared, expected)?;
    }
    // Before the branch is made: a commit the store would refuse must
    // leave nothing behind, not even an empty branch.
    if let Some(edit) = edits
        .iter()
        .find(|edit| session.store.engine_of(&edit.key).is_plain())
    {
        return Err(format!(
            "{:?} is in a table that keeps no history; write it with put",
            String::from_utf8_lossy(&edit.key)
        ));
    }
    if !exists {
        // The same goes for a commit that expected another value than
        // main holds. Nothing else writes this store between this look
        // and the commit: the session has it to itself.
        if let Some(expected) = &expected {
            only_if::require_held(&session.store, MAIN_BRANCH, expected)?;
        }
        session
            .store
            .create_branch(&branch, MAIN_BRANCH)
            .map_err(|e| e.to_string())?;
    }
    let provenance = Provenance {
        who: session.holder.subject.clone(),
        why: why.to_owned(),
        approved_by: None,
    };
    let store = &mut session.store;
    let id = match expected.clone() {
        None => store.commit(&branch, edits, provenance),
        Some(expected) => store.commit_if(&branch, edits, provenance, expected),
    }
    .map_err(|error| only_if::explained(store, Some(&branch), expected.as_ref(), &error))?;
    Ok(json!({"branch": branch, "commit": short(&id)}))
}

/// A write to tables that keep no history, straight to the store: the
/// one write an agent makes that no branch holds for review. The token
/// decides as it does for a commit, asked about the agent's own branch.
fn put<S: Storage, C: Clock>(session: &mut Session<S, C>, arguments: &Value) -> Outcome {
    if let Some(other) = arguments.as_object().and_then(|fields| {
        fields
            .keys()
            .find(|name| !PUT_ARGUMENTS.contains(&name.as_str()))
    }) {
        return Err(format!(
            "put takes no {other:?}: it writes no branch and keeps no reason"
        ));
    }
    let edits = edits(arguments)?;
    let expected = only_if::parse(arguments)?;
    for edit in &edits {
        let key = std::str::from_utf8(&edit.key).expect("keys are read from JSON text");
        session
            .check(Operation::Write, &session.holder.branch, key)
            .map_err(refused)?;
    }
    if let Some(expected) = &expected {
        // Such a key holds one value on every branch; the token is
        // asked about the branch a `get` of it would read.
        let branch = read_branch(session, &Value::Null)?;
        only_if::check_readable(session, &branch, expected)?;
        only_if::require_no_history(&session.store, expected)?;
    }
    let written = edits.len();
    let store = &mut session.store;
    match expected.clone() {
        None => store.put(edits),
        Some(expected) => store.put_if(edits, expected),
    }
    .map_err(|error| only_if::explained(store, None, expected.as_ref(), &error))?;
    Ok(json!({"written": written}))
}

/// The keys `set` gives values and the keys `remove` takes away, in that
/// order. At least one.
fn edits(arguments: &Value) -> Result<Vec<Edit>, String> {
    let mut edits = Vec::new();
    match arguments.get("set") {
        None => {}
        Some(Value::Object(values)) => {
            for (key, value) in values {
                let Value::String(value) = value else {
                    return Err(format!("the value of {key:?} must be a string"));
                };
                edits.push(Edit {
                    key: key.as_bytes().to_vec(),
                    value: Some(value.as_bytes().to_vec()),
                });
            }
        }
        Some(_) => return Err("set must be an object of keys and values".to_owned()),
    }
    match arguments.get("remove") {
        None => {}
        Some(Value::Array(keys)) => {
            for key in keys {
                let Value::String(key) = key else {
                    return Err("remove must list keys as strings".to_owned());
                };
                edits.push(Edit {
                    key: key.as_bytes().to_vec(),
                    value: None,
                });
            }
        }
        Some(_) => return Err("remove must be a list of keys".to_owned()),
    }
    if edits.is_empty() {
        return Err("nothing to commit: give set or remove".to_owned());
    }
    Ok(edits)
}

/// The branch named in the arguments, or else the token's own branch once
/// it exists, or else main.
fn read_branch<S: Storage, C: Clock>(
    session: &Session<S, C>,
    arguments: &Value,
) -> Result<String, String> {
    let exists = |name: &str| session.store.branches().any(|branch| branch == name);
    match arguments.get("branch") {
        Some(Value::String(branch)) if exists(branch) => Ok(branch.clone()),
        Some(Value::String(branch)) => Err(format!("no branch {branch:?}")),
        Some(_) => Err("branch must be a string".to_owned()),
        None if exists(&session.holder.branch) => Ok(session.holder.branch.clone()),
        None => Ok(MAIN_BRANCH.to_owned()),
    }
}

fn text<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, String> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{name} is required and must be a string"))
}

pub(super) fn refused(denied: Denied) -> String {
    format!("refused: {denied}")
}

#[cfg(test)]
mod tests {
    use super::probes;

    #[test]
    fn probes_lie_where_the_prefix_and_the_table_meet() {
        let columns = ["gems".to_owned(), "x".to_owned()];
        let cases: [(&str, &[u8], &[&str]); 8] = [
            ("", b"pos", &["pos/gems", "pos/x"]),
            ("po", b"pos", &["pos/gems", "pos/x"]),
            ("pos", b"pos", &["pos/gems", "pos/x"]),
            ("pos/", b"pos", &["pos/gems", "pos/x"]),
            ("pos/42/", b"pos", &["pos/42/gems", "pos/42/x"]),
            ("pos/4", b"pos", &["pos/4/gems", "pos/4/x"]),
            ("player/42/", b"pos", &[]),
            ("", &[0xff, 0xfe], &[]),
        ];
        for (prefix, table, expected) in cases {
            assert_eq!(probes(prefix, &columns, table), expected, "{prefix:?}");
        }
        assert_eq!(probes("pos", &columns, b"posx"), ["posx/gems", "posx/x"]);
        assert!(probes("po", &[], b"pos").is_empty(), "no columns, no keys");
    }
}
