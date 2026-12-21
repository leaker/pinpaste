//! Shared Windows update primitives compiled into both `pinpaste-platform` and the
//! standalone `pinpaste-update-helper.exe` binary without external crate dependencies.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

pub const MAX_PORTABLE_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_PORTABLE_EXE_BYTES: usize = 256 * 1024 * 1024;
pub const PORTABLE_ENTRY_NAME: &[u8] = b"pinpaste.exe";

pub const ENV_UPDATE_READY: &str = "PINPASTE_UPDATE_READY";
pub const ENV_UPDATE_VERSION: &str = "PINPASTE_UPDATE_VERSION";
pub const ENV_UPDATE_FAILED: &str = "PINPASTE_UPDATE_FAILED";
pub const ENV_FAILED_VERSION: &str = "PINPASTE_FAILED_VERSION";

pub const HELPER_DIR_PREFIX: &str = "pinpaste-helper-";
pub const READY_DIR_PREFIX: &str = "pinpaste-ready-";
pub const WORK_DIR_PREFIX: &str = ".pinpaste-work-";
pub const BACKUP_DIR_PREFIX: &str = ".pinpaste-backup-";

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeInspection {
    pub machine: u16,
    pub has_certificate_table: bool,
}

pub const fn expected_pe_machine() -> u16 {
    if cfg!(target_arch = "x86_64") {
        0x8664
    } else if cfg!(target_arch = "aarch64") {
        0xAA64
    } else {
        0
    }
}

/// Validate a PE header prefix (at least the first 4 KiB or full file) against `expected_machine`
/// and report whether `IMAGE_DIRECTORY_ENTRY_SECURITY` is populated.
pub fn inspect_pe_header(prefix: &[u8], expected_machine: u16) -> Result<PeInspection, String> {
    if prefix.len() < 64 || &prefix[0..2] != b"MZ" {
        return Err("invalid PE executable: missing MZ header".into());
    }
    let pe_offset =
        u32::from_le_bytes([prefix[0x3C], prefix[0x3D], prefix[0x3E], prefix[0x3F]]) as usize;
    let coff_end = pe_offset
        .checked_add(24)
        .ok_or_else(|| "corrupt PE header offset".to_string())?;
    if coff_end > prefix.len() || &prefix[pe_offset..pe_offset + 4] != b"PE\0\0" {
        return Err("invalid PE executable: missing PE signature".into());
    }

    let machine = u16::from_le_bytes([prefix[pe_offset + 4], prefix[pe_offset + 5]]);
    if expected_machine != 0 && machine != expected_machine {
        return Err(format!(
            "PE architecture mismatch: expected 0x{expected_machine:04X}, found 0x{machine:04X}"
        ));
    }

    let opt_size = u16::from_le_bytes([prefix[pe_offset + 20], prefix[pe_offset + 21]]) as usize;
    let opt_start = coff_end;
    let opt_end = opt_start
        .checked_add(opt_size)
        .ok_or_else(|| "corrupt PE optional header size".to_string())?;
    if opt_size < 2 || opt_end > prefix.len() {
        return Err("truncated PE optional header".into());
    }

    let magic = u16::from_le_bytes([prefix[opt_start], prefix[opt_start + 1]]);
    let (num_rva_off, dir_off) = match magic {
        0x20B => (opt_start + 108, opt_start + 112),
        0x10B => (opt_start + 92, opt_start + 96),
        _ => {
            return Err(format!(
                "unsupported PE optional header magic 0x{magic:04X}"
            ));
        }
    };

    if num_rva_off + 4 > opt_end {
        return Err("truncated PE data directory header".into());
    }
    let num_dirs = u32::from_le_bytes([
        prefix[num_rva_off],
        prefix[num_rva_off + 1],
        prefix[num_rva_off + 2],
        prefix[num_rva_off + 3],
    ]) as usize;

    let mut has_certificate_table = false;
    if num_dirs > 4 {
        let sec_off = dir_off + 4 * 8;
        if sec_off + 8 <= opt_end {
            let cert_off = u32::from_le_bytes([
                prefix[sec_off],
                prefix[sec_off + 1],
                prefix[sec_off + 2],
                prefix[sec_off + 3],
            ]);
            let cert_size = u32::from_le_bytes([
                prefix[sec_off + 4],
                prefix[sec_off + 5],
                prefix[sec_off + 6],
                prefix[sec_off + 7],
            ]);
            has_certificate_table = cert_off != 0 || cert_size != 0;
        }
    }

    Ok(PeInspection {
        machine,
        has_certificate_table,
    })
}

pub fn inspect_pe_file(mut file: &File, expected_machine: u16) -> Result<PeInspection, String> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("cannot seek PE file: {e}"))?;
    let mut buf = [0u8; 4096];
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("cannot read PE header: {e}")),
        }
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("cannot rewind PE file: {e}"))?;
    inspect_pe_header(&buf[..filled], expected_machine)
}

