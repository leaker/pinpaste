#!/usr/bin/env python3
"""Generate and replay-verify signed-manifest binary delta packages (PPDLTA01).

Produces `{target}.from-{base_version}.delta` files for direct-update channels,
filters out ineffective deltas, verifies every emitted delta by full streaming
replay against the base archive, and records the optional `deltas` array in
`build-manifest.json` prior to offline Ed25519 signing.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import re
import struct
import sys
import tempfile
from typing import BinaryIO

MAGIC = b"PPDLTA01"
HEADER_STRUCT = struct.Struct("<8sQQ32s32s")
HEADER_LEN = HEADER_STRUCT.size  # 88 bytes
COPY_ARGS_STRUCT = struct.Struct("<QI")
LITERAL_ARGS_STRUCT = struct.Struct("<I")

OP_END = 0x00
OP_COPY = 0x01
OP_LITERAL = 0x02

MAX_ARCHIVE_SIZE = 256 * 1024 * 1024  # 256 MiB, aligned with updates.rs MAX_SIZE
MAX_PATCH_SIZE = MAX_ARCHIVE_SIZE
MAX_OPS = 1_048_576
IO_BUF_LEN = 64 * 1024
UINT32_MAX = 0xFFFF_FFFF

DEFAULT_MAX_RATIO = 0.90

PURE_SEMVER_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
HEX_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")

# Direct auto-update channels for Windows and Linux (10 items total: 5 formats x 2 architectures),
# matching Channel::filename in updates.rs.
# Note: macOS .dmg (manual-install image) and .app.zip (Sparkle BinaryDelta via
# packaging/macos/make-delta.py) are intentionally skipped.
UPDATER_ARTIFACT_PATTERNS: tuple[tuple[re.Pattern[str], str], ...] = (
    (
        re.compile(r"^PinPaste-(?P<ver>[^/\\]+)-windows-(?P<cpu>x64|arm64)-setup\.exe$"),
        "PinPaste-{ver}-windows-{cpu}-setup.exe",
    ),
    (
        re.compile(r"^PinPaste-(?P<ver>[^/\\]+)-windows-(?P<cpu>x64|arm64)-portable\.zip$"),
        "PinPaste-{ver}-windows-{cpu}-portable.zip",
    ),
    (
        re.compile(r"^PinPaste-(?P<ver>[^/\\]+)-linux-(?P<cpu>x64|arm64)\.AppImage$"),
        "PinPaste-{ver}-linux-{cpu}.AppImage",
    ),
    (
        re.compile(r"^pinpaste-(?P<ver>[^/\\]+)-linux-(?P<cpu>x64|arm64)\.tar\.gz$"),
        "pinpaste-{ver}-linux-{cpu}.tar.gz",
    ),
    (
        re.compile(r"^pinpaste_(?P<ver>[^/\\]+)_(?P<cpu>amd64|arm64)\.deb$"),
        "pinpaste_{ver}_{cpu}.deb",
    ),
)


class DeltaError(ValueError):
    """Raised when delta encoding, replay verification, or manifest validation fails."""


def parse_pure_semver(version: str) -> tuple[int, int, int]:
    match = PURE_SEMVER_RE.match(version)
    if not match:
        raise DeltaError(
            f"expected pure stable SemVer 'MAJOR.MINOR.PATCH' (without 'v' prefix), got: {version!r}"
        )
    return int(match.group(1)), int(match.group(2)), int(match.group(3))


def validate_sha256_hex(digest: str, label: str = "sha256") -> str:
    lowered = digest.lower()
    if not HEX_SHA256_RE.match(lowered):
        raise DeltaError(f"invalid {label} digest: {digest!r}")
    return lowered


def sha256_file(path: pathlib.Path) -> tuple[str, int]:
    if path.is_symlink():
        raise DeltaError(f"refusing symlink artifact: {path}")
    if not path.is_file():
        raise DeltaError(f"missing regular file: {path}")
    hasher = hashlib.sha256()
    total = 0
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(IO_BUF_LEN)
            if not chunk:
                break
            total += len(chunk)
            if total > MAX_ARCHIVE_SIZE:
                raise DeltaError(f"file exceeds {MAX_ARCHIVE_SIZE} bytes limit: {path}")
            hasher.update(chunk)
    if total <= 0:
        raise DeltaError(f"empty file is invalid: {path}")
    return hasher.hexdigest(), total


def map_target_to_base_filename(
    target_filename: str, target_version: str, base_version: str
) -> str | None:
    for pattern, template in UPDATER_ARTIFACT_PATTERNS:
        match = pattern.match(target_filename)
        if match and match.group("ver") == target_version:
            return template.format(ver=base_version, cpu=match.group("cpu"))
    return None


def extract_updater_version(filename: str) -> str | None:
    for pattern, _template in UPDATER_ARTIFACT_PATTERNS:
        match = pattern.match(filename)
        if match:
            ver = match.group("ver")
            if PURE_SEMVER_RE.match(ver):
                return ver
    return None


def _select_coprime_sampling(base_len: int) -> tuple[int, int]:
    """Choose coprime (base_stride, target_step) to bound index RAM and CPU time."""
    if base_len <= 32 * 1024 * 1024:
        return 9, 8
    if base_len <= 128 * 1024 * 1024:
        return 33, 16
    return 65, 32


def _emit_copy(buf: bytearray, offset: int, length: int) -> int:
    ops = 0
    while length > 0:
        chunk = min(length, UINT32_MAX)
        buf.append(OP_COPY)
        buf.extend(COPY_ARGS_STRUCT.pack(offset, chunk))
        offset += chunk
        length -= chunk
        ops += 1
    return ops


def _emit_literal(buf: bytearray, view: memoryview) -> int:
    ops = 0
    pos = 0
    total = len(view)
    while pos < total:
        chunk = min(total - pos, UINT32_MAX)
        buf.append(OP_LITERAL)
        buf.extend(LITERAL_ARGS_STRUCT.pack(chunk))
        buf.extend(view[pos : pos + chunk])
        pos += chunk
        ops += 1
    return ops


def encode_patch_bytes(base: bytes, target: bytes) -> bytes:
    """Encode a `PPDLTA01` binary delta transforming `base` into `target`."""
    n1 = len(base)
    n2 = len(target)
    if not (1 <= n1 <= MAX_ARCHIVE_SIZE):
        raise DeltaError(f"base archive size out of bounds: {n1}")
    if not (1 <= n2 <= MAX_ARCHIVE_SIZE):
        raise DeltaError(f"target archive size out of bounds: {n2}")

    base_digest = hashlib.sha256(base).digest()
    target_digest = hashlib.sha256(target).digest()

    out = bytearray(
        HEADER_STRUCT.pack(MAGIC, n1, n2, base_digest, target_digest)
    )

    window = 16
    min_copy = 24
    mv_base = memoryview(base)
    mv_target = memoryview(target)

    if n1 < window or n2 < window:
        _emit_literal(out, mv_target)
        out.append(OP_END)
        return bytes(out)

    stride, step = _select_coprime_sampling(n1)
    table: dict[bytes, int] = {}
    for pos in range(0, n1 - window + 1, stride):
        table.setdefault(base[pos : pos + window], pos)

    ops = 0
    lit_start = 0
    i = 0
    last_shift = 0
    limit = n2 - window

    while i <= limit:
        # keep enough op headroom for final literal if approaching MAX_OPS
        if ops + 2 >= MAX_OPS:
            break

        mpos: int | None = None
        cand = i + last_shift
        if 0 <= cand <= n1 - window and mv_target[i : i + window] == mv_base[cand : cand + window]:
            mpos = cand
        if mpos is None:
            mpos = table.get(target[i : i + window])

        if mpos is not None:
            back = 0
            max_back = min(i - lit_start, mpos)
            while back < max_back and target[i - 1 - back] == base[mpos - 1 - back]:
                back += 1

            fwd = window
            max_fwd = min(n2 - i, n1 - mpos)
            while (
                fwd + 4096 <= max_fwd
                and mv_target[i + fwd : i + fwd + 4096] == mv_base[mpos + fwd : mpos + fwd + 4096]
            ):
                fwd += 4096
            while (
                fwd + 64 <= max_fwd
                and mv_target[i + fwd : i + fwd + 64] == mv_base[mpos + fwd : mpos + fwd + 64]
            ):
                fwd += 64
            while fwd < max_fwd and target[i + fwd] == base[mpos + fwd]:
                fwd += 1

            total = back + fwd
            if total >= min_copy:
                match_target_start = i - back
                match_base_start = mpos - back
                if match_target_start > lit_start:
                    ops += _emit_literal(out, mv_target[lit_start:match_target_start])
                ops += _emit_copy(out, match_base_start, total)
                last_shift = match_base_start - match_target_start
                i += fwd
                lit_start = i
                continue

        i += step

    if n2 > lit_start:
        ops += _emit_literal(out, mv_target[lit_start:])
    if ops > MAX_OPS:
        raise DeltaError(f"encoded delta exceeded MAX_OPS ({ops} > {MAX_OPS})")

    out.append(OP_END)
    return bytes(out)


def _read_exact(stream: BinaryIO, count: int, err_msg: str) -> bytes:
    data = stream.read(count)
    if len(data) != count:
        raise DeltaError(err_msg)
    return data


def apply_patch_stream(
    base_path: pathlib.Path,
    patch_stream: BinaryIO,
    expected_size: int,
    expected_sha256: str | None = None,
    output_path: pathlib.Path | None = None,
) -> str:
    """Streaming `PPDLTA01` verifier/applier mirroring Rust `updates::delta::apply`."""
    if not (1 <= expected_size <= MAX_ARCHIVE_SIZE):
        raise DeltaError(f"invalid expected target size: {expected_size}")
    if base_path.is_symlink() or not base_path.is_file():
        raise DeltaError(f"base archive must be a regular file: {base_path}")
    if output_path is not None and output_path.exists():
        if output_path.is_symlink() or not output_path.is_file():
            raise DeltaError(f"output path must be a regular file: {output_path}")
        if output_path.resolve() == base_path.resolve():
            raise DeltaError("output path must not alias base archive")

    raw_hdr = _read_exact(patch_stream, HEADER_LEN, "truncated delta header")
    magic, base_size, target_size, base_sha256, target_sha256 = HEADER_STRUCT.unpack(raw_hdr)
    if magic != MAGIC:
        raise DeltaError("invalid delta magic")
    if not (1 <= base_size <= MAX_ARCHIVE_SIZE):
        raise DeltaError("delta base size out of bounds")
    if not (1 <= target_size <= MAX_ARCHIVE_SIZE):
        raise DeltaError("delta target size out of bounds")
    if target_size != expected_size:
        raise DeltaError(
            f"delta target size ({target_size}) does not match expected size ({expected_size})"
        )
    if expected_sha256 is not None:
        if target_sha256.hex() != validate_sha256_hex(expected_sha256, "expected_sha256"):
            raise DeltaError("delta header target SHA-256 does not match expected digest")

    with base_path.open("rb") as base_fh:
        actual_base_size = os.fstat(base_fh.fileno()).st_size
        if actual_base_size != base_size:
            raise DeltaError(
                f"delta base size ({base_size}) does not match local base size ({actual_base_size})"
            )
        base_hasher = hashlib.sha256()
        read_base = 0
        while True:
            chunk = base_fh.read(IO_BUF_LEN)
            if not chunk:
                break
            read_base += len(chunk)
            if read_base > base_size:
                raise DeltaError("base archive exceeded expected size")
            base_hasher.update(chunk)
        if read_base != base_size or base_hasher.digest() != base_sha256:
            raise DeltaError("base archive SHA-256 mismatch")

        out_hasher = hashlib.sha256()
        written = 0
        ops = 0
        patch_bytes_read = HEADER_LEN

        staged_fh = None
        staged_tmp_path: pathlib.Path | None = None
        try:
            if output_path is not None:
                output_path.parent.mkdir(parents=True, exist_ok=True)
                staged_fh = tempfile.NamedTemporaryFile(
                    mode="wb", dir=output_path.parent, prefix=".delta-out-", delete=False
                )
                staged_tmp_path = pathlib.Path(staged_fh.name)

            while True:
                op_raw = _read_exact(
                    patch_stream, 1, "unexpected EOF before delta END marker"
                )
                patch_bytes_read += 1
                if patch_bytes_read > MAX_PATCH_SIZE:
                    raise DeltaError("delta patch size exceeds limit")
                op = op_raw[0]

                if op == OP_END:
                    if patch_stream.read(1):
                        raise DeltaError("unexpected trailing bytes after delta END marker")
                    break

                if op == OP_COPY:
                    ops += 1
                    if ops > MAX_OPS:
                        raise DeltaError("delta operation count exceeds limit")
                    args = _read_exact(patch_stream, 12, "truncated COPY instruction")
                    patch_bytes_read += 12
                    if patch_bytes_read > MAX_PATCH_SIZE:
                        raise DeltaError("delta patch size exceeds limit")
                    offset, length = COPY_ARGS_STRUCT.unpack(args)
                    if length <= 0:
                        raise DeltaError("zero-length COPY instruction")
                    if offset + length > base_size:
                        raise DeltaError("COPY range exceeds base archive bounds")
                    if written + length > expected_size:
                        raise DeltaError("delta output exceeds expected size")

                    base_fh.seek(offset)
                    remaining = length
                    while remaining > 0:
                        step_len = min(IO_BUF_LEN, remaining)
                        data = _read_exact(
                            base_fh, step_len, "cannot read COPY range from base archive"
                        )
                        out_hasher.update(data)
                        if staged_fh is not None:
                            staged_fh.write(data)
                        remaining -= step_len
                    written += length

                elif op == OP_LITERAL:
                    ops += 1
                    if ops > MAX_OPS:
                        raise DeltaError("delta operation count exceeds limit")
                    raw_len = _read_exact(patch_stream, 4, "truncated LITERAL instruction")
                    patch_bytes_read += 4
                    (length,) = LITERAL_ARGS_STRUCT.unpack(raw_len)
                    if length <= 0:
                        raise DeltaError("zero-length LITERAL instruction")
                    patch_bytes_read += length
                    if patch_bytes_read > MAX_PATCH_SIZE:
                        raise DeltaError("delta patch size exceeds limit")
                    if written + length > expected_size:
                        raise DeltaError("delta output exceeds expected size")

                    remaining = length
                    while remaining > 0:
                        step_len = min(IO_BUF_LEN, remaining)
                        data = _read_exact(
                            patch_stream, step_len, "truncated LITERAL payload"
                        )
                        out_hasher.update(data)
                        if staged_fh is not None:
                            staged_fh.write(data)
                        remaining -= step_len
                    written += length

                else:
                    raise DeltaError(f"unknown delta opcode 0x{op:02x}")

            if written != expected_size:
                raise DeltaError(
                    f"reconstructed size ({written}) shorter than expected ({expected_size})"
                )
            if out_hasher.digest() != target_sha256:
                raise DeltaError("reconstructed archive SHA-256 mismatch")

            if staged_fh is not None and staged_tmp_path is not None and output_path is not None:
                staged_fh.flush()
                os.fsync(staged_fh.fileno())
                staged_fh.close()
                staged_fh = None
                os.replace(staged_tmp_path, output_path)
                staged_tmp_path = None
        finally:
            if staged_fh is not None:
                staged_fh.close()
            if staged_tmp_path is not None and staged_tmp_path.exists():
                staged_tmp_path.unlink(missing_ok=True)

    return out_hasher.hexdigest()


def apply_patch_file(
    base_path: pathlib.Path,
    patch_path: pathlib.Path,
    expected_size: int,
    expected_sha256: str | None = None,
    output_path: pathlib.Path | None = None,
) -> str:
    if patch_path.is_symlink() or not patch_path.is_file():
        raise DeltaError(f"delta patch must be a regular file: {patch_path}")
    patch_size = patch_path.stat().st_size
    if not (HEADER_LEN + 1 <= patch_size <= MAX_PATCH_SIZE):
        raise DeltaError(f"delta patch size out of bounds: {patch_size}")
    if output_path is not None and output_path.exists():
        if output_path.resolve() == patch_path.resolve():
            raise DeltaError("output path must not alias delta patch")
    with patch_path.open("rb") as fh:
        return apply_patch_stream(
            base_path=base_path,
            patch_stream=fh,
            expected_size=expected_size,
            expected_sha256=expected_sha256,
            output_path=output_path,
        )


def atomic_write_bytes(dest: pathlib.Path, payload: bytes) -> None:
    if dest.exists() and dest.is_symlink():
        raise DeltaError(f"refusing to overwrite symlink: {dest}")
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp_path: pathlib.Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="wb", dir=dest.parent, prefix=f".{dest.name}.", delete=False
        ) as fh:
            tmp_path = pathlib.Path(fh.name)
            fh.write(payload)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_path, dest)
        tmp_path = None
    finally:
        if tmp_path is not None and tmp_path.exists():
            tmp_path.unlink(missing_ok=True)


def is_effective_delta(delta_size: int, target_size: int, max_ratio: float) -> bool:
    if not (0.0 < max_ratio < 1.0):
        raise DeltaError(f"max_ratio must be strictly between 0.0 and 1.0, got: {max_ratio}")
    if delta_size <= 0 or target_size <= 0:
        return False
    if delta_size >= target_size:
        return False
    return delta_size <= int(target_size * max_ratio)


def _load_checksums_file(path: pathlib.Path) -> dict[str, str]:
    mapping: dict[str, str] = {}
    if not path.is_file():
        return mapping
    if path.is_symlink():
        raise DeltaError(f"refusing symlink checksums file: {path}")
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) < 2:
            raise DeltaError(f"malformed checksum line in {path}: {raw_line!r}")
        digest = validate_sha256_hex(parts[0], f"checksum in {path}")
        name = parts[-1].lstrip("*")
        mapping[name] = digest
    return mapping


def _resolve_base_release(
    base_dir: pathlib.Path, explicit_version: str | None
) -> tuple[str, dict[str, tuple[pathlib.Path, str, int]]]:
    """Load and verify a previous release directory, returning (version, {filename: (path, sha256, size)})."""
    if not base_dir.is_dir() or base_dir.is_symlink():
        raise DeltaError(f"base directory does not exist or is a symlink: {base_dir}")

    base_manifest_path = base_dir / "build-manifest.json"
    verified_files: dict[str, tuple[pathlib.Path, str, int]] = {}

    if base_manifest_path.exists():
        if base_manifest_path.is_symlink():
            raise DeltaError(f"refusing symlink manifest: {base_manifest_path}")
        data = json.loads(base_manifest_path.read_text(encoding="utf-8"))
        if data.get("name") != "PinPaste":
            raise DeltaError(f"unexpected manifest name in {base_manifest_path}")
        manifest_ver = str(data.get("version", ""))
        parse_pure_semver(manifest_ver)
        if explicit_version is not None and explicit_version != manifest_ver:
            raise DeltaError(
                f"--base-version {explicit_version!r} disagrees with {base_manifest_path} version {manifest_ver!r}"
            )
        base_version = manifest_ver

        artifacts = data.get("artifacts")
        if not isinstance(artifacts, list) or not artifacts:
            raise DeltaError(f"missing artifacts list in {base_manifest_path}")
        for entry in artifacts:
            fname = entry["filename"]
            if "/" in fname or "\\" in fname or fname in (".", ".."):
                raise DeltaError(f"unsafe artifact filename in {base_manifest_path}: {fname!r}")
            fpath = base_dir / fname
            if not fpath.exists():
                continue
            digest, size = sha256_file(fpath)
            exp_digest = validate_sha256_hex(entry["sha256"], f"{fname} sha256")
            exp_size = int(entry["size_bytes"])
            if size != exp_size or digest != exp_digest:
                raise DeltaError(
                    f"base artifact verification failed for {fpath} (expected {exp_size}B/{exp_digest}, got {size}B/{digest})"
                )
            verified_files[fname] = (fpath, digest, size)
        return base_version, verified_files

    checksums_map = _load_checksums_file(base_dir / "SHA256SUMS.txt")
    inferred_versions: set[str] = set()
    candidates: list[pathlib.Path] = []
    for item in sorted(base_dir.iterdir()):
        if not item.is_file() or item.is_symlink():
            continue
        if item.name.endswith((".sha256", ".delta", ".sig", ".txt", ".json")):
            continue
        ver = extract_updater_version(item.name)
        if ver is not None:
            inferred_versions.add(ver)
            candidates.append(item)

    if explicit_version is not None:
        parse_pure_semver(explicit_version)
        base_version = explicit_version
    else:
        if len(inferred_versions) != 1:
            raise DeltaError(
                f"cannot uniquely infer base version in {base_dir} (found {sorted(inferred_versions)}); "
                "supply build-manifest.json or --base-version MAJOR.MINOR.PATCH"
            )
        base_version = next(iter(inferred_versions))

    for fpath in candidates:
        if extract_updater_version(fpath.name) != base_version:
            continue
        digest, size = sha256_file(fpath)
        sidecar = base_dir / f"{fpath.name}.sha256"
        if sidecar.exists():
            if sidecar.is_symlink():
                raise DeltaError(f"refusing symlink sidecar: {sidecar}")
            parts = sidecar.read_text(encoding="utf-8").strip().split()
            if len(parts) < 2 or parts[0].lower() != digest or parts[-1].lstrip("*") != fpath.name:
                raise DeltaError(f"base sidecar SHA-256 mismatch in {sidecar}")
        if fpath.name in checksums_map and checksums_map[fpath.name] != digest:
            raise DeltaError(f"base SHA256SUMS.txt mismatch for {fpath}")
        verified_files[fpath.name] = (fpath, digest, size)

    if not verified_files:
        raise DeltaError(f"no matching verified base packages for v{base_version} in {base_dir}")

    return base_version, verified_files


def _sync_sha256sums(release_dir: pathlib.Path, deltas: list[dict[str, object]]) -> None:
    checksums_path = release_dir / "SHA256SUMS.txt"
    if not checksums_path.exists():
        return
    if checksums_path.is_symlink():
        raise DeltaError(f"refusing symlink SHA256SUMS.txt: {checksums_path}")

    kept: list[tuple[str, str]] = []
    for raw_line in checksums_path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) < 2:
            raise DeltaError(f"malformed line in {checksums_path}: {raw_line!r}")
        digest = validate_sha256_hex(parts[0], "SHA256SUMS entry")
        name = parts[-1].lstrip("*")
        if name.endswith(".delta"):
            continue
        kept.append((name, digest))

    for d in deltas:
        kept.append((str(d["filename"]), str(d["sha256"])))

    kept.sort(key=lambda pair: pair[0])
    rendered = "\n".join(f"{digest}  {name}" for name, digest in kept) + "\n"
    atomic_write_bytes(checksums_path, rendered.encode("utf-8"))


def generate_release_deltas(
    release_dir: pathlib.Path,
    base_dirs: list[pathlib.Path],
    manifest_path: pathlib.Path | None = None,
    explicit_base_version: str | None = None,
    max_ratio: float = DEFAULT_MAX_RATIO,
    require_all_bases: bool = False,
    summary_file: pathlib.Path | None = None,
) -> list[dict[str, object]]:
    """Generate delta files for `release_dir`, replay-verify each, and update `build-manifest.json`."""
    if not (0.0 < max_ratio < 1.0):
        raise DeltaError(f"--max-ratio must be strictly between 0.0 and 1.0 (got {max_ratio})")
    if not release_dir.is_dir() or release_dir.is_symlink():
        raise DeltaError(f"release directory does not exist or is a symlink: {release_dir}")
    if not base_dirs:
        raise DeltaError("at least one --base-dir is required")
    if explicit_base_version is not None and len(base_dirs) > 1:
        raise DeltaError("--base-version can only be used with a single --base-dir")

    resolved_manifest = manifest_path or (release_dir / "build-manifest.json")
    if resolved_manifest.is_symlink() or not resolved_manifest.is_file():
        raise DeltaError(f"missing regular build-manifest.json: {resolved_manifest}")

    original_manifest_bytes = resolved_manifest.read_bytes()
    manifest = json.loads(original_manifest_bytes.decode("utf-8"))
    if manifest.get("name") != "PinPaste":
        raise DeltaError(f"unexpected manifest product name: {manifest.get('name')!r}")

    target_version = str(manifest.get("version", ""))
    target_semver = parse_pure_semver(target_version)

    artifacts = manifest.get("artifacts")
    if not isinstance(artifacts, list) or not artifacts:
        raise DeltaError("build-manifest.json must contain a non-empty 'artifacts' array")

    # Verify all target artifacts referenced in build-manifest.json before generating anything.
    verified_targets: list[tuple[str, pathlib.Path, str, int]] = []
    seen_targets: set[str] = set()
    for item in artifacts:
        fname = str(item["filename"])
        if "/" in fname or "\\" in fname or fname in (".", ".."):
            raise DeltaError(f"unsafe target filename in manifest: {fname!r}")
        if fname in seen_targets:
            raise DeltaError(f"duplicate target artifact in manifest: {fname!r}")
        seen_targets.add(fname)

        fpath = release_dir / fname
        actual_digest, actual_size = sha256_file(fpath)
        expected_digest = validate_sha256_hex(str(item["sha256"]), f"{fname} sha256")
        expected_size = int(item["size_bytes"])
        if actual_size != expected_size or actual_digest != expected_digest:
            raise DeltaError(
                f"target artifact mismatch for {fpath}: manifest has {expected_size}B/{expected_digest}, "
                f"disk has {actual_size}B/{actual_digest}"
            )
        verified_targets.append((fname, fpath, actual_digest, actual_size))

    # Load and validate all base release directories.
    resolved_bases: list[tuple[str, dict[str, tuple[pathlib.Path, str, int]]]] = []
    seen_base_versions: set[str] = set()
    for bdir in base_dirs:
        bver, bfiles = _resolve_base_release(bdir, explicit_base_version)
        bsemver = parse_pure_semver(bver)
        if bsemver >= target_semver:
            raise DeltaError(
                f"base version {bver} must be strictly older than target version {target_version}"
            )
        if bver in seen_base_versions:
            raise DeltaError(f"duplicate base version supplied: {bver}")
        seen_base_versions.add(bver)
        resolved_bases.append((bver, bfiles))

    emitted_deltas: list[dict[str, object]] = []
    skipped_notes: list[str] = []

    for base_version, base_files in sorted(resolved_bases, key=lambda item: parse_pure_semver(item[0])):
        for target_name, target_path, target_digest, target_size in sorted(verified_targets):
            base_name = map_target_to_base_filename(target_name, target_version, base_version)
            if base_name is None:
                continue  # Non-updater artifact (e.g. macOS .dmg)

            delta_filename = f"{target_name}.from-{base_version}.delta"
            if "/" in delta_filename or "\\" in delta_filename:
                raise DeltaError(f"invalid generated delta filename: {delta_filename!r}")

            base_entry = base_files.get(base_name)
            if base_entry is None:
                if require_all_bases:
                    raise DeltaError(
                        f"missing required base package {base_name} for target {target_name}"
                    )
                skipped_notes.append(f"skipped `{delta_filename}` (missing base `{base_name}`)")
                continue

            base_path, base_digest, _base_size = base_entry
            if base_digest == target_digest:
                skipped_notes.append(
                    f"skipped `{delta_filename}` (base and target SHA-256 are identical)"
                )
                continue

            patch_bytes = encode_patch_bytes(base_path.read_bytes(), target_path.read_bytes())
            delta_size = len(patch_bytes)

            if not is_effective_delta(delta_size, target_size, max_ratio):
                ratio_pct = (delta_size * 100.0) / target_size
                skipped_notes.append(
                    f"skipped `{delta_filename}` (ineffective size {delta_size:,} B = {ratio_pct:.1f}% "
                    f"of {target_size:,} B, limit {max_ratio * 100:.1f}%)"
                )
                continue

            # Mandatory streaming replay check before writing or publishing in manifest.
            import io

            replayed_digest = apply_patch_stream(
                base_path=base_path,
                patch_stream=io.BytesIO(patch_bytes),
                expected_size=target_size,
                expected_sha256=target_digest,
                output_path=None,
            )
            if replayed_digest != target_digest:
                raise DeltaError(f"replay digest mismatch for {delta_filename}")

            delta_path = release_dir / delta_filename
            atomic_write_bytes(delta_path, patch_bytes)

            # Verify the persisted .delta file on disk by full file-based replay as well.
            disk_delta_digest, disk_delta_size = sha256_file(delta_path)
            if disk_delta_size != delta_size:
                raise DeltaError(f"persisted delta size mismatch for {delta_path}")
            replayed_from_disk = apply_patch_file(
                base_path=base_path,
                patch_path=delta_path,
                expected_size=target_size,
                expected_sha256=target_digest,
                output_path=None,
            )
            if replayed_from_disk != target_digest:
                raise DeltaError(f"on-disk replay verification failed for {delta_path}")

            emitted_deltas.append(
                {
                    "filename": delta_filename,
                    "size_bytes": disk_delta_size,
                    "sha256": disk_delta_digest,
                    "base_sha256": base_digest,
                    "target": target_name,
                }
            )

    emitted_deltas.sort(key=lambda d: str(d["filename"]))
    active_delta_names = {str(d["filename"]) for d in emitted_deltas}

    # Remove any stale .delta files in release_dir not referenced by the updated manifest.
    for existing in sorted(release_dir.iterdir()):
        if existing.name.endswith(".delta") and existing.name not in active_delta_names:
            if existing.is_symlink() or existing.is_file():
                existing.unlink()

    updated_manifest: dict[str, object] = {
        "name": manifest["name"],
        "version": manifest["version"],
        "artifacts": manifest["artifacts"],
    }
    for key, val in manifest.items():
        if key not in ("name", "version", "artifacts", "deltas"):
            updated_manifest[key] = val
    if emitted_deltas:
        updated_manifest["deltas"] = emitted_deltas

    new_manifest_bytes = (json.dumps(updated_manifest, indent=2) + "\n").encode("utf-8")
    atomic_write_bytes(resolved_manifest, new_manifest_bytes)

    sig_path = pathlib.Path(f"{resolved_manifest}.sig")
    if new_manifest_bytes != original_manifest_bytes and sig_path.exists():
        sig_path.unlink()
        print(
            f"warning: removed stale signature {sig_path}; re-run packaging/sign-update.sh",
            file=sys.stderr,
        )

    _sync_sha256sums(release_dir, emitted_deltas)

    summary_lines = [
        f"## PinPaste v{target_version} Delta Packages",
        "",
    ]
    if emitted_deltas:
        summary_lines.extend(
            [
                "| Delta File | Target | Size (bytes) | Savings | SHA-256 |",
                "| :--- | :--- | ---: | ---: | :--- |",
            ]
        )
        target_sizes = {name: sz for name, _p, _d, sz in verified_targets}
        for d in emitted_deltas:
            d_size = int(d["size_bytes"])
            t_size = target_sizes[str(d["target"])]
            saved_pct = (1.0 - (d_size / t_size)) * 100.0
            summary_lines.append(
                f"| `{d['filename']}` | `{d['target']}` | `{d_size:,}` | `{saved_pct:.1f}%` | `{d['sha256']}` |"
            )
    else:
        summary_lines.append("_No effective delta packages emitted (full-package fallback active)._")

    if skipped_notes:
        summary_lines.append("")
        for note in skipped_notes:
            summary_lines.append(f"- {note}")

    summary_md = "\n".join(summary_lines) + "\n"
    print(summary_md)
    if summary_file is not None:
        with summary_file.open("a", encoding="utf-8") as fh:
            fh.write(summary_md)

    return emitted_deltas


def _cmd_diff(args: argparse.Namespace) -> int:
    base_digest, _base_size = sha256_file(args.base)
    target_digest, target_size = sha256_file(args.target)
    if base_digest == target_digest:
        raise DeltaError("refusing to emit delta for identical base and target files")

    patch_bytes = encode_patch_bytes(args.base.read_bytes(), args.target.read_bytes())
    if args.max_ratio is not None and not is_effective_delta(
        len(patch_bytes), target_size, args.max_ratio
    ):
        raise DeltaError(
            f"ineffective delta ({len(patch_bytes)} bytes vs {target_size} bytes target, max_ratio={args.max_ratio})"
        )

    atomic_write_bytes(args.output, patch_bytes)
    replayed = apply_patch_file(
        base_path=args.base,
        patch_path=args.output,
        expected_size=target_size,
        expected_sha256=target_digest,
        output_path=None,
    )
    if replayed != target_digest:
        args.output.unlink(missing_ok=True)
        raise DeltaError("replay verification failed")
    return 0


def _cmd_verify(args: argparse.Namespace) -> int:
    digest = apply_patch_file(
        base_path=args.base,
        patch_path=args.patch,
        expected_size=args.expected_size,
        expected_sha256=args.expected_sha256,
        output_path=args.output,
    )
    print(f"{digest}  {args.output or '<verified>'}")
    return 0


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--release-dir",
        type=pathlib.Path,
        help="Target release directory containing build-manifest.json and verified packages",
    )
    parser.add_argument(
        "--manifest",
        type=pathlib.Path,
        help="Explicit path to target build-manifest.json (defaults to <release-dir>/build-manifest.json)",
    )
    parser.add_argument(
        "--base-dir",
        type=pathlib.Path,
        action="append",
        default=[],
        help="Previous verified release directory (may be passed multiple times for multi-version deltas)",
    )
    parser.add_argument(
        "--base-version",
        help="Pure SemVer MAJOR.MINOR.PATCH when a single --base-dir has no build-manifest.json",
    )
    parser.add_argument(
        "--max-ratio",
        type=float,
        default=DEFAULT_MAX_RATIO,
        help=f"Maximum allowed delta/target size ratio strictly in (0, 1) (default: {DEFAULT_MAX_RATIO})",
    )
    parser.add_argument(
        "--require-all-bases",
        action="store_true",
        help="Fail instead of skipping if any updater channel package is missing from a --base-dir",
    )
    parser.add_argument(
        "--summary-file",
        type=pathlib.Path,
        help="Optional Markdown summary output file (e.g. $GITHUB_STEP_SUMMARY)",
    )
    return parser


def build_subcommand_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="generate-deltas.py", description=__doc__)
    sub = parser.add_subparsers(dest="subcommand", required=True)

    diff_p = sub.add_parser("diff", help="Encode and replay-verify a single PPDLTA01 patch file")
    diff_p.add_argument("--base", type=pathlib.Path, required=True)
    diff_p.add_argument("--target", type=pathlib.Path, required=True)
    diff_p.add_argument("--output", type=pathlib.Path, required=True)
    diff_p.add_argument("--max-ratio", type=float, default=None)

    ver_p = sub.add_parser("verify", help="Streaming-replay and verify a single PPDLTA01 patch file")
    ver_p.add_argument("--base", type=pathlib.Path, required=True)
    ver_p.add_argument("--patch", type=pathlib.Path, required=True)
    ver_p.add_argument("--expected-size", type=int, required=True)
    ver_p.add_argument("--expected-sha256", default=None)
    ver_p.add_argument("--output", type=pathlib.Path, default=None)
    return parser


def main(argv: list[str] | None = None) -> int:
    raw_args = list(sys.argv[1:] if argv is None else argv)
    try:
        if raw_args and raw_args[0] in ("diff", "verify"):
            args = build_subcommand_parser().parse_args(raw_args)
            if args.subcommand == "diff":
                return _cmd_diff(args)
            return _cmd_verify(args)

        args = build_arg_parser().parse_args(raw_args)
        release_dir = args.release_dir
        if release_dir is None and args.manifest is not None:
            release_dir = args.manifest.parent
        if release_dir is None:
            raise DeltaError("provide --release-dir (or --manifest)")

        generate_release_deltas(
            release_dir=release_dir,
            base_dirs=args.base_dir,
            manifest_path=args.manifest,
            explicit_base_version=args.base_version,
            max_ratio=args.max_ratio,
            require_all_bases=args.require_all_bases,
            summary_file=args.summary_file,
        )
        return 0
    except DeltaError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
