//! Who is on the other end of a connection. `AUTH` with a capability token
//! makes it the token's holder: the author of its writes, which the token
//! bounds, as it bounds what the connection reads. Without it, unless the
//! server requires authentication, a connection reads everything and
//! writes as `unauthenticated`.

use biscuit_auth::PublicKey;

use super::resp::Reply;
use crate::capability::{self, Denied, Holder, Operation, Reads, Verified};
use crate::store::{MAIN_BRANCH, Provenance};

/// The author recorded for a write from a connection without `AUTH`.
pub const UNAUTHENTICATED: &str = "unauthenticated";

pub(super) struct Session {
    /// The token, its signatures checked once, when it was given.
    token: Option<(Verified, Holder)>,
}

impl Session {
    pub(super) fn new() -> Self {
        Self { token: None }
    }

    /// `AUTH <token>` or `AUTH <user> <token>`, as Redis takes a password;
    /// the user name is not used. A refused token leaves the connection as
    /// it was.
    pub(super) fn authenticate(&mut self, root: Option<PublicKey>, args: &[Vec<u8>]) -> Reply {
        let Some(root) = root else {
            return Reply::Error("ERR AUTH needs the server started with --public-key".to_owned());
        };
        let text = match args {
            [token] | [_, token] => String::from_utf8_lossy(token),
            _ => {
                return Reply::Error("ERR wrong number of arguments for 'auth' command".to_owned());
            }
        };
        let token = match capability::from_text(text.trim()) {
            Ok(token) => token,
            Err(_) => return wrong_pass(),
        };
        let verified = match Verified::new(&token, root) {
            Ok(verified) => verified,
            Err(denied) => return not_taken(denied),
        };
        match verified.holder() {
            Ok(holder) => {
                self.token = Some((verified, holder));
                Reply::Simple("OK")
            }
            Err(denied) => not_taken(denied),
        }
    }

    /// Whether this connection may write `key` on `branch`: a token decides
    /// for an authenticated one; otherwise only whether the server takes
    /// writes without `AUTH`.
    pub(super) fn may_write(
        &self,
        branch: &str,
        key: &[u8],
        require_auth: bool,
    ) -> Result<(), Reply> {
        match self.reads(require_auth)? {
            Some(token) => allowed(&token, Operation::Write, branch, key),
            None => Ok(()),
        }
    }

    /// Whether this connection may read `key` on `branch`, decided as a
    /// write is. The refusal is the same whether or not the key holds a
    /// value: the token is asked before the key is looked at.
    pub(super) fn may_read(
        &self,
        branch: &str,
        key: &[u8],
        require_auth: bool,
    ) -> Result<(), Reply> {
        may_read(self.reads(require_auth)?.as_ref(), branch, key)
    }

    /// What this connection's requests are held to: its token, if it
    /// sent `AUTH`. Without one it is held to nothing, unless the server
    /// requires authentication, which refuses it.
    pub(super) fn reads(&self, require_auth: bool) -> Result<Option<Reads<'_>>, Reply> {
        match &self.token {
            Some((token, holder)) => Ok(Some(Reads::new(token, holder))),
            None if require_auth => Err(no_auth()),
            None => Ok(None),
        }
    }

    /// Whether this connection may be told how the server's backup and
    /// replicas are doing, which counts every record of the store: one
    /// held to nothing, or to a token that may approve, as a person who
    /// looks after the changes holds.
    pub(super) fn may_ask_how_the_server_does(&self, require_auth: bool) -> Result<(), Reply> {
        match self.reads(require_auth)? {
            None => Ok(()),
            Some(token) => match approves(&token) {
                Ok(true) => Ok(()),
                Ok(false) => Err(no_permission(Denied::OutOfScope)),
                Err(denied) => Err(no_permission(denied)),
            },
        }
    }

    /// The token this connection authenticated with, and its holder.
    pub(super) fn token(&self) -> Option<(&Verified, &Holder)> {
        self.token.as_ref().map(|(token, holder)| (token, holder))
    }

    /// Who and why for a write from this connection.
    pub(super) fn provenance(&self, command: &str) -> Provenance {
        let who = match &self.token {
            Some((_, holder)) => holder.subject.clone(),
            None => UNAUTHENTICATED.to_owned(),
        };
        Provenance {
            who,
            why: command.to_owned(),
            approved_by: None,
        }
    }
}

