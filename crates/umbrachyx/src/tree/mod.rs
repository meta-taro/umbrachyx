//! The tree that holds the database's state: a persistent prolly tree with
//! BLAKE3 Merkle hashes.
//!
//! An insert or remove returns a new version and shares every untouched node
//! with the old one, so keeping a version costs one pointer. The shape
//! depends only on which keys are present, never on the order of changes,
//! so two trees with the same content have the same root hash and a diff
//! between any two reads only around what differs. `docs/decisions.md`
//! ("The tree") records why this structure was chosen.

use std::cmp::Ordering;
use std::sync::Arc;

mod diff;
mod node;

use node::{Child, Entry, Node, cut_gathered, cut_leaves, split_internal, split_leaf};

/// Keys and values are shared, not copied, between versions.
pub type Bytes = Arc<[u8]>;
pub type Digest = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Added { key: Bytes, value: Bytes },
    Removed { key: Bytes, value: Bytes },
    Modified { key: Bytes, old: Bytes, new: Bytes },
}

impl Change {
    pub fn key(&self) -> &Bytes {
        match self {
            Self::Added { key, .. } | Self::Removed { key, .. } | Self::Modified { key, .. } => key,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    /// Sorted by key.
    pub changes: Vec<Change>,
    /// Nodes read on both sides: the work the diff did.
    pub nodes_visited: usize,
}

#[derive(Debug, Clone)]
pub struct Tree {
    root: Arc<Node>,
    /// Levels above the leaves.
    height: u32,
    len: usize,
}

impl Tree {
    pub fn empty() -> Self {
        Self {
            root: Node::leaf(Vec::new()),
            height: 0,
            len: 0,
        }
    }

    /// Builds a tree from entries sorted by key, with no key twice.
    pub fn from_sorted(entries: Vec<(Bytes, Bytes)>) -> Self {
        debug_assert!(
            entries.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "entries must be sorted by key with no key twice"
        );
        let len = entries.len();
        Self::raise(split_leaf(entries), 0, len)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn root_hash(&self) -> Digest {
        *self.root.hash()
    }

    pub fn get(&self, key: &[u8]) -> Option<&[u8]> {
        let mut node = &*self.root;
        loop {
            match node {
                Node::Leaf { leaf, .. } => {
                    let index = leaf.search(key).ok()?;
                    return Some(leaf.value(index));
                }
                Node::Internal { children, .. } => {
                    let index = node.key_index().search(key).unwrap_or_else(|at| at);
                    node = &children.get(index)?.node;
                }
            }
        }
    }

    /// Inserts or replaces, returning a new version. `self` is unchanged.
    pub fn insert(&self, key: Bytes, value: Bytes) -> Self {
        self.insert_sorted(vec![(key, value)])
    }

    /// Inserts or replaces every entry, sorted by key with no key twice,
    /// returning a new version. Each node above a changed key is rebuilt
    /// once, however many of the keys land under it, and hashed only when a
    /// diff first asks for its hash.
    pub fn insert_sorted(&self, entries: Vec<(Bytes, Bytes)>) -> Self {
        debug_assert!(
            entries.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "entries must be sorted by key with no key twice"
        );
        if entries.is_empty() {
            return self.clone();
        }
        let (nodes, added) = insert_into(&self.root, self.height, &entries, None);
        Self::raise(nodes, self.height, self.len + added)
    }

    /// As [`Tree::insert_sorted`], and tells what each key of `entries`
    /// held before, in their order: found on the way down that puts them
    /// in, not by a walk of its own for each key.
    pub fn insert_sorted_telling(&self, entries: &[(Bytes, Bytes)]) -> (Self, Vec<Option<&[u8]>>) {
        debug_assert!(
            entries.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "entries must be sorted by key with no key twice"
        );
        let mut before = Vec::with_capacity(entries.len());
        if entries.is_empty() {
            return (self.clone(), before);
        }
        let (nodes, added) = insert_into(&self.root, self.height, entries, Some(&mut before));
        (Self::raise(nodes, self.height, self.len + added), before)
    }

    /// Removes `key` if present, returning a new version.
    pub fn remove(&self, key: &[u8]) -> Self {
        match remove_from(&self.root, self.height, key) {
            Some(nodes) => Self::raise(nodes, self.height, self.len - 1),
            None => self.clone(),
        }
    }

    /// Every entry, in key order.
    pub fn iter(&self) -> Iter<'_> {
        Iter {
            stack: vec![(&*self.root, 0)],
        }
    }

    /// Every entry with a key greater than `after`, in key order. Finding
    /// where to start reads one path down the tree, not the keys before it.
    pub fn iter_after(&self, after: &[u8]) -> Iter<'_> {
        let mut stack = Vec::new();
        let mut node = &*self.root;
        loop {
            match node {
                Node::Leaf { leaf, .. } => {
                    let at = match leaf.search(after) {
                        Ok(at) => at + 1,
                        Err(at) => at,
                    };
                    stack.push((node, at));
                    return Iter { stack };
                }
                Node::Internal { children, .. } => {
                    // The first child holding a key past `after`; those
                    // before it hold none.
                    let at = match node.key_index().search(after) {
                        Ok(at) => at + 1,
                        Err(at) => at,
                    };
                    stack.push((node, at + 1));
                    let Some(child) = children.get(at) else {
                        return Iter { stack };
                    };
                    node = &child.node;
                }
            }
        }
    }

    /// What changed going from `self` to `other`.
    pub fn diff(&self, other: &Self) -> Diff {
        diff::diff(&self.root, &other.root)
    }

    /// The keys that end a leaf, other than the last leaf. Removing one
    /// forces a merge; tests use this to reach every merge path.
    #[doc(hidden)]
    pub fn boundary_keys(&self) -> Vec<Bytes> {
        let mut keys = Vec::new();
        collect_leaf_ends(&self.root, &mut keys);
        keys.pop();
        keys
    }

    /// Stacks levels on top of `nodes`, which sit at `level`, until one node
    /// is left, then drops any root with a single child: the canonical shape
    /// has neither several nodes on top nor a top node with one child.
    fn raise(mut nodes: Vec<Arc<Node>>, mut level: u32, len: usize) -> Self {
        while nodes.len() > 1 {
            level += 1;
            let children = nodes.into_iter().map(Child::of).collect();
            nodes = split_internal(children, level);
        }
        let Some(mut root) = nodes.pop() else {
            return Self::empty();
        };
        while let Node::Internal { children, .. } = &*root
            && children.len() == 1
        {
            root = children[0].node.clone();
            level -= 1;
        }
        Self {
            root,
            height: level,
            len,
        }
    }
}

/// Returns the nodes that replace `node`, one or more if it was split, and
/// how many of `batch` were new keys. `batch` is sorted and every key in it
/// belongs under `node`. An insert never moves the last key of a node other
/// than the last one, so every node it returns but the last is closed.
///
/// When no key is new, which is every overwrite, the keys under `node` are
/// what they were, so are the places nodes end: each node on the way is
/// replaced by one with the same keys, without working out the cuts again,
/// and takes over the key index its predecessor built.
///
/// A new key changes the leaf it lands in, and nearly always nothing
/// above: unless it is the leaf's new last key or ends a node itself, the
/// leaf is replaced by one leaf that ends where it did. A node whose
/// children all end where they did is not cut again either, and keeps its
/// index: it routes by the same keys.
///
/// When `before` is given, what each key of the batch held is pushed to
/// it, in the batch's order.
fn insert_into<'a>(
    node: &'a Node,
    level: u32,
    batch: &[Entry],
    mut before: Option<&mut Vec<Option<&'a [u8]>>>,
) -> (Vec<Arc<Node>>, usize) {
    match node {
        Node::Leaf { leaf, .. } => {
            // Where each key of the batch already is. When all of them
            // are, as in every overwrite, only values change: the new
            // leaf shares the old one's keys.
            let places: Vec<(usize, &[u8])> = batch
                .iter()
                .map_while(|(key, value)| Some((leaf.search(key).ok()?, &**value)))
                .collect();
            if places.len() == batch.len() {
                if let Some(before) = before {
                    before.extend(places.iter().map(|(at, _)| Some(leaf.value(*at))));
                }
                return (vec![Node::of_leaf(leaf.with_values(&places))], 0);
            }
            let (merged, added) = merge_sorted(leaf, batch, before);
            (cut_gathered(merged), added)
        }
        Node::Internal { children, .. } => {
            let mut new_children = Vec::with_capacity(children.len() + 1);
            let mut added = 0;
            // Whether every child so far was replaced by one node that
            // ends where the child did.
            let mut ends_are_kept = true;
            let mut rest = batch;
            // The first child not yet copied or replaced.
            let mut next = 0;
            let last = children.len() - 1;
            let index = node.key_index();
            while let Some((first, _)) = rest.first() {
                // The child the next key belongs under is found in the key
                // index, not by comparing the key with every child. Keys
                // past the last child's last key go to the last child.
                let at = index.search(first).unwrap_or_else(|at| at).min(last);
                new_children.extend_from_slice(&children[next..at]);
                let child = &children[at];
                // The child's last key, read from the index rather than
                // by going down to its last leaf.
                let child_last = index.key(at);
                let take = if at == last {
                    rest.len()
                } else {
                    rest.partition_point(|(key, _)| **key <= *child_last)
                };
                let (here, after) = rest.split_at(take);
                let (replaced, count) =
                    insert_into(&child.node, level - 1, here, before.as_deref_mut());
                ends_are_kept &= count == 0
                    || matches!(&replaced[..], [one] if one.last_key().is_some_and(|end| **end == *child_last));
                new_children.extend(replaced.into_iter().map(Child::of));
                added += count;
                rest = after;
                next = at + 1;
            }
            new_children.extend_from_slice(&children[next..]);
            if ends_are_kept {
                return (vec![Node::internal_with_keys_of(node, new_children)], added);
            }
            (split_internal(new_children, level), added)
        }
    }
}

