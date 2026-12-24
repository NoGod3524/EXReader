// SPDX-License-Identifier: MIT

//! Strict Compound File Binary (OLE/CFB) reader mirroring `src/ppt_cfb.c`.

use exreader_core::error::{Control, Error, Result, check_cancelled};

const CFB_FREE: u32 = 0xffff_ffff;
const CFB_END: u32 = 0xffff_fffe;
const CFB_FAT: u32 = 0xffff_fffd;
const CFB_DIF: u32 = 0xffff_fffc;
const MAX_STREAM: usize = 256 * 1024 * 1024;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn u32_at_checked(data: &[u8], at: usize) -> u32 {
    u32_at(data, at).unwrap_or(0)
}

fn u16_at_checked(data: &[u8], at: usize) -> u16 {
    u16_at(data, at).unwrap_or(0)
}

fn bad(what: &str, offset: usize) -> Error {
    Error::format(format!("CFB {what} at offset {offset}"))
}

pub(crate) struct Streams {
    pub document: Vec<u8>,
    pub summary: Vec<u8>,
    pub pictures: Vec<u8>,
}

struct Cfb<'a> {
    data: &'a [u8],
    sector_size: usize,
    sectors: usize,
    major: u16,
    roles: Vec<u8>,
    fat: Vec<u32>,
    fat_count: usize,
    mini: Vec<u32>,
    mini_count: usize,
    directory: Vec<u8>,
    root: Vec<u8>,
}

