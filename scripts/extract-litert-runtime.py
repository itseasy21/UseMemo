#!/usr/bin/env python3
"""Download and extract the pinned LiteRT-LM native runtime for packaging."""

import argparse
import hashlib
import json
import os
import sys
import tempfile
import urllib.request
import zipfile

VERSION = "0.20.1"
PLATFORMS = {
    ("linux", "x86_64"): "manylinux_2_27_x86_64",
    ("linux", "aarch64"): "manylinux_2_27_aarch64",
    ("macos", "aarch64"): "macosx_12_0_arm64",
    ("windows", "x86_64"): "win_amd64",
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--platform", required=True, choices={"linux", "macos", "windows"})
    parser.add_argument("--arch", required=True)
    parser.add_argument("--output", required=True)
    args = parser.parse_args()

    tag = PLATFORMS.get((args.platform, args.arch))
    if not tag:
        raise SystemExit(f"unsupported LiteRT-LM runtime target: {args.platform}/{args.arch}")

    with urllib.request.urlopen(
        f"https://pypi.org/pypi/litert-lm-api/{VERSION}/json", timeout=30
    ) as response:
        metadata = json.load(response)
    artifact = next(
        (item for item in metadata["urls"] if tag in item["filename"]),
        None,
    )
    if artifact is None:
        raise SystemExit(f"litert-lm-api {VERSION} has no wheel for {tag}")

    with tempfile.TemporaryDirectory() as tempdir:
        wheel_path = os.path.join(tempdir, artifact["filename"])
        urllib.request.urlretrieve(artifact["url"], wheel_path)
        digest = hashlib.sha256(open(wheel_path, "rb").read()).hexdigest()
        expected = artifact["digests"]["sha256"]
        if digest != expected:
            raise SystemExit(
                f"LiteRT-LM runtime checksum mismatch: expected {expected}, got {digest}"
            )

        with zipfile.ZipFile(wheel_path) as wheel:
            candidates = [
                name
                for name in wheel.namelist()
                if name.startswith("litert_lm/")
                and name.endswith((".so", ".dylib", ".dll"))
                and not name.endswith("/")
            ]
            if len(candidates) != 1:
                raise SystemExit(
                    f"expected one LiteRT-LM runtime library in wheel, found {candidates}"
                )
            os.makedirs(os.path.dirname(os.path.abspath(args.output)), exist_ok=True)
            with wheel.open(candidates[0]) as source, open(args.output, "wb") as target:
                while True:
                    chunk = source.read(1024 * 1024)
                    if not chunk:
                        break
                    target.write(chunk)
    return 0


if __name__ == "__main__":
    sys.exit(main())
