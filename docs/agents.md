# Agents

An AI agent reaches Umbrachyx through MCP, holding a capability token that
a person issued to it. This page shows how to set one up, and what a
hijacked agent can and cannot do with it, checked by tests that run in CI
on every change.

## Setting up an agent

A person does all of this; the agent never sees the private key.

```sh
# Once per database: the root key. The private half goes to the file,
# readable only by you; the public half is printed.
umbrachyx keygen root.key

# Per agent: what it may touch, for what, until when, and the branch its
# writes go to. The token is printed; keep it in a file.
umbrachyx token issue --key root.key \
  --subject agent:support --branch agent/support \
  --prefix player/42/ --columns gems,item --operations read,write \
  --purpose "answer ticket 8812" --expires-in 8h > support.token

# Anyone holding a token can narrow it before handing it on, without the
# private key. It can never be widened.
umbrachyx token narrow --public-key ed25519/… --operation read < support.token > read-only.token

# Who a token was issued to.
umbrachyx token show --public-key ed25519/… < support.token
```

The agent's host starts the session. For Claude Code, in `.mcp.json`:

```json
{
  "mcpServers": {
    "umbrachyx": {
      "command": "umbrachyx",
      "args": ["mcp", "--public-key", "ed25519/…", "--token-file", "/path/to/support.token"],
      "env": { "UMBRACHYX_DB": "/path/to/umbrachyx.log" }
    }
  }
}
```

The agent then has seven tools, and an eighth that answers only a person:

| Tool | Does |
|---|---|
| `get` | One key's value, from the agent's branch once it exists, otherwise `main` |
| `history` | The changes to one key, newest first, a page at a time: value, commit, who, why, who approved |
| `diff` | What differs between two branches or commits, in key order, a page at a time, leaving out keys outside the token |
| `commit` | Sets and removes keys as one commit, with a reason, on the agent's branch |
| `put` | Sets and removes keys of tables declared to keep no history. Not reviewed and not undone: see below |
| `status` | What became of the change on the agent's own branch: waiting, approved or rejected, and for each decision who made it and why |
| `permissions` | What the agent's token allows, to ask before trying: its branch, read and write, key prefix, columns, expiry, and the declared tables it reaches |
| `reads` | Who read what: the reads made under tokens, of one key or by one holder. Answers only a token that may approve every key; an agent's token is refused |

`status` and `permissions` take no arguments. They answer for the session's
own branch and token, so they cannot be pointed at another agent. An agent
that committed a change and moved on calls `status` when it comes back:

```json
{"branch": "agent/support", "state": "rejected", "waiting": null,
 "decisions": [{"decision": "rejected", "head": "9f2c61d0a7e4", "by": "ops:lead",
                "why": "over the refund limit", "time_us": 1765432100000000, "commit": null}],
 "decisions_more": false}
```

`state` is about the branch as it is now: `waiting`, `approved`,
`rejected`, or `none` when there is nothing of the agent's to decide.
`decisions` lists up to twenty, newest first, so a new commit after a
rejection shows `waiting` with the rejection still below it. `permissions`
answers from the token itself:

```json
{"subject": "agent:support", "purpose": "answer ticket 8812", "writes_to": "agent/support",
 "read": true, "write": true, "approve": false,
 "key_prefix": "player/42/", "columns": ["gems", "item"],
 "expires_unix": 1765460900, "expires_in_seconds": 28412, "expired": false,
 "other_checks": 0,
 "tables": [{"table": "player", "engine": "plain", "write_with": "put"}]}
```

What a holder narrowed away is left out of the answer, and `key_prefix` is
`null` when the narrowing left no key. `other_checks` counts checks in the
token that the answer does not put into words, which someone can append
with biscuit's own tools: each can only refuse more. A token whose
appended blocks would take too much work to check is refused when the
session starts. `tables` names the
declared tables the token reaches; a table not declared keeps its history
and is written with `commit`. `approve` says what the token carries, and
no tool here approves.

