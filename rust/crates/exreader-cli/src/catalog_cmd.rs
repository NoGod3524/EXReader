// SPDX-License-Identifier: MIT

//! CLI subcommands for OPDS 1.x catalogs (`opds`), StarDict/dictd dictionaries
//! (`dictionary`), and privacy-aware password resolution for protected EPUB/PDF inputs.

use std::io::BufRead;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use exreader::core::source::read_file_limited;
use exreader::dictionary::{Dictionary, DictionaryMatch};
use exreader::opds::{expand_search_url, parse_opds, parse_opensearch, resolve_url};
use exreader::{Error, Result};
use serde::Serialize;

const OPDS_CLI_MAX_INPUT: u64 = 16 * 1024 * 1024;

/// Resolve an optional password from `--password`, `--password-stdin`, or
/// `--password-env` without printing or logging secret values.
pub(crate) fn resolve_password(
    password: Option<&str>,
    password_stdin: bool,
    password_env: Option<&str>,
) -> Result<Option<String>> {
    if let Some(p) = password {
        return Ok(Some(p.to_owned()));
    }
    if password_stdin {
        let stdin = std::io::stdin();
        let mut line = String::new();
        stdin
            .lock()
            .read_line(&mut line)
            .map_err(|err| Error::io(format!("Cannot read passphrase from stdin: {err}")))?;
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        return Ok(Some(line));
    }
    if let Some(var) = password_env {
        let val = std::env::var(var).map_err(|_| {
            Error::argument(format!("Password environment variable not set: {var}"))
        })?;
        return Ok(Some(val));
    }
    Ok(None)
}

#[derive(Args)]
pub(crate) struct OpdsArgs {
    #[command(subcommand)]
    command: OpdsCommand,
}

#[derive(Subcommand)]
enum OpdsCommand {
    /// Parse a local OPDS 1.x Atom feed XML file (no network requests).
    Parse {
        /// Local Atom feed XML path.
        file: PathBuf,
        /// Optional absolute base URL used to resolve relative references.
        #[arg(long)]
        base: Option<String>,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Parse a local OpenSearch description XML document into a resolved URL template.
    SearchTemplate {
        /// Local OpenSearch XML path.
        file: PathBuf,
        /// Optional absolute base URL used to resolve relative templates.
        #[arg(long)]
        base: Option<String>,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Expand an OpenSearch URL template containing `{searchTerms}`.
    SearchUrl {
        /// URL template string containing `{searchTerms}`.
        template: String,
        /// UTF-8 search query string.
        query: String,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Resolve a URL reference against an absolute RFC 3986 base URL.
    Resolve {
        /// Absolute base URL (e.g. `https://example.org/catalog/feed.xml`).
        base: String,
        /// Relative or absolute reference to resolve.
        reference: String,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
pub(crate) struct DictionaryArgs {
    #[command(subcommand)]
    command: DictionaryCommand,
}

#[derive(Subcommand)]
enum DictionaryCommand {
    /// Show StarDict `.ifo` or dictd `.index` metadata without reading definitions.
    Info {
        /// Dictionary `.ifo` or `.index` path.
        file: PathBuf,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Look up a headword/prefix/synonym/case-folded query across 1..=64 dictionaries.
    Query {
        /// Word or prefix to look up.
        query: String,
        /// One or more `.ifo` or `.index` paths in query order.
        #[arg(required = true)]
        dictionaries: Vec<PathBuf>,
        /// Maximum results per dictionary (1..=256).
        #[arg(long, default_value_t = 32)]
        limit: usize,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Serialize)]
struct OpdsEntryJson<'a> {
    title: Option<&'a str>,
    author: Option<&'a str>,
    summary: Option<&'a str>,
    cover_url: Option<&'a str>,
    download_url: Option<&'a str>,
    format: Option<&'a str>,
    detail_url: Option<&'a str>,
    size: u64,
}

#[derive(Serialize)]
struct OpdsFeedJson<'a> {
    title: Option<&'a str>,
    next_url: Option<&'a str>,
    search_template: Option<&'a str>,
    search_description_url: Option<&'a str>,
    entries: Vec<OpdsEntryJson<'a>>,
}

pub(crate) fn run_opds(args: &OpdsArgs) -> Result<()> {
    match &args.command {
        OpdsCommand::Parse { file, base, json } => {
            let bytes = read_file_limited(file, OPDS_CLI_MAX_INPUT)?;
            let feed = parse_opds(&bytes, base.as_deref())?;
            if *json {
                let payload = OpdsFeedJson {
                    title: feed.title.as_deref(),
                    next_url: feed.next_url.as_deref(),
                    search_template: feed.search_template.as_deref(),
                    search_description_url: feed.search_description_url.as_deref(),
                    entries: feed
                        .entries
                        .iter()
                        .map(|e| OpdsEntryJson {
                            title: e.title.as_deref(),
                            author: e.author.as_deref(),
                            summary: e.summary.as_deref(),
                            cover_url: e.cover_url.as_deref(),
                            download_url: e.download_url.as_deref(),
                            format: e.format.as_deref(),
                            detail_url: e.detail_url.as_deref(),
                            size: e.size,
                        })
                        .collect(),
                };
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload)
                        .map_err(|e| Error::format(e.to_string()))?
                );
            } else {
                println!("Title: {}", feed.title.as_deref().unwrap_or("(none)"));
                println!("Entries: {}", feed.entries.len());
                if let Some(next) = &feed.next_url {
                    println!("Next: {next}");
                }
                for entry in &feed.entries {
                    let title = entry.title.as_deref().unwrap_or("(untitled)");
                    let fmt = entry.format.as_deref().unwrap_or("nav");
                    println!("- [{fmt}] {title}");
                }
            }
            Ok(())
        }
        OpdsCommand::SearchTemplate { file, base, json } => {
            let bytes = read_file_limited(file, OPDS_CLI_MAX_INPUT)?;
            let tmpl = parse_opensearch(&bytes, base.as_deref())?;
            print_single_url("template", &tmpl, *json)
        }
        OpdsCommand::SearchUrl {
            template,
            query,
            json,
        } => {
            let url = expand_search_url(template, query)?;
            print_single_url("url", &url, *json)
        }
        OpdsCommand::Resolve {
            base,
            reference,
            json,
        } => {
            let url = resolve_url(Some(base.as_str()), reference)?;
            print_single_url("url", &url, *json)
        }
    }
}

fn print_single_url(field: &str, value: &str, json: bool) -> Result<()> {
    if json {
        let map = serde_json::json!({ field: value });
        println!(
            "{}",
            serde_json::to_string_pretty(&map).map_err(|e| Error::format(e.to_string()))?
        );
    } else {
        println!("{value}");
    }
    Ok(())
}

#[derive(Serialize)]
struct DictInfoJson<'a> {
    bookname: &'a str,
    version: &'a str,
    sametypesequence: &'a str,
    wordcount: u64,
    synwordcount: u64,
    idxfilesize: u64,
    data_size: u64,
    idxoffsetbits: u32,
    chunk_length: u32,
    chunk_count: u32,
}

#[derive(Serialize)]
struct DictResultJson<'a> {
    word: &'a str,
    definition: &'a str,
    pos: &'a str,
    dictionary: &'a str,
    dictionary_index: usize,
    entry_index: usize,
    #[serde(rename = "match")]
    match_name: &'static str,
    match_code: u32,
}

