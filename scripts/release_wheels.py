"""Collect tested wheels and write a flat package index for a GitHub release."""

import argparse
import hashlib
import shutil
import tomllib
from pathlib import Path

PLATFORMS = {
    "ubuntu-24.04": "manylinux_2_28_x86_64",
    "macos-15": "macosx_11_0_arm64",
    "windows-2025": "win_amd64",
}


def collect(artifacts: Path, output: Path, url: str) -> None:
    project = Path(__file__).resolve().parents[1] / "pyproject.toml"
    version = tomllib.loads(project.read_text(encoding="utf-8"))["project"]["version"]
    annotations = f"strato-{version}-py3-none-any.whl"
    # Each job tests its own copy. Publish the Linux job's pure Python wheel once.
    wheels = [artifacts / "wheels-ubuntu-24.04" / annotations]
    for runner, platform in PLATFORMS.items():
        directory = artifacts / f"wheels-{runner}"
        cli = directory / f"strato_cli-{version}-py3-none-{platform}.whl"
        if sorted(directory.glob("*.whl")) != sorted([directory / annotations, cli]):
            raise ValueError(f"Expected {annotations} and {cli.name} in {directory}")
        wheels.append(cli)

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
    parser.add_argument("url", help="Base download URL for this release tag")
    args = parser.parse_args()
    collect(args.artifacts, args.output, args.url)
