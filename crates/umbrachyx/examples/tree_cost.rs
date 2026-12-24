//! The CPU the thread that puts cells into the trees spends for each
//! cell, with nothing else in the way, on the row of 50 clients sending
//! 64 `SET`s at a time among a million keys (`bench/umbrachyx.sh`).
//!
//! The tree holds what a million `SET`s at random among `keys` keys
//! leave, as the fill before that row does: about 63% of them. Then
//! `groups` groups of `group` keys drawn the same way go in one at a
//! time, as that thread puts in the cells written while it was busy:
//! about a third of them are new keys at first, fewer as the tree fills.
//! The tree each group replaces is let go there, as the thread lets it
//! go. On a laptop under that row the thread was handed 9,500 to 27,500
//! cells at a time, 18,700 at the median.
//!
//! The keys are spelt as `valkey-benchmark` spells them, and each value
//! is as long as a cell holding a sealed 32-byte value.
//!
//! `cargo run --release -p umbrachyx --example tree_cost [-- <keys> <group> <groups>]`

use std::sync::Arc;
use std::time::Instant;

use umbrachyx::tree::{Bytes, Tree};

/// The allocator the server uses, so the cost here is the cost there.
#[path = "../src/bin/umbrachyx/allocator.rs"]
mod allocator;

/// The length of the cell of a sealed 32-byte value.
const CELL_LEN: usize = 90;

fn key(n: usize) -> Bytes {
    format!("key:{n:012}").into_bytes().into()
}

fn cell(n: usize, round: usize) -> Bytes {
    let mut bytes = vec![0; CELL_LEN];
    bytes[..8].copy_from_slice(&(n as u64).to_le_bytes());
    bytes[8..16].copy_from_slice(&(round as u64).to_le_bytes());
    Arc::from(bytes)
}

/// The CPU time of this thread: on a machine other programs keep busy,
/// what it waited for a core is left out.
#[cfg(unix)]
fn cpu_ns() -> Option<u128> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Some(now.tv_sec as u128 * 1_000_000_000 + now.tv_nsec as u128)
}

#[cfg(not(unix))]
fn cpu_ns() -> Option<u128> {
    None
}

fn main() {
    let mut args = std::env::args().skip(1);
    let keys: usize = args
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_000_000);
    let group: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(18_000);
    let groups: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(110);

    let mut x = 0x9E37_79B9_7F4A_7C15_u64;
    let mut draw = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as usize % keys
    };
    let mut filled: Vec<usize> = (0..keys).map(|_| draw()).collect();
    filled.sort_unstable();
    filled.dedup();
    let mut tree = Tree::from_sorted(filled.into_iter().map(|n| (key(n), cell(n, 0))).collect());
    let before = tree.len();
    // The groups are drawn before the clock starts: sorting them is the
    // cells' work, not the tree's.
    let batches: Vec<Vec<(Bytes, Bytes)>> = (0..groups)
        .map(|round| {
            let mut picked: Vec<usize> = (0..group).map(|_| draw()).collect();
            picked.sort_unstable();
            picked.dedup();
            picked
                .into_iter()
                .map(|n| (key(n), cell(n, round + 1)))
                .collect()
        })
        .collect();
    let cells: usize = batches.iter().map(Vec::len).sum();

    // For a profiler to attach to: the groups go in from here.
    eprintln!("ready");
    let started = Instant::now();
    let cpu_started = cpu_ns();
    for batch in &batches {
        let (next, held) = tree.insert_sorted_telling(batch);
        std::hint::black_box(&held);
        drop(held);
        tree = next;
    }
    let cells = cells.max(1) as u128;
    let per = started.elapsed().as_nanos() / cells;
    let cpu = cpu_ns().map_or_else(String::new, |now| {
        format!(
            " cpu_ns_per_cell={}",
            (now - cpu_started.unwrap_or(now)) / cells
        )
    });
    println!(
        "keys={keys} group={group} groups={groups} held={before}..{} ns_per_cell={per}{cpu}",
        tree.len()
    );
}