/// Whether `key` may be read on `branch` by a connection held to
/// `token`, or to nothing.
pub(super) fn may_read(token: Option<&Reads<'_>>, branch: &str, key: &[u8]) -> Result<(), Reply> {
    match token {
        Some(token) => allowed(token, Operation::Read, branch, key),
        None => Ok(()),
    }
}

/// Whether the token may approve. Asked of the token, about a key it is
/// for: what it says of itself decides nothing. A token that allows
/// nothing is refused.
pub(super) fn approves(token: &Reads<'_>) -> Result<bool, Denied> {
    let scope = token.scope()?;
    Ok(scope
        .key_prefix
        .as_deref()
        .is_some_and(|prefix| token.check(Operation::Approve, MAIN_BRANCH, prefix).is_ok()))
}

/// Whether the token may approve every key: its keys are not narrowed
/// to a prefix, and it may approve on main. Approving is not held to
/// columns, so such a token may approve whatever any change touches.
/// A token that allows nothing is refused.
pub(super) fn approves_everything(token: &Reads<'_>) -> Result<bool, Denied> {
    let scope = token.scope()?;
    Ok(scope.key_prefix.as_deref() == Some("")
        && token.check(Operation::Approve, MAIN_BRANCH, "").is_ok())
}

/// Asks the token about one key. Keys a token names are text.
fn allowed(token: &Reads<'_>, operation: Operation, branch: &str, key: &[u8]) -> Result<(), Reply> {
    let key = std::str::from_utf8(key).map_err(|_| no_permission(Denied::OutOfScope))?;
    token.check(operation, branch, key).map_err(no_permission)
}

/// What a connection without `AUTH` is answered where the server
/// requires it. The words are Redis's, which clients know.
pub(super) fn no_auth() -> Reply {
    Reply::Error("NOAUTH Authentication required.".to_owned())
}

fn wrong_pass() -> Reply {
    Reply::Error("WRONGPASS the token is not valid for this database".to_owned())
}

/// Why `AUTH` did not take a token. A token that is not this database's
/// is answered as before; one refused for another reason is told which.
fn not_taken(denied: Denied) -> Reply {
    match denied {
        Denied::Invalid => wrong_pass(),
        Denied::Unfinished => try_again(denied),
        _ => Reply::Error(format!("WRONGPASS {denied}")),
    }
}

/// A request the token did not allow. A check that did not finish is not
/// that: `NOPERM` tells a client the same request will be refused again.
pub(super) fn no_permission(denied: Denied) -> Reply {
    match denied {
        Denied::Unfinished => try_again(denied),
        _ => Reply::Error(format!("NOPERM {denied}")),
    }
}

fn try_again(denied: Denied) -> Reply {
    Reply::Error(format!("TRYAGAIN {denied}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(reply: Reply) -> String {
        match reply {
            Reply::Error(text) => text,
            _ => panic!("not an error"),
        }
    }

    #[test]
    fn a_check_that_did_not_finish_is_answered_as_try_again_not_as_no_permission() {
        let unfinished = said(no_permission(Denied::Unfinished));
        let at_auth = said(not_taken(Denied::Unfinished));
        let out_of_scope = said(no_permission(Denied::OutOfScope));

        assert_eq!(unfinished, format!("TRYAGAIN {}", Denied::Unfinished));
        assert_eq!(at_auth, unfinished);
        assert!(out_of_scope.starts_with("NOPERM "), "{out_of_scope}");
    }
}
