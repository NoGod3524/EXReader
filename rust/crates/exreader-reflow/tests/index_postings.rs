// SPDX-License-Identifier: MIT

//! Posting blocks, shared file format and legacy files of the publication index.

use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use exreader_core::error::{Control, Format, Status};
use exreader_core::text::Direction;
use exreader_reflow::layout::TextPosition;
use exreader_reflow::pager::{
    INDEX_IGNORE_DIACRITICS, IndexCursor, Part, Publication, SEARCH_CASE_SENSITIVE,
    SEARCH_WHOLE_WORD, SearchResult,
};

const LINEAR: [bool; 3] = [true, false, true];

struct Book {
    publication: Publication,
    texts: Vec<String>,
    loads: Arc<AtomicUsize>,
}

/// A book of two linear parts around an auxiliary one.
fn book(first: &str, last: &str) -> Book {
    let bodies = [first.to_owned(), "auxiliary".to_owned(), last.to_owned()];
    let texts = bodies
        .iter()
        .map(|b| {
            let doc = exreader_formats::open_memory(Format::Txt, b.as_bytes()).unwrap();
            doc.text().to_owned()
        })
        .collect();
    let parts = ["a", "aux", "b"]
        .iter()
        .zip(LINEAR)
        .map(|(id, linear)| Part {
            id: (*id).into(),
            path: format!("{id}.txt"),
            linear,
        })
        .collect();
    let loads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&loads);
    let loader = Arc::new(move |part: usize| {
        counter.fetch_add(1, Ordering::SeqCst);
        let doc = exreader_formats::open_memory(Format::Txt, bodies[part].as_bytes())?;
        Ok(Arc::new(doc))
    });
    Book {
        publication: Publication::create("book", parts, Direction::Ltr, loader, None).unwrap(),
        texts,
        loads,
    }
}

fn sample() -> Book {
    book(
        "aba ababa Cat cat scatter cat2 cat_cat CAFÉ café cafe\u{301} 年的的的寶玉宝玉 €5 かな tail",
        "head aba cat 𠮷 end",
    )
}

fn search(p: &Publication, needle: &str, flags: u32, batch: usize) -> Vec<SearchResult> {
    let mut hits = Vec::new();
    let mut cursor = IndexCursor::default();
    while !cursor.done {
        let before = hits.len();
        let count = p
            .index_search(needle, flags, &mut cursor, batch, None, |hit| {
                hits.push(hit);
                Ok(true)
            })
            .unwrap();
        assert_eq!(count, hits.len() - before);
        assert!(batch == 0 || count <= batch);
    }
    hits
}

fn is_mark(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}

/// Word rule of the SDK for the scalars used in these tests.
fn is_word(c: char) -> bool {
    match c {
        '_' | '€' | 'か' | 'な' => true,
        '×' | '\u{b7}' | '，' | '…' => false,
        c if ('\u{4e00}'..='\u{9fff}').contains(&c) || c == '𠮷' => false,
        c => c.is_alphanumeric() || is_mark(c),
    }
}

fn fold(c: char, flags: u32) -> char {
    let c = if flags & INDEX_IGNORE_DIACRITICS == 0 {
        c
    } else {
        match c {
            'é' => 'e',
            'É' => 'E',
            c => c,
        }
    };
    match c {
        _ if flags & SEARCH_CASE_SENSITIVE != 0 => c,
        'É' => 'é',
        'Ø' => 'ø',
        c => c.to_ascii_lowercase(),
    }
}

