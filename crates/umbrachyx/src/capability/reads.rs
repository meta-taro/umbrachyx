//! What a token may read, asked the same way wherever a token reads: by
//! an agent's MCP session and by a connection to the server that sent
//! `AUTH`. A token narrowed for one must mean the same over the other.
//!
//! Every answer is [`Verified::authorize`]'s. A key the token cannot read
//! is `false` here, so a listing leaves it out; a token that allows
//! nothing at all, such as an expired one, is an error, so a listing is
//! refused rather than answered empty.

use std::time::SystemTime;

use super::{Denied, Holder, MAIN_BRANCH, Operation, Request, Scope, Verified};

/// A token and its holder, for asking what it may read.
#[derive(Clone, Copy)]
pub struct Reads<'a> {
    token: &'a Verified,
    holder: &'a Holder,
}

impl<'a> Reads<'a> {
    pub fn new(token: &'a Verified, holder: &'a Holder) -> Self {
        Self { token, holder }
    }

    pub fn holder(&self) -> &'a Holder {
        self.holder
    }

    /// Asks the token whether this one key may be read, written or
    /// approved on `branch`. The column is the last part of the key, as
    /// in `player/42/gems`. The purpose is the token's own.
    pub fn check(&self, operation: Operation, branch: &str, key: &str) -> Result<(), Denied> {
        let column = key.rsplit('/').next().unwrap_or(key);
        self.token.authorize(&Request {
            operation,
            branch,
            key,
            column,
            purpose: &self.holder.purpose,
            now: SystemTime::now(),
        })
    }

    /// Whether the token may read `key` on every one of `branches`, and
    /// there is one: no branch is nowhere to read. A token that allows
    /// nothing is refused.
    ///
    /// A key refused for its branch is `false`, as one out of scope is:
    /// a listing asks [`Reads::reaches`] first, once, so that a token
    /// kept off a branch is refused there whatever the branch holds. A
    /// refusal that came only where one of the token's keys lies would
    /// say that one does.
    pub fn key<B: AsRef<str>>(&self, branches: &[B], key: &str) -> Result<bool, Denied> {
        if branches.is_empty() {
            return Ok(false);
        }
        for branch in branches {
            match self.check(Operation::Read, branch.as_ref(), key) {
                Ok(()) => {}
                Err(Denied::OutOfScope | Denied::OffBranch) => return Ok(false),
                Err(denied) => return Err(denied),
            }
        }
        Ok(true)
    }

    /// Refuses a token its holder kept off one of `branches`, and one
    /// that allows nothing whatever is asked, before anything of those
    /// branches is looked at. It names no key, so the answer is the same
    /// whatever the branches hold.
    pub fn reaches<B: AsRef<str>>(&self, branches: &[B]) -> Result<(), Denied> {
        for branch in branches {
            match self.check(Operation::Read, branch.as_ref(), "") {
                Ok(()) | Err(Denied::OutOfScope | Denied::MainBranch) => {}
                Err(denied) => return Err(denied),
            }
        }
        Ok(())
    }

    /// Whether the token may read some key of `table` on every one of
    /// `branches`, asked as a read of each key [`probes`] makes, so every
    /// check of the token counts: expiry, the operation, its narrowings.
    /// A token narrowed below what its issuer granted may be told no for
    /// a table it reaches; it is never told yes for one it does not. A
    /// token that allows nothing is refused.
    pub fn table<B: AsRef<str>>(&self, branches: &[B], table: &[u8]) -> Result<bool, Denied> {
        for key in probes(&self.holder.key_prefix, &self.holder.columns, table) {
            if self.key(branches, &key)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Refuses a token that allows nothing whatever is asked: expired,
    /// or one whose check cannot be made. Asked before an answer that
    /// names no key, which would otherwise be given to such a token.
    pub fn still_valid(&self) -> Result<(), Denied> {
        match self.check(Operation::Read, &self.holder.branch, "") {
            Err(
                denied @ (Denied::Expired
                | Denied::Invalid
                | Denied::TooCostly
                | Denied::Unfinished),
            ) => Err(denied),
            Ok(()) | Err(Denied::OutOfScope | Denied::MainBranch | Denied::OffBranch) => Ok(()),
        }
    }

    /// Whether the token may approve every key: its keys are not
    /// narrowed to a prefix, and it may approve on main. Approving is not
    /// held to columns, so such a token may approve whatever any change
    /// touches. A token that allows nothing is refused.
    pub fn approves_everything(&self) -> Result<bool, Denied> {
        let scope = self.scope()?;
        Ok(scope.key_prefix.as_deref() == Some("")
            && self.check(Operation::Approve, MAIN_BRANCH, "").is_ok())
    }

    /// The keys a listing need look at for this token ([`Scope::admits`]),
    /// refused for a token that allows nothing. It chooses what is passed
    /// over unasked; what is shown is still asked of the token, key by
    /// key.
    pub fn scope(&self) -> Result<Scope, Denied> {
        self.still_valid()?;
        self.token.scope()
    }
}

/// Keys of `table` that the issuer's `prefix` and `columns` allow: one per
/// column, under the prefix where it lies inside the table, under the
/// table where the table lies inside the prefix. None when the two do not
/// meet, or the table is not text, as keys a token names are.
pub fn probes(prefix: &str, columns: &[String], table: &[u8]) -> Vec<String> {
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

/// The branches a token is asked about for a side of a diff named
/// `revision`, as `Store::resolve` reads the name: a branch, or a branch
/// and `~n`, is that branch. A commit's id names no branch, and a token
/// kept off a branch must not read that branch's commits by their ids, so
/// it is asked about every one of `branches`, the store's.
pub fn sides(branches: &[&str], revision: &str) -> Vec<String> {
    let branch = match revision.rsplit_once('~') {
        Some((branch, back)) if back.parse::<usize>().is_ok() => branch,
        _ => revision,
    };
    if branches.contains(&branch) {
        vec![branch.to_owned()]
    } else {
        branches.iter().map(|&name| name.to_owned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{probes, sides};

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

    #[test]
    fn a_side_named_by_a_branch_is_that_branch_and_any_other_name_is_every_branch() {
        let branches = ["main", "agent/support"];

        assert_eq!(sides(&branches, "main"), ["main"]);
        assert_eq!(sides(&branches, "agent/support~2"), ["agent/support"]);
        assert_eq!(sides(&branches, "0123abcd"), branches);
        assert_eq!(sides(&branches, "main~x"), branches);
    }
}