#[derive(Serialize)]
struct DictIoJson {
    blocks_inflated: u64,
    compressed_bytes_read: u64,
    bytes_inflated: u64,
}

#[derive(Serialize)]
struct DictQueryJson<'a> {
    query: &'a str,
    io: DictIoJson,
    results: Vec<DictResultJson<'a>>,
}

pub(crate) fn run_dictionary(args: &DictionaryArgs) -> Result<()> {
    match &args.command {
        DictionaryCommand::Info { file, json } => {
            let dict = Dictionary::open(file)?;
            let info = dict.info();
            if *json {
                let payload = DictInfoJson {
                    bookname: &info.bookname,
                    version: &info.version,
                    sametypesequence: &info.sametypesequence,
                    wordcount: info.wordcount,
                    synwordcount: info.synwordcount,
                    idxfilesize: info.idxfilesize,
                    data_size: info.data_size,
                    idxoffsetbits: info.idxoffsetbits,
                    chunk_length: info.chunk_length,
                    chunk_count: info.chunk_count,
                };
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload)
                        .map_err(|e| Error::format(e.to_string()))?
                );
            } else {
                println!("Bookname: {}", info.bookname);
                println!("Version: {}", info.version);
                println!(
                    "Words: {} (synonyms: {})",
                    info.wordcount, info.synwordcount
                );
                println!("Data bytes: {}", info.data_size);
                if info.chunk_count > 0 {
                    println!(
                        "Dictzip: {} chunks x {} bytes",
                        info.chunk_count, info.chunk_length
                    );
                }
            }
            Ok(())
        }
        DictionaryCommand::Query {
            query,
            dictionaries,
            limit,
            json,
        } => {
            let mut opened = Vec::with_capacity(dictionaries.len());
            for path in dictionaries {
                opened.push(Dictionary::open(path)?);
            }
            let refs: Vec<&Dictionary> = opened.iter().collect();
            let results = Dictionary::query(&refs, query, *limit)?;
            let mut blocks = 0u64;
            let mut compressed = 0u64;
            let mut inflated = 0u64;
            for d in &opened {
                let v = d.io();
                blocks += v.blocks_inflated;
                compressed += v.compressed_bytes_read;
                inflated += v.bytes_inflated;
            }
            if *json {
                let payload = DictQueryJson {
                    query,
                    io: DictIoJson {
                        blocks_inflated: blocks,
                        compressed_bytes_read: compressed,
                        bytes_inflated: inflated,
                    },
                    results: results
                        .iter()
                        .map(|r| DictResultJson {
                            word: &r.word,
                            definition: &r.definition,
                            pos: &r.part_of_speech,
                            dictionary: &r.dictionary,
                            dictionary_index: r.dictionary_index,
                            entry_index: r.entry_index,
                            match_name: match r.match_kind {
                                DictionaryMatch::Exact => "exact",
                                DictionaryMatch::Prefix => "prefix",
                                DictionaryMatch::Synonym => "synonym",
                                DictionaryMatch::Folded => "folded",
                            },
                            match_code: r.match_kind as u32,
                        })
                        .collect(),
                };
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload)
                        .map_err(|e| Error::format(e.to_string()))?
                );
            } else {
                for r in &results {
                    let pos = if r.part_of_speech.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", r.part_of_speech)
                    };
                    println!("{} ({}){pos}\n{}", r.word, r.dictionary, r.definition);
                }
            }
            Ok(())
        }
    }
}
