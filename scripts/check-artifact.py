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
    parser.add_argument("--check-native", action="store_true", help="read-only exact native compatibility preview")
    parser.add_argument("--bindings", nargs="+", metavar="URL", help="website, management and optional preview")
    probe = parser.add_mutually_exclusive_group()
    probe.add_argument("--probe-database", action="store_true", help="read protected PostgreSQL owner URL from stdin and check actual native tools")
    probe.add_argument("--probe-runtime", action="store_true", help="read protected PostgreSQL runtime URL from stdin and check restricted login")
    args = parser.parse_args()
    try:
        if (args.bindings or args.probe_database or args.probe_runtime) and not args.check_native:
            raise ValueError("Use --check-native with --bindings or a database probe")
        if args.check_native:
            if args.extract_to is not None:
                raise ValueError("Choose either native preview or persistent extraction")
            result = release_source.native_preflight(args.artifact, args.sha256, args.source,
                                                     bindings=args.bindings,
                                                     database_dsn=sys.stdin.read() if args.probe_database or args.probe_runtime else None,
                                                     runtime_probe=args.probe_runtime)
        else:
            result = verify(args.artifact, args.sha256, args.extract_to, args.source)
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as exc:
        raise SystemExit(f"Artifact verification failed: {exc}") from None
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
