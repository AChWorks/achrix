#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Check/extract an exact AChrix artifact into a fresh directory.

This local artifact admission helper is not a network installer or release-authentication mechanism.
The expected SHA-256 must come from the intended build record or another trusted source.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import sys
import tarfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("release_source", Path(__file__).with_name("release-source.py"))
release_source = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_source)
verify = release_source.verify

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifact", type=Path)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--source")
    parser.add_argument("--extract-to", type=Path)
    args = parser.parse_args()
    try:
        result = verify(args.artifact, args.sha256, args.extract_to, args.source)
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
        raise SystemExit(f"Artifact verification failed: {exc}") from None
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