/// Straightforward scan of one text.
fn scan(part: usize, text: &str, needle: &str, flags: u32) -> Vec<SearchResult> {
    let skip = |c: char| flags & INDEX_IGNORE_DIACRITICS != 0 && is_mark(c);
    // Whole words are matched as tokens, which include leading marks.
    let token = flags & SEARCH_WHOLE_WORD != 0 && needle.chars().all(is_word);
    let needle: Vec<char> = needle.chars().filter(|&c| !skip(c)).collect();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut hits = Vec::new();
    'starts: for start in 0..chars.len() {
        if skip(chars[start].1) && !token {
            continue;
        }
        let mut at = start;
        let mut last = ' ';
        for &want in &needle {
            while at < chars.len() && skip(chars[at].1) {
                at += 1;
            }
            if at == chars.len() || fold(chars[at].1, flags) != fold(want, flags) {
                continue 'starts;
            }
            last = chars[at].1;
            at += 1;
        }
        while at < chars.len() && skip(chars[at].1) {
            at += 1;
        }
        let before = start.checked_sub(1).is_some_and(|i| is_word(chars[i].1));
        let after = chars.get(at).is_some_and(|c| is_word(c.1));
        if flags & SEARCH_WHOLE_WORD != 0
            && ((before && is_word(chars[start].1)) || (after && is_word(last)))
        {
            continue;
        }
        let end = chars.get(at).map_or(text.len(), |c| c.0);
        hits.push(SearchResult {
            part,
            offset: chars[start].0,
            length: end - chars[start].0,
        });
    }
    hits
}

fn scan_book(book: &Book, needle: &str, flags: u32) -> Vec<SearchResult> {
    [0, 2]
        .into_iter()
        .flat_map(|part| scan(part, &book.texts[part], needle, flags))
        .collect()
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn text(&mut self, alphabet: &[char], len: usize) -> String {
        (0..len)
            .map(|_| alphabet[self.below(alphabet.len())])
            .collect()
    }

    /// A slice of `text`, sometimes with one replaced scalar.
    fn needle(&mut self, text: &str, alphabet: &[char]) -> String {
        let chars: Vec<char> = text.chars().collect();
        let start = self.below(chars.len());
        let longest = [3, 10, 40][self.below(3)];
        let len = 1 + self.below(longest);
        let mut needle = chars[start..chars.len().min(start + len)].to_vec();
        if self.below(4) == 0 {
            let at = self.below(needle.len());
            needle[at] = alphabet[self.below(alphabet.len())];
        }
        needle.into_iter().collect()
    }
}

const ALPHABET: [char; 24] = [
    'a', 'b', 'a', 'b', 'A', 'e', 'é', 'É', 'E', '\u{301}', 'ø', 'Ø', '的', '寶', '的', '𠮷', 'か',
    '€', '_', '.', '×', '…', '7', ' ',
];

