//! Pages for the tools whose answers grow with the data: `history` and
//! `diff`. An agent holds everything it reads as context, so an answer is
//! a page, and `next` in it is what to send back as `after` for the page
//! that follows. The names are the ones the server's `UMBRA.CELLS` uses.
//!
//! A cursor names commits by their whole ids, never a position in a list
//! that writes could shift. It allows nothing: the tool asks the token
//! again on every page, and checks that the commits a cursor names are
//! ones the call's own arguments lead to.

use serde_json::Value;

use crate::store::{CommitId, hex};

/// Rows in a page when the call names no `limit`. A change in a history
/// is about 140 bytes of JSON and one in a diff about 80 with short
/// values, so a page is 4 to 7 KB, one or two thousand tokens: enough to
/// see what happened lately, small enough to ask for without thinking.
pub(super) const DEFAULT_LIMIT: usize = 50;

/// The most rows a call can ask for: about 28 KB of short history rows,
/// some seven thousand tokens. A larger `limit` is brought down to this
/// rather than refused, and the answer says more remain.
pub(super) const MAX_LIMIT: usize = 200;

/// A page ends once its rows reach this size, whatever `limit` says:
/// values are as long as they are, so a count of rows alone bounds
/// nothing. About 16 thousand tokens, under the 25 thousand that agent
/// hosts commonly allow one tool result. The row that crosses the line is
/// still sent, so a page always moves on, and one value longer than this
/// comes whole, alone on its page.
pub(super) const MAX_PAGE_BYTES: usize = 64 * 1024;

const HISTORY_CURSOR: &str = "h1";
const DIFF_CURSOR: &str = "d1";

/// The rows of one page, taken until it is full.
pub(super) struct Page {
    rows: Vec<Value>,
    bytes: usize,
    limit: usize,
}

impl Page {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            rows: Vec::new(),
            bytes: 0,
            limit,
        }
    }

    /// Whether another row still goes on this page.
    pub(super) fn has_room(&self) -> bool {
        self.rows.len() < self.limit && self.bytes < MAX_PAGE_BYTES
    }

    pub(super) fn push(&mut self, row: Value) {
        self.bytes += row.to_string().len();
        self.rows.push(row);
    }

    pub(super) fn into_rows(self) -> Vec<Value> {
        self.rows
    }
}

/// How many rows the call asks for: `limit`, at most [`MAX_LIMIT`], or
/// [`DEFAULT_LIMIT`] when it names none.
pub(super) fn limit(arguments: &Value) -> Result<usize, String> {
    match arguments.get("limit") {
        None | Some(Value::Null) => Ok(DEFAULT_LIMIT),
        Some(limit) => match limit.as_u64() {
            Some(0) | None => Err(format!(
                "limit must be a whole number from 1 to {MAX_LIMIT}"
            )),
            Some(limit) => Ok(usize::try_from(limit).map_or(MAX_LIMIT, |n| n.min(MAX_LIMIT))),
        },
    }
}

/// Where a history goes on: after the change this commit made.
pub(super) fn history_cursor(last: &CommitId) -> String {
    format!("{HISTORY_CURSOR}.{}", hex(last))
}

/// The commit a history's `after` names, or `None` for the first page.
pub(super) fn history_after(arguments: &Value) -> Result<Option<CommitId>, String> {
    let Some(parts) = cursor_parts(arguments, HISTORY_CURSOR)? else {
        return Ok(None);
    };
    match parts.as_slice() {
        [id] => commit_id(id).map(Some).ok_or_else(not_a_cursor),
        _ => Err(not_a_cursor()),
    }
}

/// Where a diff goes on: the two commits its first page compared, and the
/// last key shown. The commits are in it because the names the call gave,
/// such as a branch, may lead elsewhere by the next page.
pub(super) struct DiffCursor {
    pub(super) from: CommitId,
    pub(super) to: CommitId,
    pub(super) last_key: Vec<u8>,
}

impl DiffCursor {
    pub(super) fn text(&self) -> String {
        let key: String = self.last_key.iter().map(|b| format!("{b:02x}")).collect();
        format!("{DIFF_CURSOR}.{}.{}.{key}", hex(&self.from), hex(&self.to))
    }
}

