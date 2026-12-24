//! A view: every branch as one moment left it, for reading on other threads
//! while the store goes on writing.
//!
//! Taking one copies each branch's name and the roots of its tree, of the
//! cells waiting to enter the tree and of its latest-value map, nothing
//! more: all share their nodes and never change once built.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::plain::PlainMap;
use super::seal::Ring;
use super::{decode_cell, reveal};
use crate::hamt::Hamt;
use crate::log::Engine;
use crate::tree::{Bytes, Tree};

#[derive(Debug, Clone)]
pub struct View {
    /// Each branch's tree, the map of its latest-value tables, and the
    /// cells beside the tree, on their way into it, the newest first: a
    /// key's cell there is newer than the tree's.
    states: BTreeMap<String, (Tree, Hamt, [Hamt; 2])>,
    /// The store's keys when values are encrypted. Shared, not copied: a
    /// subject erased after the view was taken is unreadable through it too.
    ring: Option<Ring>,
    /// The values of tables that keep no history. Not a moment kept: the
    /// one map the store goes on writing, the same for every branch, so
    /// a view reads what such a table holds now.
    plain: Arc<PlainMap>,
    /// The tables that keep no history, by name.
    plain_tables: Arc<HashMap<Vec<u8>, Engine>>,
}

impl View {
    pub(super) fn new(
        states: BTreeMap<String, (Tree, Hamt, [Hamt; 2])>,
        ring: Option<Ring>,
        plain: Arc<PlainMap>,
        plain_tables: Arc<HashMap<Vec<u8>, Engine>>,
    ) -> Self {
        Self {
            states,
            ring,
            plain,
            plain_tables,
        }
    }

    /// Whether `key` is in a table that keeps no history, and so is
    /// written with a put rather than a commit.
    pub fn is_plain(&self, key: &[u8]) -> bool {
        self.plain_engine_of(key).is_some()
    }

    /// `value` as the store would hold it for `key`, if a put of it
    /// through a committer is answered before it is on disk and this
    /// thread can make it ready without the store: the key's table is
    /// plain-async, and the value is sealed here if values are
    /// encrypted. `None` if the put is for the store to take whole: the
    /// table is of another kind, or the key's subject has no key the
    /// store has sealed with yet, and only the store makes keys.
    pub fn held_early(&self, key: &[u8], value: &[u8]) -> Option<Vec<u8>> {
        if self.plain_engine_of(key) != Some(Engine::PlainAsync) {
            return None;
        }
        match &self.ring {
            Some(ring) => super::seal::seal_apart(ring, key, value),
            None => Some(value.to_vec()),
        }
    }

    /// `value` sealed for `key` as the store would seal it, made on this
    /// thread: for a commit, whose values the one thread that writes
    /// would otherwise seal for every writer. `None` if values are not
    /// encrypted, or the key's subject has no key the store has sealed
    /// with yet: the store seals those itself.
    pub fn sealed_early(&self, key: &[u8], value: &[u8]) -> Option<Vec<u8>> {
        super::seal::seal_apart(self.ring.as_ref()?, key, value)
    }

    fn plain_engine_of(&self, key: &[u8]) -> Option<Engine> {
        if self.plain_tables.is_empty() {
            return None;
        }
        let table = super::tables::table_of(key)?;
        self.plain_tables.get(table).copied()
    }

    pub fn has_branch(&self, branch: &str) -> bool {
        self.states.contains_key(branch)
    }

    /// Whether `key` holds a value on `branch`, readable or erased.
    pub fn contains(&self, branch: &str, key: &[u8]) -> bool {
        self.cell(branch, key)
            .is_some_and(|bytes| decode_cell(bytes).value.is_some())
            || (self.has_branch(branch) && self.plain.contains(key))
    }

    /// A latest-value map holds only live keys, and no key is in both.
    fn cell(&self, branch: &str, key: &[u8]) -> Option<&[u8]> {
        let (tree, latest, beside) = self.states.get(branch)?;
        beside
            .iter()
            .find_map(|cells| cells.get(key))
            .map(|cell| &**cell)
            .or_else(|| tree.get(key))
            .or_else(|| latest.get(key).map(|cell| &**cell))
    }

