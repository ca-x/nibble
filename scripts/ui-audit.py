"""Fingerprint the browser source and require an approved Nibble first-release UI audit."""

import argparse
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def fingerprint():
    digest = hashlib.sha256()
    source = ROOT / "web"
    excluded = {"node_modules", "dist", ".nightshift"}
    paths = sorted(path for path in source.rglob("*") if path.is_file() and excluded.isdisjoint(path.relative_to(source).parts))
    paths.extend(sorted((ROOT / "docs/screenshots").glob("*.png")))
    for path in paths:
        name = path.relative_to(ROOT).as_posix().encode()
        digest.update(name)
        digest.update(b"\0")
        digest.update(hashlib.sha256(path.read_bytes()).digest())
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fingerprint", action="store_true", help="print the current fingerprint")
    args = parser.parse_args()
    actual = fingerprint()
    if args.fingerprint:
        print(actual)
        return
    try:
        report = json.loads((ROOT / "docs/ui-audit.json").read_text())
    except (OSError, ValueError) as error:
        raise SystemExit(f"The first-release UI audit is unavailable: {error}") from error
    if report.get("verdict") != "pass" or report.get("frontend_sha256") != actual:
        raise SystemExit("The first release needs a passing UI audit for this frontend and its screenshots")
    print(f"Approved frontend and screenshot fingerprint: {actual}")


if __name__ == "__main__":
    main()
