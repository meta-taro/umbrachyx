//! Reads over the Redis protocol ask the token too: a connection that sent
//! `AUTH` is answered what its token may read and nothing that says what
//! lies outside it; one that did not reads everything as before, unless
//! the server requires authentication, which then refuses its reads as it
//! refuses its writes. Here, the keys and their values: `GET`, `TYPE`,
//! `TTL` and `SCAN`, and who is answered at all. The history commands are
//! in `server_read_auth_history`.
//!
//! The results are published in `docs/agents.md`. The data is synthetic.

mod read_auth;

use read_auth::*;

#[test]
fn a_token_reads_a_key_inside_it() {
    let dir = TempDir::new("inside");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
    assert_eq!(
        client.ask(&["TYPE", "player/7/gems"]),
        Resp::Simple("string".to_owned())
    );
    assert_eq!(client.ask(&["TTL", "player/7/gems"]), Resp::Integer(-1));
    assert_eq!(client.ask(&["GET", "player/7/nothing"]), {
        // Outside the token's columns, so refused, not nil.
        Resp::Error("NOPERM the request is outside what the token allows".to_owned())
    });
}

#[test]
fn a_token_cannot_get_a_key_outside_it_and_is_not_told_whether_it_exists() {
    let dir = TempDir::new("outside");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    for command in ["GET", "TYPE", "TTL"] {
        let refusals: Vec<String> = [
            "player/8/gems",
            "player/7/email",
            "guild/1/gems",
            "shop/1/gems",
            "player/70/gems",
            "player/9/gems",
            "nobody/wrote/this",
        ]
        .iter()
        .map(|key| client.refusal(&[command, key]))
        .collect();

        assert!(
            refusals[0].starts_with("NOPERM "),
            "{command}: {refusals:?}"
        );
        // A key that holds a value is refused in the words of one that
        // holds none.
        assert!(
            refusals.iter().all(|refusal| *refusal == refusals[0]),
            "{command}: {refusals:?}"
        );
    }
}

#[test]
fn scan_lists_only_the_keys_the_token_may_read() {
    let dir = TempDir::new("scan");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let (next, keys) = client.scan("0", "100");

    assert_eq!(keys, ["player/7/gems"]);
    assert_eq!(next, "0");
    let Resp::Array(matched) = client.ask(&["SCAN", "0", "MATCH", "*", "COUNT", "100"]) else {
        panic!("SCAN answers an array");
    };
    assert_eq!(
        matched[1],
        Resp::Array(vec![Resp::Bulk(Some("player/7/gems".to_owned()))])
    );
}

/// Between the two keys this token reads lie keys it does not. A cursor
/// that counted them, or a page left short by them, would say so.
#[test]
fn a_scan_cursor_counts_only_the_keys_the_token_is_for() {
    let dir = TempDir::new("cursor");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&reads(&root, "player/"));

    let first = client.scan("0", "1");
    let second = client.scan(&first.0, "1");

    assert_eq!(first, ("1".to_owned(), vec!["player/7/gems".to_owned()]));
    assert_eq!(second, ("0".to_owned(), vec!["player/8/gems".to_owned()]));
}

#[test]
fn a_token_narrowed_by_its_holder_reads_and_lists_only_what_is_left() {
    let dir = TempDir::new("narrowed");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    let wide = issue(
        &root,
        &[Operation::Read, Operation::Write],
        "player/",
        SystemTime::now() + DAY,
    );
    let narrowed = capability::narrow(
        &wide,
        root.public(),
        &Narrowing {
            key_prefix: Some("player/8/"),
            ..Narrowing::default()
        },
    )
    .expect("narrows");
    client.auth(&text(&narrowed));

    assert_eq!(client.text(&["GET", "player/8/gems"]), "880");
    assert!(
        client
            .refusal(&["GET", "player/7/gems"])
            .starts_with("NOPERM ")
    );
    // Player 7's gems come before player 8's and are not counted.
    assert_eq!(
        client.scan("0", "1"),
        ("0".to_owned(), vec!["player/8/gems".to_owned()])
    );
}

