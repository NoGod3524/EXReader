// SPDX-License-Identifier: MIT

//! JSON-line probe mirroring `tests/dictionary_probe.c` for running
//! `tests/check_dictionary.py` and `tests/check_dictionary_public.py`.

use std::fmt::Write as _;
use std::io::{self, BufRead, Write};
use std::process::ExitCode;
use std::time::Instant;

use exreader_dictionary::Dictionary;

fn json_escape(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 32 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.len() > 64 {
        return ExitCode::from(2);
    }
    let mut dicts = Vec::with_capacity(args.len());
    let mut line = String::new();
    for path in &args {
        match Dictionary::open(path) {
            Ok(d) => {
                let info = d.info();
                line.clear();
                line.push_str("{\"bookname\":");
                json_escape(&info.bookname, &mut line);
                line.push_str(",\"version\":");
                json_escape(&info.version, &mut line);
                line.push_str(",\"sametypesequence\":");
                json_escape(&info.sametypesequence, &mut line);
                let _ = write!(
                    line,
                    ",\"wordcount\":{},\"synwordcount\":{},\"idxfilesize\":{},\"data_size\":{},\"idxoffsetbits\":{},\"chunk_length\":{},\"chunk_count\":{}}}",
                    info.wordcount,
                    info.synwordcount,
                    info.idxfilesize,
                    info.data_size,
                    info.idxoffsetbits,
                    info.chunk_length,
                    info.chunk_count
                );
                println!("{line}");
                dicts.push(d);
            }
            Err(err) => {
                line.clear();
                let _ = write!(line, "{{\"open_status\":{},\"message\":", err.status as u32);
                json_escape(&err.message, &mut line);
                line.push('}');
                println!("{line}");
                return ExitCode::from(1);
            }
        }
    }

    let refs: Vec<&Dictionary> = dicts.iter().collect();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for q in stdin.lock().lines() {
        let Ok(raw) = q else { break };
        let query = raw.trim_end_matches(['\r', '\n']);
        let before = sum_io(&dicts);
        let t0 = Instant::now();
        let res = Dictionary::query(&refs, query, 32);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let after = sum_io(&dicts);
        line.clear();
        line.push_str("{\"query\":");
        json_escape(query, &mut line);
        match res {
            Ok(items) => {
                let _ = write!(
                    line,
                    ",\"status\":0,\"ms\":{elapsed_ms:.6},\"blocks\":{},\"compressed_bytes\":{},\"inflated_bytes\":{},\"results\":[",
                    after.0 - before.0,
                    after.1 - before.1,
                    after.2 - before.2
                );
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        line.push(',');
                    }
                    line.push_str("{\"word\":");
                    json_escape(&item.word, &mut line);
                    line.push_str(",\"definition\":");
                    json_escape(&item.definition, &mut line);
                    line.push_str(",\"pos\":");
                    json_escape(&item.part_of_speech, &mut line);
                    line.push_str(",\"dictionary\":");
                    json_escape(&item.dictionary, &mut line);
                    let _ = write!(
                        line,
                        ",\"dictionary_index\":{},\"entry_index\":{},\"match\":{}}}",
                        item.dictionary_index, item.entry_index, item.match_kind as u32
                    );
                }
                line.push_str("]}");
            }
            Err(err) => {
                let _ = write!(
                    line,
                    ",\"status\":{},\"ms\":{elapsed_ms:.6},\"blocks\":{},\"compressed_bytes\":{},\"inflated_bytes\":{},\"results\":[]}}",
                    err.status as u32,
                    after.0 - before.0,
                    after.1 - before.1,
                    after.2 - before.2
                );
            }
        }
        let _ = writeln!(out, "{line}");
    }
    let _ = out.flush();
    ExitCode::SUCCESS
}

fn sum_io(dicts: &[Dictionary]) -> (u64, u64, u64) {
    dicts.iter().fold((0, 0, 0), |acc, d| {
        let v = d.io();
        (
            acc.0 + v.blocks_inflated,
            acc.1 + v.compressed_bytes_read,
            acc.2 + v.bytes_inflated,
        )
    })
}
