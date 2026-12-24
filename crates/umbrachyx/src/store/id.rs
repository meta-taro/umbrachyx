//! The name of a commit, and the table commits are kept in by name.
//!
//! A commit is named by a BLAKE3 hash of every field that makes it what
//! it is, its parent's name among them. The names are in the log, in
//! decisions and merges, and are what people are shown: how the fields
//! are encoded cannot change. How they are fed to the hash can.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use super::CommitId;
use crate::log::Commit;

/// Fields up to this many bytes together are hashed in one call. A
/// commit of a few short edits is well under it.
const GATHERED: usize = 1024;

/// Every field that makes the commit what it is, each length-prefixed, so
/// no two different commits hash alike.
pub(super) fn commit_id(parent: Option<CommitId>, commit: &Commit) -> CommitId {
    let mut fields = Fields::new();
    fields.push_array(b"umbrachyx commit");
    fields.push_id(parent.as_ref());
    fields.push(commit.branch.as_bytes());
    fields.push(commit.who.as_bytes());
    fields.push(commit.why.as_bytes());
    fields.push_array(&[u8::from(commit.approved_by.is_some())]);
    fields.push(commit.approved_by.as_deref().unwrap_or("").as_bytes());
    fields.push_array(&commit.time.to_le_bytes());
    fields.push_id(commit.merged.as_ref());
    for edit in &commit.changes {
        fields.push(&edit.key);
        fields.push_array(&[u8::from(edit.value.is_some())]);
        fields.push(edit.value.as_deref().unwrap_or_default());
    }
    fields.finish()
}

/// Fields on their way into one hash, each prefixed with its length.
///
/// They are gathered and hashed together. A write of one key is a commit
/// of a dozen fields of a few bytes each; handed to the hasher one at a
/// time, with a length before each, that was two dozen calls, and naming
/// such a commit took 325 to 330 ns on a laptop where it takes 285 to
/// 287 (the ignored test `what_naming_a_commit_costs` prints both). A
/// commit too large to gather is fed as it comes, as before; the bytes
/// hashed are the same either way.
///
/// The hasher for such a commit is boxed, and the fields are hashed in
/// place: kept inline, it made this three times as large, and every
/// commit named moved all of it at least once. The fields of a fixed
/// length are copied as arrays, which takes a store or two and no call.
struct Fields {
    gathered: [u8; GATHERED],
    /// How much of `gathered` is filled.
    len: usize,
    /// Holds what was gathered before, once a field did not fit.
    hasher: Option<Box<blake3::Hasher>>,
}

/// The length a field is prefixed with.
const PREFIX: usize = size_of::<u64>();

impl Fields {
    fn new() -> Self {
        Self {
            gathered: [0; GATHERED],
            len: 0,
            hasher: None,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let prefix = (bytes.len() as u64).to_le_bytes();
        let end = self.len + PREFIX + bytes.len();
        if end > GATHERED {
            return self.hand_on(&prefix, bytes);
        }
        self.put_prefix(prefix);
        self.gathered[self.len + PREFIX..end].copy_from_slice(bytes);
        self.len = end;
    }

    /// As [`Fields::push`], for a field whose length is known here.
    fn push_array<const N: usize>(&mut self, bytes: &[u8; N]) {
        let prefix = (N as u64).to_le_bytes();
        let end = self.len + PREFIX + N;
        if end > GATHERED {
            return self.hand_on(&prefix, bytes);
        }
        self.put_prefix(prefix);
        let at: &mut [u8; N] = (&mut self.gathered[self.len + PREFIX..end])
            .try_into()
            .expect("N bytes");
        *at = *bytes;
        self.len = end;
    }

    /// A commit's name, or no bytes for none.
    fn push_id(&mut self, id: Option<&CommitId>) {
        match id {
            Some(id) => self.push_array(id),
            None => self.push_array(&[]),
        }
    }

    /// The length of the field that follows, where it goes.
    fn put_prefix(&mut self, prefix: [u8; PREFIX]) {
        let at: &mut [u8; PREFIX] = (&mut self.gathered[self.len..self.len + PREFIX])
            .try_into()
            .expect("PREFIX bytes");
        *at = prefix;
    }

    /// Feeds the hasher what was gathered, then a field that did not
    /// fit beside it.
    #[cold]
    fn hand_on(&mut self, prefix: &[u8], bytes: &[u8]) {
        let hasher = self.hasher.get_or_insert_with(Box::default);
        hasher.update(&self.gathered[..self.len]);
        hasher.update(prefix);
        hasher.update(bytes);
        self.len = 0;
    }

    fn finish(&mut self) -> CommitId {
        let gathered = &self.gathered[..self.len];
        match &mut self.hasher {
            None => *blake3::hash(gathered).as_bytes(),
            Some(hasher) => *hasher.update(gathered).finalize().as_bytes(),
        }
    }
}

/// Commits by name.
///
/// A name is a BLAKE3 hash, of fields that include a time the store read
/// from its own clock and the name of the commit before: its bits are
/// spread as evenly as a hash table could ask and nobody who sends a
/// commit chooses them. So the table places a commit by eight bytes of
/// its name as they are. Hashing all 32 again, with SipHash, was done
/// twice for every commit written: once to find its parent, once to keep
/// it.
pub(super) type ByCommit<V> = HashMap<CommitId, V, BuildHasherDefault<FirstBytes>>;

/// Hashes a commit's name to its first eight bytes.
#[derive(Default)]
pub(super) struct FirstBytes(u64);

impl Hasher for FirstBytes {
    fn write(&mut self, bytes: &[u8]) {
        if let Some(first) = bytes.first_chunk() {
            self.0 = u64::from_le_bytes(*first);
        }
    }

