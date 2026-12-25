// SPDX-License-Identifier: MIT
//! An archive with a large unreferenced gap. The provider never allocates
//! the gap and reports the actual requests made by the parser and database.
use exreader_core::{
    error::{Control, Format, Result, Status},
    fixed::{FixedDocument, RenderOptions},
    source::ByteSource,
};
use exreader_fixed::CbzDocument;
use exreader_library::Library;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
const GAP: usize = 16 * 1024 * 1024;

struct Sparse {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: AtomicUsize,
    largest: AtomicUsize,
}
impl Sparse {
    fn new() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/comic.cbz");
        let mut head = std::fs::read(path).unwrap();
        let end = head.windows(4).rposition(|x| x == b"PK\x05\x06").unwrap();
        let start = u32::from_le_bytes(head[end + 16..end + 20].try_into().unwrap());
        let moved = start + u32::try_from(GAP).unwrap();
        head[end + 16..end + 20].copy_from_slice(&moved.to_le_bytes());
        let tail = head.split_off(start as usize);
        Self {
            head,
            tail,
            total: AtomicUsize::default(),
            largest: AtomicUsize::default(),
        }
    }
    fn reset(&self) -> usize {
        self.total.swap(0, Ordering::Relaxed)
    }
}
impl ByteSource for Sparse {
    fn size(&self) -> u64 {
        (self.head.len() + GAP + self.tail.len()) as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.largest.fetch_max(buf.len(), Ordering::Relaxed);
        let at = usize::try_from(offset).unwrap();
        let n = buf.len().min(8191);
        let tail = self.head.len() + GAP;
        let got = if at < self.head.len() {
            let take = n.min(self.head.len() - at);
            buf[..take].copy_from_slice(&self.head[at..at + take]);
            take
        } else if at < tail {
            let take = n.min(tail - at);
            buf[..take].fill(0);
            take
        } else {
            let slice = self.tail.get(at - tail..).unwrap_or_default();
            let take = n.min(slice.len());
            buf[..take].copy_from_slice(&slice[..take]);
            take
        };
        self.total.fetch_add(got, Ordering::Relaxed);
        Ok(got)
    }
}
#[test]
fn bounded_directory_and_blob_io() {
    let source = Arc::new(Sparse::new());
    let size = source.size() as usize;
    let doc = CbzDocument::open_source(source.clone(), "", None).unwrap();
    assert!(doc.page_count() > 0);
    let directory = source.reset();
    assert!(directory < size / 8);
    drop(doc);
    let db = Library::open(":memory:").unwrap();
    let cancel = || source.total.load(Ordering::Relaxed) >= size / 2;
    let control = Control::with_cancel(&cancel);
    let source_dyn: Arc<dyn ByteSource> = source.clone();
    let err = db
        .import_seekable(Format::Cbz, &source_dyn, None, true, Some(&control))
        .unwrap_err();
    assert_eq!(err.status, Status::Cancelled);
    assert_eq!(db.books(None).unwrap().len(), 0);
    let rollback = source.reset();
    assert!(rollback >= size / 2 && rollback < size);
    let (id, created) = db
        .import_seekable(Format::Cbz, &source_dyn, None, true, None)
        .unwrap();
    assert!(created);
    let insert = source.reset();
    assert_eq!(insert, size + directory);
    assert_eq!(
        db.import_seekable(Format::Cbz, &source_dyn, None, true, None)
            .unwrap(),
        (id, false)
    );
    let compare = source.reset();
    assert_eq!(compare, insert);
    assert_eq!(db.books(None).unwrap().len(), 1);
    let largest = source.largest.load(Ordering::Relaxed);
    assert!(largest <= 65536);
    let stored = db.source(id).unwrap();
    let mut buf = [1u8; 200];
    assert_eq!(stored.read_at((size / 2) as u64, &mut buf).unwrap(), 200);
    assert_eq!(buf, [0; 200]);
    let doc = db.fixed_source(id, None, None).unwrap();
    drop(db);
    assert!(doc.page_count() > 0);
    let bitmap = doc.render(0, 1.0, &RenderOptions::default(), None).unwrap();
    assert!(bitmap.width > 0);
    println!(
        "size={size} directory={directory} cancelled={rollback} import={insert} compare={compare} largest={largest}"
    );
}
