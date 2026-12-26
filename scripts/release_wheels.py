"""Collect tested wheels and write a flat package index for a GitHub release."""

import argparse
import hashlib
import os
import shutil
import tomllib
from email.parser import BytesHeaderParser
from pathlib import Path
from zipfile import BadZipFile, ZipFile

PLATFORMS = {
    "ubuntu-24.04": "manylinux_2_28_x86_64",
    "macos-15": "macosx_11_0_arm64",
    "windows-2025": "win_amd64",
}


def validated_wheels(artifacts: Path, version: str) -> list[Path]:
    wheels = []
    revisions = set()
    for runner, platform in PLATFORMS.items():
        directory = artifacts / f"wheels-{runner}"
        wheel = directory / f"strato-{version}-py3-none-{platform}.whl"
        if list(directory.glob("*.whl")) != [wheel]:
            raise ValueError(f"Expected only {wheel.name} in {directory}")
        wheels.append(wheel)
        revision = (
            (directory / "catalog-revision.txt").read_text(encoding="utf-8").strip()
        )
        if len(revision) != 16 or not all(c in "0123456789abcdef" for c in revision):
            raise ValueError(f"Invalid catalog revision in {directory}")
        revisions.add(revision)
    if len(revisions) != 1:
        raise ValueError("Platform wheels have different library rule catalogs")

    return wheels


def stage(artifacts: Path, output: Path, version: str) -> bool:
    """Only pass the expected files to the release job, as one complete set."""
    try:
        wheels = validated_wheels(artifacts, version)
        for wheel in wheels:
            with ZipFile(wheel) as archive:
                metadata = BytesHeaderParser().parsebytes(
                    archive.read(f"strato-{version}.dist-info/METADATA")
                )
                if metadata.get_all("Name") != ["strato"] or metadata.get_all(
                    "Version"
                ) != [version]:
                    raise ValueError(f"Unexpected package metadata in {wheel.name}")
    except (OSError, ValueError, KeyError, BadZipFile) as error:
        print(f"Cannot reuse CI wheels ({error}). Running full checks.")
        return False

    for wheel in wheels:
        target = output / wheel.parent.name
        target.mkdir(parents=True)
        for file in (wheel, wheel.parent / "catalog-revision.txt"):
            file.rename(target / file.name)
    return True


def collect(artifacts: Path, output: Path, url: str) -> None:
    manifest = Path(__file__).resolve().parents[1] / "Cargo.toml"
    workspace = tomllib.loads(manifest.read_text(encoding="utf-8"))["workspace"]
    version = workspace["package"]["version"]
    wheels = validated_wheels(artifacts, version)
    output.mkdir()
    links = ["<!doctype html>", "<title>Strato wheels</title>"]
    for source in wheels:
        wheel = output / source.name
        shutil.copyfile(source, wheel)
        with wheel.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        # Absolute, tag-specific URLs keep the index valid after GitHub redirects
        # the download, even if a newer release appears during installation.
        href = f"{url}/{wheel.name}#sha256={digest}"
        links.append(f'<a href="{href}">{wheel.name}</a><br>')
    (output / "wheels.html").write_text("\n".join(links) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("output", type=Path)
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("url", nargs="?", help="Base download URL for this release tag")
    target.add_argument("--stage-version", help="Stage matching CI wheels for release")
    args = parser.parse_args()
    if args.stage_version:
        if stage(args.artifacts, args.output, args.stage_version):
            with open(os.environ["GITHUB_OUTPUT"], "a") as out:
                print("reuse=true", file=out)
    else:
        collect(args.artifacts, args.output, args.url)
