//! Streaming binary delta patch application (`PPDLTA01` block-reuse format).
//!
//! Reconstructs an exact target release archive from a previously verified
//! local base archive using bounded memory, bounded operation count, and atomic
//! file persistence. Zero external compression or diff crates are required.

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};

const MAGIC: &[u8; 8] = b"PPDLTA01";
const HEADER_LEN: u64 = 88;
const MIN_PATCH_LEN: u64 = HEADER_LEN + 1;
const MAX_ARCHIVE_SIZE: u64 = 256 * 1024 * 1024;
const MAX_PATCH_SIZE: u64 = MAX_ARCHIVE_SIZE;
const MAX_OPS: u64 = 1_048_576;
const IO_BUF_LEN: usize = 64 * 1024;

const OP_END: u8 = 0x00;
const OP_COPY: u8 = 0x01;
const OP_LITERAL: u8 = 0x02;

struct Header {
    base_size: u64,
    target_size: u64,
    base_sha256: [u8; 32],
    target_sha256: [u8; 32],
}

fn ensure_not_symlink(path: &Path, label: &str) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("cannot inspect {label} metadata"))?;
    ensure!(
        !meta.file_type().is_symlink(),
        "{label} must not be a symlink"
    );
    Ok(())
}

fn parse_header(reader: &mut impl Read) -> Result<Header> {
    let mut raw = [0u8; HEADER_LEN as usize];
    reader
        .read_exact(&mut raw)
        .context("truncated delta header")?;
    ensure!(&raw[0..8] == MAGIC, "invalid delta magic");

    let base_size = u64::from_le_bytes(raw[8..16].try_into().unwrap());
    let target_size = u64::from_le_bytes(raw[16..24].try_into().unwrap());
    ensure!(
        (1..=MAX_ARCHIVE_SIZE).contains(&base_size),
        "delta base size out of bounds"
    );
    ensure!(
        (1..=MAX_ARCHIVE_SIZE).contains(&target_size),
        "delta target size out of bounds"
    );

    let base_sha256: [u8; 32] = raw[24..56].try_into().unwrap();
    let target_sha256: [u8; 32] = raw[56..88].try_into().unwrap();

    Ok(Header {
        base_size,
        target_size,
        base_sha256,
        target_sha256,
    })
}

fn verify_base_sha256(
    file: &mut File,
    expected_size: u64,
    expected_sha256: &[u8; 32],
    buf: &mut [u8],
) -> Result<()> {
    file.seek(SeekFrom::Start(0))
        .context("cannot rewind base archive")?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    loop {
        let n = file.read(buf).context("cannot read base archive")?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .context("base archive size overflow")?;
        ensure!(
            total <= expected_size,
            "base archive exceeded expected size while hashing"
        );
        hasher.update(&buf[..n]);
    }
    ensure!(total == expected_size, "base archive size mismatch");
    ensure!(
        hasher.finalize().as_slice() == expected_sha256,
        "base archive SHA-256 mismatch"
    );
    Ok(())
}

