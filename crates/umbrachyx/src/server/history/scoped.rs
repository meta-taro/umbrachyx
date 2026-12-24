//! The history commands for a connection that sent `AUTH`: each answers
//! what the connection's token may read and nothing that says what lies
//! outside it, as the MCP session's tools do for the same token.
//!
//! One key (`UMBRA.HISTORY`) is refused when the token cannot read it,
//! before the key is looked at. A listing leaves out what the token
//! cannot read: `UMBRA.CELLS` and `UMBRA.DIFF` the keys, `UMBRA.LOG` the
//! commits that changed no key it may read, `UMBRA.TABLES` and
//! `omitted_tables` the tables it does not reach. A diff asks about each
//! key on both of its sides and leaves out a key readable on one only:
//! half a row would still say that the other side differs.
//!
//! A token its holder kept off a branch is refused a listing of it before
//! anything of the branch is looked at, so the refusal is the same
//! whether or not a key of the token's is there. For a diff that is
//! before its names are looked up: a commit's id stands for every branch,
//! and such a token is refused the same whether or not the commit exists.
//!
//! `next` and `more` are worked out from what the token may read, so
//! neither says how many keys it may not. One thing is not hidden: `more`
//! of `UMBRA.LOG` says whether the branch has commits older than the page
//! looked at, whoever made them.
//!
//! The token is asked here, on the thread that serves the connection: a
//! check that biscuit makes takes about 20 µs, and a page of them on the
//! committer's thread would hold the writes back. The store is asked in turns for the same
//! reason, each reading a bounded number of entries, and only of the keys
//! the token is for ([`Scope::admits`]), so a token for one player does
//! not walk a branch of millions.

use serde_json::{Value, json};

use super::{MAX_PAGE, NOTHING, Question, Refusal, ask, branches, named, require_branch};
use crate::capability::{self, Denied, Operation, Reads, Scope};
use crate::log::Engine;
use crate::report;
use crate::server::resp::Reply;
use crate::server::session::no_permission;
use crate::store::{CommitId, Inspect, StoreError, ValueChange, Walk, Writer};
use crate::tree::Bytes;

/// The most entries one question to the store reads while it looks for a
/// page of cells.
const READ_AT_ONCE: usize = 16 * MAX_PAGE;

/// How many commits one question to the store works out the changed keys
/// of.
const COMMITS_AT_ONCE: usize = 64;

/// Why a question from a token has no answer.
enum Stopped {
    Token(Denied),
    Refused(Refusal),
}

impl From<Denied> for Stopped {
    fn from(denied: Denied) -> Self {
        Self::Token(denied)
    }
}