#[test]
fn a_connection_without_auth_reads_everything_as_before() {
    let dir = TempDir::new("open");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    assert_eq!(client.text(&["GET", "player/8/gems"]), "880");
    assert_eq!(
        client.text(&["GET", "player/7/email"]),
        "seven@example.test"
    );
    assert_eq!(client.ask(&["GET", "nobody/wrote/this"]), Resp::Bulk(None));
    assert_eq!(
        client.ask(&["TYPE", "guild/1/gems"]),
        Resp::Simple("string".to_owned())
    );
    assert_eq!(client.ask(&["TTL", "nobody/wrote/this"]), Resp::Integer(-2));
    let (next, mut keys) = client.scan("0", "100");
    keys.sort();
    assert_eq!(next, "0");
    assert_eq!(
        keys,
        [
            "guild/1/gems",
            "player/7/email",
            "player/7/gems",
            "player/8/gems",
            "shop/1/gems"
        ]
    );
    let diff = client.json(&["UMBRA.DIFF", MAIN_BRANCH, BRANCH]);
    assert_eq!(
        strings(&diff["changes"], "key"),
        ["guild/1/gems", "player/7/gems", "player/8/gems"]
    );
    let cells = client.json(&["UMBRA.CELLS", BRANCH]);
    assert_eq!(cells["cells"].as_array().map(Vec::len), Some(4));
    assert_eq!(cells["omitted_tables"], serde_json::json!(["shop"]));
    let log = client.json(&["UMBRA.LOG", BRANCH]);
    assert_eq!(
        strings(&log["commits"], "who"),
        ["agent:events", AGENT, "ops:seed"]
    );
    let history = client.json(&["UMBRA.HISTORY", BRANCH, "player/8/gems"]);
    assert_eq!(strings(&history["changes"], "value"), ["880", "8000"]);
    let branches = client.json(&["UMBRA.BRANCHES"]);
    assert_eq!(branches["branches"].as_array().map(Vec::len), Some(4));
}

#[test]
fn with_require_auth_a_read_without_auth_is_refused() {
    let dir = TempDir::new("required");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| {
        server.public_key(root.public()).require_auth(true)
    });
    let client = &mut served.client;
    let reads: [&[&str]; 14] = [
        &["GET", "player/7/gems"],
        &["GET", "nobody/wrote/this"],
        &["TYPE", "player/7/gems"],
        &["TTL", "player/7/gems"],
        &["SCAN", "0"],
        &["UMBRA.BRANCHES"],
        &["UMBRA.TABLES"],
        &["UMBRA.CELLS", BRANCH],
        &["UMBRA.HISTORY", BRANCH, "player/7/gems"],
        &["UMBRA.LOG", BRANCH],
        &["UMBRA.DIFF", MAIN_BRANCH, BRANCH],
        &["UMBRA.PENDING"],
        &["UMBRA.DECISIONS"],
        // Told to authenticate before being told how the command is written.
        &["UMBRA.DIFF", MAIN_BRANCH],
    ];

    for read in reads {
        assert_eq!(client.refusal(read), NOAUTH, "{read:?}");
    }
    // What a client needs to connect and authenticate stays open.
    assert_eq!(client.ask(&["PING"]), Resp::Simple("PONG".to_owned()));
    client.auth(&agent(&root));
    assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
    assert_eq!(client.scan("0", "100").1, ["player/7/gems"]);
}

#[test]
fn an_expired_token_reads_and_lists_nothing() {
    let dir = TempDir::new("expired");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    let expired = issue(
        &root,
        &[Operation::Read, Operation::Write],
        "player/7/",
        SystemTime::now() - DAY,
    );
    client.auth(&text(&expired));
    let reads: [&[&str]; 10] = [
        &["GET", "player/7/gems"],
        &["TYPE", "player/7/gems"],
        &["SCAN", "0"],
        &["UMBRA.TABLES"],
        &["UMBRA.CELLS", BRANCH],
        &["UMBRA.HISTORY", BRANCH, "player/7/gems"],
        &["UMBRA.LOG", BRANCH],
        &["UMBRA.DIFF", MAIN_BRANCH, BRANCH],
        &["UMBRA.PENDING"],
        &["UMBRA.DECISIONS"],
    ];

    for read in reads {
        assert_eq!(
            client.refusal(read),
            "NOPERM the token has expired",
            "{read:?}"
        );
    }
}