/// A leaf's entries and a batch's, both sorted, as one sorted run; on a
/// key in both, the batch wins. Also returns how many of the batch's keys
/// were not in the leaf.
/// When `before` is given, what each key of the batch held in the leaf
/// is pushed to it.
fn merge_sorted<'a: 'b, 'b>(
    old: &'a node::Leaf,
    new: &'b [Entry],
    mut before: Option<&mut Vec<Option<&'a [u8]>>>,
) -> (Vec<(Bytes, &'b [u8])>, usize) {
    let mut merged = Vec::with_capacity(old.len() + new.len());
    let mut old = old.entries().peekable();
    let mut new = new.iter().peekable();
    let mut added = 0;
    loop {
        let order = match (old.peek(), new.peek()) {
            (None, None) => break,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some((key, _)), Some((other, _))) => key.cmp(&other),
        };
        let mut held = None;
        if order != Ordering::Greater {
            let (key, value) = old.next().expect("peeked");
            if order == Ordering::Less {
                merged.push((key.clone(), value));
            } else {
                held = Some(value);
            }
        }
        if order != Ordering::Less {
            if let Some(before) = before.as_deref_mut() {
                before.push(held);
            }
            let (key, value) = new.next().expect("peeked");
            merged.push((key.clone(), &**value));
            added += usize::from(order == Ordering::Greater);
        }
    }
    (merged, added)
}