    /// The keys holding a value on `branch`, readable or erased, among the
    /// `count` entries after the first `skip`; and whether more follow. The
    /// tree comes first, in key order, then the latest-value tables, then
    /// the tables that keep no history: both in an order that means
    /// nothing and changes when the process restarts, and for the last
    /// also when one of their keys is added or removed, so a place named
    /// before that may skip or repeat their keys. Removed keys of the tree
    /// are passed over but counted, so the same `skip` names the same
    /// place as long as no key is added or removed before it. Finding
    /// that place reads the tree's and the latest-value entries before it.
    ///
    /// Cells still beside the tree are sorted and read in step with it,
    /// at the cost of as many cells as wait: none or a few on a server
    /// at rest, thousands while it is written to without pause.
    pub fn keys(&self, branch: &str, skip: usize, count: usize) -> (Vec<Bytes>, bool) {
        let Some((tree, latest, [newer, older])) = self.states.get(branch) else {
            return (Vec::new(), false);
        };
        let latest = latest.iter().map(|(key, cell)| (key, &**cell));
        let mut entries = with_cells_beside(tree, [newer, older]).chain(latest);
        let passed = entries.by_ref().take(skip).count();
        let mut read = 0;
        let mut keys: Vec<Bytes> = entries
            .by_ref()
            .take(count)
            .inspect(|_| read += 1)
            .filter(|(_, bytes)| decode_cell(bytes).value.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        if read == count {
            let has_more = entries.next().is_some() || !self.plain.is_empty();
            return (keys, has_more);
        }
        let (plain, has_more) = self.plain.keys(skip - passed, count - read);
        keys.extend(plain);
        (keys, has_more)
    }

    /// As [`View::keys`], for a reader held to some keys: only the
    /// entries whose keys `admits` are counted, by `skip` and by `count`,
    /// and more follow only if another of them does. A place named this
    /// way says nothing of the keys between, nor of how many there are.
    pub fn keys_where(
        &self,
        branch: &str,
        skip: usize,
        count: usize,
        admits: impl Fn(&[u8]) -> bool,
    ) -> (Vec<Bytes>, bool) {
        let Some((tree, latest, [newer, older])) = self.states.get(branch) else {
            return (Vec::new(), false);
        };
        let latest = latest.iter().map(|(key, cell)| (key, &**cell));
        let mut entries = with_cells_beside(tree, [newer, older])
            .chain(latest)
            .filter(|(key, _)| admits(key));
        let passed = entries.by_ref().take(skip).count();
        let mut read = 0;
        let mut keys: Vec<Bytes> = entries
            .by_ref()
            .take(count)
            .inspect(|_| read += 1)
            .filter(|(_, bytes)| decode_cell(bytes).value.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        if read == count && entries.next().is_some() {
            return (keys, true);
        }
        let (plain, has_more) = self.plain.keys_where(skip - passed, count - read, &admits);
        keys.extend(plain);
        (keys, has_more)
    }

    /// As [`View::get`], for a reader that sends the value on and keeps
    /// nothing: the value is copied once, when it is opened, where `get`
    /// hands out bytes that can be shared and copies it for that.
    pub fn get_once(&self, branch: &str, key: &[u8]) -> Option<Vec<u8>> {
        let open = |held: &[u8]| match &self.ring {
            Some(ring) => super::seal::open_once(ring, key, held),
            None => Some(held.to_vec()),
        };
        match self.cell(branch, key) {
            Some(cell) => open(super::cell_value(cell)?),
            None => {
                self.states.get(branch)?;
                self.plain.read(key, open)?
            }
        }
    }

    /// The live value of `key` on `branch` at this moment.
    pub fn get(&self, branch: &str, key: &[u8]) -> Option<Bytes> {
        let value = match self.cell(branch, key) {
            Some(cell) => decode_cell(cell).value,
            None => {
                self.states.get(branch)?;
                Some(self.plain.get(key)?)
            }
        };
        reveal(self.ring.as_ref(), key, value)
    }
}

/// The entries of `tree` in key order with the cells beside it in their
/// places; `beside` has the newest first, and a cell beside the tree
/// stands for the tree's cell of the same key.
fn with_cells_beside<'a>(
    tree: &'a Tree,
    beside: [&'a Hamt; 2],
) -> impl Iterator<Item = (&'a Bytes, &'a [u8])> {
    let [newer, older] = beside;
    let mut cells: BTreeMap<&Bytes, &[u8]> = BTreeMap::new();
    for (key, cell) in older.iter().chain(newer.iter()) {
        cells.insert(key, cell);
    }
    let mut tree = tree.iter().peekable();
    let mut cells = cells.into_iter().peekable();
    std::iter::from_fn(move || {
        let from_tree = match (tree.peek(), cells.peek()) {
            (Some((in_tree, _)), Some((beside, _))) => match in_tree.cmp(beside) {
                std::cmp::Ordering::Less => true,
                std::cmp::Ordering::Greater => false,
                std::cmp::Ordering::Equal => {
                    tree.next();
                    false
                }
            },
            (Some(_), None) => true,
            (None, _) => false,
        };
        if from_tree { tree.next() } else { cells.next() }
    })
}