/// What a diff's `after` names, or `None` for the first page.
pub(super) fn diff_after(arguments: &Value) -> Result<Option<DiffCursor>, String> {
    let Some(parts) = cursor_parts(arguments, DIFF_CURSOR)? else {
        return Ok(None);
    };
    let [from, to, key] = parts.as_slice() else {
        return Err(not_a_cursor());
    };
    match (commit_id(from), commit_id(to), unhex(key)) {
        (Some(from), Some(to), Some(last_key)) => Ok(Some(DiffCursor { from, to, last_key })),
        _ => Err(not_a_cursor()),
    }
}

/// What a cursor that reads well but leads nowhere is answered with: the
/// commits it names are not ones this call's arguments reach.
pub(super) fn not_this_calls_cursor() -> String {
    "after does not go on from a page of this call: send the same arguments as the page it \
     came from, or leave after out to start again"
        .to_owned()
}

fn not_a_cursor() -> String {
    "after must be the next of the page before, sent back unchanged".to_owned()
}

/// The parts of `after` behind the mark of this tool's cursors.
fn cursor_parts<'a>(arguments: &'a Value, mark: &str) -> Result<Option<Vec<&'a str>>, String> {
    match arguments.get("after") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(cursor)) => {
            let mut parts = cursor.split('.');
            if parts.next() != Some(mark) {
                return Err(not_a_cursor());
            }
            Ok(Some(parts.collect()))
        }
        Some(_) => Err(not_a_cursor()),
    }
}

fn commit_id(text: &str) -> Option<CommitId> {
    unhex(text)?.try_into().ok()
}

/// The bytes `text` spells in lowercase hex, as cursors are written.
fn unhex(text: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    pairs
        .iter()
        .map(|[high, low]| Some(digit(*high)? << 4 | digit(*low)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_cursor_reads_back_as_what_it_was_made_from() {
        let (from, to) = ([7; 32], [0xab; 32]);
        let cursor = DiffCursor {
            from,
            to,
            last_key: b"player/42/gems".to_vec(),
        };

        let diff = diff_after(&json!({"after": cursor.text()})).expect("reads");
        let history = history_after(&json!({"after": history_cursor(&to)})).expect("reads");

        let diff = diff.expect("has a cursor");
        assert_eq!((diff.from, diff.to), (from, to));
        assert_eq!(diff.last_key, b"player/42/gems");
        assert_eq!(history, Some(to));
    }

    #[test]
    fn a_key_that_is_empty_or_not_text_goes_in_a_cursor() {
        for key in [Vec::new(), vec![0xff, 0x00, b'.']] {
            let cursor = DiffCursor {
                from: [1; 32],
                to: [2; 32],
                last_key: key.clone(),
            };
            let read = diff_after(&json!({"after": cursor.text()})).expect("reads");
            assert_eq!(read.expect("has a cursor").last_key, key);
        }
    }

    #[test]
    fn no_after_is_the_first_page_and_anything_else_is_refused() {
        assert_eq!(history_after(&json!({})), Ok(None));
        assert!(diff_after(&json!({"after": null})).is_ok_and(|c| c.is_none()));
        let short = format!("h1.{}", "0".repeat(62));
        let upper = format!("h1.{}", "A".repeat(64));
        for after in [json!(""), json!("h1"), json!(short), json!(upper), json!(1)] {
            assert!(history_after(&json!({"after": after})).is_err(), "{after}");
        }
        let history = history_cursor(&[3; 32]);
        assert!(diff_after(&json!({"after": history})).is_err());
    }

    #[test]
    fn a_page_is_full_at_its_limit_or_its_size() {
        let mut by_rows = Page::new(2);
        by_rows.push(json!("a"));
        assert!(by_rows.has_room());
        by_rows.push(json!("b"));
        assert!(!by_rows.has_room());

        let mut by_size = Page::new(MAX_LIMIT);
        by_size.push(json!("v".repeat(MAX_PAGE_BYTES)));
        assert!(!by_size.has_room());
        assert_eq!(by_size.into_rows().len(), 1);
    }

    #[test]
    fn a_limit_is_a_count_brought_down_to_the_most() {
        assert_eq!(limit(&json!({})), Ok(DEFAULT_LIMIT));
        assert_eq!(limit(&json!({"limit": 7})), Ok(7));
        assert_eq!(limit(&json!({"limit": u64::MAX})), Ok(MAX_LIMIT));
        for bad in [json!(0), json!(-3), json!(2.5), json!("7")] {
            assert!(limit(&json!({"limit": bad})).is_err(), "{bad}");
        }
    }
}