/// Extract `pinpaste.exe` from a portable `.zip` archive in memory-bounded pure Rust,
/// validating CRC-32 and target PE architecture.
pub fn extract_portable_exe(archive_path: &Path, expected_machine: u16) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(archive_path)
        .map_err(|e| format!("cannot stat portable archive: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("portable archive is not a regular file".into());
    }
    if meta.len() == 0 || meta.len() > MAX_PORTABLE_ARCHIVE_BYTES {
        return Err("portable archive size is out of bounds".into());
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    File::open(archive_path)
        .and_then(|f| {
            f.take(MAX_PORTABLE_ARCHIVE_BYTES + 1)
                .read_to_end(&mut data)
        })
        .map_err(|e| format!("cannot read portable archive: {e}"))?;
    if data.len() as u64 != meta.len() {
        return Err("portable archive size changed while reading".into());
    }
    let exe_bytes = extract_zip_entry(&data, PORTABLE_ENTRY_NAME)?;
    inspect_pe_header(&exe_bytes, expected_machine)?;
    Ok(exe_bytes)
}

pub fn extract_zip_entry(archive: &[u8], target_name: &[u8]) -> Result<Vec<u8>, String> {
    if archive.len() < 22 {
        return Err("invalid ZIP archive: too small".into());
    }
    let min_eocd = archive.len().saturating_sub(22 + 65_535);
    let mut eocd_pos = None;
    for pos in (min_eocd..=archive.len() - 22).rev() {
        if &archive[pos..pos + 4] == b"PK\x05\x06" {
            let comment_len = read_u16_le(archive, pos + 20)? as usize;
            if pos + 22 + comment_len == archive.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "invalid ZIP archive: missing EOCD".to_string())?;

    let disk_no = read_u16_le(archive, eocd + 4)?;
    let cd_disk = read_u16_le(archive, eocd + 6)?;
    if disk_no != 0 || cd_disk != 0 {
        return Err("multi-disk ZIP archives are unsupported".into());
    }

    let mut cd_entries = read_u16_le(archive, eocd + 10)? as u64;
    let mut cd_size = read_u32_le(archive, eocd + 12)? as u64;
    let mut cd_offset = read_u32_le(archive, eocd + 16)? as u64;

    if cd_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        if eocd < 20 || &archive[eocd - 20..eocd - 16] != b"PK\x06\x07" {
            return Err("missing ZIP64 EOCD locator".into());
        }
        let z64_eocd = read_u64_le(archive, eocd - 12)? as usize;
        if z64_eocd + 56 > archive.len() || &archive[z64_eocd..z64_eocd + 4] != b"PK\x06\x06" {
            return Err("invalid ZIP64 EOCD record".into());
        }
        let z64_disk = read_u32_le(archive, z64_eocd + 16)?;
        let z64_cd_disk = read_u32_le(archive, z64_eocd + 20)?;
        if z64_disk != 0 || z64_cd_disk != 0 {
            return Err("multi-disk ZIP64 archives are unsupported".into());
        }
        cd_entries = read_u64_le(archive, z64_eocd + 32)?;
        cd_size = read_u64_le(archive, z64_eocd + 40)?;
        cd_offset = read_u64_le(archive, z64_eocd + 48)?;
    }

    let cd_start = usize::try_from(cd_offset).map_err(|_| "ZIP CD offset overflow")?;
    let cd_len = usize::try_from(cd_size).map_err(|_| "ZIP CD size overflow")?;
    let cd_end = cd_start
        .checked_add(cd_len)
        .ok_or_else(|| "ZIP CD range overflow".to_string())?;
    if cd_end > eocd {
        return Err("ZIP central directory overlaps EOCD".into());
    }

    struct MatchedEntry {
        method: u16,
        crc32: u32,
        comp_size: usize,
        uncomp_size: usize,
        local_offset: usize,
    }

    let mut matched: Option<MatchedEntry> = None;
    let mut cursor = cd_start;
    let mut seen_entries = 0u64;

    while cursor < cd_end {
        if cursor + 46 > cd_end || &archive[cursor..cursor + 4] != b"PK\x01\x02" {
            return Err("corrupt ZIP central directory header".into());
        }
        let version_made_by = read_u16_le(archive, cursor + 4)?;
        let flags = read_u16_le(archive, cursor + 8)?;
        let method = read_u16_le(archive, cursor + 10)?;
        let crc32 = read_u32_le(archive, cursor + 16)?;
        let comp_u32 = read_u32_le(archive, cursor + 20)?;
        let uncomp_u32 = read_u32_le(archive, cursor + 24)?;
        let name_len = read_u16_le(archive, cursor + 28)? as usize;
        let extra_len = read_u16_le(archive, cursor + 30)? as usize;
        let comment_len = read_u16_le(archive, cursor + 32)? as usize;
        let ext_attrs = read_u32_le(archive, cursor + 38)?;
        let local_u32 = read_u32_le(archive, cursor + 42)?;

        let name_start = cursor + 46;
        let extra_start = name_start
            .checked_add(name_len)
            .ok_or_else(|| "ZIP entry name overflow".to_string())?;
        let comment_start = extra_start
            .checked_add(extra_len)
            .ok_or_else(|| "ZIP entry extra overflow".to_string())?;
        let next_cursor = comment_start
            .checked_add(comment_len)
            .ok_or_else(|| "ZIP entry comment overflow".to_string())?;
        if next_cursor > cd_end {
            return Err("truncated ZIP central directory entry".into());
        }

        let name = &archive[name_start..extra_start];
        if name == target_name {
            if matched.is_some() {
                return Err("duplicate target entry in ZIP archive".into());
            }
            if flags & 0x1 != 0 {
                return Err("encrypted ZIP entries are unsupported".into());
            }
            let host_os = version_made_by >> 8;
            if (host_os == 0 || host_os == 10 || host_os == 11) && (ext_attrs & 0x10 != 0) {
                return Err("target ZIP entry is a directory".into());
            }
            if host_os == 3 && ((ext_attrs >> 16) & 0o170000) == 0o120000 {
                return Err("target ZIP entry is a symbolic link".into());
            }

            let mut uncomp_u64 = uncomp_u32 as u64;
            let mut comp_u64 = comp_u32 as u64;
            let mut local_u64 = local_u32 as u64;

            if uncomp_u32 == 0xFFFF_FFFF || comp_u32 == 0xFFFF_FFFF || local_u32 == 0xFFFF_FFFF {
                parse_zip64_extra(
                    &archive[extra_start..comment_start],
                    uncomp_u32 == 0xFFFF_FFFF,
                    comp_u32 == 0xFFFF_FFFF,
                    local_u32 == 0xFFFF_FFFF,
                    &mut uncomp_u64,
                    &mut comp_u64,
                    &mut local_u64,
                )?;
            }

            if uncomp_u64 == 0 || uncomp_u64 > MAX_PORTABLE_EXE_BYTES as u64 {
                return Err("portable executable size is out of bounds".into());
            }
            let comp_size = usize::try_from(comp_u64).map_err(|_| "compressed size overflow")?;
            let uncomp_size =
                usize::try_from(uncomp_u64).map_err(|_| "uncompressed size overflow")?;
            let local_offset =
                usize::try_from(local_u64).map_err(|_| "local header offset overflow")?;

            matched = Some(MatchedEntry {
                method,
                crc32,
                comp_size,
                uncomp_size,
                local_offset,
            });
        }

        cursor = next_cursor;
        seen_entries += 1;
    }

    if seen_entries != cd_entries {
        return Err("ZIP central directory entry count mismatch".into());
    }

    let entry = matched.ok_or_else(|| "portable archive is missing pinpaste.exe".to_string())?;
    if entry.local_offset + 30 > cd_start
        || &archive[entry.local_offset..entry.local_offset + 4] != b"PK\x03\x04"
    {
        return Err("invalid ZIP local file header".into());
    }
    let local_method = read_u16_le(archive, entry.local_offset + 8)?;
    if local_method != entry.method {
        return Err("ZIP local and central compression method mismatch".into());
    }
    let local_name_len = read_u16_le(archive, entry.local_offset + 26)? as usize;
    let local_extra_len = read_u16_le(archive, entry.local_offset + 28)? as usize;
    let data_start = entry
        .local_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(local_name_len))
        .and_then(|v| v.checked_add(local_extra_len))
        .ok_or_else(|| "ZIP local data offset overflow".to_string())?;
    let data_end = data_start
        .checked_add(entry.comp_size)
        .ok_or_else(|| "ZIP compressed payload overflow".to_string())?;
    if data_end > cd_start {
        return Err("ZIP compressed payload overlaps central directory".into());
    }

    let payload = &archive[data_start..data_end];
    let out = match entry.method {
        0 => {
            if entry.comp_size != entry.uncomp_size {
                return Err("stored ZIP entry size mismatch".into());
            }
            payload.to_vec()
        }
        8 => inflate_raw(payload, entry.uncomp_size)?,
        other => return Err(format!("unsupported ZIP compression method {other}")),
    };

    if out.len() != entry.uncomp_size {
        return Err("extracted portable executable length mismatch".into());
    }
    if crc32_ieee(&out) != entry.crc32 {
        return Err("portable executable CRC-32 mismatch".into());
    }
    Ok(out)
}