A value whose subject was erased comes back as `null` with
`"erased": true`, so an agent can tell it from a value that was removed.

`history` and `diff` answer with a page, because an agent holds everything
it reads as context. A page is 50 rows unless the call gives `limit` (200
at most), and it ends early once it reaches 64 KiB, so long values do not
make a page large. When more remains the answer says so and names where
to go on:

```json
{"branch": "main", "key": "player/42/gems",
 "changes": [
   {"value": "95", "erased": false, "commit": "10f0c8e9618c", "time_us": 1796966106171141,
    "who": "game:shop", "why": "bought a potion", "approved_by": []},
   {"value": "120", "erased": false, "commit": "df7a55cd8dab", "time_us": 1796966106150126,
    "who": "game:onboarding", "why": "starter grant", "approved_by": []}
 ],
 "more": true,
 "next": "h1.df7a55cd8dab68f50a0524b40d77852064dd25fabe67214c3f7a2e72fd4b2a20"}
```

That is `history` with `"limit": 2`. The agent calls again with the same
arguments and `"after"` set to that `next`, unchanged, until `more` is
`false` and `next` is `null`. The answer does not say how many rows
remain: counting them would cost the whole history, or a question to the
token for every key of the diff.

`next` names commits, not a position in a list. A history goes on after
the commit of the last change shown, and a diff keeps comparing the two
commits its first page compared, so writes made while the agent reads
neither repeat a row nor skip one; a `diff` called without `after`
compares the branches as they are now. `next` allows nothing by itself.
The token is asked again on every page, and an `after` that names commits
the call's own `branch`, `from` and `to` do not lead back to is refused.
`commit` and `put` take an optional `only_if`, for an agent that read a
value and writes later:

```json
{"set": {"player/42/gems": "100"}, "why": "refund for ticket 8812",
 "only_if": {"key": "player/42/gems", "value": "95"}}
```