impl Cfb<'_> {
    fn sector_offset(&self, id: u32) -> Option<usize> {
        let offset = (u64::from(id) + 1).checked_mul(self.sector_size as u64)?;
        if usize::try_from(id).ok()? >= self.sectors
            || offset > self.data.len() as u64
            || offset.checked_add(self.sector_size as u64)? > self.data.len() as u64
        {
            return None;
        }
        Some(offset as usize)
    }

    fn claim(&mut self, id: u32, role: u8) -> Result<usize> {
        let Some(offset) = self.sector_offset(id) else {
            let offset = (u64::from(id) + 1) * self.sector_size as u64;
            return Err(Error::format(format!(
                "CFB truncated/invalid sector at offset {offset}"
            )));
        };
        if self.roles[id as usize] != 0 {
            return Err(bad(
                "overlapping or cyclic chain",
                (id as usize + 1) * self.sector_size,
            ));
        }
        self.roles[id as usize] = role;
        Ok(offset)
    }

    fn chain(
        &mut self,
        mut id: u32,
        length: usize,
        directory: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<u8>> {
        if length > MAX_STREAM {
            return Err(Error::limit("CFB stream exceeds 256 MiB"));
        }
        let mut out = Vec::with_capacity(if directory { 0 } else { length });
        let mut steps = 0usize;
        let mut used = 0usize;
        while id != CFB_END {
            steps += 1;
            if steps > self.sectors || (!directory && used == length) {
                return Err(bad("invalid chain length", used));
            }
            let offset = self.claim(id, 1)?;
            check_cancelled(control)?;
            if id as usize >= self.fat_count {
                return Err(bad(
                    "missing FAT entry",
                    (id as usize + 1) * self.sector_size,
                ));
            }
            let take = if directory {
                self.sector_size
            } else {
                (length - used).min(self.sector_size)
            };
            if directory && used > MAX_STREAM.saturating_sub(take) {
                return Err(Error::limit("CFB directory exceeds allocation budget"));
            }
            if offset + take > self.data.len() {
                return Err(bad("truncated sector chain", offset));
            }
            out.extend_from_slice(&self.data[offset..offset + take]);
            used += take;
            id = self.fat[id as usize];
        }
        if !directory && used != length {
            return Err(bad("truncated stream chain", used));
        }
        Ok(out)
    }

    fn load_fat(&mut self, header: &[u8], control: Option<&Control<'_>>) -> Result<()> {
        let nf = u32_at_checked(header, 44);
        let nd = u32_at_checked(header, 72);
        let mut dif = u32_at_checked(header, 68);
        let entries = self.sector_size / 4;
        if nf == 0 || nf as usize > self.sectors || nd as usize > self.sectors {
            return Err(bad("invalid FAT/DIFAT count", 44));
        }
        if nf as usize > MAX_STREAM / (entries * 4) {
            return Err(Error::limit("CFB FAT exceeds 256 MiB budget"));
        }
        let mut ids: Vec<u32> = Vec::with_capacity(nf as usize);
        for i in 0..109 {
            let id = u32_at_checked(header, 76 + 4 * i);
            if id == CFB_FREE {
                continue;
            }
            if ids.len() == nf as usize {
                return Err(bad("excess FAT sector", 76 + 4 * i));
            }
            ids.push(id);
        }
        for _ in 0..nd {
            let offset = self.claim(dif, 3)?;
            check_cancelled(control)?;
            for j in 0..entries - 1 {
                let id = u32_at_checked(self.data, offset + 4 * j);
                if id == CFB_FREE {
                    continue;
                }
                if ids.len() == nf as usize {
                    return Err(bad("excess DIFAT entry", offset + 4 * j));
                }
                ids.push(id);
            }
            dif = u32_at_checked(self.data, offset + self.sector_size - 4);
        }
        let valid_end = if nd != 0 {
            dif == CFB_END
        } else {
            dif == CFB_END || dif == CFB_FREE
        };
        if !valid_end || ids.len() != nf as usize {
            return Err(bad("invalid DIFAT termination/count", 68));
        }
        self.fat_count = nf as usize * entries;
        self.fat = vec![0u32; self.fat_count];
        for (index, &id) in ids.iter().enumerate() {
            let offset = self.claim(id, 2)?;
            for j in 0..entries {
                self.fat[index * entries + j] = u32_at_checked(self.data, offset + 4 * j);
            }
        }
        if self.fat.len() < self.sectors {
            return Err(bad("FAT does not cover file", 44));
        }
        for &id in &ids {
            if self.fat[id as usize] != CFB_FAT {
                return Err(bad("invalid FAT sector marker", 44));
            }
        }
        for i in 0..self.sectors {
            if self.roles[i] == 3 && self.fat[i] != CFB_DIF {
                return Err(bad("invalid DIFAT sector marker", 68));
            }
        }
        Ok(())
    }

    fn small_stream(
        &self,
        mut id: u32,
        length: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<u8>> {
        let mut out = vec![0u8; length];
        let mut seen = vec![false; self.root.len() / 64 + 1];
        let mut used = 0usize;
        while id != CFB_END {
            check_cancelled(control)?;
            let offset = id as usize * 64;
            let take = (length - used).min(64);
            if take == 0
                || id as usize >= self.mini_count
                || offset >= self.root.len()
                || take > self.root.len() - offset
                || seen[id as usize]
            {
                return Err(Error::format(format!(
                    "CFB truncated/cyclic mini stream at offset {offset}"
                )));
            }
            seen[id as usize] = true;
            out[used..used + take].copy_from_slice(&self.root[offset..offset + take]);
            used += take;
            id = self.mini[id as usize];
        }
        if used != length {
            return Err(bad("truncated mini stream", used));
        }
        Ok(out)
    }
}

fn stream_size(_directory: &[u8], entry: &[u8], major: u16) -> u64 {
    let low = u64::from(u32_at_checked(entry, 120));
    if major == 3 {
        low
    } else {
        low | (u64::from(u32_at_checked(entry, 124)) << 32)
    }
}

fn name_is(entry: &[u8], name: &str) -> bool {
    let units = name.len() + 1;
    if u16_at(entry, 64) != Some((units * 2) as u16) {
        return false;
    }
    for (i, byte) in name.bytes().enumerate() {
        if u16_at(entry, 2 * i) != Some(u16::from(byte)) {
            return false;
        }
    }
    u16_at(entry, 2 * name.len()) == Some(0)
}

fn find_streams(
    directory: &[u8],
    major: u16,
    control: Option<&Control<'_>>,
) -> Result<(u32, u32, u32)> {
    let count = directory.len() / 128;
    if count == 0 || directory.get(66) != Some(&5) {
        return Err(bad("missing root directory", 0));
    }
    let mut total = 0u64;
    for i in 0..count {
        if i % 1024 == 0 {
            check_cancelled(control)?;
        }
        let entry = &directory[128 * i..128 * (i + 1)];
        let kind = entry[66];
        if kind == 0 {
            continue;
        }
        if !matches!(kind, 1 | 2 | 5) {
            return Err(bad("invalid directory entry", 128 * i));
        }
        let n = u16_at_checked(entry, 64) as usize;
        if !(2..=64).contains(&n) || !n.is_multiple_of(2) || u16_at_checked(entry, n - 2) != 0 {
            return Err(bad("invalid directory entry", 128 * i));
        }
        if kind == 2 {
            let size = stream_size(directory, entry, major);
            if size > MAX_STREAM as u64 || total > MAX_STREAM as u64 - size {
                return Err(Error::limit("CFB total stream size exceeds 256 MiB"));
            }
            total += size;
        }
    }
    let mut ppt = CFB_FREE;
    let mut summary = CFB_FREE;
    let mut pictures = CFB_FREE;
    let mut stack = vec![u32_at_checked(directory, 76)];
    let mut seen = vec![false; count];
    while let Some(id) = stack.pop() {
        if id == CFB_FREE {
            continue;
        }
        if id as usize >= count || id == 0 || seen[id as usize] {
            return Err(bad("invalid/cyclic directory tree", id as usize * 128));
        }
        seen[id as usize] = true;
        let entry = &directory[128 * id as usize..128 * (id as usize + 1)];
        if !matches!(entry[66], 1 | 2) {
            return Err(bad("invalid directory child", id as usize * 128));
        }
        if entry[66] == 2 {
            for (slot, name, label) in [
                (&mut ppt, "PowerPoint Document", "PowerPoint Document"),
                (
                    &mut summary,
                    "\u{5}SummaryInformation",
                    "SummaryInformation",
                ),
                (&mut pictures, "Pictures", "Pictures"),
            ] {
                if name_is(entry, name) {
                    if *slot != CFB_FREE {
                        return Err(bad(&format!("duplicate {label} stream"), id as usize * 128));
                    }
                    *slot = id;
                }
            }
        }
        let left = u32_at_checked(entry, 68);
        let right = u32_at_checked(entry, 72);
        if stack.len() + 2 > count {
            return Err(bad("cyclic directory siblings", id as usize * 128));
        }
        if left != CFB_FREE {
            stack.push(left);
        }
        if right != CFB_FREE {
            stack.push(right);
        }
    }
    Ok((ppt, summary, pictures))
}

pub(crate) fn read_streams(data: &[u8], control: Option<&Control<'_>>) -> Result<Streams> {
    check_cancelled(control)?;
    if data.len() < 8 || data[..8] != [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] {
        return Err(bad("invalid signature", 0));
    }
    if data.len() < 512 {
        return Err(bad("truncated header", data.len()));
    }
    let major = u16_at(data, 26).unwrap_or(0);
    let shift = u16_at(data, 30).unwrap_or(0);
    if !(shift == 9 || shift == 12)
        || !(major == 3 || major == 4)
        || (major == 3 && shift != 9)
        || (major == 4 && shift != 12)
        || u16_at(data, 28) != Some(0xfffe)
        || u16_at(data, 32) != Some(6)
        || u32_at(data, 56) != Some(4096)
    {
        return Err(bad("unsupported header geometry", 26));
    }
    let sector_size = 1usize << shift;
    if data.len() < sector_size || !data.len().is_multiple_of(sector_size) {
        return Err(bad("truncated sector", data.len()));
    }
    let sectors = data.len() / sector_size - 1;
    if sectors > MAX_STREAM / 4 {
        return Err(Error::limit("CFB FAT exceeds 256 MiB budget"));
    }
    let mut cfb = Cfb {
        data,
        sector_size,
        sectors,
        major,
        roles: vec![0u8; sectors.max(1)],
        fat: Vec::new(),
        fat_count: 0,
        mini: Vec::new(),
        mini_count: 0,
        directory: Vec::new(),
        root: Vec::new(),
    };
    cfb.load_fat(&data[..sector_size], control)?;
    let dir_start = u32_at_checked(data, 48);
    cfb.directory = cfb.chain(dir_start, 0, true, control)?;
    if major == 4 && (cfb.directory.len() / sector_size) as u32 != u32_at_checked(data, 40) {
        return Err(bad("directory sector count mismatch", 40));
    }
    let (ppt, summary, pictures) = find_streams(&cfb.directory, major, control)?;
    if ppt == CFB_FREE {
        return Err(Error::format(
            "不是 PowerPoint 97-2003 文档: missing PowerPoint Document stream",
        ));
    }
    let directory = cfb.directory.clone();
    let root_entry = &directory[..128];
    if stream_size(&directory, root_entry, cfb.major) > MAX_STREAM as u64 {
        return Err(Error::limit("CFB root mini stream exceeds 256 MiB"));
    }
    let root_len = stream_size(&directory, root_entry, cfb.major) as usize;
    let root_start = u32_at_checked(root_entry, 116);
    cfb.root = cfb.chain(root_start, root_len, false, control)?;
    let mini_count_sectors = u32_at_checked(data, 64);
    if mini_count_sectors as usize > MAX_STREAM / sector_size {
        return Err(Error::limit("CFB mini FAT exceeds 256 MiB"));
    }
    let mini_start = u32_at_checked(data, 60);
    let mini_bytes = cfb.chain(
        mini_start,
        mini_count_sectors as usize * sector_size,
        false,
        control,
    )?;
    cfb.mini_count = mini_bytes.len() / 4;
    cfb.mini = (0..cfb.mini_count)
        .map(|i| u32_at_checked(&mini_bytes, 4 * i))
        .collect();
    let mut output = Streams {
        document: Vec::new(),
        summary: Vec::new(),
        pictures: Vec::new(),
    };
    for (id, slot) in [(ppt, 0usize), (summary, 1usize), (pictures, 2usize)] {
        if id == CFB_FREE {
            continue;
        }
        let entry = &directory[128 * id as usize..128 * (id as usize + 1)];
        let length = stream_size(&directory, entry, cfb.major) as usize;
        let start = u32_at_checked(entry, 116);
        let bytes = if length < 4096 {
            cfb.small_stream(start, length, control)?
        } else {
            cfb.chain(start, length, false, control)?
        };
        match slot {
            0 => output.document = bytes,
            1 => output.summary = bytes,
            _ => output.pictures = bytes,
        }
    }
    Ok(output)
}