fn parse_zip64_extra(
    mut extra: &[u8],
    need_uncomp: bool,
    need_comp: bool,
    need_local: bool,
    uncomp: &mut u64,
    comp: &mut u64,
    local: &mut u64,
) -> Result<(), String> {
    while extra.len() >= 4 {
        let header_id = read_u16_le(extra, 0)?;
        let data_size = read_u16_le(extra, 2)? as usize;
        if 4 + data_size > extra.len() {
            return Err("truncated ZIP extra field".into());
        }
        if header_id == 0x0001 {
            let field = &extra[4..4 + data_size];
            let mut off = 0usize;
            if need_uncomp {
                *uncomp = read_u64_le(field, off)?;
                off += 8;
            }
            if need_comp {
                *comp = read_u64_le(field, off)?;
                off += 8;
            }
            if need_local {
                *local = read_u64_le(field, off)?;
            }
            return Ok(());
        }
        extra = &extra[4 + data_size..];
    }
    Err("missing required ZIP64 extra field".into())
}

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16, String> {
    let slice = buf
        .get(off..off + 2)
        .ok_or_else(|| "unexpected EOF in ZIP structure".to_string())?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, String> {
    let slice = buf
        .get(off..off + 4)
        .ok_or_else(|| "unexpected EOF in ZIP structure".to_string())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(buf: &[u8], off: usize) -> Result<u64, String> {
    let slice = buf
        .get(off..off + 8)
        .ok_or_else(|| "unexpected EOF in ZIP64 structure".to_string())?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        let mut x = (crc ^ (b as u32)) & 0xFF;
        for _ in 0..8 {
            x = if x & 1 != 0 {
                (x >> 1) ^ 0xEDB8_8320
            } else {
                x >> 1
            };
        }
        crc = (crc >> 8) ^ x;
    }
    !crc
}

struct BitReader<'a> {
    src: &'a [u8],
    pos: usize,
    bitbuf: u64,
    nbits: u32,
}

impl<'a> BitReader<'a> {
    fn new(src: &'a [u8]) -> Self {
        Self {
            src,
            pos: 0,
            bitbuf: 0,
            nbits: 0,
        }
    }

    #[inline]
    fn refill(&mut self) {
        while self.nbits <= 56 && self.pos < self.src.len() {
            self.bitbuf |= (self.src[self.pos] as u64) << self.nbits;
            self.pos += 1;
            self.nbits += 8;
        }
    }

    #[inline]
    fn read_bits(&mut self, count: u32) -> Result<u32, String> {
        if count == 0 {
            return Ok(0);
        }
        if self.nbits < count {
            self.refill();
            if self.nbits < count {
                return Err("unexpected EOF in deflate stream".into());
            }
        }
        let mask = (1u64 << count) - 1;
        let val = (self.bitbuf & mask) as u32;
        self.bitbuf >>= count;
        self.nbits -= count;
        Ok(val)
    }

    fn align_to_byte(&mut self) {
        let discard = self.nbits & 7;
        self.bitbuf >>= discard;
        self.nbits -= discard;
    }

    fn read_aligned_u16(&mut self) -> Result<u16, String> {
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }
}

struct HuffmanTable {
    entries: Vec<u16>,
    empty: bool,
}

impl HuffmanTable {
    const BITS: u32 = 15;
    const SIZE: usize = 1 << Self::BITS;

    fn build(lengths: &[u8]) -> Result<Self, String> {
        let mut bl_count = [0i32; (Self::BITS as usize) + 1];
        let mut any = false;
        for &len in lengths {
            if len as u32 > Self::BITS {
                return Err("Huffman code length exceeds 15 bits".into());
            }
            if len > 0 {
                bl_count[len as usize] += 1;
                any = true;
            }
        }
        if !any {
            return Ok(Self {
                entries: Vec::new(),
                empty: true,
            });
        }

        let mut left = 1i32;
        for &cnt in &bl_count[1..] {
            left = (left << 1) - cnt;
            if left < 0 {
                return Err("oversubscribed Huffman tree".into());
            }
        }

        let mut next_code = [0u32; (Self::BITS as usize) + 1];
        let mut code = 0u32;
        for bits in 1..=(Self::BITS as usize) {
            code = (code + bl_count[bits - 1] as u32) << 1;
            next_code[bits] = code;
        }

        let mut entries = vec![0u16; Self::SIZE];
        for (sym, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let l = len as u32;
            let c = next_code[len as usize];
            next_code[len as usize] += 1;

            let rev = c.reverse_bits() >> (32 - l);
            let packed = ((l as u16) << 9) | (sym as u16);
            let step = 1usize << l;
            let mut idx = rev as usize;
            while idx < Self::SIZE {
                entries[idx] = packed;
                idx += step;
            }
        }

        Ok(Self {
            entries,
            empty: false,
        })
    }