    /// The length an array's bytes are prefixed with says nothing.
    fn write_usize(&mut self, _: usize) {}

    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::hash::BuildHasher;

    use super::*;
    use crate::log::Edit;

    /// The encoding fed field by field, as commits were first named. A
    /// name that came out different would leave every log written so far
    /// with commits nobody can find.
    fn named_field_by_field(parent: Option<CommitId>, commit: &Commit) -> CommitId {
        let mut hasher = blake3::Hasher::new();
        let mut field = |bytes: &[u8]| {
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        };
        field(b"umbrachyx commit");
        field(parent.as_ref().map_or(&[][..], |id| &id[..]));
        field(commit.branch.as_bytes());
        field(commit.who.as_bytes());
        field(commit.why.as_bytes());
        field(&[u8::from(commit.approved_by.is_some())]);
        field(commit.approved_by.as_deref().unwrap_or("").as_bytes());
        field(&commit.time.to_le_bytes());
        field(commit.merged.as_ref().map_or(&[][..], |id| &id[..]));
        for edit in &commit.changes {
            field(&edit.key);
            field(&[u8::from(edit.value.is_some())]);
            field(edit.value.as_deref().unwrap_or_default());
        }
        *hasher.finalize().as_bytes()
    }

    fn commit(changes: Vec<Edit>) -> Commit {
        Commit {
            branch: "main".to_owned(),
            changes,
            who: "somebody".to_owned(),
            why: "SET".to_owned(),
            approved_by: None,
            time: 1_765_000_000_000_000,
            merged: None,
            once: None,
        }
    }

    fn set(key: &str, value_len: usize) -> Edit {
        Edit {
            key: key.as_bytes().to_vec(),
            value: Some(vec![b'x'; value_len]),
        }
    }

    #[test]
    fn a_commit_is_named_as_when_its_fields_were_hashed_one_by_one() {
        let parent = Some([7; 32]);
        let remove = Edit {
            key: b"player/1/gone".to_vec(),
            value: None,
        };
        let approved = Commit {
            approved_by: Some("somebody else".to_owned()),
            merged: Some([9; 32]),
            ..commit(vec![set("player/1/gems", 32), remove.clone()])
        };
        let commits = [
            commit(Vec::new()),
            commit(vec![set("player/1/gems", 32)]),
            commit(vec![set("player/1/gems", 0), remove]),
            approved,
        ];

        for commit in &commits {
            for parent in [None, parent] {
                assert_eq!(
                    commit_id(parent, commit),
                    named_field_by_field(parent, commit)
                );
            }
        }
    }

