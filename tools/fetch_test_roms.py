"""Fetch the public test ROMs named in ``scripts/test-roms.txt``.

The list is the single source of truth for every ROM-backed suite (Game Boy, NES, SNES and
cart detection): one file, one format, one place to change a URL or a hash. Nothing fetched
here is committed. Files land under ``roms/`` or, when ``TENDY_TEST_ROMS`` is set, under that
folder, which is where the probes look.

A row is ``target|url|sha256|bytes|source[|member|archive_sha256]``; see the list's header.
The download is checked against the pinned sha256 before it is written, and an existing file
with a different hash is refused rather than overwritten, so a stale cache fails loudly.

Usage:
    python tools/fetch_test_roms.py            # into <repo>/roms
    TENDY_TEST_ROMS=/path/to/roms python tools/fetch_test_roms.py
"""

import hashlib
import io
import os
import sys
import time
import urllib.request
import zipfile

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MANIFEST = os.path.join(REPO, "scripts", "test-roms.txt")
USER_AGENT = "tendyemu-fetch-test-roms/1.0"
TIMEOUT = 120


def read_rows(path):
    """Parse the manifest into (target, url, sha256, bytes, source, member, archive_sha)."""
    rows = []
    with open(path, encoding="utf-8") as handle:
        for number, line in enumerate(handle, 1):
            line = line.rstrip("\n")
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            parts = [part.strip() for part in line.split("|")]
            if len(parts) < 5:
                raise SystemExit(f"{path}:{number}: expected target|url|sha256|bytes|source")
            target, url, sha, size, source = parts[:5]
            member = parts[5] if len(parts) > 5 else ""
            archive_sha = parts[6] if len(parts) > 6 else ""
            if size == "-":
                size = ""
            if size and not size.isdigit():
                raise SystemExit(f"{path}:{number}: byte count is not a number: {size}")
            if member and not archive_sha:
                raise SystemExit(f"{path}:{number}: a member row needs its archive sha256")
            rows.append((target, url, sha, size, source, member, archive_sha))
    return rows


def sha256_of(data):
    return hashlib.sha256(data).hexdigest()


def download(url):
    request = urllib.request.Request(
        url, headers={"User-Agent": USER_AGENT, "Accept": "*/*"}
    )
    try:
        with urllib.request.urlopen(request, timeout=TIMEOUT) as response:
            return response.read()
    except Exception:  # noqa: BLE001 - retry once, then let the caller report it
        time.sleep(1)
    with urllib.request.urlopen(request, timeout=TIMEOUT) as response:
        return response.read()


def extract_member(data, member):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        return archive.read(member)


def main():
    destination = os.environ.get("TENDY_TEST_ROMS") or os.path.join(REPO, "roms")
    try:
        rows = read_rows(MANIFEST)
    except OSError as error:
        print(f"cannot read {MANIFEST}: {error}", file=sys.stderr)
        return 2
    os.makedirs(destination, exist_ok=True)

    fetched = present = local_only = failed = 0
    for target, url, sha, size, source, member, archive_sha in rows:
        path = os.path.join(destination, *target.split("/"))
        label = source.split(",")[0]
        if sha == "-":
            print(f"LOCAL   {target}: user-supplied, not fetched ({label})")
            local_only += 1
            continue
        if os.path.exists(path):
            with open(path, "rb") as handle:
                have = sha256_of(handle.read())
            if have == sha:
                print(f"ok      {target}")
                present += 1
            else:
                print(
                    f"REFUSED {target}: existing file has sha256 {have}, "
                    f"the list wants {sha}",
                    file=sys.stderr,
                )
                failed += 1
            continue
        try:
            data = download(url)
        except Exception as error:  # noqa: BLE001 - network failures are per-file
            print(f"FAIL    {target}: download error ({error})", file=sys.stderr)
            failed += 1
            continue
        if member:
            if sha256_of(data) != archive_sha:
                print(f"FAIL    {target}: archive sha256 mismatch", file=sys.stderr)
                failed += 1
                continue
            try:
                data = extract_member(data, member)
            except Exception as error:  # noqa: BLE001 - report the bad archive
                print(
                    f"FAIL    {target}: cannot extract {member} ({error})",
                    file=sys.stderr,
                )
                failed += 1
                continue
        if sha256_of(data) != sha:
            print(f"FAIL    {target}: sha256 mismatch", file=sys.stderr)
            failed += 1
            continue
        if size and len(data) != int(size):
            print(
                f"FAIL    {target}: got {len(data)} bytes, the list wants {size}",
                file=sys.stderr,
            )
            failed += 1
            continue
        os.makedirs(os.path.dirname(path), exist_ok=True)
        part = path + ".part"
        with open(part, "wb") as handle:
            handle.write(data)
        os.replace(part, path)
        print(f"got     {target} ({len(data)} bytes; {label})")
        fetched += 1

    # The SNES pin probe reads snes-test-roms/<name>.sfc, so unpack the suite beside its zip.
    suite = os.path.join(destination, "snes-test-roms.zip")
    if os.path.exists(suite):
        try:
            with zipfile.ZipFile(suite) as archive:
                archive.extractall(destination)
            print(f"unzipped snes-test-roms.zip under {destination}")
        except Exception as error:  # noqa: BLE001 - report a bad suite zip
            print(f"FAIL    snes-test-roms.zip: {error}", file=sys.stderr)
            failed += 1

    print(
        f"{fetched} fetched, {present} already present, "
        f"{local_only} local-only, {failed} failed -> {destination}"
    )
    print(f"set TENDY_TEST_ROMS={destination} before running the probes")
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