#[test]
fn postings_agree_with_a_plain_scan() {
    let mut random = Random(0x1234_5678_9abc_def1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.idx");
    let mut found = 0;
    // The last round has several complete blocks and memory for their filters.
    let rounds = [
        (512, 900, 60),
        (700, 900, 60),
        (1500, 900, 60),
        (9000, 900, 60),
        (200_000, 20_000, 12),
    ];
    for (round, (limit, len, cases)) in rounds.into_iter().enumerate() {
        let first = random.text(&ALPHABET, len);
        let last = random.text(&ALPHABET[..12], 500);
        let built = book(&first, &last);
        let stats = built.publication.index_build(limit, 0, None).unwrap();
        assert!(stats.complete && stats.peak_memory_bytes <= limit);
        built.publication.index_save(&path, "r", None).unwrap();
        // Blocks larger than the workspace are searched on disk.
        let loaded = book(&first, &last);
        let stats = loaded.publication.index_load(&path, "r", 512, None);
        assert!(stats.unwrap().peak_memory_bytes <= 512);
        for case in 0..cases {
            let part = [0, 2][random.below(2)];
            let needle = random.needle(&built.texts[part], &ALPHABET);
            for flags in 0..8 {
                if flags & INDEX_IGNORE_DIACRITICS != 0 && needle.starts_with(is_mark) {
                    continue;
                }
                let expected = scan_book(&built, &needle, flags);
                found += expected.len();
                let batch = [0, 1, 3][(case + round) % 3] * (len / 900);
                for p in [&built.publication, &loaded.publication] {
                    let hits = search(p, &needle, flags, batch);
                    assert_eq!(hits, expected, "{needle:?} flags {flags} limit {limit}");
                }
            }
        }
        assert_eq!(loaded.loads.load(Ordering::SeqCst), 0);
    }
    assert!(found > 10_000, "{found}");
}

#[test]
fn filtered_blocks_keep_all_hits() {
    // Enough text for filters within the default budget. Rare pairs, a marked
    // stretch and needles that cross block ends exercise every skip rule.
    let mut random = Random(99);
    let common: Vec<char> = "etaoin shrdlu".chars().collect();
    let mut text = random.text(&common, 180_000);
    for (at, rare) in [
        (4000, "harpooneer"),
        (90_000, "h\u{301}a\u{301}rpooneer"),
        (150_000, "龍鳳"),
    ] {
        text.insert_str(at, rare);
    }
    text.push_str(&"x\u{301}".repeat(6000));
    text.push_str(" harpooneer");
    let built = book(&text, &random.text(&common, 200_000));
    let stats = built.publication.index_build(0, 0, None).unwrap();
    assert!(stats.peak_memory_bytes <= stats.text_bytes * 3 / 10);
    assert!(stats.memory_bytes > 70_000, "no filters: {stats:?}");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.idx");
    built.publication.index_save(&path, "r", None).unwrap();
    let loaded = book(&text, &built.texts[2]);
    loaded.publication.index_load(&path, "r", 0, None).unwrap();

    let mut needles: Vec<String> = ["harpooneer", "龍鳳", "龍", "xxxx", "missing", "x\u{301}x"]
        .map(String::from)
        .into();
    // Slices around the ends of the first blocks, which hold 4096 postings.
    let slice: Vec<char> = built.texts[2].chars().collect();
    for at in (3200..3800).step_by(20) {
        needles.push(slice[at..at + 18].iter().collect());
    }
    for (i, needle) in needles.iter().enumerate() {
        for flags in if i < 6 { vec![0, 4, 6] } else { vec![0] } {
            let expected = scan_book(&built, needle, flags);
            for p in [&built.publication, &loaded.publication] {
                assert_eq!(search(p, needle, flags, 0), expected, "{needle:?} {flags}");
            }
        }
    }
}

#[test]
fn searches_index_only_the_parts_they_reach() {
    let book = sample();
    let mut cursor = IndexCursor::default();
    let count = book
        .publication
        .index_search("aba", 0, &mut cursor, 1, None, |_| Ok(true));
    assert_eq!((count.unwrap(), cursor.done), (1, false));
    assert_eq!(book.publication.index_info().indexed_parts, 1);
    assert_eq!(book.loads.load(Ordering::SeqCst), 1);

    let ticks = AtomicUsize::new(0);
    let cancel = || ticks.fetch_add(1, Ordering::SeqCst) >= 2;
    let control = Control::with_cancel(&cancel);
    let before = cursor;
    let result = book
        .publication
        .index_search("end", 0, &mut cursor, 0, Some(&control), |_| Ok(true));
    assert_eq!(result.unwrap_err().status, Status::Cancelled);
    assert_eq!(cursor, before);
}

#[test]
fn arguments_follow_the_sdk() {
    let p = sample().publication;
    let unsaved = p.index_save("unused.idx", "r", None).unwrap_err();
    assert_eq!(unsaved.status, Status::Argument);
    let run = |needle: &str, flags, part, offset| {
        let mut cursor = IndexCursor {
            next: TextPosition { part, offset },
            done: false,
        };
        p.index_search(needle, flags, &mut cursor, 0, None, |_| Ok(true))
            .map_err(|e| e.status)
    };
    assert_eq!(run("", 0, 0, 0), Err(Status::Argument));
    assert_eq!(run("a", 8, 0, 0), Err(Status::Argument));
    assert_eq!(run("\u{301}", 4, 0, 0), Err(Status::Argument));
    assert_eq!(run("a", 0, 0, 9999), Err(Status::Argument));
    assert_eq!(run("a", 0, 4, 0), Err(Status::Argument));
    assert_eq!(run(&"a".repeat((1 << 20) + 1), 0, 0, 0), Err(Status::Limit));
    assert_eq!(run("a", 0, 3, 0), Ok(0));
}

/// FNV-1a, which protects the shared format.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn words(bytes: &[u8]) -> Vec<u64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|b| u64::from_le_bytes(*b))
        .collect()
}

