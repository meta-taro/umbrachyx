//! Reads over the Redis protocol ask the token too. Here, the commands
//! that read the history and the changes waiting, for a connection that
//! sent `AUTH`: each answers what the token may read and leaves out or
//! refuses the rest. Keys and their values are in `server_read_auth`.
//!
//! The results are published in `docs/agents.md`. The data is synthetic.

mod read_auth;

use read_auth::*;

#[test]
fn the_history_of_a_key_outside_the_token_is_refused() {
    let dir = TempDir::new("history");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let own = client.json(&["UMBRA.HISTORY", BRANCH, "player/7/gems"]);
    let others = client.refusal(&["UMBRA.HISTORY", BRANCH, "player/8/gems"]);
    let nobodys = client.refusal(&["UMBRA.HISTORY", BRANCH, "player/9/gems"]);
    let latest = client.refusal(&["UMBRA.HISTORY", BRANCH, "shop/1/gems"]);

    assert_eq!(strings(&own["changes"], "value"), ["530", "7000"]);
    assert!(others.starts_with("NOPERM "), "{others}");
    assert_eq!(nobodys, others);
    // Not `NOHISTORY`, which would say the table is declared.
    assert_eq!(latest, others);
}

#[test]
fn cells_list_only_what_the_token_may_read() {
    let dir = TempDir::new("cells");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let all = client.json(&["UMBRA.CELLS", BRANCH]);
    let from_outside = client.json(&["UMBRA.CELLS", BRANCH, "guild/1/gems"]);
    let after_own = client.json(&["UMBRA.CELLS", BRANCH, "player/7/gems"]);
    let on_main = client.json(&["UMBRA.CELLS", MAIN_BRANCH]);

    assert_eq!(strings(&all["cells"], "key"), ["player/7/gems"]);
    assert_eq!(all["next"], Value::Null);
    // The shop's table keeps no history, and the token does not reach it.
    assert_eq!(all["omitted_tables"], serde_json::json!([]));
    assert_eq!(strings(&from_outside["cells"], "key"), ["player/7/gems"]);
    assert_eq!(after_own["cells"], serde_json::json!([]));
    assert_eq!(strings(&on_main["cells"], "value"), ["7000"]);
}

#[test]
fn a_diff_leaves_out_the_keys_the_token_cannot_read() {
    let dir = TempDir::new("diff");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let main_head = served.main_head.clone();
    let client = &mut served.client;
    client.auth(&agent(&root));

    for (from, to) in [
        (MAIN_BRANCH, BRANCH),
        (main_head.as_str(), BRANCH),
        ("main~0", "agent/support~0"),
    ] {
        let diff = client.json(&["UMBRA.DIFF", from, to]);

        assert_eq!(
            strings(&diff["changes"], "key"),
            ["player/7/gems"],
            "{from}..{to}"
        );
        assert_eq!(diff["changes"][0]["after"], "530");
        assert_eq!(diff["more"], false);
        assert_eq!(diff["omitted_tables"], serde_json::json!([]));
    }
    // From before any commit, every key the branch holds is a change.
    let from_nothing = client.json(&["UMBRA.DIFF", "-", BRANCH]);
    assert_eq!(strings(&from_nothing["changes"], "key"), ["player/7/gems"]);
}

/// Every value a diff shows comes from one of its two sides, so the token
/// is asked about each key on both. A token its holder kept off `main`
/// is shown nothing of a key that differs there, however the side is
/// named: half a row would still say that the other side differs. The
/// token says that branch is not its own, so the diff is refused whole,
/// as the MCP session refuses it.
#[test]
fn a_diff_shows_nothing_of_a_key_the_token_may_read_on_one_side_only() {
    let dir = TempDir::new("diff-sides");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let main_head = served.main_head.clone();
    let client = &mut served.client;
    for check in [
        r#"check if branch("agent/support");"#,
        r#"check if branch($b), $b != "main";"#,
    ] {
        client.auth(&kept_to(&root, check));

        // What the token reads where it may, and is refused where it may not.
        assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
        let own = client.json(&["UMBRA.DIFF", "agent/support~2", BRANCH]);
        assert_eq!(strings(&own["changes"], "key"), ["player/7/gems"]);

        let reads: [&[&str]; 8] = [
            &["UMBRA.DIFF", MAIN_BRANCH, BRANCH],
            &["UMBRA.DIFF", BRANCH, MAIN_BRANCH],
            &["UMBRA.DIFF", "main~0", BRANCH],
            &["UMBRA.DIFF", main_head.as_str(), BRANCH],
            &["UMBRA.DIFF", BRANCH, main_head.as_str()],
            &["UMBRA.HISTORY", MAIN_BRANCH, "player/7/gems"],
            &["UMBRA.CELLS", MAIN_BRANCH],
            &["UMBRA.LOG", MAIN_BRANCH],
        ];
        for read in reads {
            let refusal = client.refusal(read);

            // Said as what it is: not as a write to main, which a read
            // is not.
            assert_eq!(
                refusal, "NOPERM the token does not reach a branch this request touches",
                "{check}, {read:?}"
            );
        }
    }
}