    #[inline]
    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        if self.empty {
            return Err("symbol decoded from empty Huffman table".into());
        }
        if reader.nbits < Self::BITS {
            reader.refill();
        }
        let idx = (reader.bitbuf & ((Self::SIZE as u64) - 1)) as usize;
        let packed = self.entries[idx];
        let len = (packed >> 9) as u32;
        if len == 0 || len > reader.nbits {
            return Err("invalid Huffman code in deflate stream".into());
        }
        reader.bitbuf >>= len;
        reader.nbits -= len;
        Ok(packed & 0x1FF)
    }
}

fn inflate_raw(src: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    let mut reader = BitReader::new(src);
    let mut out = Vec::with_capacity(expected_len);

    let mut fixed_tables: Option<(HuffmanTable, HuffmanTable)> = None;

    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;

        match btype {
            0 => {
                reader.align_to_byte();
                let len = reader.read_aligned_u16()?;
                let nlen = reader.read_aligned_u16()?;
                if len ^ nlen != 0xFFFF {
                    return Err("corrupt uncompressed deflate block length".into());
                }
                let count = len as usize;
                if out.len() + count > expected_len {
                    return Err("deflate output exceeds declared size".into());
                }
                for _ in 0..count {
                    out.push(reader.read_bits(8)? as u8);
                }
            }
            1 | 2 => {
                let dynamic_tables;
                let (lit_table, dist_table) = if btype == 1 {
                    if fixed_tables.is_none() {
                        let mut lit = [0u8; 288];
                        lit[0..=143].fill(8);
                        lit[144..=255].fill(9);
                        lit[256..=279].fill(7);
                        lit[280..=287].fill(8);
                        let dist = [5u8; 32];
                        fixed_tables =
                            Some((HuffmanTable::build(&lit)?, HuffmanTable::build(&dist)?));
                    }
                    fixed_tables.as_ref().unwrap()
                } else {
                    let hlit = (reader.read_bits(5)? as usize) + 257;
                    let hdist = (reader.read_bits(5)? as usize) + 1;
                    let hclen = (reader.read_bits(4)? as usize) + 4;
                    if hlit > 286 || hdist > 30 {
                        return Err("invalid dynamic Huffman symbol count".into());
                    }

                    let mut cl_lens = [0u8; 19];
                    for &slot in &CL_ORDER[..hclen] {
                        cl_lens[slot] = reader.read_bits(3)? as u8;
                    }
                    let cl_table = HuffmanTable::build(&cl_lens)?;

                    let total = hlit + hdist;
                    let mut lens = vec![0u8; total];
                    let mut i = 0;
                    while i < total {
                        let sym = cl_table.decode(&mut reader)?;
                        match sym {
                            0..=15 => {
                                lens[i] = sym as u8;
                                i += 1;
                            }
                            16 => {
                                if i == 0 {
                                    return Err(
                                        "invalid repeat code at start of Huffman table".into()
                                    );
                                }
                                let prev = lens[i - 1];
                                let rep = (reader.read_bits(2)? as usize) + 3;
                                if i + rep > total {
                                    return Err("Huffman repeat count overflow".into());
                                }
                                lens[i..i + rep].fill(prev);
                                i += rep;
                            }
                            17 => {
                                let rep = (reader.read_bits(3)? as usize) + 3;
                                if i + rep > total {
                                    return Err("Huffman zero repeat overflow".into());
                                }
                                i += rep;
                            }
                            18 => {
                                let rep = (reader.read_bits(7)? as usize) + 11;
                                if i + rep > total {
                                    return Err("Huffman long zero repeat overflow".into());
                                }
                                i += rep;
                            }
                            _ => return Err("invalid code-length symbol".into()),
                        }
                    }
                    if lens[256] == 0 {
                        return Err("dynamic Huffman block missing end-of-block symbol".into());
                    }
                    dynamic_tables = (
                        HuffmanTable::build(&lens[..hlit])?,
                        HuffmanTable::build(&lens[hlit..])?,
                    );
                    &dynamic_tables
                };

                loop {
                    let sym = lit_table.decode(&mut reader)?;
                    if sym < 256 {
                        if out.len() >= expected_len {
                            return Err("deflate literal exceeds declared size".into());
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else if sym <= 285 {
                        let l_idx = (sym - 257) as usize;
                        let copy_len = (LEN_BASE[l_idx] as usize)
                            + (reader.read_bits(LEN_EXTRA[l_idx] as u32)? as usize);
                        let d_sym = dist_table.decode(&mut reader)? as usize;
                        if d_sym >= 30 {
                            return Err("invalid deflate distance symbol".into());
                        }
                        let dist = (DIST_BASE[d_sym] as usize)
                            + (reader.read_bits(DIST_EXTRA[d_sym] as u32)? as usize);
                        if dist == 0 || dist > out.len() {
                            return Err("deflate distance points before output start".into());
                        }
                        if out.len() + copy_len > expected_len {
                            return Err("deflate match exceeds declared size".into());
                        }
                        let start = out.len() - dist;
                        if dist >= copy_len {
                            out.extend_from_within(start..start + copy_len);
                        } else {
                            for offset in 0..copy_len {
                                let b = out[start + offset];
                                out.push(b);
                            }
                        }
                    } else {
                        return Err("reserved deflate length symbol".into());
                    }
                }
            }
            _ => return Err("invalid deflate block type".into()),
        }

        if bfinal == 1 {
            break;
        }
    }

    Ok(out)
}

/// Write bytes exclusively to a brand-new path (`create_new(true)`) and flush to disk.
pub fn write_new_file_synced(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    f.write_all(bytes).and_then(|()| f.sync_all()).map_err(|e| {
        let _ = fs::remove_file(path);
        format!("cannot write {}: {e}", path.display())
    })
}

/// Check whether an ACK payload matches `expected_version` (pure version, allowing optional
/// single trailing newline).
pub fn ack_matches_version(bytes: &[u8], expected_version: &str) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let normalized = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    !expected_version.is_empty() && normalized == expected_version
}