fn load(book: &Book, path: &Path, revision: &str) -> Result<usize, Status> {
    book.publication
        .index_load(path, revision, 512, None)
        .map(|stats| stats.indexed_parts)
        .map_err(|e| {
            assert_ne!(e.status, Status::Io, "{e}");
            e.status
        })
}

#[test]
fn damaged_files_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.idx");
    let built = sample();
    built.publication.index_build(100_000, 0, None).unwrap();
    built.publication.index_save(&path, "r", None).unwrap();
    let good = std::fs::read(&path).unwrap();
    let target = sample();
    assert_eq!(load(&target, &path, "r"), Ok(3));
    assert_eq!(load(&target, &path, "other"), Err(Status::Format));
    assert_eq!(load(&target, &path, ""), Err(Status::Argument));

    let check = |bytes: &[u8]| {
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(load(&target, &path, "r"), Err(Status::Format));
    };
    for len in [0, 7, 63, 64, 159, good.len() - 1] {
        check(&good[..len]);
    }
    check(&[good.as_slice(), &[0]].concat());
    // Any byte matters, even if the content hash has been adjusted. Only an
    // accent in the text can then change without a trace in the postings.
    let table = words(&good[64..160]);
    let is_text = |at: usize| {
        let at = at as u64;
        [0, 8]
            .iter()
            .any(|&r| at >= table[r] && at < table[r] + table[r + 1])
    };
    for at in (0..330).chain((330..good.len()).step_by(13)) {
        let mut bad = good.clone();
        bad[at] ^= 1;
        check(&bad);
        let hash = fnv(&bad[64..]);
        bad[56..64].copy_from_slice(&hash.to_le_bytes());
        if !(56..64).contains(&at) && (good[at].is_ascii() || !is_text(at)) {
            check(&bad);
        }
    }
    // The index loaded first is still in place.
    assert_eq!(search(&target.publication, "aba", 0, 0).len(), 4);
    assert_eq!(target.loads.load(Ordering::SeqCst), 0);
}

/// File layout of the first Rust releases: texts without postings.
fn legacy_file(book: &Book, revision: &str, indexed: usize) -> Vec<u8> {
    let mut directory = Vec::new();
    directory.extend(3_u64.to_le_bytes());
    directory.push(0xff);
    for (id, linear) in ["a", "aux", "b"].iter().zip(LINEAR) {
        directory.extend(format!("{id}\u{0}{id}.txt\u{0}").bytes().map(|b| match b {
            0 => 0xff,
            b => b,
        }));
        directory.extend([u8::from(linear), 0xff]);
    }
    let mut table = Vec::new();
    let mut texts = Vec::new();
    for (part, linear) in LINEAR.into_iter().enumerate() {
        let used = part < indexed;
        let text = if used && linear {
            &*book.texts[part]
        } else {
            ""
        };
        let at = if used { 96 + texts.len() as u64 } else { 0 };
        table.extend(at.to_le_bytes());
        table.extend((text.len() as u64).to_le_bytes());
        table.extend(crc32fast::hash(text.as_bytes()).to_le_bytes());
        table.extend((u32::from(used) | u32::from(used && linear) << 1).to_le_bytes());
        table.extend(u64::MAX.to_le_bytes());
        texts.extend(text.bytes());
    }
    let mut file = b"EXRIDX01".to_vec();
    file.extend(1_u32.to_le_bytes());
    file.extend(fnv(&directory).to_le_bytes());
    file.extend((revision.len() as u32).to_le_bytes());
    for value in [3, indexed as u64, texts.len() as u64] {
        file.extend(value.to_le_bytes());
    }
    file.extend(revision.bytes());
    file.extend(table);
    file.extend(texts);
    file.extend(crc32fast::hash(&file).to_le_bytes());
    file
}