#[test]
fn the_log_lists_only_commits_that_changed_a_key_the_token_may_read() {
    let dir = TempDir::new("log");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let log = client.json(&["UMBRA.LOG", BRANCH]);

    // Not the commit that changed player 8's gems and the guild's.
    assert_eq!(strings(&log["commits"], "who"), [AGENT, "ops:seed"]);
    assert_eq!(log["more"], false);
}

#[test]
fn tables_name_only_the_tables_the_token_reaches() {
    let dir = TempDir::new("tables");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    let open = client.json(&["UMBRA.TABLES"]);
    client.auth(&agent(&root));
    let agents = client.json(&["UMBRA.TABLES"]);
    client.auth(&reads(&root, "shop/"));
    let shops = client.json(&["UMBRA.TABLES"]);

    assert_eq!(strings(&open["tables"], "name"), ["shop"]);
    assert_eq!(agents["tables"], serde_json::json!([]));
    assert_eq!(strings(&shops["tables"], "name"), ["shop"]);
    // A table the token reaches is named where it is left out.
    let cells = client.json(&["UMBRA.CELLS", BRANCH]);
    assert_eq!(cells["omitted_tables"], serde_json::json!(["shop"]));
}

#[test]
fn pending_and_decisions_show_an_agent_only_its_own_branch() {
    let dir = TempDir::new("pending");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    let mut open = fields(&client.ask(&["UMBRA.PENDING"]), "branch");
    open.sort();
    let open_decisions = fields(&client.ask(&["UMBRA.DECISIONS"]), "branch");
    client.auth(&agent(&root));
    let agents = fields(&client.ask(&["UMBRA.PENDING"]), "branch");
    let agents_decisions = fields(&client.ask(&["UMBRA.DECISIONS"]), "branch");
    // A person who approves needs the whole list to decide from.
    client.auth(&text(&issue(
        &root,
        &[Operation::Read, Operation::Approve],
        "player/",
        SystemTime::now() + DAY,
    )));
    let mut approvers = fields(&client.ask(&["UMBRA.PENDING"]), "branch");
    approvers.sort();
    let approvers_decisions = fields(&client.ask(&["UMBRA.DECISIONS"]), "branch");

    assert_eq!(open, [OTHER_BRANCH, BRANCH]);
    assert_eq!(open_decisions, [DECIDED_BRANCH]);
    assert_eq!(agents, [BRANCH]);
    assert!(agents_decisions.is_empty(), "{agents_decisions:?}");
    assert_eq!(approvers, open);
    assert_eq!(approvers_decisions, open_decisions);
}

