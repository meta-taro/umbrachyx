//! The commands a viewer sends to list keys and open one: `SCAN`, `TYPE`
//! and `TTL`, on the branch the server serves.
//!
//! Every value is a string and none expires, so `TYPE` says `string` and
//! `TTL` says `-1` for a key that holds a value, erased or not, and `none`
//! and `-2` for one that does not, as Redis does. They read the latest view,
//! as `GET` does, so they never wait for the committer.
//!
//! A `SCAN` cursor counts the entries of the branch's tree already walked.
//! A key added or removed before the cursor between two calls moves the
//! rest by one, so a walk may then return a key twice or miss one, which
//! Redis also allows for keys changed during a walk. Finding where a cursor
//! points reads the entries before it.
//!
//! The keys of tables that keep no history come last, the same on every
//! branch, in no order. For them a walk promises less than Redis does: a
//! key added or removed during the walk can reorder the others, so a key
//! that never changed may be returned twice or missed. A walk with
//! nothing written to those tables meanwhile returns each key once.

//! A replica started to keep current values only holds every key as
//! those tables hold theirs, so all of the above goes for every key
//! there: its walk has no order, a cursor does not outlive a restart,
//! and a write that arrives from the primary during a walk can make it
//! return a key twice or miss one.
//!
//! A connection that sent `AUTH` is answered for the keys its token may
//! read. `TYPE` and `TTL` of any other are refused, in the same words
//! whether or not the key holds a value. `SCAN` lists only keys the token
//! may read, and its cursor counts only the keys the token is for (under
//! its prefix, in its columns), so neither the keys of a page nor the
//! number that names a place says how many other keys the branch holds.
//! Finding the place still reads the entries before it.

use super::reads::Recorder;
use super::resp::Reply;
use super::session::{self, Session, no_permission};
use crate::capability::{Denied, Reads};
use crate::glob;
use crate::reads_report::ReadOf;
use crate::store::View;
use crate::tree::Bytes;

/// Entries one `SCAN` reads when it is not given `COUNT`, as in Redis.
const DEFAULT_COUNT: usize = 10;

/// The reply to `name`, or `None` if it is not one of these. `name` is
/// upper case.
pub(super) fn answer(
    view: &View,
    branch: &str,
    recorder: &Recorder<'_>,
    session: &Session,
    require_auth: bool,
    name: &str,
    args: &[Vec<u8>],
) -> Option<Reply> {
    if !matches!(name, "TYPE" | "TTL" | "SCAN") {
        return None;
    }
    let token = match session.reads(require_auth) {
        Ok(token) => token,
        Err(refused) => return Some(refused),
    };
    let token = token.as_ref();
    let holds =
        |key: &[u8]| session::may_read(token, branch, key).map(|()| view.contains(branch, key));
    let answered =
        |key: &[u8], reply: Reply| match recorder.note(token, ReadOf::key(name, branch, key)) {
            Ok(()) => reply,
            Err(refused) => refused,
        };
    let refused =
        |key: &[u8], refusal| recorder.refused(token, ReadOf::key(name, branch, key), refusal);
    Some(match (name, args) {
        ("TYPE", [key]) => match holds(key) {
            Ok(holds) => answered(key, Reply::Simple(if holds { "string" } else { "none" })),
            Err(refusal) => refused(key, refusal),
        },
        ("TTL", [key]) => match holds(key) {
            Ok(holds) => answered(key, Reply::Integer(if holds { -1 } else { -2 })),
            Err(refusal) => refused(key, refusal),
        },
        ("SCAN", [cursor, options @ ..]) => match scan(view, branch, token, cursor, options) {
            // What it asked for is its pattern; the number, the keys it
            // returned.
            Ok((reply, pattern, listed)) => {
                match recorder.note(token, ReadOf::listing(name, branch, pattern, listed)) {
                    Ok(()) => reply,
                    Err(refused) => refused,
                }
            }
            Err(Scanned::Refused(refusal, pattern)) => {
                recorder.refused(token, ReadOf::listing(name, branch, pattern, 0), refusal)
            }
            Err(Scanned::Malformed(reply)) => reply,
        },
        ("TYPE" | "TTL" | "SCAN", _) => Reply::Error(format!(
            "ERR wrong number of arguments for '{}' command",
            name.to_ascii_lowercase()
        )),
        _ => return None,
    })
}