/// Returns the nodes that replace `node`, or `None` if `key` is not under
/// it. Removing the key that ends a node leaves that node open; it is merged
/// with the node to its right, here if that node is a sibling, or by an
/// ancestor if not. The last node returned may still be open.
fn remove_from(node: &Node, level: u32, key: &[u8]) -> Option<Vec<Arc<Node>>> {
    match node {
        Node::Leaf { leaf, .. } => {
            let index = leaf.search(key).ok()?;
            let kept = leaf
                .entries()
                .enumerate()
                .filter(|(at, _)| *at != index)
                .map(|(_, (key, value))| (key.clone(), value));
            Some(cut_leaves(kept))
        }
        Node::Internal { children, .. } => {
            let (Ok(index) | Err(index)) = node.key_index().search(key);
            let child = children.get(index)?;
            let mut replaced = remove_from(&child.node, level - 1, key)?;
            let mut rest = &children[index + 1..];
            if let (Some(last), Some(next)) = (replaced.last(), rest.first())
                && !last.is_closed(level - 1)
            {
                let merged = merge(last, &next.node, level - 1);
                replaced.pop();
                replaced.extend(merged);
                rest = &rest[1..];
            }
            let mut new_children = Vec::with_capacity(children.len() + replaced.len());
            new_children.extend_from_slice(&children[..index]);
            new_children.extend(replaced.into_iter().map(Child::of));
            new_children.extend_from_slice(rest);
            Some(split_internal(new_children, level))
        }
    }
}