#[test]
fn legacy_files_are_indexed_from_their_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.idx");
    let fresh = sample();
    fresh.publication.index_build(512, 0, None).unwrap();
    fresh.publication.index_save(&path, "r", None).unwrap();
    let current = std::fs::read(&path).unwrap();

    for indexed in [3, 1] {
        std::fs::write(&path, legacy_file(&fresh, "r", indexed)).unwrap();
        let old = sample();
        assert_eq!(load(&old, &path, "s"), Err(Status::Format));
        assert_eq!(load(&old, &path, "r"), Ok(indexed));
        assert_eq!(old.loads.load(Ordering::SeqCst), 0);
        for needle in ["aba", "的", "かな", "cat", "𠮷"] {
            for flags in 0..8 {
                assert_eq!(
                    search(&old.publication, needle, flags, 2),
                    scan_book(&fresh, needle, flags)
                );
            }
        }
        assert_eq!(old.loads.load(Ordering::SeqCst), usize::from(indexed == 1));
        old.publication.index_build(512, 0, None).unwrap();
        old.publication.index_save(&path, "r", None).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), current);
    }

    let good = legacy_file(&fresh, "r", 3);
    let target = sample();
    for at in 0..good.len() {
        let mut bad = good.clone();
        bad[at] ^= 0x81;
        std::fs::write(&path, &bad).unwrap();
        assert_eq!(load(&target, &path, "r"), Err(Status::Format));
        // With a matching checksum the result may only be a format error or a
        // usable index, never a panic.
        let end = bad.len() - 4;
        let crc = crc32fast::hash(&bad[..end]).to_le_bytes();
        bad[end..].copy_from_slice(&crc);
        std::fs::write(&path, &bad).unwrap();
        assert!(matches!(
            load(&target, &path, "r"),
            Ok(3) | Err(Status::Format)
        ));
    }
}

/// File written from the description in `src/publication_index.h`, with blocks
/// of up to `capacity` postings. The C engine uses 27 for a 512 byte budget.
fn reference_file(book: &Book, revision: &str, capacity: usize) -> Vec<u8> {
    fn put(out: &mut Vec<u8>, values: &[u64]) {
        for value in values {
            out.extend(value.to_le_bytes());
        }
    }
    fn flush(out: &mut Vec<u8>, posts: &mut Vec<(u64, u64)>) {
        let offsets = posts.iter().map(|p| p.1);
        let (lo, hi) = (offsets.clone().min().unwrap(), offsets.max().unwrap());
        put(out, &[lo, hi, posts.len() as u64]);
        posts.sort_unstable();
        for (key, offset) in posts.drain(..) {
            put(out, &[key, offset]);
        }
    }
    let key = |c: char| u64::from(u32::from(fold(c, INDEX_IGNORE_DIACRITICS)));
    let mut body = Vec::new();
    let mut table = Vec::new();
    for (text, linear) in book.texts.iter().zip(LINEAR) {
        if !linear {
            put(&mut table, &[0; 4]);
            continue;
        }
        let start = 160 + body.len() as u64;
        body.extend(text.bytes());
        let mut posts = Vec::new();
        let mut in_word = false;
        for (at, c) in text.char_indices() {
            if posts.len() + 2 > capacity {
                flush(&mut body, &mut posts);
            }
            posts.push((key(c), at as u64));
            if is_word(c) && !in_word {
                let mut token = Vec::new();
                for c in text[at..].chars().take_while(|&c| is_word(c)) {
                    if !is_mark(c) {
                        put(&mut token, &[key(c)]);
                    }
                }
                posts.push((fnv(&token) | 1 << 63, at as u64));
            }
            in_word = is_word(c);
        }
        if !posts.is_empty() {
            flush(&mut body, &mut posts);
        }
        let len = text.len() as u64;
        put(
            &mut table,
            &[start, len, start + len, 160 + body.len() as u64],
        );
    }
    let content = [table, body].concat();
    let mut directory = 3_u64.to_le_bytes().to_vec();
    for (id, linear) in ["a", "aux", "b"].iter().zip(LINEAR) {
        directory.extend(format!("{id}\0{id}.txt\0").bytes());
        put(&mut directory, &[u64::from(linear)]);
    }
    let mut file = Vec::new();
    put(
        &mut file,
        &[
            0x0031_5844_4952_5845,
            fnv(revision.as_bytes()),
            fnv(&directory),
            3,
            3,
            (book.texts[0].len() + book.texts[2].len()) as u64,
            64 + content.len() as u64,
            fnv(&content),
        ],
    );
    [file, content].concat()
}

