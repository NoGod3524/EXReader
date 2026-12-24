// SPDX-License-Identifier: MIT

//! Ordinary unfragmented ISO-BMFF M4A/M4B `mp4a` AAC decoder mirroring
//! `exr_m4b_*` in `include/exr/audio.h` and `src/m4b.c`.
//!
//! Uses the same `aac` feature gate as [`crate::aac`]. Metadata inspection
//! ([`crate::m4b_metadata::M4bInspection`]) remains available even when `aac`
//! is disabled.

use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Result};
use exreader_core::source::ByteSource;

/// Format description for an M4A/M4B AAC stream (`exr_m4b_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M4bInfo {
    /// Sampling rate in Hz.
    pub sample_rate: u32,
    /// Channel count (`1..=8`).
    pub channels: u32,
    /// Total edited PCM presentation frames.
    pub frames: u64,
}

/// Report whether the M4B/M4A AAC decoder is compiled in (`exr_m4b_available`).
pub const fn m4b_available() -> bool {
    cfg!(feature = "aac")
}

#[cfg(feature = "aac")]
mod enabled {
    use std::path::Path;
    use std::sync::Arc;

    use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};
    use exreader_core::source::{ByteSource, FileSource};
    use rusty_aac::AacDecoder;

    use super::M4bInfo;
    use crate::bmff::{BmffBox, BmffReader, BmffTable, be16, be32, be64, box_type};
    use crate::wave::MAX_AUDIO_READ_FRAMES;

    const M4B_TABLE_LIMIT: u32 = 65_536;
    const M4B_WORK_SAMPLES: u64 = 16_777_216;
    const M4B_OPEN_READ_LIMIT: u64 = 67_108_864;
    const M4B_READ_BYTE_LIMIT: u64 = 268_435_456;

    #[derive(Debug, Clone, Copy, Default)]
    struct M4bCursor {
        offset: u64,
        packet: u32,
        chunk: u32,
        within: u32,
        per_chunk: u32,
        sc: u32,
    }

    fn parse_descriptor(
        data: &[u8],
        depth: u32,
        codec_seen: &mut bool,
        asc: &mut Vec<u8>,
    ) -> Result<()> {
        if depth > 8 {
            return Err(Error::limit("ISO-BMFF descriptor depth exceeds 8"));
        }
        let mut at = 0usize;
        while at < data.len() {
            let tag = data[at];
            at += 1;
            let mut n = 0usize;
            let mut k = 0usize;
            loop {
                if k == 4 {
                    return Err(Error::format("ISO-BMFF descriptor exceeds box"));
                }
                if at == data.len() {
                    return Err(Error::format("Truncated ISO-BMFF descriptor length"));
                }
                let b = data[at];
                at += 1;
                n = (n << 7) | usize::from(b & 0x7f);
                k += 1;
                if (b & 0x80) == 0 {
                    break;
                }
            }
            if n > data.len() - at {
                return Err(Error::format("ISO-BMFF descriptor exceeds box"));
            }
            let start = at;
            at += n;
            match tag {
                3 => {
                    if n < 3 {
                        return Err(Error::format("Truncated ISO-BMFF ES descriptor"));
                    }
                    let flags = data[start + 2];
                    let mut skip = 3usize;
                    if (flags & 0x80) != 0 {
                        skip += 2;
                    }
                    if (flags & 0x40) != 0 {
                        if skip >= n {
                            return Err(Error::format("Truncated ISO-BMFF ES URL"));
                        }
                        skip += 1 + usize::from(data[start + skip]);
                    }
                    if (flags & 0x20) != 0 {
                        skip += 2;
                    }
                    if skip > n {
                        return Err(Error::format("ISO-BMFF ES flags exceed descriptor"));
                    }
                    parse_descriptor(&data[start + skip..start + n], depth + 1, codec_seen, asc)?;
                }
                4 => {
                    if n < 13
                        || (data[start] != 0x40 && !(0x66..=0x68).contains(&data[start]))
                        || (data[start + 1] >> 2) != 5
                    {
                        return Err(Error::format("ISO-BMFF decoder is not supported AAC audio"));
                    }
                    if *codec_seen {
                        return Err(Error::format("Duplicate ISO-BMFF decoder descriptor"));
                    }
                    *codec_seen = true;
                    parse_descriptor(&data[start + 13..start + n], depth + 1, codec_seen, asc)?;
                }
                5 => {
                    if !*codec_seen || n == 0 || n > 4_096 || !asc.is_empty() {
                        return Err(Error::format("Invalid/duplicate AAC AudioSpecificConfig"));
                    }
                    asc.extend_from_slice(&data[start..start + n]);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn scaled_frames(time: u64, scale: u32, rate: u32, exact: bool, ceiling: bool) -> Result<u64> {
        let sc = u64::from(scale);
        let rt = u64::from(rate);
        let quotient = time / sc;
        let remainder = time % sc;
        let whole = quotient
            .checked_mul(rt)
            .ok_or_else(|| Error::limit("ISO-BMFF duration exceeds PCM frame range"))?;
        let small = u128::from(remainder) * u128::from(rt);
        let sc128 = u128::from(sc);
        if exact && small % sc128 != 0 {
            return Err(Error::format(
                "ISO-BMFF media time does not map to an exact PCM boundary",
            ));
        }
        let frac = small / sc128 + u128::from(ceiling && small % sc128 != 0);
        let frac64 = u64::try_from(frac)
            .map_err(|_| Error::limit("ISO-BMFF duration exceeds PCM frame range"))?;
        whole
            .checked_add(frac64)
            .ok_or_else(|| Error::limit("ISO-BMFF duration exceeds PCM frame range"))
    }

    /// ISO-BMFF M4A/M4B `mp4a` AAC decoder backed by pure-Rust `rusty_aac`
    /// (`exr_m4b`).
    pub struct M4bReader {
        source: Arc<dyn ByteSource>,
        info: M4bInfo,
        decoder: Option<AacDecoder>,
        media: Vec<BmffBox>,
        sizes: BmffTable,
        chunks: BmffTable,
        sc: BmffTable,
        times: BmffTable,
        media_scale: u32,
        movie_scale: u32,
        block: u32,
        media_duration: u64,
        trim: u64,
        leading: u64,
        edit_start: u64,
        edit_duration: u64,
        empty_duration: u64,
        have_edit: bool,
        asc: Vec<u8>,
        packet: Vec<u8>,
        cache: Vec<f32>,
        cache_first: u64,
        position: u64,
        cursor: M4bCursor,
        dirty: bool,
    }

    impl M4bReader {
        /// Open an M4A/M4B file from disk (`exr_m4b_open`).
        pub fn open(path: impl AsRef<Path>, control: Option<&Control<'_>>) -> Result<Self> {
            let source = FileSource::open_with_limit(path, i64::MAX as u64)?;
            Self::open_source(Arc::new(source), control)
        }

        /// Open an M4A/M4B stream from a seekable [`ByteSource`]
        /// (`exr_m4b_open_source`).
        pub fn open_source(
            source: Arc<dyn ByteSource>,
            control: Option<&Control<'_>>,
        ) -> Result<Self> {
            if source.size() < 8 {
                return Err(Error::argument("Invalid ISO-BMFF source"));
            }
            let mut m = Self {
                source,
                info: M4bInfo {
                    sample_rate: 0,
                    channels: 0,
                    frames: 0,
                },
                decoder: None,
                media: Vec::new(),
                sizes: BmffTable::default(),
                chunks: BmffTable::default(),
                sc: BmffTable::default(),
                times: BmffTable::default(),
                media_scale: 0,
                movie_scale: 0,
                block: 0,
                media_duration: 0,
                trim: 0,
                leading: 0,
                edit_start: 0,
                edit_duration: 0,
                empty_duration: 0,
                have_edit: false,
                asc: Vec::new(),
                packet: Vec::new(),
                cache: Vec::new(),
                cache_first: 0,
                position: 0,
                cursor: M4bCursor::default(),
                dirty: true,
            };
            {
                let io_source = Arc::clone(&m.source);
                let mut io = BmffReader::new(io_source.as_ref(), control, M4B_OPEN_READ_LIMIT);
                m.parse_top(&mut io)?;
                m.restart(&mut io)?;
                m.build_timeline(&mut io)?;
                poll_control(control, Stage::Read, io.bytes, io_source.size())?;
            }
            Ok(m)
        }

        /// Return the stream format (`exr_m4b_format`).
        pub fn format(&self) -> &M4bInfo {
            &self.info
        }

        /// Decode up to `frames` interleaved `f32` frames starting at
        /// `first_frame` (`exr_m4b_read`).
        pub fn read(
            &mut self,
            first_frame: u64,
            frames: usize,
            output: &mut [f32],
            control: Option<&Control<'_>>,
        ) -> Result<usize> {
            let channels = self.info.channels as usize;
            let required = frames
                .checked_mul(channels)
                .ok_or_else(|| Error::argument("ISO-BMFF audio read size overflows"))?;
            if first_frame > self.info.frames || output.len() < required {
                return Err(Error::argument("Invalid or undersized ISO-BMFF audio read"));
            }
            if frames > MAX_AUDIO_READ_FRAMES {
                return Err(Error::limit(
                    "ISO-BMFF audio read exceeds 65536 sample frames",
                ));
            }
            output[..required].fill(0.0);

            let result = self.read_inner(first_frame, frames, output, control);
            if result.is_err() {
                output[..required].fill(0.0);
            }
            result
        }

        fn parse_top(&mut self, io: &mut BmffReader<'_>) -> Result<()> {
            let mut at = 0u64;
            let mut ftyp = 0u32;
            let mut moov: Option<BmffBox> = None;
            while at < io.source.size() {
                let child = io.box_at(at, io.source.size())?;
                if child.kind == box_type(b'f', b't', b'y', b'p') {
                    if ftyp > 0 || child.end - child.data < 8 {
                        return Err(Error::format("Invalid/duplicate ISO-BMFF ftyp"));
                    }
                    ftyp += 1;
                } else if child.kind == box_type(b'm', b'o', b'o', b'v') {
                    if moov.is_some() {
                        return Err(Error::format("Duplicate ISO-BMFF moov"));
                    }
                    moov = Some(child);
                } else if child.kind == box_type(b'm', b'd', b'a', b't') {
                    if self.media.len() == 256 {
                        return Err(Error::limit("ISO-BMFF exceeds 256 mdat extents"));
                    }
                    self.media.push(child);
                } else if child.kind == box_type(b'm', b'o', b'o', b'f') {
                    return Err(Error::format("Fragmented ISO-BMFF audio is unsupported"));
                }
                at = child.end;
            }
            let Some(moov) = moov else {
                return Err(Error::format("ISO-BMFF requires ftyp, moov and mdat"));
            };
            if ftyp == 0 || self.media.is_empty() {
                return Err(Error::format("ISO-BMFF requires ftyp, moov and mdat"));
            }
            if io
                .child_opt(moov, box_type(b'm', b'v', b'e', b'x'))?
                .is_some()
            {
                return Err(Error::format("Fragmented ISO-BMFF audio is unsupported"));
            }
            let mvhd = io.child_req(moov, box_type(b'm', b'v', b'h', b'd'))?;
            let (_, movie_scale, _) = io.time(mvhd)?;
            self.movie_scale = movie_scale;

            let mut trak_at = moov.data;
            while trak_at < moov.end {
                let child = io.box_at(trak_at, moov.end)?;
                trak_at = child.end;
                if child.kind != box_type(b't', b'r', b'a', b'k') {
                    continue;
                }
                if self.parse_track(io, child)? {
                    return Ok(());
                }
            }
            Err(Error::format(
                "ISO-BMFF contains no supported AAC audio track",
            ))
        }

        fn parse_track(&mut self, io: &mut BmffReader<'_>, trak: BmffBox) -> Result<bool> {
            let mdia = io.child_req(trak, box_type(b'm', b'd', b'i', b'a'))?;
            let hdlr = io.child_req(mdia, box_type(b'h', b'd', b'l', b'r'))?;
            let mut b = [0u8; 28];
            io.header(hdlr, &mut b[..12])?;
            if be32(&b[8..12]) != box_type(b's', b'o', b'u', b'n') {
                return Ok(false);
            }
            let mdhd = io.child_req(mdia, box_type(b'm', b'd', b'h', b'd'))?;
            let (_, media_scale, media_duration) = io.time(mdhd)?;
            self.media_scale = media_scale;
            self.media_duration = media_duration;

            let minf = io.child_req(mdia, box_type(b'm', b'i', b'n', b'f'))?;
            let dinf = io.child_req(minf, box_type(b'd', b'i', b'n', b'f'))?;
            let dref = io.child_req(dinf, box_type(b'd', b'r', b'e', b'f'))?;
            io.header(dref, &mut b[..8])?;
            if be32(&b[..4]) != 0 || be32(&b[4..8]) == 0 {
                return Err(Error::format("Invalid ISO-BMFF data-reference table"));
            }
            let dref_entry = io.box_at(dref.data + 8, dref.end)?;
            io.header(dref_entry, &mut b[..4])?;
            if dref_entry.kind != box_type(b'u', b'r', b'l', b' ') || be32(&b[..4]) != 1 {
                return Err(Error::format(
                    "External ISO-BMFF audio data references are unsupported",
                ));
            }

            let stbl = io.child_req(minf, box_type(b's', b't', b'b', b'l'))?;
            let stsd = io.child_req(stbl, box_type(b's', b't', b's', b'd'))?;
            self.parse_sample_description(io, stsd)?;

            let stts = io.child_req(stbl, box_type(b's', b't', b't', b's'))?;
            self.times = io.table_box(stts, 8, true)?;
            let stsc = io.child_req(stbl, box_type(b's', b't', b's', b'c'))?;
            self.sc = io.table_box(stsc, 12, true)?;

            let stsz = io.child_opt(stbl, box_type(b's', b't', b's', b'z'))?;
            let stz2 = io.child_opt(stbl, box_type(b's', b't', b'z', b'2'))?;
            if stsz.is_some() == stz2.is_some() {
                return Err(Error::format(
                    "ISO-BMFF requires exactly one sample-size table",
                ));
            }
            self.sizes = io.size_box(stsz.or(stz2).unwrap())?;

            self.check_composition(io, stbl)?;

            let stco = io.child_opt(stbl, box_type(b's', b't', b'c', b'o'))?;
            let co64 = io.child_opt(stbl, box_type(b'c', b'o', b'6', b'4'))?;
            if stco.is_some() == co64.is_some() {
                return Err(Error::format(
                    "ISO-BMFF requires exactly one chunk-offset table",
                ));
            }
            let chunk_box = stco.or(co64).unwrap();
            let width = if chunk_box.kind == box_type(b'c', b'o', b'6', b'4') {
                8
            } else {
                4
            };
            self.chunks = io.table_box(chunk_box, width, false)?;
            io.validate_sc(self.sizes, self.chunks, self.sc)?;
            self.parse_edits(io, trak)?;
            Ok(true)
        }

        fn parse_sample_description(
            &mut self,
            io: &mut BmffReader<'_>,
            stsd: BmffBox,
        ) -> Result<()> {
            let mut b = [0u8; 28];
            io.header(stsd, &mut b[..8])?;
            if be32(&b[..4]) != 0 || be32(&b[4..8]) != 1 {
                return Err(Error::format(
                    "ISO-BMFF requires one AAC sample description",
                ));
            }
            let entry = io.box_at(stsd.data + 8, stsd.end)?;
            if entry.kind != box_type(b'm', b'p', b'4', b'a') || entry.end != stsd.end {
                return Err(Error::format("ISO-BMFF audio is encrypted or not mp4a AAC"));
            }
            io.header(entry, &mut b)?;
            if be16(&b[6..8]) != 1 || be16(&b[8..10]) != 0 {
                return Err(Error::format(
                    "External or versioned QuickTime AAC sample entries are unsupported",
                ));
            }
            let children = BmffBox {
                data: entry.data + 28,
                end: entry.end,
                kind: entry.kind,
            };
            if io
                .child_opt(children, box_type(b's', b'i', b'n', b'f'))?
                .is_some()
            {
                return Err(Error::format("Encrypted ISO-BMFF AAC is unsupported"));
            }
            let esds = if let Some(e) = io.child_opt(children, box_type(b'e', b's', b'd', b's'))? {
                e
            } else {
                let wave = io.child_req(children, box_type(b'w', b'a', b'v', b'e'))?;
                io.child_req(wave, box_type(b'e', b's', b'd', b's'))?
            };
            let size = esds.end - esds.data;
            if !(4..=65_536).contains(&size) {
                return Err(Error::limit("ISO-BMFF AAC descriptors exceed 64 KiB"));
            }
            let mut desc = vec![0u8; size as usize];
            io.read(esds.data, &mut desc)?;
            if be32(&desc[..4]) != 0 {
                return Err(Error::format("Unsupported ISO-BMFF esds version/flags"));
            }
            let mut codec_seen = false;
            parse_descriptor(&desc[4..], 0, &mut codec_seen, &mut self.asc)?;
            if !codec_seen || self.asc.is_empty() {
                return Err(Error::format("Missing AAC decoder configuration"));
            }
            Ok(())
        }

        fn check_composition(&self, io: &mut BmffReader<'_>, stbl: BmffBox) -> Result<()> {
            let Some(ctts) = io.child_opt(stbl, box_type(b'c', b't', b't', b's'))? else {
                return Ok(());
            };
            let mut b = [0u8; 8];
            io.header(ctts, &mut b)?;
            if b[0] > 1 || b[1] != 0 || b[2] != 0 || b[3] != 0 {
                return Err(Error::format(
                    "Unsupported ISO-BMFF composition-time version/flags",
                ));
            }
            let count = be32(&b[4..8]);
            if count == 0
                || count > M4B_TABLE_LIMIT
                || u64::from(count) * 8 > ctts.end - ctts.data - 8
            {
                return Err(Error::format("Invalid ISO-BMFF composition-time table"));
            }
            let mut covered = 0u64;
            for i in 0..count {
                io.read(ctts.data + 8 + u64::from(i) * 8, &mut b)?;
                let packets = be32(&b[..4]);
                let offset = be32(&b[4..8]);
                if packets == 0
                    || u64::from(packets) > u64::from(self.sizes.count) - covered
                    || offset != 0
                {
                    return Err(Error::format(
                        "Nonzero ISO-BMFF AAC composition offsets are unsupported",
                    ));
                }
                covered += u64::from(packets);
            }
            if covered != u64::from(self.sizes.count) {
                return Err(Error::format(
                    "Incomplete ISO-BMFF composition-time coverage",
                ));
            }
            Ok(())
        }

        fn parse_edits(&mut self, io: &mut BmffReader<'_>, trak: BmffBox) -> Result<()> {
            let Some(edts) = io.child_opt(trak, box_type(b'e', b'd', b't', b's'))? else {
                return Ok(());
            };
            let elst = io.child_req(edts, box_type(b'e', b'l', b's', b't'))?;
            let mut b = [0u8; 20];
            io.header(elst, &mut b[..8])?;
            if b[0] > 1 || b[1] != 0 || b[2] != 0 || b[3] != 0 {
                return Err(Error::format(
                    "Unsupported ISO-BMFF edit-list version/flags",
                ));
            }
            let width = if b[0] != 0 { 20usize } else { 12usize };
            let count = be32(&b[4..8]);
            if count == 0
                || count > 64
                || u64::from(count) * (width as u64) > elst.end - elst.data - 8
            {
                return Err(Error::format("Invalid/oversized ISO-BMFF edit list"));
            }
            let mut audio = false;
            for i in 0..count {
                io.read(
                    elst.data + 8 + u64::from(i) * (width as u64),
                    &mut b[..width],
                )?;
                let (duration, time, rate) = if width == 20 {
                    (be64(&b[0..8]), be64(&b[8..16]), be32(&b[16..20]))
                } else {
                    (
                        u64::from(be32(&b[0..4])),
                        u64::from(be32(&b[4..8])),
                        be32(&b[8..12]),
                    )
                };
                if rate != 65_536 {
                    return Err(Error::format(
                        "ISO-BMFF edit rates other than 1 are unsupported",
                    ));
                }
                let empty_sentinel = if width == 20 {
                    u64::MAX
                } else {
                    u64::from(u32::MAX)
                };
                let signed_max = if width == 20 {
                    i64::MAX as u64
                } else {
                    i32::MAX as u64
                };
                if time == empty_sentinel {
                    if audio || duration > u64::MAX - self.empty_duration {
                        return Err(Error::format(
                            "Only leading ISO-BMFF empty edits are supported",
                        ));
                    }
                    self.empty_duration += duration;
                } else {
                    if audio || time > signed_max {
                        return Err(Error::format(
                            "Only one forward ISO-BMFF audio edit is supported",
                        ));
                    }
                    audio = true;
                    self.edit_start = time;
                    self.edit_duration = duration;
                }
            }
            if !audio {
                return Err(Error::format(
                    "ISO-BMFF edit list contains no audio segment",
                ));
            }
            self.have_edit = true;
            Ok(())
        }

        fn build_timeline(&mut self, io: &mut BmffReader<'_>) -> Result<()> {
            let mut packets = 0u64;
            let mut units = 0u64;
            let mut frames = 0u64;
            let mut b = [0u8; 8];
            for i in 0..self.times.count {
                io.read(self.times.at + u64::from(i) * 8, &mut b)?;
                let count = u64::from(be32(&b[..4]));
                let delta = u64::from(be32(&b[4..8]));
                if count == 0 || delta == 0 || count > u64::from(self.sizes.count) - packets {
                    return Err(Error::format("Invalid ISO-BMFF time-to-sample run"));
                }
                let dur =
                    scaled_frames(delta, self.media_scale, self.info.sample_rate, true, false)?;
                if dur == 0
                    || dur > u64::from(self.block)
                    || ((packets + count < u64::from(self.sizes.count) || count > 1)
                        && dur != u64::from(self.block))
                {
                    return Err(Error::format(
                        "ISO-BMFF AAC duration differs from its decoded block",
                    ));
                }
                let add_units = count
                    .checked_mul(delta)
                    .ok_or_else(|| Error::limit("ISO-BMFF time-to-sample duration overflows"))?;
                let add_frames = count
                    .checked_mul(dur)
                    .ok_or_else(|| Error::limit("ISO-BMFF time-to-sample duration overflows"))?;
                units = units
                    .checked_add(add_units)
                    .ok_or_else(|| Error::limit("ISO-BMFF time-to-sample duration overflows"))?;
                frames = frames
                    .checked_add(add_frames)
                    .ok_or_else(|| Error::limit("ISO-BMFF time-to-sample duration overflows"))?;
                packets += count;
            }
            if packets != u64::from(self.sizes.count)
                || (self.media_duration != 0
                    && self.media_duration != u64::MAX
                    && self.media_duration != u64::from(u32::MAX)
                    && self.media_duration != units)
            {
                return Err(Error::format(
                    "ISO-BMFF sample and media durations disagree",
                ));
            }
            let mut play = frames;
            if self.have_edit {
                self.trim = scaled_frames(
                    self.edit_start,
                    self.media_scale,
                    self.info.sample_rate,
                    true,
                    false,
                )?;
                if self.trim > frames {
                    return Err(Error::format("ISO-BMFF edit starts past audio duration"));
                }
                play = scaled_frames(
                    self.edit_duration,
                    self.movie_scale,
                    self.info.sample_rate,
                    false,
                    true,
                )?;
                if play > frames - self.trim {
                    play = frames - self.trim;
                }
                self.leading = scaled_frames(
                    self.empty_duration,
                    self.movie_scale,
                    self.info.sample_rate,
                    false,
                    true,
                )?;
            }
            self.info.frames = play
                .checked_add(self.leading)
                .ok_or_else(|| Error::limit("ISO-BMFF edited timeline overflows"))?;
            Ok(())
        }

        fn initial_cursor(&self, io: &mut BmffReader<'_>) -> Result<M4bCursor> {
            let sc = io.sc_entry(self.sc, 0)?;
            let offset = io.chunk_offset(self.chunks, 0)?;
            Ok(M4bCursor {
                offset,
                packet: 0,
                chunk: 0,
                within: 0,
                per_chunk: sc[1],
                sc: 0,
            })
        }

        fn read_packet(
            &mut self,
            io: &mut BmffReader<'_>,
            cursor: M4bCursor,
        ) -> Result<(M4bCursor, u32)> {
            let size = io.sample_size(self.sizes, cursor.packet)?;
            let in_mdat = self.media.iter().any(|mb| {
                cursor.offset >= mb.data
                    && cursor.offset <= mb.end
                    && u64::from(size) <= mb.end - cursor.offset
            });
            if !in_mdat {
                return Err(Error::format(
                    "ISO-BMFF audio packet lies outside mdat payload",
                ));
            }
            self.packet.resize(size as usize, 0);
            io.read(cursor.offset, &mut self.packet)?;
            let mut next = cursor;
            next.packet += 1;
            next.within += 1;
            next.offset += u64::from(size);
            if next.packet < self.sizes.count && next.within == next.per_chunk {
                next.chunk += 1;
                next.within = 0;
                if next.sc + 1 < self.sc.count {
                    let sc = io.sc_entry(self.sc, next.sc + 1)?;
                    if sc[0] == next.chunk + 1 {
                        next.sc += 1;
                        next.per_chunk = sc[1];
                    }
                }
                next.offset = io.chunk_offset(self.chunks, next.chunk)?;
            }
            Ok((next, size))
        }

        fn decode_current(
            decoder: &mut AacDecoder,
            expected_rate: u32,
            expected_channels: u32,
            expected_block: u32,
            packet: &[u8],
        ) -> Result<(u32, u32, u32, Vec<f32>)> {
            let frame = decoder
                .decode(packet, None)
                .map_err(|err| Error::format(format!("ISO-BMFF AAC decoder: {err}")))?;
            let rate = frame.sample_rate;
            let channels = u32::from(frame.channels);
            let samples = frame.samples;
            if channels == 0
                || channels > 8
                || samples.is_empty()
                || samples.len() % channels as usize != 0
                || samples.len() / channels as usize > 2_048
                || rate == 0
                || rate > 192_000
            {
                return Err(Error::format(
                    "Unsupported/invalid ISO-BMFF AAC output frame",
                ));
            }
            let block = (samples.len() / channels as usize) as u32;
            if expected_rate != 0
                && (rate != expected_rate
                    || channels != expected_channels
                    || block != expected_block)
            {
                return Err(Error::format("ISO-BMFF AAC output format changes"));
            }
            if samples.iter().any(|s| !s.is_finite()) {
                return Err(Error::format(
                    "ISO-BMFF AAC decoder produced nonfinite audio",
                ));
            }
            Ok((rate, channels, block, samples))
        }

        fn restart(&mut self, io: &mut BmffReader<'_>) -> Result<()> {
            let first = self.initial_cursor(io)?;
            let (next, _) = self.read_packet(io, first)?;
            let mut decoder = AacDecoder::with_config_bytes(&self.asc).map_err(|err| {
                Error::format(format!("ISO-BMFF AAC AudioSpecificConfig rejected: {err}"))
            })?;
            let (rate, channels, block, samples) = Self::decode_current(
                &mut decoder,
                self.info.sample_rate,
                self.info.channels,
                self.block,
                &self.packet,
            )?;
            check_cancelled(io.control)?;
            self.decoder = Some(decoder);
            self.info.sample_rate = rate;
            self.info.channels = channels;
            self.block = block;
            self.cache = samples;
            self.cache_first = 0;
            self.position = u64::from(block);
            self.cursor = next;
            self.dirty = false;
            Ok(())
        }

        fn read_inner(
            &mut self,
            first_frame: u64,
            requested: usize,
            output: &mut [f32],
            control: Option<&Control<'_>>,
        ) -> Result<usize> {
            let source = Arc::clone(&self.source);
            let mut io = BmffReader::new(source.as_ref(), control, M4B_READ_BYTE_LIMIT);
            check_cancelled(control)?;
            if requested == 0 || first_frame == self.info.frames {
                poll_control(control, Stage::Read, 0, 0)?;
                return Ok(0);
            }
            let mut done = 0usize;
            if first_frame < self.leading {
                done = ((self.leading - first_frame).min(requested as u64)) as usize;
            }
            if done == requested {
                poll_control(control, Stage::Read, done as u64, done as u64)?;
                return Ok(done);
            }
            let mut target = self.trim + (first_frame + done as u64 - self.leading);
            let play_end = self.trim + (self.info.frames - self.leading);
            if self.dirty || target < self.cache_first {
                self.restart(&mut io)?;
            }
            let channels = self.info.channels as usize;
            let mut work = 0u64;

            while done < requested && target < play_end {
                if target >= self.cache_first && target < self.position {
                    let end = self.position.min(play_end);
                    let begin = (target - self.cache_first) as usize;
                    let count = ((end - target) as usize).min(requested - done);
                    let src = begin * channels;
                    let dst = done * channels;
                    let len = count * channels;
                    output[dst..dst + len].copy_from_slice(&self.cache[src..src + len]);
                    done += count;
                    target += count as u64;
                    if done == requested || target == play_end {
                        break;
                    }
                }
                if self.cursor.packet == self.sizes.count {
                    return Err(Error::format(
                        "ISO-BMFF AAC packets end before the presentation timeline",
                    ));
                }
                if work >= M4B_WORK_SAMPLES {
                    return Err(Error::limit(
                        "ISO-BMFF accurate replay budget exhausted; retry retains decoder progress",
                    ));
                }
                poll_control(control, Stage::Read, done as u64, requested as u64)?;
                let (next, _) = self.read_packet(&mut io, self.cursor)?;
                let decoder = self
                    .decoder
                    .as_mut()
                    .ok_or_else(|| Error::format("ISO-BMFF AAC decoder not initialized"))?;
                let decoded = Self::decode_current(
                    decoder,
                    self.info.sample_rate,
                    self.info.channels,
                    self.block,
                    &self.packet,
                );
                let (_, _, _, samples) = match decoded {
                    Ok(v) => v,
                    Err(e) => {
                        self.dirty = true;
                        return Err(e);
                    }
                };
                if self.position > u64::MAX - u64::from(self.block) {
                    self.dirty = true;
                    return Err(Error::limit("ISO-BMFF decoded sample timeline overflows"));
                }
                self.cache = samples;
                self.cache_first = self.position;
                self.position += u64::from(self.block);
                self.cursor = next;
                work += u64::from(self.block);
            }
            poll_control(control, Stage::Read, done as u64, done as u64)?;
            Ok(done)
        }
    }
}

#[cfg(feature = "aac")]
pub use enabled::M4bReader;

/// Disabled M4B reader handle retained when feature `aac` is off.
#[cfg(not(feature = "aac"))]
pub struct M4bReader {
    _never: DisabledM4b,
}

#[cfg(not(feature = "aac"))]
enum DisabledM4b {}

#[cfg(not(feature = "aac"))]
impl M4bReader {
    /// Returns `Status::Format` because feature `aac` is disabled.
    pub fn open(_path: impl AsRef<Path>, _control: Option<&Control<'_>>) -> Result<Self> {
        Err(Error::format("AAC codec was disabled at build time"))
    }

    /// Returns `Status::Format` because feature `aac` is disabled.
    pub fn open_source(
        _source: Arc<dyn ByteSource>,
        _control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Err(Error::format("AAC codec was disabled at build time"))
    }

    /// Return the stream format (`exr_m4b_format`). Unreachable when feature
    /// `aac` is disabled because no reader handle can be constructed.
    pub fn format(&self) -> &M4bInfo {
        match self._never {}
    }

    /// Returns `Status::Argument` because no decoder is active.
    pub fn read(
        &mut self,
        _first_frame: u64,
        _frames: usize,
        _output: &mut [f32],
        _control: Option<&Control<'_>>,
    ) -> Result<usize> {
        match self._never {}
    }
}

#[cfg(feature = "aac")]
const _: fn() = || {
    let _ = (
        std::any::type_name::<Control<'_>>(),
        std::any::type_name::<Error>,
        std::any::type_name::<Result<()>>,
        std::any::type_name::<Arc<dyn ByteSource>>,
        std::any::type_name::<&Path>,
    );
};