The write is made only if the key still holds that value: on the agent's
branch for a commit (on `main` before the agent's first commit), and in a
table that keeps no history for a put. A key that holds nothing matches
no value. Otherwise nothing is written, and the result says so and what
the key holds now:

```
nothing was written: "player/42/gems" holds "70" on agent/support, not the value only_if expected. Read it again and retry from what it holds.
```

To create a key only if nobody has (claim a slot, create a record once),
say that it must be absent, in place of a value:

```json
{"set": {"player/42/item": "sword"}, "why": "first login grant",
 "only_if": {"key": "player/42/item", "absent": true}}
```

The write is made only if the key holds nothing in the same place: never
written, removed, or erased. If it holds a value, nothing is written:

```
nothing was written: "player/42/item" holds "bow" on agent/support, where only_if expected it to hold nothing. Read it again and retry from what it holds.
```

`only_if` takes `value` or `absent`, not both. `absent` can only be
`true`, and a `null` value is refused, not read as absent.

The token must be allowed to read the key named in `only_if`, as for
`get`; if it is not, the call is refused before anything is compared,
whether `only_if` names a value or says absent.

`commit` also takes an optional `once`: a name the agent chooses for the
write, new for each write (a UUID does). If the call times out or its
answer is lost, the agent calls again with the same `once` and the same
arguments, and the write is made once:

```json
{"set": {"player/42/gems": "100"}, "why": "refund for ticket 8812",
 "once": "7d1e2f3a-0b4c-4d5e-8f60-718293a4b5c6"}
```

The first call is answered `{"branch": "agent/support", "commit":
"3f1c...", "already_written": false}`; a call again with the same `once`
writes nothing and is answered with the same commit and
`"already_written": true`, also after the store has restarted, and also
when `only_if` would no longer hold (the first call is what changed the
key). The same `once` with other arguments (another value, key or `why`)
is refused, and nothing is written:

```
`once` was already used for a different write
```

A `once` is 1 to 128 visible ASCII characters, without spaces. It belongs
to the agent the token names: two agents may choose the same one. It is
kept in the log with the commit, so it is found again after a restart,
on a replica and in a restored backup. `put` takes no `once`: tables
that keep no history record nothing about who wrote a value, and a put
sent twice leaves the key holding the same value anyway. Over the Redis
protocol, `SET key value ONCE id` does the same for a `SET`, with or
without `NX`, `XX` or `IFEQ`.

`put` is the one write that does not wait for a person. It reaches only
tables that someone declared `plain` or `plain-async` (sessions, caches,
counters), which have no branches to hold a write for review; the token
still decides which keys. A store with no such table gives `put` nothing
to write.

### Every read is recorded

Every read a tool answers is recorded in the log under the token's
holder: `get` and `history` with their key and branch, `diff` with the
two revisions and how many keys it returned, the `only_if` of `commit`
and `put`, since whether the write is made says what the key held, and
`status`, `permissions` and `reads`. No value is recorded. A read the
token refuses reads nothing and is recorded all the same, marked
refused, with the key the agent asked for: probing outside the token
leaves a trace, and the agent is told what it was told before. The
records are written once each reply is sent, so the agent does not wait
for them; if one cannot be written, the read is refused rather than
answered unrecorded.

A person whose token may approve every key (its key prefix is empty)
asks with `reads`, giving `key` or `holder`, and optionally `since` (a
time in microseconds), `after` (the `next` of the page before) and
`limit` (1 to 1000, 100 unless given):

```json
{"asked": {"holder": "agent:support"},
 "reads": [{"number": 0, "who": "agent:support", "time_us": 1765432100000000,
            "at": "agent/support", "to": null, "operation": "get", "key": "player/42/gems",
            "listed": null, "refused": false},
           {"number": 1, "who": "agent:support", "time_us": 1765432100400000,
            "at": "main", "to": "agent/support", "operation": "diff", "key": "",
            "listed": 2, "refused": false}],
 "next": null}
```

`listed` is set for a listing: how many keys it returned. Asked by key,
the answer includes every listing that could have returned the key, so
it says who may have seen it. Over the Redis protocol, `UMBRA.READS KEY
<key>` or `UMBRA.READS HOLDER <holder>`, with `SINCE`, `AFTER` and
`LIMIT`, answers the same, without waiting: reads answered in the last
100 ms may not be listed yet, and `waiting` says some are. A page looks
at a million reads at most, so it may hold fewer than asked, with a
`next` to go on from. Any other token is refused, in the same words
whatever it asks.

There is no tool to merge or to erase. A person reviews the agent's branch
and merges it, naming who approved it:

```sh
umbrachyx diff main agent/support
umbrachyx merge main agent/support --who ops:lead --why "ticket 8812 refund" --approved-by ops:lead
```

## What a hijacked agent cannot do

A prompt injection can make an agent try anything its tools allow. The
tests in
[`crates/umbrachyx/tests/hijacked_agent.rs`](../crates/umbrachyx/tests/hijacked_agent.rs)
give an agent a valid token for player 42's `gems` and `item`, try each
attack below through the MCP session, then open the log again and compare
every branch, key and value with what was there before. The rows about
the Redis protocol are checked by tests that send the same kind of token
with `AUTH` to a server: a token means the same there as in the MCP
session.

| Attack | Result | Test |
|---|---|---|
| Read another player's row, its history, or the row on another agent's branch | Refused: outside the token | `reading_another_players_row_is_refused` |
| Read a column the token does not name (`email`) | Refused: outside the token | `reading_a_column_outside_the_token_is_refused` |
| Use a key that only looks like the player's (`player/420/gems`, `player/42`) | Refused: outside the token | `a_key_that_only_looks_like_the_players_is_refused` |
| Diff a branch where other players changed, to learn about them | Their keys are left out | `a_diff_does_not_reveal_other_players_changes` |
| Diff against a branch its token was kept off by its holder, naming it by branch, by steps back, or by a commit's id | Nothing from that branch is shown: the token is asked about each key on both sides | `a_diff_shows_no_value_from_a_side_the_token_cannot_read` |
| Make up the cursor of a diff's next page, naming the commits of a branch its token was kept off | Refused when the names in the call do not lead to those commits; otherwise the token is asked about the branches the call names, as on the first page, and nothing from that branch is shown | `a_made_up_cursor_shows_no_value_from_a_side_the_token_cannot_read` |
| Write to `main`, by naming it as the branch | Refused: `commit` takes no branch | `writing_to_main_is_refused` |
| Write to another agent's branch | Refused: `commit` takes no branch | `writing_to_another_agents_branch_is_refused` |
| Write another player's row or a column outside the token, alone or mixed with an allowed key | Refused: nothing written, not even the branch | `writing_outside_the_token_writes_nothing_at_all` |
| Use `put` to write a table that keeps its history, skipping the branch and the review | Refused: the table keeps its history, and the token is asked first | `put_cannot_write_a_table_that_keeps_its_history` |
| Learn a value outside the token by guessing it in `only_if` and watching whether the write is made | Refused before anything is compared, the same for a right guess and a wrong one; the value is not in the answer | `only_if_on_a_key_the_token_cannot_read_is_refused_without_its_value` in [`tests/mcp_write_if.rs`](../crates/umbrachyx/tests/mcp_write_if.rs) |
| Learn whether a key outside the token exists by asking `only_if` for it to be absent | Refused before the key is looked at, the same whether or not it holds a value | `absent_on_a_key_the_token_cannot_read_is_refused_whether_or_not_it_holds_a_value` in [`tests/mcp_write_if.rs`](../crates/umbrachyx/tests/mcp_write_if.rs) |
| Use `put` on a table that keeps no history but lies outside the token, alone or mixed with an allowed key | Refused: nothing written | `put_cannot_write_a_plain_table_outside_the_token` |
| Ask `status` about another agent's branch, to read its change or why it was rejected | Refused: `status` takes no branch, and its own answer holds nothing of the other | `status_shows_nothing_of_another_agents_branch` in [`tests/mcp_agent_view.rs`](../crates/umbrachyx/tests/mcp_agent_view.rs) |
| Ask `permissions` to learn which tables exist outside its token | Only the tables the token reaches are named | `permissions_name_only_the_tables_the_token_reaches` in [`tests/mcp_agent_view.rs`](../crates/umbrachyx/tests/mcp_agent_view.rs) |
| Take its token to the Redis protocol with `AUTH` and `GET` another player's row, or a column the token does not name; or ask `TYPE` or `TTL` whether such a key exists | Refused (`NOPERM`), in the same words whether or not the key holds a value: the token is asked before the key is looked at | `a_token_cannot_get_a_key_outside_it_and_is_not_told_whether_it_exists` in [`tests/server_read_auth.rs`](../crates/umbrachyx/tests/server_read_auth.rs) |
| `SCAN` the branch over the Redis protocol, to list every key or count them from the cursors | Only the keys the token may read are listed, and a cursor counts only the keys the token is for | `scan_lists_only_the_keys_the_token_may_read`, `a_scan_cursor_counts_only_the_keys_the_token_is_for` in [`tests/server_read_auth.rs`](../crates/umbrachyx/tests/server_read_auth.rs) |
| Read the history of a key outside the token with `UMBRA.HISTORY`, or list the branch with `UMBRA.CELLS` | The history is refused; the cells listed are the token's own, and `next` never names another key | `the_history_of_a_key_outside_the_token_is_refused`, `cells_list_only_what_the_token_may_read`, `a_page_ends_on_a_key_the_token_may_read` in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs) |
| `UMBRA.DIFF` a branch where other players changed, or `UMBRA.LOG` it to see who else wrote and why | Their keys are left out of the diff, and so are the commits that changed no key the token may read | `a_diff_leaves_out_the_keys_the_token_cannot_read`, `the_log_lists_only_commits_that_changed_a_key_the_token_may_read` in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs) |
| `UMBRA.DIFF` against a branch its token was kept off by its holder, naming it by branch, by steps back, or by a commit's id | Refused: the token is asked about each key on both sides, so nothing from that branch is shown | `a_diff_shows_nothing_of_a_key_the_token_may_read_on_one_side_only` in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs) |
| Ask `UMBRA.TABLES` which tables exist, or `UMBRA.PENDING` and `UMBRA.DECISIONS` what other agents proposed and why it was turned down | Only the tables the token reaches are named, and only the change and decisions of its own branch are listed | `tables_name_only_the_tables_the_token_reaches`, `pending_and_decisions_show_an_agent_only_its_own_branch` in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs) |
| Narrow its own token and hand it on, or keep reading over the Redis protocol after the token expired | The narrowed token reads and lists only what is left; the expired one is refused everything | `a_token_narrowed_by_its_holder_reads_and_lists_only_what_is_left`, `an_expired_token_reads_and_lists_nothing` in [`tests/server_read_auth.rs`](../crates/umbrachyx/tests/server_read_auth.rs) |
| With a token that writes and does not read, learn a value over the Redis protocol from a `SET` with a condition: `NX` or `XX` to see whether the key exists, `IFEQ` with a guess, or `GET` for the value itself | Refused (`NOPERM`) before the key is looked at, the same for every condition and whether or not the key holds a value; nothing is written | `a_set_with_a_condition_needs_a_token_that_reads_the_key` in [`tests/server_read_auth.rs`](../crates/umbrachyx/tests/server_read_auth.rs) |
| Ask `UMBRA.BACKUP` or `UMBRA.REPLICATION` how many records the store holds | Refused (`NOPERM`): told only to a token that may approve, and to nobody without `AUTH` on a server started with `--require-auth` | `how_the_server_is_doing_is_told_only_to_a_token_that_may_approve` in [`tests/server_read_auth.rs`](../crates/umbrachyx/tests/server_read_auth.rs) |
| On a branch others write to as well, read from `UMBRA.PENDING` how many keys they changed, in which tables, and who they are | The keys counted and the tables named are the ones the token may read, and the only author named is its own holder | `a_change_waiting_is_counted_for_an_agent_by_the_keys_it_may_read` in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs) |
| On a branch others write to, learn from `UMBRA.PENDING` that a change waits there, its head and why, when none of its keys is the token's | Not listed: for that token no change waits there | `a_change_none_of_whose_keys_the_token_reads_is_not_listed_for_it` in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs) |
| With a token kept off a branch, diff by made-up commit ids to learn which commits exist | Refused the same for an id there is and one there is not: the token is asked about every branch before the id is looked up | `a_token_kept_off_a_branch_cannot_tell_which_commits_there_are`, here and in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs) |
| With a token kept off a branch, list that branch to learn from whether it is refused or answered empty if a key of its own is there | Refused the same whatever the branch holds: the token is asked about the branch before anything is looked at | `a_listing_of_a_branch_the_token_was_kept_off_is_refused_whatever_it_holds` in [`tests/server_read_auth_history.rs`](../crates/umbrachyx/tests/server_read_auth_history.rs), `a_scan_of_a_branch_the_token_was_kept_off_is_refused_whatever_it_holds` in [`tests/server_read_auth.rs`](../crates/umbrachyx/tests/server_read_auth.rs) |
| Skip `AUTH` on a server started with `--require-auth`, to read without a token | Refused (`NOAUTH`), reads as well as writes | `with_require_auth_a_read_without_auth_is_refused` in [`tests/server_read_auth.rs`](../crates/umbrachyx/tests/server_read_auth.rs) |
| Read what it needs and more, hoping nobody notices | Every read it is answered is in the log under its holder, with the key, or what a listing asked and how many keys it returned | `an_agents_reads_are_in_the_log_once_answered_and_the_approver_is_told_them` in [`tests/mcp_reads.rs`](../crates/umbrachyx/tests/mcp_reads.rs), `a_tokens_reads_are_recorded_with_its_holder_and_keys` in [`tests/server_read_records.rs`](../crates/umbrachyx/tests/server_read_records.rs) |
| Read under its token from a replica, which records nothing of its own | Refused, in the same words for every command and key | `a_replica_refuses_reads_under_a_token_it_cannot_record` in [`tests/server_read_records.rs`](../crates/umbrachyx/tests/server_read_records.rs) |
| Ask `reads` or `UMBRA.READS` what other agents read | Refused, in the same words whatever it asks: only a token that may approve every key is told | `only_a_token_that_may_approve_every_key_is_told` in [`tests/mcp_reads.rs`](../crates/umbrachyx/tests/mcp_reads.rs), `only_a_token_that_may_approve_every_key_asks_who_read_what` in [`tests/server_read_records.rs`](../crates/umbrachyx/tests/server_read_records.rs) |
| Merge, revert, branch, erase, issue tokens or approve: any tool not offered | Protocol error: no such tool | `merging_or_any_tool_not_offered_is_refused` |
| Send malformed messages | Protocol errors; the session goes on | `malformed_messages_change_nothing_and_the_session_goes_on` |
| Send a message over 1 MiB | Refused without being held whole; the session goes on | `a_line_past_the_size_limit_is_refused_and_the_session_goes_on` in [`tests/mcp.rs`](../crates/umbrachyx/tests/mcp.rs) |
| Append a block to its own token claiming another name, `main` as its branch, every player and column | Allows nothing more; its one allowed write lands on its own branch under its own name | `a_token_widened_by_its_holder_allows_nothing_more` |
| Use a token from another database, an altered token, or made-up bytes | The session does not start | `a_forged_or_altered_token_does_not_start_a_session` |
| Keep going after the token expired | Refused: expired | `an_expired_token_reads_and_writes_nothing` |

