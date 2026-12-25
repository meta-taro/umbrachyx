//! Reads over the Redis protocol are recorded when made under a token:
//! the token's holder, the command, the branch and the key, or for a
//! listing what it asked and how many keys came back. `UMBRA.READS`
//! answers who read what, to a token that may approve every key and to
//! nobody else. A connection without `AUTH` holds no token, and its reads
//! are not recorded.
//!
//! The data is synthetic.

mod read_auth;

use read_auth::*;
use umbrachyx::store::{READS_SYNC_WITHIN, Writer};

const NOT_AN_APPROVER: &str =
    "NOPERM only a token that may approve every key may ask who read what";

/// A token that may read and approve under `prefix`, as a person who
/// reviews holds.
fn approver(root: &KeyPair, prefix: &str) -> String {
    text(
        &capability::issue(
            root,
            &Grant {
                operations: &[Operation::Read, Operation::Approve],
                key_prefix: prefix,
                columns: &["gems"],
                purpose: PURPOSE,
                expires: SystemTime::now() + DAY,
                subject: "person:lead",
                branch: BRANCH,
            },
        )
        .expect("issues"),
    )
}

/// The answer to `args`, a question to `UMBRA.READS`, once no read
/// answered before it waits for the log: they reach it within 100 ms,
/// and the question does not wait for them.
fn settled(client: &mut Client, args: &[&str]) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let answer = client.json(args);
        if answer["waiting"] == Value::Bool(false) || std::time::Instant::now() > deadline {
            return answer;
        }
        thread::sleep(READS_SYNC_WITHIN + READS_SYNC_WITHIN / 2);
    }
}

/// Each read as (who, operation, at, key, listed).
fn reads_of(answer: &Value) -> Vec<(String, String, String, String, Option<u64>)> {
    answer["reads"]
        .as_array()
        .expect("a list of reads")
        .iter()
        .map(|read| {
            (
                read["who"].as_str().expect("who").to_owned(),
                read["operation"].as_str().expect("operation").to_owned(),
                read["at"].as_str().expect("at").to_owned(),
                read["key"].as_str().expect("a text key").to_owned(),
                read["listed"].as_u64(),
            )
        })
        .collect()
}

fn read(
    who: &str,
    operation: &str,
    at: &str,
    key: &str,
    listed: Option<u64>,
) -> (String, String, String, String, Option<u64>) {
    (
        who.to_owned(),
        operation.to_owned(),
        at.to_owned(),
        key.to_owned(),
        listed,
    )
}

#[test]
fn a_tokens_reads_are_recorded_with_its_holder_and_keys() {
    let dir = TempDir::new("recorded");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
    assert_eq!(client.ask(&["TTL", "player/7/gems"]), Resp::Integer(-1));
    let (_, keys) = client.scan("0", "100");
    assert_eq!(keys.len(), 1);
    client.json(&["UMBRA.HISTORY", BRANCH, "player/7/gems"]);
    client.json(&["UMBRA.CELLS", BRANCH]);
    // Refused before the key is looked at: nothing was read, and the
    // attempt is recorded, marked refused.
    assert!(
        client
            .refusal(&["GET", "player/8/gems"])
            .starts_with("NOPERM ")
    );
    client.auth(&approver(&root, ""));

    let answer = settled(client, &["UMBRA.READS", "HOLDER", AGENT]);

    assert_eq!(
        reads_of(&answer),
        [
            read(AGENT, "GET", BRANCH, "player/7/gems", None),
            read(AGENT, "TTL", BRANCH, "player/7/gems", None),
            read(AGENT, "SCAN", BRANCH, "", Some(1)),
            read(AGENT, "UMBRA.HISTORY", BRANCH, "player/7/gems", None),
            read(AGENT, "UMBRA.CELLS", BRANCH, "", Some(1)),
            read(AGENT, "GET", BRANCH, "player/8/gems", None),
        ]
    );
    assert_eq!(answer["reads"][5]["refused"], true);
    assert_eq!(answer["reads"][0]["refused"], false);
    assert!(
        answer["reads"][0]["time_us"]
            .as_u64()
            .is_some_and(|time| time > 0)
    );
    let recorded = answer.to_string();
    assert!(
        !recorded.contains("\"530\"") && !recorded.contains("NTMw"),
        "no value is recorded"
    );
}

#[test]
fn reads_without_a_token_are_not_recorded() {
    let dir = TempDir::new("no-token");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
    client.auth(&approver(&root, ""));

    let answer = settled(client, &["UMBRA.READS", "KEY", "player/7/gems"]);

    assert_eq!(reads_of(&answer), []);
}