/// Why a `SCAN` was not answered.
enum Scanned<'o> {
    /// The token refused it; what it asked for.
    Refused(Reply, &'o [u8]),
    /// Its arguments were not a `SCAN`'s.
    Malformed(Reply),
}

/// The reply to a `SCAN`, with its pattern and how many keys it returned.
fn scan<'o>(
    view: &View,
    branch: &str,
    token: Option<&Reads<'_>>,
    cursor: &[u8],
    options: &'o [Vec<u8>],
) -> Result<(Reply, &'o [u8], usize), Scanned<'o>> {
    let Some(skip) = std::str::from_utf8(cursor)
        .ok()
        .and_then(|cursor| cursor.parse::<usize>().ok())
    else {
        return Err(Scanned::Malformed(Reply::Error(
            "ERR invalid cursor".to_owned(),
        )));
    };
    let Some((pattern, count)) = scan_options(options) else {
        return Err(Scanned::Malformed(Reply::Error(
            "ERR syntax error".to_owned(),
        )));
    };
    let (keys, has_more) = match token {
        None => view.keys(branch, skip, count),
        Some(token) => match keys_of(view, branch, token, skip, count) {
            Ok(found) => found,
            Err(denied) => {
                return Err(Scanned::Refused(
                    no_permission(denied),
                    pattern.unwrap_or_default(),
                ));
            }
        },
    };
    let next = if has_more { skip + count } else { 0 };
    let keys: Vec<Reply> = keys
        .into_iter()
        .filter(|key| pattern.is_none_or(|pattern| glob::matches(pattern, key)))
        .map(|key| Reply::Bulk(Some(key.to_vec())))
        .collect();
    let listed = keys.len();
    let reply = Reply::Array(vec![
        Reply::Bulk(Some(next.to_string().into_bytes())),
        Reply::Array(keys),
    ]);
    Ok((reply, pattern.unwrap_or_default(), listed))
}

/// One page of a walk by a connection held to `token`: of the `count`
/// keys the token is for after the first `skip` of them, the ones it may
/// read, each asked of it here; and whether more of its keys follow.
fn keys_of(
    view: &View,
    branch: &str,
    token: &Reads<'_>,
    skip: usize,
    count: usize,
) -> Result<(Vec<Bytes>, bool), Denied> {
    token.reaches(&[branch])?;
    let scope = token.scope()?;
    let (keys, has_more) = view.keys_where(branch, skip, count, |key| scope.admits(key));
    let mut readable = Vec::with_capacity(keys.len());
    for key in keys {
        let may_read = match std::str::from_utf8(&key) {
            Ok(text) => token.key(&[branch], text)?,
            Err(_) => false,
        };
        if may_read {
            readable.push(key);
        }
    }
    Ok((readable, has_more))
}

/// `MATCH pattern` and `COUNT n`, in either order. Anything else, such as
/// `TYPE`, is refused rather than ignored.
fn scan_options(options: &[Vec<u8>]) -> Option<(Option<&[u8]>, usize)> {
    let mut pattern = None;
    let mut count = DEFAULT_COUNT;
    let mut rest = options;
    while let [option, value, tail @ ..] = rest {
        match option.to_ascii_uppercase().as_slice() {
            b"MATCH" => pattern = Some(value.as_slice()),
            b"COUNT" => {
                count = std::str::from_utf8(value).ok()?.parse().ok()?;
                if count == 0 {
                    return None;
                }
            }
            _ => return None,
        }
        rest = tail;
    }
    rest.is_empty().then_some((pattern, count))
}
