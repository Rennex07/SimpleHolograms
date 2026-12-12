"""Verify the resolved API's WIT against the supported Pumpkin release."""

import json
from pathlib import Path
import subprocess


EXPECTED_API = "0.3.0+26.4-26.70"
EXPECTED_REV = "6f6321a824462476d958f854b29c11bf005e6993"
EXPECTED_WIT = "41421d83fdd0ca4de91eac0672f0cb1e9eb460be"


def run(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def main():
    root = Path(__file__).resolve().parent.parent
    metadata = json.loads(
        run("cargo", "metadata", "--locked", "--offline", "--format-version=1", cwd=root)
    )
    packages = [p for p in metadata["packages"] if p["name"] == "pumpkin-plugin-api"]
    if len(packages) != 1 or packages[0]["version"] != EXPECTED_API:
        raise SystemExit(f"Expected exactly one pumpkin-plugin-api {EXPECTED_API}")
    sdk = Path(packages[0]["manifest_path"]).parent
    if run("git", "rev-parse", "HEAD", cwd=sdk) != EXPECTED_REV:
        raise SystemExit(f"Expected the SDK from Pumpkin commit {EXPECTED_REV}")
    actual = run("git", "rev-parse", "HEAD:crates/pumpkin-plugin-wit/v0.2", cwd=sdk)

    if actual != EXPECTED_WIT:
        raise SystemExit(f"Incompatible WIT: expected {EXPECTED_WIT}, got {actual}")
    print(f"Compatible API {EXPECTED_API}, WIT {actual}")


if __name__ == "__main__":
    main()
