// SPDX-License-Identifier: MIT
//! Byte-level test client. Decode the primary rendition before HTML parsing
//! or truncation to the declared length, retaining record boundaries.

use exreader_core::{
    error::{Error, Limits, Result},
    source::read_file_limited,
};
use exreader_formats::{
    HuffDecoder, decode_palmdoc,
    huff::{be16, be32},
    mobi::strip_trailer,
};
use std::{env, fs, process::ExitCode};

fn decode(data: &[u8], out: &mut Vec<u8>) -> Result<()> {
    if data.len() < 78 || &data[60..68] != b"BOOKMOBI" {
        return Err(Error::format("Missing BOOKMOBI signature"));
    }
    let count = usize::from(be16(data, 76));
    if count < 2 || count > (data.len() - 78) / 8 {
        return Err(Error::format("Invalid record count"));
    }
    let mut offsets: Vec<_> = (0..count)
        .map(|i| be32(data, 78 + i * 8) as usize)
        .collect();
    offsets.push(data.len());
    if offsets[0] < 78 + 8 * count || !offsets.is_sorted() {
        return Err(Error::format("Invalid record directory"));
    }
    let records: Vec<_> = offsets
        .windows(2)
        .map(|pair| &data[pair[0]..pair[1]])
        .collect();
    let header = records[0];
    if header.len() < 244 {
        return Err(Error::format("Short MOBI header"));
    }
    if be16(header, 12) != 0 {
        return Err(Error::unsupported("MOBI_DRM: encrypted text records"));
    }
    let compression = be16(header, 0);
    let text_count = usize::from(be16(header, 8));
    let flags = u32::from(be16(header, 242));
    if text_count == 0 || text_count >= count {
        return Err(Error::format("Invalid text record count"));
    }
    let mut decoder = match compression {
        1 | 2 => None,
        0x4448 => {
            let first = be32(header, 112) as usize;
            let number = be32(header, 116) as usize;
            if first <= text_count || first >= count || number > count - first {
                return Err(Error::format("Invalid HUFF/CDIC range"));
            }
            Some(HuffDecoder::open(&records[first..first + number])?)
        }
        _ => return Err(Error::unsupported("Unsupported compression")),
    };
    let mut sizes = Vec::with_capacity(text_count);
    for &record in &records[1..=text_count] {
        let payload = strip_trailer(record, flags)?;
        let start = out.len();
        if let Some(huff) = decoder.as_mut() {
            huff.decode_record(payload, out)?;
        } else if compression == 2 {
            decode_palmdoc(payload, out)?;
        } else {
            if payload.len() > Limits::MAX_TEXT.saturating_sub(start) {
                return Err(Error::limit("Text exceeds output limit"));
            }
            out.extend_from_slice(payload);
        }
        sizes.push(out.len() - start);
    }
    println!(
        "{}",
        serde_json::json!({
            "compression": compression,
            "declared_bytes": be32(header, 4),
            "record_bytes": sizes,
            "decoded_bytes": out.len()
        })
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 4 || (args[1] != "palmdoc" && args[1] != "decode") {
        eprintln!("Usage: book_codec_probe <palmdoc|decode> INPUT OUTPUT");
        return ExitCode::from(2);
    }
    let mut out = Vec::new();
    let result = read_file_limited(&args[2], Limits::MAX_INPUT).and_then(|data| {
        if args[1] == "palmdoc" {
            decode_palmdoc(&data, &mut out)
        } else {
            decode(&data, &mut out)
        }
    });
    if let Err(error) = result {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    if let Err(error) = fs::write(&args[3], out) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
