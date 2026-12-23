//! Reads in the log: alone, and in the frame of the record written with
//! them; and logs written before there were any.

use super::*;
use crate::log::reads::Read;

fn reads(keys: &[&'static str]) -> ReadBatch {
    let mut batch = ReadBatch::default();
    for key in keys {
        batch.push(&Read {
            who: "agent:support",
            time: 1_800_000_000_000_000,
            at: "agent/support",
            operation: "GET",
            key: key.as_bytes(),
            listed: None,
        });
    }
    batch
}

fn puts() -> Record {
    Record::Puts(vec![Edit {
        key: b"sessions/1".to_vec(),
        value: Some(b"open".to_vec()),
    }])
}

#[test]
fn reads_alone_and_reads_with_a_record_round_trip() {
    let records = vec![
        Record::Reads(reads(&["player/42/gems", "player/43/gems"])),
        Record::with_reads(reads(&["player/7/x"]), puts()),
        puts(),
    ];
    let bytes: Vec<u8> = records
        .iter()
        .flat_map(|record| encode(record).expect("encodes"))
        .collect();

    let scan = scan(&bytes).expect("scans");

    assert_eq!(scan.records, records);
    assert_eq!(scan.valid_len, bytes.len() as u64);
}

#[test]
fn a_record_without_reads_is_written_as_it_was_before_there_were_any() {
    let record = puts();

    let carried = Record::with_reads(ReadBatch::default(), record.clone());

    assert_eq!(carried, record);
    assert_eq!(encode(&carried).unwrap(), encode(&record).unwrap());
}

#[test]
fn reads_with_reads_are_one_run_of_reads() {
    let nested = Record::with_reads(reads(&["a"]), Record::with_reads(reads(&["b"]), puts()));

    let Record::WithReads { reads, record } = &nested else {
        panic!("reads with a record");
    };
    let keys: Vec<&[u8]> = reads.iter().map(|read| read.key).collect();
    assert_eq!(keys, [b"a", b"b"]);
    assert_eq!(**record, puts());
    assert_eq!(nested.without_reads(), Some(&puts()));
}

#[test]
fn a_frame_whose_reads_hold_more_than_they_count_is_damage() {
    let frame = encode(&Record::Reads(reads(&["a"]))).expect("encodes");
    let mut payload = frame[HEADER_LEN..].to_vec();
    // The count, just after the version and the kind, says two.
    payload[KIND_PREFIX..KIND_PREFIX + LEN_PREFIX].copy_from_slice(&2u32.to_le_bytes());

    assert_eq!(decode_payload(&payload), None);
}

#[test]
fn reads_are_not_read_from_a_frame_of_the_version_before_once() {
    let frame = encode(&Record::Reads(reads(&["a"]))).expect("encodes");
    let mut payload = frame[HEADER_LEN..].to_vec();
    payload[0] = VERSION_WITHOUT_ONCE;

    assert_eq!(decode_payload(&payload), None);
}