    /// Commits whose fields end before, at and after the point where
    /// what was gathered is handed on, and values longer than all of it.
    #[test]
    fn a_commit_too_large_to_gather_is_named_the_same() {
        for value_len in (800..1100).chain([GATHERED * 2, GATHERED * 2 + 1, 100_000]) {
            let commits = [
                commit(vec![set("k/1/a", value_len)]),
                commit(vec![set("k/1/a", value_len), set("k/1/b", 5)]),
                commit(vec![set("k/1/a", 300), set("k/1/b", value_len)]),
                commit((0..40).map(|_| set("k/1/a", value_len / 40)).collect()),
            ];

            for commit in &commits {
                assert_eq!(
                    commit_id(Some([1; 32]), commit),
                    named_field_by_field(Some([1; 32]), commit),
                    "values of {value_len} bytes"
                );
            }
        }
    }

    /// Many commits of every shape, drawn from a fixed seed: with and
    /// without a parent, an approver and a merge, of no edits to many,
    /// removals among them, and fields from empty to past what is
    /// gathered. Each is named as when its fields were hashed one by one.
    #[test]
    fn many_commits_of_every_shape_are_named_as_before() {
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut below = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        let text = |len: u64| -> String {
            (0..len)
                .map(|at| char::from(b'a' + (at % 26) as u8))
                .collect()
        };
        for n in 0..20_000 {
            // Mostly short fields, as writes are; now and then long ones.
            let mut len = |short: u64| {
                if below(40) == 0 {
                    below(3 * GATHERED as u64)
                } else {
                    below(short)
                }
            };
            let edits = (0..[0, 1, 1, 1, 2, 3, 40][n % 7])
                .map(|_| Edit {
                    key: text(len(30)).into_bytes(),
                    value: (len(5) != 0).then(|| vec![b'v'; len(64) as usize]),
                })
                .collect();
            let commit = Commit {
                branch: text(len(12)),
                changes: edits,
                who: text(len(20)),
                why: text(len(8)),
                approved_by: (len(4) == 0).then(|| text(len(20))),
                time: len(u64::MAX),
                merged: (len(7) == 0).then(|| [len(256) as u8; 32]),
                once: None,
            };
            let parent = (len(3) != 0).then(|| [len(256) as u8; 32]);

            assert_eq!(
                commit_id(parent, &commit),
                named_field_by_field(parent, &commit),
                "commit {n}"
            );
        }
    }

    /// What naming a write of one key takes, field by field and here.
    /// `cargo test --release -p umbrachyx --lib what_naming_a_commit_costs -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn what_naming_a_commit_costs() {
        const ROUNDS: u32 = 2_000_000;
        let mut one = commit(vec![set("kv/bench/key:000000123456", 57)]);
        one.branch = "bench".to_owned();
        let each = |name: fn(Option<CommitId>, &Commit) -> CommitId| {
            let mut parent = Some([5; 32]);
            let started = std::time::Instant::now();
            for _ in 0..ROUNDS {
                parent = Some(name(parent, std::hint::black_box(&one)));
            }
            (started.elapsed() / ROUNDS).as_nanos()
        };

        println!("field_by_field_ns,here_ns");
        for _ in 0..3 {
            println!("{},{}", each(named_field_by_field), each(commit_id));
        }
    }

    #[test]
    fn a_commit_is_placed_by_the_first_bytes_of_its_name() {
        let mut id: CommitId = [0; 32];
        id[..8].copy_from_slice(&0x0123_4567_89AB_CDEF_u64.to_le_bytes());
        id[8..].fill(0xFF);

        let placed = BuildHasherDefault::<FirstBytes>::default().hash_one(id);

        assert_eq!(placed, 0x0123_4567_89AB_CDEF);
    }

    #[test]
    fn commits_whose_names_start_alike_are_kept_apart() {
        let (mut one, mut other): (CommitId, CommitId) = ([3; 32], [3; 32]);
        one[31] = 1;
        other[31] = 2;
        let mut commits: ByCommit<&str> = ByCommit::default();

        commits.insert(one, "one");
        commits.insert(other, "other");

        assert_eq!(commits.get(&one), Some(&"one"));
        assert_eq!(commits.get(&other), Some(&"other"));
        assert_eq!(commits.len(), 2);
    }
}