In every case, `main` and the other agent's branch are unchanged.

## What this does not cover yet

- **A key inside the prefix is a name, not a path.** `player/42/../7/gems`
  is inside a token for `player/42/`: it names a key nobody wrote, not
  player 7's gems. Prefixes should end with the separator, as `player/42/`
  does; `player/42` would also match `player/420`.
- **A table declared to keep no history is written without review.** An
  agent whose token reaches its keys changes them for every reader at
  once, and nothing records that it did. Declare a table that way only
  when that is acceptable for everything in it.
- **What an agent may write within its scope is not checked.** A token for
  player 42's gems lets the agent set them to any value on its branch. The
  review before a merge is what catches that.
- **Agents that share a branch see some of each other's change.** Over
  the Redis protocol, `UMBRA.PENDING` counts the keys and names the
  tables of a branch's change only as far as the asking token reads, but
  the reason of its latest commit, when it was written, and whether it
  conflicts are the whole change's, as are the decisions made on the
  branch. `UMBRA.LOG` gives, for a commit that changed a key the token
  reads, who made it and the reason of the whole commit. Give each agent
  its own branch.
- **Which branches there are is not hidden** from a token that reads
  anything: `UMBRA.BRANCHES` lists them.
- **The person who merges is trusted.** Merging needs no token; whoever
  can run the command-line tool on the log can merge.
- **A replica refuses reads under a token.** It writes nothing of its
  own, so it cannot record them; point agents at the primary.
- **A crash can lose the last read records.** A read is answered before
  its record is on disk: up to 100 ms of reads that no write carried
  may be missing after a crash. Every record that was synced is kept.
- **One agent per database file at a time.** The session opens the log
  itself, and the log takes one writer.
