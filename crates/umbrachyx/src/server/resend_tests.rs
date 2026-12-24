//! A `SET` whose value the serving thread sealed under a key erased
//! before it was written is sent again for the thread that writes to
//! seal, and the client hears only how that went. The data is synthetic.

use std::io;

use super::session::Session;
use super::{Polled, Server, Step};
use crate::keys::{KeyStorage, Keys};
use crate::log::{Edit, Storage};
use crate::store::{Committer, MAIN_BRANCH, Provenance, Store, StoreError, SystemClock};

const BRANCH: &str = "bench";
const KEY: &[u8] = b"player/42/gems";

#[derive(Default)]
struct Memory(Vec<u8>);

impl Storage for Memory {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.0.truncate(usize::try_from(len).expect("fits"));
        Ok(())
    }
}

#[derive(Default)]
struct MemoryKeys(Vec<u8>);

impl KeyStorage for MemoryKeys {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0 = bytes.to_vec();
        Ok(())
    }
}

fn by() -> Provenance {
    Provenance {
        who: "ops".to_owned(),
        why: "asked to be forgotten".to_owned(),
        approved_by: None,
    }
}

/// A served branch with a value at `KEY`, so its subject has a key the
/// serving threads seal with.
fn served() -> (Committer<Memory, SystemClock>, Server) {
    let keys: Box<dyn KeyStorage + Send> = Box::new(MemoryKeys::default());
    let mut store = Store::open_sealed(
        Memory::default(),
        Keys::open(keys).expect("keys"),
        SystemClock,
    )
    .expect("opens");
    store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
    let edit = Edit {
        key: KEY.to_vec(),
        value: Some(b"95".to_vec()),
    };
    store.commit(BRANCH, vec![edit], by()).expect("commits");
    let committer = Committer::start(store);
    let server = Server::new(BRANCH, committer.writer(), committer.reader()).expect("serves");
    (committer, server)
}

#[test]
fn a_set_the_serving_thread_can_seal_is_sent_sealed() {
    let (committer, server) = served();

    let step = server.set(KEY, b"96", None, &Session::new());

    let Step::SentSealed(pending, value) = step else {
        panic!("sent as the store holds it");
    };
    assert_eq!(value, b"96");
    pending.wait().expect("commits");
    assert_eq!(
        committer.reader().view().get(BRANCH, KEY).as_deref(),
        Some(&b"96"[..])
    );
}

#[test]
fn a_set_sealed_under_a_key_erased_meanwhile_is_sent_again_and_made() {
    let (committer, _) = served();
    let stale = committer
        .reader()
        .view()
        .sealed_early(KEY, b"96")
        .expect("the subject has a key");
    let mut store = committer.stop();
    store.erase(b"player/42", by()).expect("erases");
    let committer = Committer::start(store);
    let server = Server::new(BRANCH, committer.writer(), committer.reader()).expect("serves");
    let writer = committer.writer();
    let edit = Edit {
        key: KEY.to_vec(),
        value: Some(stale),
    };
    let mut pending = writer.send_sealed(BRANCH, vec![edit], by());
    let mut value = b"96".to_vec();
    writer.write_queued();

    let polled = server.poll_sealed(&mut pending, &mut value, &Session::new());

    let Polled::SentAgain(again) = polled else {
        panic!("sent again");
    };
    writer.write_queued();
    again.wait().expect("commits the second time");
    assert_eq!(
        committer.reader().view().get(BRANCH, KEY).as_deref(),
        Some(&b"96"[..])
    );
}

/// Were it ever answered so, a client would read why and that the write
/// was not made.
#[test]
fn the_refusal_reads_as_an_error_that_names_the_key() {
    let reply = super::set_reply::<()>(Err(StoreError::SealedBeforeErasure(KEY.to_vec())));

    let super::resp::Reply::Error(message) = reply else {
        panic!("an error");
    };
    assert!(
        message.starts_with("ERR the subject of \"player/42/gems\" was erased"),
        "{message}"
    );
    assert!(message.contains("nothing was written"), "{message}");
}