/// Joins an open node with the node to its right, both at `level`, and cuts
/// the result again. Inside, only the seam can be open, so the merge goes
/// down the seam: the last child of `left` with the first child of `right`.
fn merge(left: &Node, right: &Node, level: u32) -> Vec<Arc<Node>> {
    match (left, right) {
        (Node::Leaf { leaf: a, .. }, Node::Leaf { leaf: b, .. }) => cut_leaves(
            a.entries()
                .chain(b.entries())
                .map(|(key, value)| (key.clone(), value)),
        ),
        (Node::Internal { children: a, .. }, Node::Internal { children: b, .. }) => {
            let (left_last, left_rest) = a.split_last().expect("internal nodes have children");
            let mut children: Vec<Child> = left_rest.to_vec();
            if left_last.node.is_closed(level - 1) {
                children.push(left_last.clone());
                children.extend_from_slice(b);
            } else {
                let (right_first, right_rest) =
                    b.split_first().expect("internal nodes have children");
                children.extend(
                    merge(&left_last.node, &right_first.node, level - 1)
                        .into_iter()
                        .map(Child::of),
                );
                children.extend_from_slice(right_rest);
            }
            split_internal(children, level)
        }
        _ => unreachable!("nodes on one level are all leaves or all internal"),
    }
}

fn collect_leaf_ends(node: &Node, keys: &mut Vec<Bytes>) {
    match node {
        Node::Leaf { leaf, .. } => keys.extend(leaf.keys().last().cloned()),
        Node::Internal { children, .. } => {
            for child in children {
                collect_leaf_ends(&child.node, keys);
            }
        }
    }
}

/// Walks a tree in key order. Each frame is a node and the index of the
/// next child or entry to visit in it.
pub struct Iter<'a> {
    stack: Vec<(&'a Node, usize)>,
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a Bytes, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (node, index) = self.stack.last_mut()?;
            let node: &'a Node = node;
            let at = *index;
            *index += 1;
            match node {
                Node::Leaf { leaf, .. } => match leaf.get(at) {
                    Some(entry) => return Some(entry),
                    None => {
                        self.stack.pop();
                    }
                },
                Node::Internal { children, .. } => match children.get(at) {
                    Some(child) => self.stack.push((&child.node, 0)),
                    None => {
                        self.stack.pop();
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: usize) -> Bytes {
        format!("key:{n:08}").into_bytes().into()
    }

    /// The last key of each child of the root, and whether the root has
    /// built the index lookups search them by.
    fn root_keys(tree: &Tree) -> (Vec<Bytes>, bool) {
        match &*tree.root {
            Node::Internal {
                children, index, ..
            } => (
                children.iter().map(|c| c.last_key().clone()).collect(),
                index.get().is_some(),
            ),
            Node::Leaf { .. } => panic!("the tree is too small to have a node above its leaves"),
        }
    }

    /// A new key nearly always lands inside a leaf and moves no node's
    /// end: the nodes above then route by the keys they did. Cutting
    /// them again and making their index again for every such key was a
    /// fifth of what the thread that puts cells into the tree did.
    #[test]
    fn a_new_key_that_moves_no_end_leaves_the_node_above_its_index() {
        let even: Vec<(Bytes, Bytes)> = (0..4_000).map(|n| (key(n * 2), key(n))).collect();
        let tree = Tree::from_sorted(even.clone());
        assert!(tree.get(&key(0)).is_some(), "a lookup builds the index");
        let (ends, is_indexed) = root_keys(&tree);
        assert!(is_indexed);

        let mut kept = 0;
        for n in (0..120).map(|n| n * 60 + 1) {
            let with = tree.insert(key(n), key(n));

            let (ends_with, is_indexed) = root_keys(&with);
            if ends_with == ends {
                assert!(is_indexed, "key {n} moved no end under the root");
                kept += 1;
            }
            let mut all = even.clone();
            all.insert(n / 2 + 1, (key(n), key(n)));
            assert_eq!(with.root_hash(), Tree::from_sorted(all).root_hash());
        }
        assert!(kept > 60, "most new keys move no end: {kept} of 120");
    }
}