#[cfg(windows)]
pub mod win32 {
    use super::{HELPER_DIR_PREFIX, expected_pe_machine, inspect_pe_file};
    use std::{
        ffi::{OsStr, OsString, c_void},
        fs::{self, OpenOptions},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            io::AsRawHandle,
        },
        path::{Path, PathBuf},
        ptr, thread,
        time::Duration,
    };

    pub type Handle = *mut c_void;
    type Bool = i32;

    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const FALSE: Bool = 0;

    pub const SYNCHRONIZE: u32 = 0x0010_0000;
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    pub const WAIT_OBJECT_0: u32 = 0x0000_0000;
    pub const WAIT_TIMEOUT: u32 = 0x0000_0102;
    pub const ERROR_INVALID_PARAMETER: u32 = 87;

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: i32 = 1;
    const SDDL_REVISION_1: u32 = 1;
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;

    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_DISABLE_MD2_MD4: u32 = 0x2000;

    const X509_ASN_ENCODING: u32 = 0x0000_0001;
    const CERT_X500_NAME_STR: u32 = 3;
    const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const WINTRUST_ACTION_GENERIC_VERIFY_V2: Guid = Guid {
        data1: 0x00AA_C56B,
        data2: 0xCD44,
        data3: 0x11D0,
        data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        security_descriptor: *mut c_void,
        inherit_handle: Bool,
    }

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WinTrustFileInfo {
        cb_struct: u32,
        file_path: *const u16,
        file_handle: Handle,
        known_subject: *mut Guid,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union WinTrustChoice {
        file: *mut WinTrustFileInfo,
    }

    #[repr(C)]
    struct WinTrustData {
        cb_struct: u32,
        policy_callback_data: *mut c_void,
        sip_client_data: *mut c_void,
        ui_choice: u32,
        revocation_checks: u32,
        union_choice: u32,
        choice: WinTrustChoice,
        state_action: u32,
        state_data: Handle,
        url_reference: *mut u16,
        prov_flags: u32,
        ui_context: u32,
        signature_settings: *mut c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptAlgorithmIdentifier {
        obj_id: *mut u8,
        parameters: CryptBlob,
    }

    #[repr(C)]
    struct CertInfo {
        version: u32,
        serial_number: CryptBlob,
        signature_algorithm: CryptAlgorithmIdentifier,
        issuer: CryptBlob,
        not_before: FileTime,
        not_after: FileTime,
        subject: CryptBlob,
    }

    #[repr(C)]
    struct CertContext {
        cert_encoding_type: u32,
        cert_encoded: *mut u8,
        cert_encoded_len: u32,
        cert_info: *mut CertInfo,
        cert_store: *mut c_void,
    }

    #[repr(C)]
    struct CryptProviderCert {
        cb_struct: u32,
        cert: *const CertContext,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetCurrentProcessId() -> u32;
        fn OpenProcess(desired_access: u32, inherit_handle: Bool, process_id: u32) -> Handle;
        fn GetProcessTimes(
            process: Handle,
            creation_time: *mut FileTime,
            exit_time: *mut FileTime,
            kernel_time: *mut FileTime,
            user_time: *mut FileTime,
        ) -> Bool;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn CloseHandle(object: Handle) -> Bool;
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
        fn GetLastError() -> u32;
        fn CreateDirectoryW(
            path: *const u16,
            security_attributes: *const SecurityAttributes,
        ) -> Bool;
        fn GetFileAttributesW(file_name: *const u16) -> u32;
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> Bool;
        fn CopyFileW(existing: *const u16, new: *const u16, fail_if_exists: Bool) -> Bool;
        fn GetFullPathNameW(
            file_name: *const u16,
            buffer_length: u32,
            buffer: *mut u16,
            file_part: *mut *mut u16,
        ) -> u32;
        fn GetTempPathW(buffer_length: u32, buffer: *mut u16) -> u32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: Handle,
            desired_access: u32,
            token_handle: *mut Handle,
        ) -> Bool;
        fn GetTokenInformation(
            token_handle: Handle,
            token_information_class: i32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> Bool;
        fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> Bool;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_sd: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> Bool;
    }

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut c_void,
            buffer: *mut u8,
            buffer_len: u32,
            flags: u32,
        ) -> i32;
    }

    #[link(name = "wintrust")]
    unsafe extern "system" {
        fn WinVerifyTrust(hwnd: Handle, action_id: *mut Guid, data: *mut c_void) -> i32;
        fn WTHelperProvDataFromStateData(state_data: Handle) -> *mut c_void;
        fn WTHelperGetProvSignerFromChain(
            prov_data: *mut c_void,
            idx_signer: u32,
            counter_signer: Bool,
            idx_counter_signer: u32,
        ) -> *mut c_void;
        fn WTHelperGetProvCertFromChain(
            signer: *mut c_void,
            idx_cert: u32,
        ) -> *mut CryptProviderCert;
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CertCompareCertificateName(
            cert_encoding_type: u32,
            cert_name1: *const CryptBlob,
            cert_name2: *const CryptBlob,
        ) -> Bool;
        fn CertNameToStrW(
            cert_encoding_type: u32,
            name: *const CryptBlob,
            str_type: u32,
            psz: *mut u16,
            csz: u32,
        ) -> u32;
    }

    pub struct OwnedHandle(Handle);

    impl OwnedHandle {
        pub fn as_raw(&self) -> Handle {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: OwnedHandle exclusively owns a valid Win32 kernel handle.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalAllocGuard(*mut c_void);

    impl Drop for LocalAllocGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Buffer was allocated by Win32 via LocalAlloc.
                unsafe {
                    let _ = LocalFree(self.0);
                }
            }
        }
    }

    pub fn wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn random_hex() -> Result<String, String> {
        let mut bytes = [0u8; 16];
        // SAFETY: Valid stack buffer passed to BCryptGenRandom with system RNG flag.
        let status = unsafe {
            BCryptGenRandom(
                ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status < 0 {
            return Err(format!("BCryptGenRandom failed: 0x{status:08X}"));
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(32);
        for b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
        Ok(out)
    }

    /// Resolve a path to a clean absolute Windows path without `\\?\` verbatim prefixes.
    pub fn normalize_windows_path(path: &Path) -> Result<PathBuf, String> {
        let wide = wide_null(path.as_os_str());
        // SAFETY: Querying required UTF-16 buffer length with null output buffer.
        let needed =
            unsafe { GetFullPathNameW(wide.as_ptr(), 0, ptr::null_mut(), ptr::null_mut()) };
        if needed == 0 {
            // SAFETY: Reading thread-local Win32 error immediately after failure.
            let err = unsafe { GetLastError() };
            return Err(format!("GetFullPathNameW failed ({err})"));
        }
        let mut buf = vec![0u16; needed as usize + 1];
        // SAFETY: Output buffer has `needed + 1` u16 elements.
        let len = unsafe {
            GetFullPathNameW(
                wide.as_ptr(),
                buf.len() as u32,
                buf.as_mut_ptr(),
                ptr::null_mut(),
            )
        };
        if len == 0 || (len as usize) >= buf.len() {
            // SAFETY: Reading thread-local Win32 error immediately after failure.
            let err = unsafe { GetLastError() };
            return Err(format!("GetFullPathNameW expansion failed ({err})"));
        }
        let os = OsString::from_wide(&buf[..len as usize]);
        let text = os.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{stripped}")));
        }
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(stripped));
        }
        Ok(PathBuf::from(os))
    }

    pub fn system_root_dir() -> Result<PathBuf, String> {
        let root = std::env::var_os("SystemRoot")
            .ok_or_else(|| "SystemRoot environment variable is missing".to_string())?;
        let path = normalize_windows_path(Path::new(&root))?;
        if !path.is_dir() {
            return Err("SystemRoot does not point to a valid directory".into());
        }
        Ok(path)
    }

    pub fn base_temp_dir() -> Result<PathBuf, String> {
        let mut buf = vec![0u16; 32_768];
        // SAFETY: Passing valid writable UTF-16 buffer to GetTempPathW.
        let len = unsafe { GetTempPathW(buf.len() as u32, buf.as_mut_ptr()) };
        if len == 0 || (len as usize) >= buf.len() {
            return normalize_windows_path(&std::env::temp_dir());
        }
        let raw = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
        normalize_windows_path(&raw)
    }

    fn current_user_sid_string() -> Result<String, String> {
        let mut raw_token: Handle = ptr::null_mut();
        // SAFETY: Querying read-only token of current process.
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) };
        if ok == FALSE {
            // SAFETY: Reading thread-local Win32 error.
            let err = unsafe { GetLastError() };
            return Err(format!("OpenProcessToken failed ({err})"));
        }
        let token = OwnedHandle(raw_token);

        let mut needed = 0u32;
        // SAFETY: Sizing query for TokenUser returns buffer length in `needed`.
        unsafe {
            let _ = GetTokenInformation(
                token.as_raw(),
                TOKEN_USER_CLASS,
                ptr::null_mut(),
                0,
                &mut needed,
            );
        }
        if needed == 0 {
            return Err("GetTokenInformation returned zero size for TokenUser".into());
        }

        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        // SAFETY: 8-byte aligned buffer has at least `needed` bytes for TOKEN_USER + SID.
        let ok = unsafe {
            GetTokenInformation(
                token.as_raw(),
                TOKEN_USER_CLASS,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        };
        if ok == FALSE {
            // SAFETY: Reading thread-local Win32 error.
            let err = unsafe { GetLastError() };
            return Err(format!("GetTokenInformation(TokenUser) failed ({err})"));
        }

        // SAFETY: Buffer starts with a valid populated TOKEN_USER struct.
        let sid = unsafe { (*buffer.as_ptr().cast::<TokenUser>()).user.sid };
        let mut wide_sid: *mut u16 = ptr::null_mut();
        // SAFETY: `sid` points into `buffer` which remains alive across this call.
        let ok = unsafe { ConvertSidToStringSidW(sid, &mut wide_sid) };
        if ok == FALSE || wide_sid.is_null() {
            // SAFETY: Reading thread-local Win32 error.
            let err = unsafe { GetLastError() };
            return Err(format!("ConvertSidToStringSidW failed ({err})"));
        }
        let _guard = LocalAllocGuard(wide_sid.cast());

        let mut len = 0usize;
        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string.
        unsafe {
            while *wide_sid.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(wide_sid, len);
            String::from_utf16(slice).map_err(|e| format!("invalid UTF-16 SID: {e}"))
        }
    }

    pub fn is_reparse_point(path: &Path) -> Result<bool, String> {
        let wide = wide_null(path.as_os_str());
        // SAFETY: `wide` is NUL-terminated UTF-16.
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            // SAFETY: Reading thread-local Win32 error.
            let err = unsafe { GetLastError() };
            return Err(format!(
                "GetFileAttributesW failed for {} ({err})",
                path.display()
            ));
        }
        Ok((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    }

    /// Create a brand-new directory inside `parent` with a protected DACL granting full control
    /// exclusively to `SYSTEM` and the current user SID (blocking inherited permissive ACEs).
    pub fn create_private_dir_in(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
        let abs_parent = normalize_windows_path(parent)?;
        if !abs_parent.is_dir() || is_reparse_point(&abs_parent)? {
            return Err(format!(
                "refusing to use untrusted parent directory {}",
                abs_parent.display()
            ));
        }

        let user_sid = current_user_sid_string()?;
        if !user_sid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("unexpected characters in user SID".into());
        }
        let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user_sid})");
        let sddl_wide = wide_null(OsStr::new(&sddl));

        let mut sd_ptr: *mut c_void = ptr::null_mut();
        // SAFETY: Passing valid NUL-terminated SDDL string to build a self-relative security descriptor.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd_ptr,
                ptr::null_mut(),
            )
        };
        if ok == FALSE || sd_ptr.is_null() {
            // SAFETY: Reading thread-local Win32 error.
            let err = unsafe { GetLastError() };
            return Err(format!(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW failed ({err})"
            ));
        }
        let _sd_guard = LocalAllocGuard(sd_ptr);

        let sa = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            security_descriptor: sd_ptr,
            inherit_handle: FALSE,
        };

        for _ in 0..8 {
            let candidate = abs_parent.join(format!("{prefix}{}", random_hex()?));
            let wide = wide_null(candidate.as_os_str());
            // SAFETY: `wide` is NUL-terminated UTF-16 and `sa` points to valid security descriptor.
            let created = unsafe { CreateDirectoryW(wide.as_ptr(), &sa) };
            if created != FALSE {
                if is_reparse_point(&candidate).unwrap_or(true) {
                    let _ = fs::remove_dir_all(&candidate);
                    return Err("created private directory resolved to a reparse point".into());
                }
                return Ok(candidate);
            }
        }
        // SAFETY: Reading thread-local Win32 error after final attempt.
        let err = unsafe { GetLastError() };
        Err(format!(
            "cannot create private directory in {} ({err})",
            abs_parent.display()
        ))
    }

    pub fn create_private_temp_dir(prefix: &str) -> Result<PathBuf, String> {
        let base = base_temp_dir()?;
        create_private_dir_in(&base, prefix)
    }

    /// Best-effort cleanup of unlocked `pinpaste-helper-*` directories left by earlier runs.
    pub fn sweep_stale_helper_dirs() {
        let Ok(base) = base_temp_dir() else {
            return;
        };
        let Ok(entries) = fs::read_dir(base) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else {
                continue;
            };
            if s.starts_with(HELPER_DIR_PREFIX)
                && entry
                    .file_type()
                    .is_ok_and(|t| t.is_dir() && !t.is_symlink())
            {
                if !is_reparse_point(&entry.path()).unwrap_or(true) {
                    let _ = fs::remove_file(entry.path().join("pinpaste-update-helper.exe"));
                    let _ = fs::remove_file(entry.path().join("init.ack"));
                    let _ = fs::remove_dir(entry.path());
                }
            }
        }
    }

    pub fn current_pid_and_ctime() -> Result<(u32, u64), String> {
        // SAFETY: GetCurrentProcessId and GetCurrentProcess have no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        // SAFETY: Pseudo-handle for current process is always valid.
        let ctime = process_creation_time(unsafe { GetCurrentProcess() })?;
        Ok((pid, ctime))
    }

    pub fn process_creation_time(process: Handle) -> Result<u64, String> {
        let mut creation = FileTime { low: 0, high: 0 };
        let mut exit = FileTime { low: 0, high: 0 };
        let mut kernel = FileTime { low: 0, high: 0 };
        let mut user = FileTime { low: 0, high: 0 };
        // SAFETY: Valid process handle and four stack FILETIME pointers.
        let ok =
            unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
        if ok == FALSE {
            // SAFETY: Reading thread-local Win32 error.
            let err = unsafe { GetLastError() };
            return Err(format!("GetProcessTimes failed ({err})"));
        }
        Ok(((creation.high as u64) << 32) | (creation.low as u64))
    }

    pub enum ParentHandleState {
        Alive(OwnedHandle),
        AlreadyExited,
    }

    pub fn open_parent_process(
        pid: u32,
        expected_ctime: Option<u64>,
        require_alive: bool,
    ) -> Result<ParentHandleState, String> {
        if pid == 0 {
            return Err("invalid parent PID 0".into());
        }
        // SAFETY: Opening process handle with SYNCHRONIZE and limited query rights.
        let raw =
            unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
        if raw.is_null() {
            // SAFETY: Reading thread-local Win32 error.
            let err = unsafe { GetLastError() };
            if !require_alive && err == ERROR_INVALID_PARAMETER {
                return Ok(ParentHandleState::AlreadyExited);
            }
            return Err(format!("OpenProcess({pid}) failed ({err})"));
        }
        let handle = OwnedHandle(raw);
        if let Some(expected) = expected_ctime {
            let actual = process_creation_time(handle.as_raw())?;
            if actual != expected {
                if !require_alive {
                    return Ok(ParentHandleState::AlreadyExited);
                }
                return Err("parent process PID was recycled before handshake".into());
            }
        }
        Ok(ParentHandleState::Alive(handle))
    }

    pub fn wait_for_process_exit(handle: &OwnedHandle, timeout_ms: u32) -> Result<(), String> {
        // SAFETY: Waiting on a valid open SYNCHRONIZE process handle.
        let code = unsafe { WaitForSingleObject(handle.as_raw(), timeout_ms) };
        match code {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err("timed out waiting for original process to exit".into()),
            other => {
                // SAFETY: Reading thread-local Win32 error.
                let err = unsafe { GetLastError() };
                Err(format!(
                    "WaitForSingleObject failed (status=0x{other:X}, err={err})"
                ))
            }
        }
    }

    pub fn move_file_replace_retry(src: &Path, dst: &Path, attempts: usize) -> Result<(), String> {
        let src_w = wide_null(src.as_os_str());
        let dst_w = wide_null(dst.as_os_str());
        let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
        let mut last_err = 0u32;
        for i in 0..attempts.max(1) {
            // SAFETY: Both paths are valid NUL-terminated UTF-16 buffers.
            if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), flags) } != FALSE {
                return Ok(());
            }
            // SAFETY: Reading thread-local Win32 error.
            last_err = unsafe { GetLastError() };
            if i + 1 < attempts {
                thread::sleep(Duration::from_millis(100));
            }
        }
        Err(format!(
            "MoveFileExW({} -> {}) failed ({last_err})",
            src.display(),
            dst.display()
        ))
    }

    pub fn copy_file_retry(src: &Path, dst: &Path, attempts: usize) -> Result<(), String> {
        let src_w = wide_null(src.as_os_str());
        let dst_w = wide_null(dst.as_os_str());
        let mut last_err = 0u32;
        for i in 0..attempts.max(1) {
            // SAFETY: Both paths are valid NUL-terminated UTF-16 buffers.
            if unsafe { CopyFileW(src_w.as_ptr(), dst_w.as_ptr(), FALSE) } != FALSE {
                return Ok(());
            }
            // SAFETY: Reading thread-local Win32 error.
            last_err = unsafe { GetLastError() };
            if i + 1 < attempts {
                thread::sleep(Duration::from_millis(100));
            }
        }
        Err(format!(
            "CopyFileW({} -> {}) failed ({last_err})",
            src.display(),
            dst.display()
        ))
    }

    /// DER-encoded X.509 `Subject` `CERT_NAME_BLOB` extracted directly from a verified
    /// `WinVerifyTrust` chain.
    #[derive(Clone, Debug)]
    pub struct PublisherIdentity {
        subject_der: Vec<u8>,
    }

    impl PublisherIdentity {
        pub fn matches(&self, other: &Self) -> bool {
            if self.subject_der.is_empty() || other.subject_der.is_empty() {
                return false;
            }
            let blob1 = CryptBlob {
                cb_data: self.subject_der.len() as u32,
                pb_data: self.subject_der.as_ptr().cast_mut(),
            };
            let blob2 = CryptBlob {
                cb_data: other.subject_der.len() as u32,
                pb_data: other.subject_der.as_ptr().cast_mut(),
            };
            // SAFETY: Both CryptBlob structs wrap live byte slices for read-only ASN.1 comparison.
            unsafe { CertCompareCertificateName(X509_ASN_ENCODING, &blob1, &blob2) != FALSE }
        }
    }

    struct WinTrustCloseGuard {
        action: Guid,
        data: WinTrustData,
    }

    impl Drop for WinTrustCloseGuard {
        fn drop(&mut self) {
            self.data.state_action = WTD_STATEACTION_CLOSE;
            // SAFETY: Closing WinVerifyTrust state allocated during WTD_STATEACTION_VERIFY.
            unsafe {
                let _ = WinVerifyTrust(
                    INVALID_HANDLE_VALUE,
                    &mut self.action,
                    (&mut self.data as *mut WinTrustData).cast(),
                );
            }
        }
    }

    /// Inspect a PE executable's Authenticode signature using an open read-locked file handle.
    ///
    /// Returns:
    /// - `Ok(Some(publisher))` if the binary carries a trusted, valid Authenticode signature.
    /// - `Ok(None)` ONLY if the binary is a valid PE executable for the target CPU with no
    ///   embedded certificate table and `WinVerifyTrust` confirms `TRUST_E_NOSIGNATURE`.
    /// - `Err(...)` if the PE is invalid/wrong-arch, or carries an invalid, tampered, revoked,
    ///   expired, or untrusted signature.
    pub fn query_authenticode_publisher(
        path: &Path,
        allow_delete_share: bool,
        installer: bool,
    ) -> Result<Option<PublisherIdentity>, String> {
        let abs = normalize_windows_path(path)?;
        if is_reparse_point(&abs)? {
            return Err(format!("refusing symlink executable {}", abs.display()));
        }
        let share = if allow_delete_share {
            FILE_SHARE_READ | FILE_SHARE_DELETE
        } else {
            FILE_SHARE_READ
        };
        let file = OpenOptions::new()
            .read(true)
            .share_mode(share)
            .open(&abs)
            .map_err(|e| format!("cannot open {} for signature check: {e}", abs.display()))?;

        // Inno's bootstrap executable can be x86 even for a native 64-bit payload.
        let pe = inspect_pe_file(&file, 0)?;
        if pe.machine != expected_pe_machine() && !(installer && pe.machine == 0x014c) {
            return Err("unexpected PE architecture".into());
        }
        let wide_path = wide_null(abs.as_os_str());

        let mut file_info = WinTrustFileInfo {
            cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
            file_path: wide_path.as_ptr(),
            file_handle: file.as_raw_handle() as Handle,
            known_subject: ptr::null_mut(),
        };

        let mut guard = WinTrustCloseGuard {
            action: WINTRUST_ACTION_GENERIC_VERIFY_V2,
            data: WinTrustData {
                cb_struct: std::mem::size_of::<WinTrustData>() as u32,
                policy_callback_data: ptr::null_mut(),
                sip_client_data: ptr::null_mut(),
                ui_choice: WTD_UI_NONE,
                revocation_checks: WTD_REVOKE_NONE,
                union_choice: WTD_CHOICE_FILE,
                choice: WinTrustChoice {
                    file: &mut file_info,
                },
                state_action: WTD_STATEACTION_VERIFY,
                state_data: ptr::null_mut(),
                url_reference: ptr::null_mut(),
                prov_flags: WTD_DISABLE_MD2_MD4,
                ui_context: 0,
                signature_settings: ptr::null_mut(),
            },
        };

        // SAFETY: `file_info` and `wide_path` outlive the `WinVerifyTrust` call and close guard.
        let status = unsafe {
            WinVerifyTrust(
                INVALID_HANDLE_VALUE,
                &mut guard.action,
                (&mut guard.data as *mut WinTrustData).cast(),
            )
        };

        if status != 0 {
            if status == TRUST_E_NOSIGNATURE && !pe.has_certificate_table {
                return Ok(None);
            }
            return Err(format!(
                "Authenticode verification failed for {} (0x{:08X})",
                abs.display(),
                status as u32
            ));
        }

        // SAFETY: `WinVerifyTrust` succeeded with `WTD_STATEACTION_VERIFY`, populating `state_data`.
        let subject_der = unsafe {
            let prov_data = WTHelperProvDataFromStateData(guard.data.state_data);
            if prov_data.is_null() {
                return Err("missing WinTrust provider state data".into());
            }
            let signer = WTHelperGetProvSignerFromChain(prov_data, 0, FALSE, 0);
            if signer.is_null() {
                return Err("missing primary Authenticode signer".into());
            }
            let prov_cert = WTHelperGetProvCertFromChain(signer, 0);
            if prov_cert.is_null() || (*prov_cert).cert.is_null() {
                return Err("missing leaf Authenticode signer certificate".into());
            }
            let cert_info = (*(*prov_cert).cert).cert_info;
            if cert_info.is_null() {
                return Err("missing Authenticode certificate info".into());
            }
            let subject = (*cert_info).subject;
            if subject.cb_data == 0 || subject.pb_data.is_null() {
                return Err("Authenticode signer certificate has empty subject".into());
            }
            // CertNameToStrW returns character count including trailing NUL (1 == empty string).
            let formatted_len = CertNameToStrW(
                X509_ASN_ENCODING,
                &subject,
                CERT_X500_NAME_STR,
                ptr::null_mut(),
                0,
            );
            if formatted_len <= 1 {
                return Err("Authenticode signer subject DN formatted empty".into());
            }
            std::slice::from_raw_parts(subject.pb_data, subject.cb_data as usize).to_vec()
        };

        Ok(Some(PublisherIdentity { subject_der }))
    }

    /// Enforce Authenticode publisher consistency between `live_exe` and `candidate_exe`:
    /// - Signed `live_exe` MUST have a trusted signature, and `candidate_exe` MUST also be
    ///   validly signed by the exact same X.509 Subject DN (no downgrade to unsigned, untrusted,
    ///   or another publisher).
    /// - Unsigned `live_exe` (no PE certificate table) rejects corrupt/untrusted candidate
    ///   signatures, while allowing unsigned or validly trusted candidates.
    pub fn verify_publisher_consistency(
        live_exe: &Path,
        candidate_exe: &Path,
    ) -> Result<(), String> {
        verify_publisher(live_exe, candidate_exe, false)
    }

    pub fn verify_publisher(
        live_exe: &Path,
        candidate_exe: &Path,
        installer: bool,
    ) -> Result<(), String> {
        let live_pub = query_authenticode_publisher(live_exe, true, false)?;
        let cand_pub = query_authenticode_publisher(candidate_exe, false, installer)?;

        match (live_pub, cand_pub) {
            (Some(live), Some(cand)) => {
                if !live.matches(&cand) {
                    return Err(
                        "update package publisher does not match installed publisher".into(),
                    );
                }
                Ok(())
            }
            (Some(_), None) => {
                Err("refusing to downgrade signed installation to unsigned package".into())
            }
            (None, Some(_)) | (None, None) => Ok(()),
        }
    }
}