#[test]
fn files_follow_the_shared_format() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.idx");
    let mut random = Random(5);
    let (first, last) = (random.text(&ALPHABET, 9000), random.text(&ALPHABET, 300));
    for (built, target) in [
        (sample(), sample()),
        (book(&first, &last), book(&first, &last)),
    ] {
        for capacity in [16, 27, 1000, 4096] {
            let expected = reference_file(&built, "v1", capacity);
            let limit = 256 + 16 * capacity;
            let fresh = book(&built.texts[0], &built.texts[2]).publication;
            let stats = fresh.index_build(limit, 0, None).unwrap();
            assert_eq!(stats.disk_bytes, expected.len());
            fresh.index_save(&path, "v1", None).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), expected);

            std::fs::write(&path, &expected).unwrap();
            assert_eq!(load(&target, &path, "v1"), Ok(3));
            for needle in ["的", "aba", "é", "€", "ab 7"] {
                for flags in 0..8 {
                    assert_eq!(
                        search(&target.publication, needle, flags, 0),
                        scan_book(&built, needle, flags)
                    );
                }
            }
            std::fs::remove_file(&path).unwrap();
        }
    }
}

/// Query times next to the unindexed search. Run in release mode with
/// `--ignored --nocapture`.
#[test]
#[ignore = "timing report"]
fn report_query_times() {
    let mut random = Random(3);
    let words: Vec<String> = (0..4000)
        .map(|i| {
            let len = 2 + random.below(8) + i / 2000;
            random.text(&"etaoinshrdlucmfwypvbgk".chars().collect::<Vec<_>>(), len)
        })
        .collect();
    let mut text = String::new();
    while text.len() < 5_000_000 {
        // Squaring favors the first words, as in ordinary prose.
        let pick = random.below(4000) * random.below(4000) / 4000;
        text.push_str(&words[pick]);
        text.push(if random.below(12) == 0 { '\n' } else { ' ' });
    }
    text.push_str("harpooneer 龍鳳");
    let p = book(&text, "end").publication;
    let time = |label: &str, run: &mut dyn FnMut() -> usize| {
        let mut best = f64::MAX;
        let mut count = 0;
        for _ in 0..3 {
            let start = std::time::Instant::now();
            count = run();
            best = best.min(start.elapsed().as_secs_f64() * 1e3);
        }
        println!("{label:>28}: {best:8.2} ms, {count}");
    };
    let start = std::time::Instant::now();
    let stats = p.index_build(0, 0, None).unwrap();
    println!("build {:?} {stats:?}", start.elapsed());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.idx");
    time("save", &mut || {
        p.index_save(&path, "v1", None).map(|()| 0).unwrap()
    });
    time("load", &mut || {
        p.index_load(&path, "v1", 0, None).unwrap().text_bytes
    });
    for (needle, flags) in [
        ("harpooneer", 0),
        ("harpooneer", SEARCH_WHOLE_WORD),
        ("harpooneer", INDEX_IGNORE_DIACRITICS),
        ("龍鳳", 0),
        ("zebra", 0),
        (&*words[3500], SEARCH_WHOLE_WORD),
        (&*words[0], SEARCH_WHOLE_WORD),
        (&*words[0], 0),
        ("e", 0),
    ] {
        time(&format!("indexed {needle} {flags}"), &mut || {
            let mut cursor = IndexCursor::default();
            p.index_search(needle, flags, &mut cursor, 0, None, |_| Ok(true))
                .unwrap()
        });
        if flags < INDEX_IGNORE_DIACRITICS {
            time("unindexed", &mut || {
                p.search_all_visit(needle, flags, None, |_| Ok(true))
                    .unwrap()
            });
        }
    }
}