/// Apply a verified `PPDLTA01` binary delta `patch` to `base` and atomically
/// write the reconstructed archive to `output`.
pub(super) fn apply(base: &Path, patch: &Path, output: &Path, expected_size: u64) -> Result<()> {
    ensure!(
        (1..=MAX_ARCHIVE_SIZE).contains(&expected_size),
        "invalid expected target size"
    );

    ensure_not_symlink(base, "base archive")?;
    ensure_not_symlink(patch, "delta patch")?;

    if let Ok(out_meta) = std::fs::symlink_metadata(output) {
        ensure!(
            !out_meta.file_type().is_symlink(),
            "output path must not be a symlink"
        );
        ensure!(out_meta.is_file(), "output path must be a regular file");
        let out_canon = std::fs::canonicalize(output).context("cannot resolve output path")?;
        let base_canon = std::fs::canonicalize(base).context("cannot resolve base path")?;
        let patch_canon = std::fs::canonicalize(patch).context("cannot resolve patch path")?;
        ensure!(
            out_canon != base_canon && out_canon != patch_canon,
            "output path must not alias base or patch"
        );
    }

    let mut base_file = File::open(base).context("cannot open base archive")?;
    let base_meta = base_file
        .metadata()
        .context("cannot read base archive metadata")?;
    ensure!(base_meta.is_file(), "base archive must be a regular file");
    let actual_base_size = base_meta.len();
    ensure!(
        (1..=MAX_ARCHIVE_SIZE).contains(&actual_base_size),
        "base archive size out of bounds"
    );

    let patch_file = File::open(patch).context("cannot open delta patch")?;
    let patch_meta = patch_file
        .metadata()
        .context("cannot read delta patch metadata")?;
    ensure!(patch_meta.is_file(), "delta patch must be a regular file");
    let patch_size = patch_meta.len();
    ensure!(
        (MIN_PATCH_LEN..=MAX_PATCH_SIZE).contains(&patch_size),
        "delta patch size out of bounds"
    );

    let mut patch_reader = BufReader::new(patch_file.take(MAX_PATCH_SIZE + 1));
    let header = parse_header(&mut patch_reader)?;
    ensure!(
        header.target_size == expected_size,
        "delta target size ({}) does not match expected size ({expected_size})",
        header.target_size
    );
    ensure!(
        header.base_size == actual_base_size,
        "delta base size ({}) does not match local base size ({actual_base_size})",
        header.base_size
    );

    let mut buf = vec![0u8; IO_BUF_LEN];
    verify_base_sha256(
        &mut base_file,
        header.base_size,
        &header.base_sha256,
        &mut buf,
    )?;

    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staged =
        tempfile::NamedTempFile::new_in(parent).context("cannot create staged output file")?;

    let mut out_hasher = Sha256::new();
    let mut written = 0u64;
    let mut ops = 0u64;

    {
        let mut writer = BufWriter::new(&mut staged);
        loop {
            let mut op = [0u8; 1];
            patch_reader
                .read_exact(&mut op)
                .context("unexpected EOF before delta END marker")?;

            match op[0] {
                OP_END => {
                    let mut trailing = [0u8; 1];
                    ensure!(
                        patch_reader
                            .read(&mut trailing)
                            .context("cannot verify delta EOF")?
                            == 0,
                        "unexpected trailing bytes after delta END marker"
                    );
                    break;
                }
                OP_COPY => {
                    ops += 1;
                    ensure!(ops <= MAX_OPS, "delta operation count exceeds limit");

                    let mut args = [0u8; 12];
                    patch_reader
                        .read_exact(&mut args)
                        .context("truncated COPY instruction")?;
                    let offset = u64::from_le_bytes(args[0..8].try_into().unwrap());
                    let len = u64::from(u32::from_le_bytes(args[8..12].try_into().unwrap()));
                    ensure!(len > 0, "zero-length COPY instruction");

                    let copy_end = offset
                        .checked_add(len)
                        .context("COPY range offset overflow")?;
                    ensure!(
                        copy_end <= header.base_size,
                        "COPY range exceeds base archive bounds"
                    );

                    let next_written = written
                        .checked_add(len)
                        .context("delta output size overflow")?;
                    ensure!(
                        next_written <= expected_size,
                        "delta output exceeds expected size"
                    );

                    base_file
                        .seek(SeekFrom::Start(offset))
                        .context("cannot seek base archive")?;
                    let mut remaining = len;
                    while remaining > 0 {
                        let chunk = buf.len().min(remaining as usize);
                        base_file
                            .read_exact(&mut buf[..chunk])
                            .context("cannot read COPY range from base archive")?;
                        out_hasher.update(&buf[..chunk]);
                        writer
                            .write_all(&buf[..chunk])
                            .context("cannot write COPY range")?;
                        remaining -= chunk as u64;
                    }
                    written = next_written;
                }
                OP_LITERAL => {
                    ops += 1;
                    ensure!(ops <= MAX_OPS, "delta operation count exceeds limit");

                    let mut len_raw = [0u8; 4];
                    patch_reader
                        .read_exact(&mut len_raw)
                        .context("truncated LITERAL instruction")?;
                    let len = u64::from(u32::from_le_bytes(len_raw));
                    ensure!(len > 0, "zero-length LITERAL instruction");

                    let next_written = written
                        .checked_add(len)
                        .context("delta output size overflow")?;
                    ensure!(
                        next_written <= expected_size,
                        "delta output exceeds expected size"
                    );

                    let mut remaining = len;
                    while remaining > 0 {
                        let chunk = buf.len().min(remaining as usize);
                        patch_reader
                            .read_exact(&mut buf[..chunk])
                            .context("truncated LITERAL payload")?;
                        out_hasher.update(&buf[..chunk]);
                        writer
                            .write_all(&buf[..chunk])
                            .context("cannot write LITERAL payload")?;
                        remaining -= chunk as u64;
                    }
                    written = next_written;
                }
                other => bail!("unknown delta opcode 0x{other:02x}"),
            }
        }
        writer
            .flush()
            .context("cannot flush reconstructed output")?;
    }

    ensure!(
        written == expected_size,
        "reconstructed size ({written}) shorter than expected ({expected_size})"
    );
    ensure!(
        out_hasher.finalize().as_slice() == header.target_sha256,
        "reconstructed archive SHA-256 mismatch"
    );

    staged
        .as_file()
        .sync_all()
        .context("cannot sync reconstructed archive")?;
    staged
        .persist(output)
        .map_err(|e| e.error)
        .context("cannot persist reconstructed archive")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sha256_bytes(data: &[u8]) -> [u8; 32] {
        let mut digest = [0u8; 32];
        digest.copy_from_slice(Sha256::digest(data).as_slice());
        digest
    }

    fn emit_copy(out: &mut Vec<u8>, mut offset: u64, mut len: usize) {
        while len > 0 {
            let chunk = len.min(u32::MAX as usize);
            out.push(OP_COPY);
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&(chunk as u32).to_le_bytes());
            offset += chunk as u64;
            len -= chunk;
        }
    }

    fn emit_literal(out: &mut Vec<u8>, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let chunk = bytes.len().min(u32::MAX as usize);
            out.push(OP_LITERAL);
            out.extend_from_slice(&(chunk as u32).to_le_bytes());
            out.extend_from_slice(&bytes[..chunk]);
            bytes = &bytes[chunk..];
        }
    }

    /// Reference `PPDLTA01` encoder mirroring `packaging/delta/generate-deltas.py`.
    fn encode_patch(base: &[u8], target: &[u8]) -> Vec<u8> {
        const WINDOW: usize = 16;
        const STRIDE: usize = 9;
        const STEP: usize = 8;
        const MIN_COPY: usize = 24;

        let mut out = Vec::with_capacity(HEADER_LEN as usize + 64);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(base.len() as u64).to_le_bytes());
        out.extend_from_slice(&(target.len() as u64).to_le_bytes());
        out.extend_from_slice(&sha256_bytes(base));
        out.extend_from_slice(&sha256_bytes(target));

        if base.len() < WINDOW || target.len() < WINDOW {
            emit_literal(&mut out, target);
            out.push(OP_END);
            return out;
        }

        let mut table: HashMap<&[u8], usize> = HashMap::new();
        let mut pos = 0;
        while pos + WINDOW <= base.len() {
            table.entry(&base[pos..pos + WINDOW]).or_insert(pos);
            pos += STRIDE;
        }

        let mut lit_start = 0usize;
        let mut i = 0usize;
        let mut last_shift = 0isize;

        while i + WINDOW <= target.len() {
            let mut candidate = None;
            let hinted = i as isize + last_shift;
            if hinted >= 0 {
                let h = hinted as usize;
                if h + WINDOW <= base.len() && target[i..i + WINDOW] == base[h..h + WINDOW] {
                    candidate = Some(h);
                }
            }
            if candidate.is_none() {
                candidate = table.get(&target[i..i + WINDOW]).copied();
            }

            if let Some(mpos) = candidate {
                let mut back = 0usize;
                let max_back = (i - lit_start).min(mpos);
                while back < max_back && target[i - 1 - back] == base[mpos - 1 - back] {
                    back += 1;
                }
                let mut fwd = WINDOW;
                let max_fwd = (target.len() - i).min(base.len() - mpos);
                while fwd < max_fwd && target[i + fwd] == base[mpos + fwd] {
                    fwd += 1;
                }
                let total = back + fwd;
                if total >= MIN_COPY {
                    let match_target_start = i - back;
                    let match_base_start = mpos - back;
                    if match_target_start > lit_start {
                        emit_literal(&mut out, &target[lit_start..match_target_start]);
                    }
                    emit_copy(&mut out, match_base_start as u64, total);
                    last_shift = match_base_start as isize - match_target_start as isize;
                    i += fwd;
                    lit_start = i;
                    continue;
                }
            }
            i += STEP;
        }

        if target.len() > lit_start {
            emit_literal(&mut out, &target[lit_start..]);
        }
        out.push(OP_END);
        out
    }

    fn deterministic_archive(seed: u64, len: usize) -> Vec<u8> {
        let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.push((state & 0xff) as u8);
        }
        out
    }

    #[test]
    fn replay_large_multi_chunk_insert_delete_and_chained_updates() {
        let dir = tempfile::tempdir().unwrap();
        // > 384 KiB so both COPY and LITERAL span multiple 64 KiB streaming buffers.
        let v1 = deterministic_archive(1, 420 * 1024);

        let mut v2 = Vec::new();
        v2.extend_from_slice(&v1[0..95_000]);
        v2.extend_from_slice(&deterministic_archive(99, 72 * 1024)); // multi-chunk literal insertion
        v2.extend_from_slice(&v1[95_500..310_000]);
        for idx in (180_000..260_000).step_by(4096) {
            v2[idx..idx + 4].copy_from_slice(b"1001");
        }
        v2.extend_from_slice(&v1[320_000..]);

        let mut v3 = v2.clone();
        v3.splice(
            10_000..10_032,
            b"PinPaste-1.0.2-release-marker-data".iter().copied(),
        );
        v3.extend_from_slice(&v1[0..40_000]); // duplicated block reuse from earlier span

        let p1 = dir.path().join("v1.bin");
        let p2 = dir.path().join("v2.bin");
        let p3 = dir.path().join("v3.bin");
        let d12 = dir.path().join("v2.from-1.0.0.delta");
        let d23 = dir.path().join("v3.from-1.0.1.delta");
        std::fs::write(&p1, &v1).unwrap();

        let patch12 = encode_patch(&v1, &v2);
        assert!(patch12.len() < v2.len() / 2);
        std::fs::write(&d12, &patch12).unwrap();

        apply(&p1, &d12, &p2, v2.len() as u64).unwrap();
        assert_eq!(std::fs::read(&p2).unwrap(), v2);

        // Chained update: use the reconstructed & verified v2 archive as base for v3.
        let patch23 = encode_patch(&v2, &v3);
        assert!(patch23.len() < v3.len() / 10);
        std::fs::write(&d23, &patch23).unwrap();

        apply(&p2, &d23, &p3, v3.len() as u64).unwrap();
        assert_eq!(std::fs::read(&p3).unwrap(), v3);
    }

    #[test]
    fn replay_supports_replacing_precreated_temp_output_file() {
        let dir = tempfile::tempdir().unwrap();
        let base = b"PinPaste-base-archive-payload-with-shared-block-0123456789abcdef";
        let target = b"PinPaste-next-archive-payload-with-shared-block-0123456789abcdef!";
        let base_path = dir.path().join("base.zip");
        let patch_path = dir.path().join("next.delta");
        let precreated = tempfile::NamedTempFile::new_in(dir.path()).unwrap();

        std::fs::write(&base_path, base).unwrap();
        std::fs::write(&patch_path, encode_patch(base, target)).unwrap();

        apply(
            &base_path,
            &patch_path,
            precreated.path(),
            target.len() as u64,
        )
        .unwrap();
        assert_eq!(std::fs::read(precreated.path()).unwrap(), target);
    }

    #[test]
    fn reject_corrupt_truncated_tampered_and_out_of_bounds_patches() {
        let dir = tempfile::tempdir().unwrap();
        let base = deterministic_archive(7, 4096);
        let mut target = base.clone();
        target[100..116].copy_from_slice(b"updated-segment!");
        target.extend_from_slice(b"-extra-tail-bytes");

        let base_path = dir.path().join("base.pkg");
        std::fs::write(&base_path, &base).unwrap();
        let valid_patch = encode_patch(&base, &target);

        let assert_rejected = |name: &str, patch_bytes: &[u8], exp_size: u64| {
            let patch_path = dir.path().join(format!("{name}.delta"));
            let out_path = dir.path().join(format!("{name}.out"));
            std::fs::write(&patch_path, patch_bytes).unwrap();
            assert!(
                apply(&base_path, &patch_path, &out_path, exp_size).is_err(),
                "case '{name}' unexpectedly succeeded"
            );
            assert!(
                !out_path.exists(),
                "failed apply must not leave partial output for '{name}'"
            );
        };

        // 1. Empty, truncated header, bad magic
        assert_rejected("empty", b"", target.len() as u64);
        assert_rejected("short-hdr", &valid_patch[..40], target.len() as u64);
        let mut bad_magic = valid_patch.clone();
        bad_magic[7] = b'2';
        assert_rejected("bad-magic", &bad_magic, target.len() as u64);

        // 2. Missing END / truncated body / trailing garbage
        assert_rejected(
            "missing-end",
            &valid_patch[..valid_patch.len() - 1],
            target.len() as u64,
        );
        assert_rejected(
            "truncated-mid-stream",
            &valid_patch[..HEADER_LEN as usize + 5],
            target.len() as u64,
        );
        let mut trailing = valid_patch.clone();
        trailing.push(0x00);
        assert_rejected("trailing-byte", &trailing, target.len() as u64);

        // 3. Expected size mismatches & zero/oversized bounds
        assert_rejected("wrong-expected-plus", &valid_patch, target.len() as u64 + 1);
        assert_rejected(
            "wrong-expected-minus",
            &valid_patch,
            target.len() as u64 - 1,
        );
        assert_rejected("zero-expected", &valid_patch, 0);
        assert_rejected("oversized-expected", &valid_patch, MAX_ARCHIVE_SIZE + 1);

        // 4. Bit-flip anywhere in header hashes or instruction stream
        let mut corrupt_base_hash = valid_patch.clone();
        corrupt_base_hash[30] ^= 0x01;
        assert_rejected("corrupt-base-hash", &corrupt_base_hash, target.len() as u64);

        let mut corrupt_target_hash = valid_patch.clone();
        corrupt_target_hash[60] ^= 0x80;
        assert_rejected(
            "corrupt-target-hash",
            &corrupt_target_hash,
            target.len() as u64,
        );

        let mut corrupt_payload = valid_patch.clone();
        let mid = HEADER_LEN as usize + (valid_patch.len() - HEADER_LEN as usize) / 2;
        corrupt_payload[mid] ^= 0xff;
        assert_rejected("corrupt-payload", &corrupt_payload, target.len() as u64);

        // 5. Crafted adversarial instructions: unknown op, zero-len ops, OOB copy, overflow, short write
        let make_custom = |target_len: u64, body: &[u8]| -> Vec<u8> {
            let mut p = Vec::new();
            p.extend_from_slice(MAGIC);
            p.extend_from_slice(&(base.len() as u64).to_le_bytes());
            p.extend_from_slice(&target_len.to_le_bytes());
            p.extend_from_slice(&sha256_bytes(&base));
            p.extend_from_slice(&sha256_bytes(&target));
            p.extend_from_slice(body);
            p
        };

        assert_rejected("unknown-opcode", &make_custom(16, &[0x7f, OP_END]), 16);

        let mut zero_copy = vec![OP_COPY];
        zero_copy.extend_from_slice(&0u64.to_le_bytes());
        zero_copy.extend_from_slice(&0u32.to_le_bytes());
        zero_copy.push(OP_END);
        assert_rejected("zero-len-copy", &make_custom(16, &zero_copy), 16);

        let mut zero_lit = vec![OP_LITERAL];
        zero_lit.extend_from_slice(&0u32.to_le_bytes());
        zero_lit.push(OP_END);
        assert_rejected("zero-len-lit", &make_custom(16, &zero_lit), 16);

        let mut oob_copy = vec![OP_COPY];
        oob_copy.extend_from_slice(&(base.len() as u64 - 4).to_le_bytes());
        oob_copy.extend_from_slice(&8u32.to_le_bytes());
        oob_copy.push(OP_END);
        assert_rejected("oob-copy", &make_custom(8, &oob_copy), 8);

        let mut overflow_copy = vec![OP_COPY];
        overflow_copy.extend_from_slice(&u64::MAX.to_le_bytes());
        overflow_copy.extend_from_slice(&8u32.to_le_bytes());
        overflow_copy.push(OP_END);
        assert_rejected("u64-overflow-copy", &make_custom(8, &overflow_copy), 8);

        let mut exceed_target = vec![OP_COPY];
        exceed_target.extend_from_slice(&0u64.to_le_bytes());
        exceed_target.extend_from_slice(&32u32.to_le_bytes());
        exceed_target.push(OP_END);
        assert_rejected("exceed-expected-size", &make_custom(16, &exceed_target), 16);

        let mut short_write = vec![OP_COPY];
        short_write.extend_from_slice(&0u64.to_le_bytes());
        short_write.extend_from_slice(&8u32.to_le_bytes());
        short_write.push(OP_END);
        assert_rejected("short-output", &make_custom(16, &short_write), 16);

        // 6. Excessive operation count (> MAX_OPS) DoS guard
        let many_ops = (MAX_OPS as usize) + 1;
        let mut spam_body = Vec::with_capacity(many_ops * 13 + 1);
        for _ in 0..many_ops {
            spam_body.push(OP_COPY);
            spam_body.extend_from_slice(&0u64.to_le_bytes());
            spam_body.extend_from_slice(&1u32.to_le_bytes());
        }
        spam_body.push(OP_END);
        assert_rejected(
            "excessive-ops",
            &make_custom(many_ops as u64, &spam_body),
            many_ops as u64,
        );
    }

    #[test]
    fn reject_corrupted_base_and_aliased_paths() {
        let dir = tempfile::tempdir().unwrap();
        let base = b"original-verified-base-archive-content-0123456789";
        let target = b"updated-verified-target-archive-content-0123456789";

        let base_path = dir.path().join("base.tar.gz");
        let patch_path = dir.path().join("target.tar.gz.from-1.0.0.delta");
        let out_path = dir.path().join("target.tar.gz");

        std::fs::write(&base_path, base).unwrap();
        std::fs::write(&patch_path, encode_patch(base, target)).unwrap();

        // Output must never overwrite base or patch in place.
        assert!(apply(&base_path, &patch_path, &base_path, target.len() as u64).is_err());
        assert!(apply(&base_path, &patch_path, &patch_path, target.len() as u64).is_err());
        assert_eq!(std::fs::read(&base_path).unwrap(), base);

        // Flip a single byte in the retained base archive -> rejected by base SHA-256 check.
        let mut tampered_base = base.to_vec();
        tampered_base[0] ^= 0x01;
        std::fs::write(&base_path, &tampered_base).unwrap();
        assert!(apply(&base_path, &patch_path, &out_path, target.len() as u64).is_err());
        assert!(!out_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn reject_symlink_inputs_and_outputs() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let base = b"base-archive-for-symlink-check-0123456789abcdef";
        let target = b"next-archive-for-symlink-check-0123456789abcdef";

        let base_path = dir.path().join("base.bin");
        let patch_path = dir.path().join("patch.delta");
        let victim = dir.path().join("victim.bin");
        std::fs::write(&base_path, base).unwrap();
        std::fs::write(&patch_path, encode_patch(base, target)).unwrap();
        std::fs::write(&victim, b"keep").unwrap();

        let base_link = dir.path().join("base-link.bin");
        let patch_link = dir.path().join("patch-link.delta");
        let out_link = dir.path().join("out-link.bin");
        symlink(&base_path, &base_link).unwrap();
        symlink(&patch_path, &patch_link).unwrap();
        symlink(&victim, &out_link).unwrap();

        let ok_out = dir.path().join("ok.bin");
        assert!(apply(&base_link, &patch_path, &ok_out, target.len() as u64).is_err());
        assert!(apply(&base_path, &patch_link, &ok_out, target.len() as u64).is_err());
        assert!(apply(&base_path, &patch_path, &out_link, target.len() as u64).is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    }

    #[test]
    fn cross_verify_python_release_generator_with_rust_apply() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let script = repo_root.join("packaging/delta/generate-deltas.py");
        let python = if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            "python3"
        } else {
            "python"
        };

        let dir = tempfile::tempdir().unwrap();
        let base_dir = dir.path().join("v1.0.0");
        let rel_dir = dir.path().join("v1.0.1");
        std::fs::create_dir_all(&base_dir).unwrap();
        std::fs::create_dir_all(&rel_dir).unwrap();

        let shared = deterministic_archive(2026, 96 * 1024);
        let base_bytes = [shared.as_slice(), b"-win-portable-1.0.0"].concat();
        let mut target_bytes = shared.clone();
        target_bytes.splice(
            24_000..24_032,
            b"PinPaste-1.0.1-cross-lang-delta!".iter().copied(),
        );
        target_bytes.extend_from_slice(b"-win-portable-1.0.1");

        let base_name = "PinPaste-1.0.0-windows-x64-portable.zip";
        let target_name = "PinPaste-1.0.1-windows-x64-portable.zip";
        let mac_base = "PinPaste-1.0.0-macos-arm64.app.zip";
        let mac_target = "PinPaste-1.0.1-macos-arm64.app.zip";

        std::fs::write(base_dir.join(base_name), &base_bytes).unwrap();
        std::fs::write(base_dir.join(mac_base), &base_bytes).unwrap();
        std::fs::write(rel_dir.join(target_name), &target_bytes).unwrap();
        std::fs::write(rel_dir.join(mac_target), &target_bytes).unwrap();

        let write_manifest = |folder: &Path, ver: &str, items: &[(&str, &[u8])]| {
            let artifacts: Vec<serde_json::Value> = items
                .iter()
                .map(|(name, data)| {
                    serde_json::json!({
                        "filename": name,
                        "size_bytes": data.len(),
                        "sha256": hex::encode(Sha256::digest(data)),
                    })
                })
                .collect();
            let doc = serde_json::json!({
                "name": "PinPaste",
                "version": ver,
                "artifacts": artifacts,
            });
            std::fs::write(
                folder.join("build-manifest.json"),
                serde_json::to_vec_pretty(&doc).unwrap(),
            )
            .unwrap();
        };

        write_manifest(
            &base_dir,
            "1.0.0",
            &[(base_name, &base_bytes), (mac_base, &base_bytes)],
        );
        write_manifest(
            &rel_dir,
            "1.0.1",
            &[(target_name, &target_bytes), (mac_target, &target_bytes)],
        );

        let out = std::process::Command::new(python)
            .arg(&script)
            .args(["--release-dir"])
            .arg(&rel_dir)
            .args(["--base-dir"])
            .arg(&base_dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "generate-deltas.py failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        // macOS .app.zip must be skipped; Windows portable .zip must emit a valid delta.
        assert!(
            !rel_dir
                .join(format!("{mac_target}.from-1.0.0.delta"))
                .exists()
        );
        let delta_name = format!("{target_name}.from-1.0.0.delta");
        let delta_path = rel_dir.join(&delta_name);
        assert!(delta_path.is_file());

        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(rel_dir.join("build-manifest.json")).unwrap())
                .unwrap();
        let deltas = manifest["deltas"].as_array().unwrap();
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0]["filename"], delta_name);
        assert_eq!(deltas[0]["target"], target_name);
        assert_eq!(
            deltas[0]["base_sha256"],
            hex::encode(Sha256::digest(&base_bytes))
        );

        let reconstructed = dir.path().join("reconstructed.zip");
        apply(
            &base_dir.join(base_name),
            &delta_path,
            &reconstructed,
            target_bytes.len() as u64,
        )
        .unwrap();
        assert_eq!(std::fs::read(&reconstructed).unwrap(), target_bytes);
    }
}