/// More cells and changes than one answer holds, with a key the token
/// cannot read after each it can. `next` is a key the token may read, and
/// `more` is of those keys only.
#[test]
fn a_page_ends_on_a_key_the_token_may_read() {
    const SLOTS: usize = MAX_PAGE + 5;
    let dir = TempDir::new("pages");
    let root = KeyPair::new();
    let mut store = seeded(&dir);
    let edits = (0..SLOTS)
        .flat_map(|slot| {
            [
                set(&format!("player/7/slot/{slot:04}/gems"), "1"),
                set(&format!("player/7/slot/{slot:04}/owner"), "seven"),
            ]
        })
        .collect();
    store
        .commit(BRANCH, edits, by(AGENT, "ticket 8813"))
        .expect("commits");
    let mut served = serve(store, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let first = client.json(&["UMBRA.CELLS", BRANCH]);
    let next = first["next"].as_str().expect("more follow").to_owned();
    let second = client.json(&["UMBRA.CELLS", BRANCH, &next]);
    let diff = client.json(&["UMBRA.DIFF", MAIN_BRANCH, BRANCH]);

    // Player 7's own gems, then the slots in order.
    assert_eq!(first["cells"].as_array().map(Vec::len), Some(MAX_PAGE));
    assert_eq!(next, format!("player/7/slot/{:04}/gems", MAX_PAGE - 2));
    assert_eq!(second["cells"].as_array().map(Vec::len), Some(6));
    assert_eq!(second["next"], Value::Null);
    assert_eq!(diff["changes"].as_array().map(Vec::len), Some(MAX_PAGE));
    assert_eq!(diff["more"], true);
    for answer in [&first, &second, &diff] {
        assert!(!answer.to_string().contains("owner"), "{answer}");
    }
}

/// A token kept off a branch is refused there whether or not any of its
/// keys is there, changed there, or anywhere near the page asked for:
/// refused only where one is, the refusal would say so.
#[test]
fn a_listing_of_a_branch_the_token_was_kept_off_is_refused_whatever_it_holds() {
    let dir = TempDir::new("off-branch");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    let off_branch = "NOPERM the token does not reach a branch this request touches";
    let reads: [&[&str]; 6] = [
        &["UMBRA.CELLS", MAIN_BRANCH],
        &["UMBRA.CELLS", MAIN_BRANCH, "zzz"],
        &["UMBRA.LOG", MAIN_BRANCH],
        &["UMBRA.DIFF", MAIN_BRANCH, BRANCH],
        &["UMBRA.DIFF", "main~0", MAIN_BRANCH],
        &["UMBRA.DIFF", "-", MAIN_BRANCH],
    ];

    // Player 7 has gems on main; player 9 has nothing anywhere.
    for prefix in ["player/7/", "player/9/"] {
        client.auth(&kept(&root, prefix, r#"check if branch("agent/support");"#));

        for read in reads {
            assert_eq!(client.refusal(read), off_branch, "{prefix}, {read:?}");
        }
        // Where the token reaches, it is answered, with or without keys.
        let own = client.json(&["UMBRA.CELLS", BRANCH]);
        assert_eq!(own["next"], Value::Null, "{prefix}");
    }
}

/// The branch served holds the agent's change to player 7's gems and
/// somebody else's to player 8's and the guild's. What waits there is
/// counted for a token as far as the token reads.
#[test]
fn a_change_waiting_is_counted_for_an_agent_by_the_keys_it_may_read() {
    let dir = TempDir::new("pending-counts");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    let own = |reply: Resp| {
        let Resp::Array(changes) = reply else {
            panic!("PENDING answers an array");
        };
        changes
            .into_iter()
            .find(|change| *field(change, "branch") == Resp::Bulk(Some(BRANCH.to_owned())))
            .expect("the branch served has a change waiting")
    };
    let bulk = |text: &str| Resp::Bulk(Some(text.to_owned()));

    client.auth(&agent(&root));
    let agents = own(client.ask(&["UMBRA.PENDING"]));
    // A person who approves reviews the whole change.
    client.auth(&approver(&root));
    let approvers = own(client.ask(&["UMBRA.PENDING"]));

    assert_eq!(*field(&agents, "keys"), Resp::Integer(1));
    assert_eq!(
        *field(&agents, "tables"),
        Resp::Array(vec![bulk("player"), Resp::Integer(1)])
    );
    assert_eq!(*field(&agents, "tables_more"), Resp::Integer(0));
    assert_eq!(*field(&agents, "authors"), Resp::Array(vec![bulk(AGENT)]));
    assert_eq!(*field(&approvers, "keys"), Resp::Integer(3));
    assert_eq!(
        *field(&approvers, "tables"),
        Resp::Array(vec![
            bulk("guild"),
            Resp::Integer(1),
            bulk("player"),
            Resp::Integer(2)
        ])
    );
    assert_eq!(
        *field(&approvers, "authors"),
        Resp::Array(vec![bulk(AGENT), bulk("agent:events")])
    );
}

/// The branch served holds a change, and none of its keys is one this
/// token reads: another holder of the branch wrote outside its prefix.
/// For this token no change waits there, and nothing of one is told: not
/// its head, its reason, when it was written, or whether it conflicts.
#[test]
fn a_change_none_of_whose_keys_the_token_reads_is_not_listed_for_it() {
    let dir = TempDir::new("pending-none");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    // Player 7's gems changed there, and player 8's; player 9's did not.
    client.auth(&reads(&root, "player/9/"));
    let nobodys = client.ask(&["UMBRA.PENDING"]);
    client.auth(&reads(&root, "player/8/"));
    let others = fields(&client.ask(&["UMBRA.PENDING"]), "branch");

    assert_eq!(nobodys, Resp::Array(Vec::new()));
    assert_eq!(others, [BRANCH]);
}

/// A commit's id names no branch, so the token is asked about every
/// branch before the id is looked up. A token kept off a branch is told
/// the same of an id there is and one there is not, and of a name that is
/// neither a branch nor a commit: told `unknown` only of the ones there
/// are not, it could tell which commits exist.
#[test]
fn a_token_kept_off_a_branch_cannot_tell_which_commits_there_are() {
    let dir = TempDir::new("diff-ids");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let main_head = served.main_head.clone();
    let client = &mut served.client;
    let off_branch = "NOPERM the token does not reach a branch this request touches";
    client.auth(&kept_to(&root, r#"check if branch("agent/support");"#));

    for name in [
        main_head.as_str(),
        "000000000000",
        "no/such/branch",
        "main~99",
    ] {
        for (from, to) in [(name, BRANCH), (BRANCH, name)] {
            assert_eq!(
                client.refusal(&["UMBRA.DIFF", from, to]),
                off_branch,
                "{from}..{to}"
            );
        }
    }
    // Steps back along the token's own branch name that branch only, and
    // there an unknown one is said to be unknown.
    let unknown = client.refusal(&["UMBRA.DIFF", "agent/support~99", BRANCH]);
    assert!(unknown.starts_with("ERR "), "{unknown}");
}