impl From<Refusal> for Stopped {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<StoreError> for Stopped {
    fn from(error: StoreError) -> Self {
        Self::Refused(Refusal::Store(error))
    }
}

/// Why a question has no answer, as the caller is told it.
pub(super) enum Unanswered {
    /// The token refused it.
    ByToken(Reply),
    /// Anything else: an unknown branch, a store that keeps no past.
    Other(Reply),
}

/// The answer, or the refusal to send instead.
pub(super) fn answer(
    writer: &Writer,
    served: &str,
    reads: &Reads<'_>,
    question: &Question,
) -> Result<Value, Unanswered> {
    match answer_to(writer, served, reads, question) {
        Ok(answer) => Ok(answer),
        Err(Stopped::Token(denied)) => Err(Unanswered::ByToken(no_permission(denied))),
        Err(Stopped::Refused(refusal)) => Err(Unanswered::Other(refusal.reply())),
    }
}

fn answer_to(
    writer: &Writer,
    served: &str,
    reads: &Reads<'_>,
    question: &Question,
) -> Result<Value, Stopped> {
    match question {
        // Any token may ask which branches there are: it reads by
        // branch, and what it reads of each is asked key by key.
        Question::Branches => {
            reads.still_valid()?;
            put(writer, |store| Ok(branches(store, served)))
        }
        Question::Tables => tables(writer, served, reads),
        Question::Cells { branch, after } => cells(writer, reads, branch, after.as_deref()),
        Question::History { branch, key } => {
            let text = std::str::from_utf8(key).map_err(|_| Denied::OutOfScope)?;
            reads.check(Operation::Read, branch, text)?;
            put(writer, |store| ask(store, served, question))
        }
        Question::Log { branch } => log(writer, reads, branch),
        Question::Diff { from, to } => diff(writer, reads, from, to),
    }
}

/// Asks the store, on the committer's thread.
fn put<T>(
    writer: &Writer,
    question: impl FnOnce(&dyn Inspect) -> Result<T, Refusal>,
) -> Result<T, Stopped> {
    Ok(writer.ask(question)??)
}

fn past(store: &dyn Inspect) -> Result<(), Refusal> {
    if store.keeps_history() {
        Ok(())
    } else {
        Err(Refusal::CurrentValuesOnly)
    }
}

/// Whether the token may read `key` on every one of `branches`. Keys a
/// token names are text.
fn readable<B: AsRef<str>>(reads: &Reads<'_>, branches: &[B], key: &[u8]) -> Result<bool, Denied> {
    match std::str::from_utf8(key) {
        Ok(key) => reads.key(branches, key),
        Err(_) => Ok(false),
    }
}

/// Those of `tables` the token reaches, as JSON shows keys.
fn reached<B: AsRef<str>>(
    reads: &Reads<'_>,
    branches: &[B],
    tables: &[Vec<u8>],
) -> Result<Vec<Value>, Denied> {
    let mut names = Vec::new();
    for table in tables {
        if reads.table(branches, table)? {
            names.push(report::shown(Some(table)));
        }
    }
    Ok(names)
}

/// The declared tables the token reaches on the branch served.
fn tables(writer: &Writer, served: &str, reads: &Reads<'_>) -> Result<Value, Stopped> {
    reads.reaches(&[served])?;
    reads.still_valid()?;
    let (declared, keeps_history) =
        put(writer, |store| Ok((store.tables(), store.keeps_history())))?;
    let mut tables = Vec::new();
    for (name, engine) in &declared {
        if reads.table(&[served], name)? {
            tables.push(json!({"name": report::shown(Some(name)), "engine": engine.name()}));
        }
    }
    Ok(json!({
        "default": Engine::History.name(),
        "tables": tables,
        "keeps_history": keeps_history,
    }))
}

/// One page of the cells the token may read. `next` is the last of them
/// when another follows, so it never names a key outside the token.
fn cells(
    writer: &Writer,
    reads: &Reads<'_>,
    branch: &str,
    after: Option<&[u8]>,
) -> Result<Value, Stopped> {
    reads.reaches(&[branch])?;
    let scope = reads.scope()?;
    let admits = |key: &[u8]| scope.admits(key);
    let mut after = after.map(Bytes::from);
    let mut rows: Vec<(Bytes, Value)> = Vec::new();
    let omitted = loop {
        let (found, resume, omitted) = put(writer, |store| {
            past(store)?;
            require_branch(store, branch)?;
            let (cells, resume) = match &scope.key_prefix {
                Some(prefix) => store.cells_within(&Walk {
                    branch,
                    prefix: prefix.as_bytes(),
                    after: after.as_deref(),
                    admits: &admits,
                    limit: MAX_PAGE + 1,
                    examine: READ_AT_ONCE,
                }),
                None => (Vec::new(), None),
            };
            let found: Vec<(Bytes, Value)> = cells
                .iter()
                .filter_map(|(key, cell)| {
                    let mut shown = report::change(cell, store.commit_info(&cell.changed_by)?);
                    shown["key"] = report::shown(Some(key));
                    Some((key.clone(), shown))
                })
                .collect();
            Ok((found, resume, store.tables_without_history()))
        })?;
        for (key, row) in found {
            if rows.len() <= MAX_PAGE && readable(reads, &[branch], &key)? {
                rows.push((key, row));
            }
        }
        match resume {
            Some(key) if rows.len() <= MAX_PAGE => after = Some(key),
            _ => break omitted,
        }
    };
    let has_more = rows.len() > MAX_PAGE;
    rows.truncate(MAX_PAGE);
    let next = rows
        .last()
        .filter(|_| has_more)
        .map(|(key, _)| report::shown(Some(key)));
    let cells: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
    Ok(json!({
        "branch": branch,
        "cells": cells,
        "next": next,
        "omitted_tables": reached(reads, &[branch], &omitted)?,
    }))
}

/// The commits among the newest page of the branch's own line that
/// changed a key the token may read there: the ones the history of such
/// a key would show.
fn log(writer: &Writer, reads: &Reads<'_>, branch: &str) -> Result<Value, Stopped> {
    reads.reaches(&[branch])?;
    let scope = reads.scope()?;
    let mut commits: Vec<(CommitId, Option<CommitId>, Value)> = put(writer, |store| {
        past(store)?;
        require_branch(store, branch)?;
        Ok(store
            .log(branch, MAX_PAGE + 1)
            .iter()
            .map(|info| (info.id, info.parent, report::commit(info)))
            .collect())
    })?;
    let more = commits.len() > MAX_PAGE;
    commits.truncate(MAX_PAGE);
    let mut shown = Vec::new();
    for some in commits.chunks(COMMITS_AT_ONCE) {
        let changed: Vec<Vec<Bytes>> = put(writer, |store| {
            Ok(some
                .iter()
                .map(|(id, parent, _)| changed_keys(store, parent.as_ref(), id, &scope))
                .collect())
        })?;
        for ((_, _, commit), keys) in some.iter().zip(&changed) {
            if any_readable(reads, branch, keys)? {
                shown.push(commit.clone());
            }
        }
    }
    Ok(json!({"branch": branch, "commits": shown, "more": more}))
}

/// The keys a commit changed that the token is for. A commit whose
/// changes cannot be worked out has none, and is left out.
fn changed_keys(
    store: &dyn Inspect,
    parent: Option<&CommitId>,
    id: &CommitId,
    scope: &Scope,
) -> Vec<Bytes> {
    store
        .diff(parent, Some(id))
        .map(|changes| {
            changes
                .into_iter()
                .map(|change| change.key)
                .filter(|key| scope.admits(key))
                .collect()
        })
        .unwrap_or_default()
}

fn any_readable(reads: &Reads<'_>, branch: &str, keys: &[Bytes]) -> Result<bool, Denied> {
    for key in keys {
        if readable(reads, &[branch], key)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The first page of changed keys the token may read on both sides.
/// `more` says another such key was left out, not how many keys were.
fn diff(writer: &Writer, reads: &Reads<'_>, from: &str, to: &str) -> Result<Value, Stopped> {
    // The branches the names stand for, and the token asked about them,
    // before either name is looked up: a token kept off a branch is told
    // the same of a commit there is and of one there is not.
    let sides = put(writer, |store| {
        past(store)?;
        Ok(sides(&store.branches(), from, to))
    })?;
    reads.reaches(&sides)?;
    let scope = reads.scope()?;
    let (changes, omitted) = put(writer, |store| {
        let (from_id, to_id) = (named(store, from)?, named(store, to)?);
        let changes: Vec<ValueChange> = store
            .diff(from_id.as_ref(), to_id.as_ref())?
            .into_iter()
            .filter(|change| scope.admits(&change.key))
            .collect();
        let omitted = store.omitted_tables(from_id.as_ref(), to_id.as_ref());
        Ok((changes, omitted))
    })?;
    let mut shown = Vec::new();
    let mut more = false;
    for change in &changes {
        if !readable(reads, &sides, &change.key)? {
            continue;
        }
        if shown.len() == MAX_PAGE {
            more = true;
            break;
        }
        shown.push(report::value_change(change));
    }
    Ok(json!({
        "from": from,
        "to": to,
        "changes": shown,
        "more": more,
        "omitted_tables": reached(reads, &sides, &omitted)?,
    }))
}

/// The branches the token is asked about for a diff, each once
/// ([`capability::sides`]). What names the state before any commit holds
/// nothing to read and adds none.
fn sides(branches: &[&str], from: &str, to: &str) -> Vec<String> {
    let mut sides = Vec::new();
    for name in [from, to] {
        if name == NOTHING && !branches.contains(&name) {
            continue;
        }
        for branch in capability::sides(branches, name) {
            if !sides.contains(&branch) {
                sides.push(branch);
            }
        }
    }
    sides
}

#[cfg(test)]
mod tests {
    use super::sides;

    #[test]
    fn the_state_before_any_commit_is_no_side_unless_a_branch_is_called_so() {
        let branches = ["main", "agent/support"];

        assert_eq!(sides(&branches, "-", "agent/support"), ["agent/support"]);
        assert_eq!(sides(&branches, "main", "main~1"), ["main"]);
        assert_eq!(sides(&branches, "0123abcd", "main"), branches);
        assert!(sides(&branches, "-", "-").is_empty());
        assert_eq!(sides(&["main", "-"], "-", "main"), ["-", "main"]);
    }
}
