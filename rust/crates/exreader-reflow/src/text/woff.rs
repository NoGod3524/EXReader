// SPDX-License-Identifier: MIT

//! WOFF 1.0 container unpacking into bounded SFNT font tables.

use std::io::Read;

use exreader_core::error::{Error, Result, Status};
use flate2::read::ZlibDecoder;

use super::{read_be_u16, read_be_u32};

const WOFF_SIGNATURE: &[u8; 4] = b"wOFF";
const WOFF_HEADER_LEN: usize = 44;
const WOFF_ENTRY_LEN: usize = 20;
const SFNT_HEADER_LEN: usize = 12;
const SFNT_RECORD_LEN: usize = 16;

fn invalid_woff(msg: &str) -> Error {
    Error::new(Status::Font, msg)
}

/// If `bytes` begins with a WOFF 1.0 signature, validate and unpack it into a
/// raw SFNT byte buffer within `max_sfnt_bytes`. Returns `Ok(None)` for non-WOFF data.
pub(super) fn decode_woff1(bytes: &[u8], max_sfnt_bytes: usize) -> Result<Option<Vec<u8>>> {
    if !bytes.starts_with(WOFF_SIGNATURE) {
        return Ok(None);
    }
    if bytes.len() < WOFF_HEADER_LEN {
        return Err(invalid_woff("Truncated WOFF 1.0 header"));
    }
    let flavor = read_be_u32(bytes, 4).ok_or_else(|| invalid_woff("Invalid WOFF header"))?;
    let length = read_be_u32(bytes, 8).ok_or_else(|| invalid_woff("Invalid WOFF header"))? as usize;
    let num_tables =
        usize::from(read_be_u16(bytes, 12).ok_or_else(|| invalid_woff("Invalid WOFF header"))?);
    let reserved = read_be_u16(bytes, 14).ok_or_else(|| invalid_woff("Invalid WOFF header"))?;
    let total_sfnt_size =
        read_be_u32(bytes, 16).ok_or_else(|| invalid_woff("Invalid WOFF header"))? as usize;

    if reserved != 0 || num_tables == 0 || length != bytes.len() {
        return Err(invalid_woff("Malformed WOFF 1.0 header"));
    }
    if total_sfnt_size > max_sfnt_bytes {
        return Err(Error::limit("Unpacked WOFF font exceeds byte budget"));
    }
    let dir_end = WOFF_HEADER_LEN
        .checked_add(
            num_tables
                .checked_mul(WOFF_ENTRY_LEN)
                .ok_or_else(|| invalid_woff("WOFF table directory overflow"))?,
        )
        .ok_or_else(|| invalid_woff("WOFF table directory overflow"))?;
    if dir_end > bytes.len() {
        return Err(invalid_woff("Truncated WOFF 1.0 table directory"));
    }

    let sfnt_dir_end = SFNT_HEADER_LEN
        .checked_add(
            num_tables
                .checked_mul(SFNT_RECORD_LEN)
                .ok_or_else(|| invalid_woff("SFNT table directory overflow"))?,
        )
        .ok_or_else(|| invalid_woff("SFNT table directory overflow"))?;
    if total_sfnt_size < sfnt_dir_end {
        return Err(invalid_woff("Invalid WOFF totalSfntSize"));
    }

    let mut out = vec![0u8; sfnt_dir_end];
    let (search_range, entry_selector, range_shift) = sfnt_search_params(num_tables as u16);
    out[0..4].copy_from_slice(&flavor.to_be_bytes());
    out[4..6].copy_from_slice(&(num_tables as u16).to_be_bytes());
    out[6..8].copy_from_slice(&search_range.to_be_bytes());
    out[8..10].copy_from_slice(&entry_selector.to_be_bytes());
    out[10..12].copy_from_slice(&range_shift.to_be_bytes());

    let mut sfnt_offset = sfnt_dir_end;
    for i in 0..num_tables {
        let e = WOFF_HEADER_LEN + i * WOFF_ENTRY_LEN;
        let tag = &bytes[e..e + 4];
        let offset =
            read_be_u32(bytes, e + 4).ok_or_else(|| invalid_woff("Invalid WOFF entry"))? as usize;
        let comp_len =
            read_be_u32(bytes, e + 8).ok_or_else(|| invalid_woff("Invalid WOFF entry"))? as usize;
        let orig_len =
            read_be_u32(bytes, e + 12).ok_or_else(|| invalid_woff("Invalid WOFF entry"))? as usize;
        let orig_checksum =
            read_be_u32(bytes, e + 16).ok_or_else(|| invalid_woff("Invalid WOFF entry"))?;

        if offset < dir_end
            || !offset.is_multiple_of(4)
            || comp_len > orig_len
            || orig_len > total_sfnt_size
        {
            return Err(invalid_woff("Invalid WOFF 1.0 table directory entry"));
        }
        let end = offset
            .checked_add(comp_len)
            .ok_or_else(|| invalid_woff("WOFF table offset overflow"))?;
        let src = bytes
            .get(offset..end)
            .ok_or_else(|| invalid_woff("Truncated WOFF 1.0 table data"))?;

        let padded_len = (orig_len + 3) & !3;
        let next_sfnt_offset = sfnt_offset
            .checked_add(padded_len)
            .ok_or_else(|| invalid_woff("SFNT size overflow"))?;
        if next_sfnt_offset > total_sfnt_size {
            return Err(invalid_woff("WOFF table exceeds totalSfntSize"));
        }

        let rec = SFNT_HEADER_LEN + i * SFNT_RECORD_LEN;
        out[rec..rec + 4].copy_from_slice(tag);
        out[rec + 4..rec + 8].copy_from_slice(&orig_checksum.to_be_bytes());
        out[rec + 8..rec + 12].copy_from_slice(&(sfnt_offset as u32).to_be_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&(orig_len as u32).to_be_bytes());

        if comp_len == orig_len {
            out.extend_from_slice(src);
        } else {
            let start_len = out.len();
            let mut decoder = ZlibDecoder::new(src).take(orig_len as u64 + 1);
            decoder
                .read_to_end(&mut out)
                .map_err(|_| invalid_woff("Failed to decompress WOFF 1.0 table"))?;
            if out.len() - start_len != orig_len {
                return Err(invalid_woff("WOFF 1.0 table decompressed length mismatch"));
            }
        }
        out.resize(next_sfnt_offset, 0);
        sfnt_offset = next_sfnt_offset;
    }

    if sfnt_offset != total_sfnt_size {
        return Err(invalid_woff("WOFF 1.0 totalSfntSize mismatch"));
    }
    Ok(Some(out))
}

fn sfnt_search_params(num_tables: u16) -> (u16, u16, u16) {
    let mut pow = 1u16;
    let mut selector = 0u16;
    while pow.checked_mul(2).is_some_and(|next| next <= num_tables) {
        pow *= 2;
        selector += 1;
    }
    let search_range = pow.saturating_mul(16);
    let range_shift = num_tables.saturating_mul(16).saturating_sub(search_range);
    (search_range, selector, range_shift)
}
