//! A commit's `once` in the log, and logs written before commits could
//! carry one.

use super::*;

/// The version before commits could carry `once`.
const WITHOUT_ONCE: u8 = 3;

fn commit(key: &str, once: Option<&str>) -> Commit {
    Commit {
        branch: "agent/shop".to_owned(),
        changes: vec![Edit {
            key: key.as_bytes().to_vec(),
            value: Some(b"100".to_vec()),
        }],
        who: "agent:shop".to_owned(),
        why: "refund for ticket 8812".to_owned(),
        approved_by: None,
        time: 1_800_000_000_000_000,
        merged: None,
        once: once.map(str::to_owned),
    }
}

fn framed(payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).expect("fits");
    let crc = crc32fast::hash(payload);
    [&len.to_le_bytes()[..], &crc.to_le_bytes(), payload].concat()
}

/// What a commit without `once` was written as before `once` was added:
/// its fields up to and with its edits, and nothing after.
fn old_body(commit: &Commit) -> Vec<u8> {
    assert_eq!(commit.once, None);
    let frame = encode(&Record::Commit(commit.clone())).expect("encodes");
    let payload = &frame[HEADER_LEN..];
    assert_eq!(payload.last(), Some(&ABSENT), "`once` comes last");
    payload[KIND_PREFIX..payload.len() - 1].to_vec()
}

#[test]
fn a_commit_with_once_round_trips_alone_in_a_group_and_in_a_batch() {
    let with = commit("player/42/gems", Some("7d1e2f3a-0b4c"));
    let without = commit("player/7/gems", None);
    let records = vec![
        Record::Commit(with.clone()),
        Record::Group(vec![with.clone(), without.clone()]),
        Record::Batch {
            commits: vec![without, with],
            puts: vec![Edit {
                key: b"session/1".to_vec(),
                value: None,
            }],
        },
    ];
    let bytes: Vec<u8> = records
        .iter()
        .flat_map(|r| encode(r).expect("encodes"))
        .collect();

    assert_eq!(scan(&bytes).expect("scans").records, records);
}

#[test]
fn commits_written_before_once_read_as_having_none() {
    let first = commit("player/42/gems", None);
    let second = commit("player/7/gems", None);
    let single = [&[WITHOUT_ONCE, KIND_COMMIT][..], &old_body(&first)].concat();
    let group = [
        &[WITHOUT_ONCE, KIND_GROUP][..],
        &2_u32.to_le_bytes(),
        &old_body(&first),
        &old_body(&second),
    ]
    .concat();
    let bytes = [framed(&single), framed(&group)].concat();

    let records = scan(&bytes).expect("an old log still reads").records;

    assert_eq!(
        records,
        vec![
            Record::Commit(first.clone()),
            Record::Group(vec![first, second])
        ]
    );
}

/// A store opens a log whose commits were written before `once`, and
/// takes writes with one after them.
#[test]
fn a_store_opens_a_log_written_before_once() {
    use crate::log::{Branch, Log, Storage};
    use crate::sim::SimStorage;
    use crate::store::{CommitRequest, Provenance, Store, SystemClock};

    let (log, _) = Log::open(SimStorage::default()).expect("opens");
    let header = log.into_storage().read_all().expect("reads");
    let branch = encode(&Record::Branch(Branch {
        name: "agent/shop".to_owned(),
        from: "main".to_owned(),
    }))
    .expect("encodes");
    let mut old_branch = branch[HEADER_LEN..].to_vec();
    old_branch[0] = WITHOUT_ONCE;
    let old_commit = [
        &[WITHOUT_ONCE, KIND_COMMIT][..],
        &old_body(&commit("player/42/gems", None)),
    ]
    .concat();
    let bytes = [header, framed(&old_branch), framed(&old_commit)].concat();

    let mut store = Store::open(SimStorage::with_bytes(bytes), SystemClock).expect("opens");
    let id = store
        .commit_request(
            CommitRequest {
                branch: "agent/shop".to_owned(),
                edits: vec![Edit {
                    key: b"player/7/gems".to_vec(),
                    value: Some(b"30".to_vec()),
                }],
                provenance: Provenance {
                    who: "agent:shop".to_owned(),
                    why: "a later write".to_owned(),
                    approved_by: None,
                },
                once: Some("later".to_owned()),
            },
            None,
        )
        .expect("writes");

    assert_eq!(
        store.get("agent/shop", b"player/42/gems").as_deref(),
        Some(&b"100"[..])
    );
    assert_eq!(store.log("agent/shop").len(), 2);
    assert_eq!(store.written_once("agent:shop", "later"), Some(id));
}

#[test]
fn a_version_after_this_one_is_not_read() {
    let frame = encode(&Record::Commit(commit("player/42/gems", None))).expect("encodes");
    let mut payload = frame[HEADER_LEN..].to_vec();
    payload[0] = FORMAT_VERSION + 1;

    assert!(scan(&framed(&payload)).is_err());
}

#[test]
fn a_once_is_counted_in_commit_len() {
    for once in [None, Some("7d1e2f3a-0b4c")] {
        let c = commit("player/42/gems", once);
        let frame = encode(&Record::Commit(c.clone())).expect("encodes");
        let len = commit_len(
            &c.branch,
            &c.who,
            &c.why,
            c.approved_by.as_deref(),
            c.merged.is_some(),
            c.once.as_deref(),
            &c.changes,
        );
        assert_eq!(frame.len(), HEADER_LEN + KIND_PREFIX + len, "{once:?}");
    }
}