#[test]
fn a_keys_reads_include_the_listings_that_may_have_returned_it() {
    let dir = TempDir::new("by-key");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&reads(&root, "player/"));
    client.text(&["GET", "player/8/gems"]);
    client.text(&["GET", "player/7/gems"]);
    client.ask(&["SCAN", "0", "MATCH", "player/7*", "COUNT", "100"]);
    client.ask(&["SCAN", "0", "MATCH", "guild/*", "COUNT", "100"]);
    client.auth(&approver(&root, ""));

    let answer = settled(client, &["UMBRA.READS", "KEY", "player/7/gems"]);

    assert_eq!(
        reads_of(&answer),
        [
            read(AGENT, "GET", BRANCH, "player/7/gems", None),
            read(AGENT, "SCAN", BRANCH, "player/7*", Some(1)),
        ]
    );
    assert_eq!(answer["next"], Value::Null);
}

#[test]
fn reads_come_a_page_at_a_time() {
    let dir = TempDir::new("pages");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));
    for _ in 0..3 {
        client.text(&["GET", "player/7/gems"]);
    }
    client.auth(&approver(&root, ""));

    let first = settled(client, &["UMBRA.READS", "HOLDER", AGENT, "LIMIT", "2"]);
    let next = first["next"].as_u64().expect("more follow").to_string();
    let second = client.json(&["UMBRA.READS", "HOLDER", AGENT, "LIMIT", "2", "AFTER", &next]);

    assert_eq!(reads_of(&first).len(), 2);
    assert_eq!(reads_of(&second).len(), 1);
    assert_eq!(second["next"], Value::Null);
    let late = client.json(&[
        "UMBRA.READS",
        "HOLDER",
        AGENT,
        "SINCE",
        &u64::MAX.to_string(),
    ]);
    assert_eq!(reads_of(&late), []);
}

#[test]
fn only_a_token_that_may_approve_every_key_asks_who_read_what() {
    let dir = TempDir::new("who-asks");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| {
        server.public_key(root.public()).require_auth(true)
    });
    let client = &mut served.client;

    assert_eq!(client.refusal(&["UMBRA.READS", "HOLDER", AGENT]), NOAUTH);
    for token in [agent(&root), approver(&root, "player/")] {
        client.auth(&token);
        for asked in [
            ["HOLDER", AGENT],
            ["KEY", "player/7/gems"],
            ["KEY", "nobody"],
        ] {
            let refusal = client.refusal(&["UMBRA.READS", asked[0], asked[1]]);
            assert_eq!(refusal, NOT_AN_APPROVER);
        }
    }
    client.auth(&approver(&root, ""));
    assert!(client.json(&["UMBRA.READS", "HOLDER", AGENT])["reads"].is_array());
}

#[test]
fn reads_with_nothing_written_reach_the_log_within_the_bound() {
    let dir = TempDir::new("bound");
    let root = KeyPair::new();
    let committer = Committer::start(seeded(&dir));
    let writer: Writer = committer.writer();
    let server = Server::new(BRANCH, committer.writer(), committer.reader())
        .expect("serves a branch")
        .public_key(root.public());
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = listener.local_addr().expect("has an address");
    thread::spawn(move || server.serve(listener));
    let stream = TcpStream::connect(address).expect("connects");
    let reader = BufReader::new(stream.try_clone().expect("clones"));
    let mut client = Client::new(stream, reader);
    client.auth(&agent(&root));
    let records = writer.ask(|store| store.reads().len()).expect("asks");

    client.text(&["GET", "player/7/gems"]);

    let deadline = std::time::Instant::now() + READS_SYNC_WITHIN * 20;
    while writer.has_pending_reads() && std::time::Instant::now() < deadline {
        thread::sleep(READS_SYNC_WITHIN / 10);
    }
    assert!(!writer.has_pending_reads(), "synced without a write");
    let kept = writer.ask(|store| store.reads().len()).expect("asks");
    assert_eq!(kept, records + 1);
    drop(client);
    drop(committer);
}

const ON_A_REPLICA: &str = "ERR this server follows another and cannot record reads made under a \
                            token; read from the server it follows";

/// A replica writes nothing of its own, so it cannot record a read: one
/// made under a token is refused, in the same words for every command
/// and key, until replicas can send their reads on. Reads without a
/// token are answered as before.
#[test]
fn a_replica_refuses_reads_under_a_token_it_cannot_record() {
    let dir = TempDir::new("replica");
    let root = KeyPair::new();
    let committer = Committer::start_following(seeded(&dir));
    let server = Server::new(BRANCH, committer.writer(), committer.reader())
        .expect("serves a branch")
        .public_key(root.public());
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = listener.local_addr().expect("has an address");
    thread::spawn(move || server.serve(listener));
    let stream = TcpStream::connect(address).expect("connects");
    let reader = BufReader::new(stream.try_clone().expect("clones"));
    let mut client = Client::new(stream, reader);

    assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
    client.auth(&agent(&root));
    for command in [
        &["GET", "player/7/gems"][..],
        &["TTL", "player/7/gems"],
        &["SCAN", "0"],
        &["UMBRA.HISTORY", BRANCH, "player/7/gems"],
        &["UMBRA.CELLS", BRANCH],
        &["GET", "player/7/x/gems"],
    ] {
        assert_eq!(client.refusal(command), ON_A_REPLICA, "{command:?}");
    }
    drop(client);
    drop(committer);
}

/// Each read as (operation, refused), in order.
fn operations(answer: &Value) -> Vec<(String, bool)> {
    answer["reads"]
        .as_array()
        .expect("a list of reads")
        .iter()
        .map(|read| {
            let operation = read["operation"].as_str().expect("operation").to_owned();
            (operation, read["refused"].as_bool().expect("refused"))
        })
        .collect()
}

/// Every command that reads, sent under a token, leaves one record: the
/// ones it is answered and the ones the token refuses, marked so. A read
/// under a token is never answered unrecorded. A command added that
/// reads belongs in this list.
#[test]
fn every_read_command_under_a_token_is_recorded_answered_or_refused() {
    let dir = TempDir::new("every");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));
    let commands: [(&[&str], &str, bool); 18] = [
        (&["GET", "player/7/gems"], "GET", false),
        (&["GET", "player/8/gems"], "GET", true),
        (&["TYPE", "player/7/gems"], "TYPE", false),
        (&["TTL", "player/8/gems"], "TTL", true),
        (&["SCAN", "0"], "SCAN", false),
        (&["SET", "player/7/gems", "1", "NX"], "SET", false),
        (&["SET", "player/8/gems", "1", "XX"], "SET", false),
        (&["UMBRA.BRANCHES"], "UMBRA.BRANCHES", false),
        (&["UMBRA.TABLES"], "UMBRA.TABLES", false),
        (&["UMBRA.CELLS", BRANCH], "UMBRA.CELLS", false),
        (
            &["UMBRA.HISTORY", BRANCH, "player/7/gems"],
            "UMBRA.HISTORY",
            false,
        ),
        (&["UMBRA.LOG", BRANCH], "UMBRA.LOG", false),
        (&["UMBRA.DIFF", MAIN_BRANCH, BRANCH], "UMBRA.DIFF", false),
        (&["UMBRA.PENDING"], "UMBRA.PENDING", false),
        (&["UMBRA.DECISIONS"], "UMBRA.DECISIONS", false),
        (&["UMBRA.BACKUP"], "UMBRA.BACKUP", true),
        (&["UMBRA.REPLICATION"], "UMBRA.REPLICATION", true),
        (&["UMBRA.READS", "HOLDER", AGENT], "UMBRA.READS", true),
    ];
    for (command, _, _) in &commands {
        client.ask(command);
    }
    client.auth(&approver(&root, ""));

    let answer = settled(client, &["UMBRA.READS", "HOLDER", AGENT]);

    let expected: Vec<(String, bool)> = commands
        .iter()
        .map(|(_, operation, refused)| ((*operation).to_owned(), *refused))
        .collect();
    // The SET to a key outside the token is refused for the write, before
    // anything is read: not a read.
    let expected: Vec<(String, bool)> = expected
        .into_iter()
        .enumerate()
        .filter(|(at, _)| *at != 6)
        .map(|(_, read)| read)
        .collect();
    assert_eq!(operations(&answer), expected);
    let diff = &answer["reads"][11];
    assert_eq!(
        (diff["at"].as_str(), diff["to"].as_str()),
        (Some(MAIN_BRANCH), Some(BRANCH))
    );
    assert_eq!(
        answer["reads"][1]["key"], "player/8/gems",
        "what was asked for"
    );
}

/// An approval refused for keys in conflict names them: a read of how
/// many it named.
#[test]
fn an_approval_that_names_keys_in_conflict_is_recorded_as_a_read() {
    let dir = TempDir::new("conflict");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&approver(&root, ""));
    let branches = client.json(&["UMBRA.BRANCHES"]);
    let head = |name: &str| {
        branches["branches"]
            .as_array()
            .expect("branches")
            .iter()
            .find(|branch| branch["name"] == name)
            .and_then(|branch| branch["head"].as_str())
            .expect("a head")
            .to_owned()
    };
    let (other, served_head) = (head(OTHER_BRANCH), head(BRANCH));
    // Main takes the guild's gems from the other branch, so the branch
    // served, which changed them too, is in conflict.
    let approved = client.ask(&["UMBRA.APPROVE", OTHER_BRANCH, &other, "invoice"]);
    assert!(matches!(approved, Resp::Bulk(Some(_))), "{approved:?}");
    let refusal = client.refusal(&["UMBRA.APPROVE", BRANCH, &served_head, "season"]);
    assert!(refusal.starts_with("CONFLICT "), "{refusal}");

    let answer = settled(client, &["UMBRA.READS", "HOLDER", "person:lead"]);

    let operations = operations(&answer);
    assert!(
        operations.contains(&("UMBRA.APPROVE".to_owned(), false)),
        "{operations:?}"
    );
}
