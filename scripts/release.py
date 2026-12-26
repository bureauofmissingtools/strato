"""Plan one published GitHub release, then stamp its isolated build checkouts."""

import argparse
import hashlib
import html
import json
import os
import re
import subprocess
import tomllib
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import quote
from urllib.request import urlopen

VERSION = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
TAG = r"[A-Za-z0-9][A-Za-z0-9._-]{0,99}"


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def github(path, *args):
    return json.loads(
        command("gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}", *args)
    )


def numbers(version):
    if not re.fullmatch(VERSION, version):
        raise ValueError(f"Expected X.Y.Z, got {version!r}")
    return tuple(map(int, version.split(".")))


def explicit_version(tag):
    if not re.fullmatch(TAG, tag):
        raise ValueError("Use a simple release tag such as v0.2.0 or release-2027-01")
    if re.fullmatch(f"v?{VERSION}", tag):
        return tag.removeprefix("v")
    if re.match(r"v?\d", tag):
        raise ValueError(
            f"Malformed version tag {tag!r}. Use vX.Y.Z or a descriptive tag."
        )


def choose_version(tag, base, bump):
    major, minor, patch = numbers(base)
    explicit = explicit_version(tag)
    if explicit:
        if numbers(explicit) <= numbers(base):
            raise ValueError(f"{tag} must be newer than {base}")
        return explicit
    if bump == "major" and major:
        return f"{major + 1}.0.0"
    if bump in ("minor", "major"):
        return f"{major}.{minor + 1}.0"
    return f"{major}.{minor}.{patch + 1}"


def stamp(version, root=Path(".")):
    """Change only workspace versions, keeping all dependency pins intact."""
    numbers(version)
    manifest = root / "Cargo.toml"
    lock = root / "Cargo.lock"
    text = manifest.read_text(encoding="utf-8")
    workspace = tomllib.loads(text)["workspace"]
    old = workspace["package"]["version"]
    members = {
        tomllib.loads((root / member / "Cargo.toml").read_text())["package"]["name"]
        for member in workspace["members"]
    }
    text, count = re.subn(
        rf'(?m)(^\[workspace\.package\]\nversion = "){re.escape(old)}"',
        rf'\g<1>{version}"',
        text,
    )
    if count != 1:
        raise ValueError("Cannot locate the Cargo workspace version")
    locked = lock.read_text(encoding="utf-8")
    for name in sorted(members):
        locked, count = re.subn(
            rf'(?m)(^name = "{re.escape(name)}"\nversion = "){re.escape(old)}"',
            rf'\g<1>{version}"',
            locked,
        )
        if count != 1:
            raise ValueError(f"Cannot locate {name} {old} in Cargo.lock")
    manifest.write_text(text, encoding="utf-8")
    lock.write_text(locked, encoding="utf-8")


def previous_release(releases, current=None):
    earlier = [
        r
        for r in releases
        if not r["draft"]
        and not r["prerelease"]
        and (
            current is None
            or (r["published_at"], r["id"]) < (current["published_at"], current["id"])
        )
    ]
    return max(earlier, key=lambda r: (r["published_at"], r["id"]), default=None)


@dataclass(frozen=True)
class Change:
    sha: str
    subject: str
    body: str = ""
    pr: str | None = None


def changes_since(previous, sha):
    """Read one entry per mainline change, including each merged PR only once."""
    start = f"refs/tags/{previous}..{sha}" if previous else sha
    history = subprocess.check_output(
        ["git", "log", "--first-parent", "-z", "--format=%H%x00%s%x00%b", start, "--"],
        encoding="utf-8",
        errors="replace",
    )
    fields = iter(history.split("\0")[:-1])
    changes = []
    for commit, subject, body in zip(fields, fields, fields, strict=True):
        pr = None
        if merge := re.match(r"Merge pull request #([1-9][0-9]*) from ", subject):
            pr = merge[1]
            subject = body.strip().partition("\n")[0] or subject
        elif squash := re.search(r" \(#([1-9][0-9]*)\)$", subject):
            pr = squash[1]
            subject = subject[: squash.start()]
        changes.append(Change(commit, subject, body, pr))
    return changes


def version_bump(changes):
    """Use Pancake's commit conventions, with breaking changes taking priority."""
    bump = "patch"
    for change in changes:
        if re.match(r"^[\w-]+(?:\([^)]*\))?!:", change.subject) or re.search(
            r"(?m)^BREAKING[ -]CHANGE:", change.body
        ):
            return "major"
        if re.match(
            r"^(?:feat(?:\([^)]*\))?:|add |introduce |redesign )",
            change.subject,
            re.IGNORECASE,
        ):
            bump = "minor"
    return bump


def plain(text):
    """Keep untrusted subjects out of Markdown links, HTML and mentions."""
    text = re.sub(r"https?://\S+|www\.\S+", "", text, flags=re.IGNORECASE)
    text = html.escape(" ".join(text.split()), quote=False)
    return re.sub(r"([\\`*_{}\[\]()#!|~])", r"\\\1", text).replace("@", "&#64;")


def notes(changes, previous, sha):
    url = os.environ["GITHUB_SERVER_URL"] + "/" + os.environ["GITHUB_REPOSITORY"]
    lines = ["## What's changed", ""]
    # Leave room for the comparison link, even when the history is very long.
    remaining = 60000
    for change in changes:
        if change.pr:
            link = f"[#{change.pr}]({url}/pull/{change.pr})"
        else:
            link = f"[`{change.sha[:12]}`]({url}/commit/{change.sha})"
        line = f"- {plain(change.subject) or 'Update'} ({link})"
        remaining -= len(line.encode("utf-8")) + 1
        if remaining < 0:
            lines.append(f"\n[See all commits]({url}/commits/{sha})")
            break
        lines.append(line)
    if not changes:
        lines.append("No new commits since the previous release.")
    if previous:
        previous = quote(previous, safe="")
        lines.extend(["", f"[Full comparison]({url}/compare/{previous}...{sha})"])
    return "\n".join(lines)


def validate(release, latest, sha):
    tag = release["tag_name"]
    explicit_version(tag)
    if latest["tag_name"] != tag or latest["draft"] or latest["prerelease"]:
        raise ValueError("Release changed during the build")
    if command("git", "rev-parse", f"refs/tags/{tag}^{{commit}}") != sha:
        raise ValueError("The release tag has moved")
    if any(asset["name"] == "wheels.html" for asset in latest["assets"]):
        raise ValueError(
            "Release already assembled. Retry the original PyPI workflow if needed."
        )


def release_base(current=None):
    releases = github("releases?per_page=100", "--paginate", "--slurp")
    releases = [r for page in releases for r in page]
    previous = previous_release(releases, current)
    prior_tag = previous["tag_name"] if previous else None
    with urlopen("https://pypi.org/pypi/strato/json", timeout=30) as response:
        base = json.load(response)["info"]["version"]
    # The last GitHub release may still be waiting for PyPI.
    for asset in previous["assets"] if previous else []:
        if match := re.fullmatch(rf"strato-({VERSION})-.*\.whl", asset["name"]):
            base = max(base, match[1], key=numbers)
    numbers(base)
    return prior_tag, base


def candidate(sha):
    """Predict the automatic version. The eventual release always plans afresh."""
    try:
        prior_tag, base = release_base()
        bump = version_bump(changes_since(prior_tag, sha))
        version = choose_version("candidate", base, bump)
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
        print(f"Cannot predict the next release ({error}). Testing the source version.")
        return
    print(f"Testing candidate strato {version}")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print(f"version={version}", file=out)


def find_ci(sha):
    """Only trust the latest push run of this repository's CI for this commit."""
    repo = os.environ["GITHUB_REPOSITORY"]
    runs = github(
        f"actions/workflows/ci.yml/runs?event=push&branch=main&head_sha={sha}&per_page=1"
    )["workflow_runs"]
    if not runs:
        return None
    run = runs[0]
    if (
        run["path"] == ".github/workflows/ci.yml"
        and run["event"] == "push"
        and run["head_branch"] == "main"
        and run["head_sha"] == sha
        and run["repository"]["full_name"] == repo
        and (run["head_repository"] or {}).get("full_name") == repo
        and run["status"] == "completed"
        and run["conclusion"] == "success"
    ):
        return int(run["id"])
    return None


def plan(release, sha):
    latest = github(f"releases/{release['id']}")
    validate(release, latest, sha)
    release = latest
    tag = release["tag_name"]
    explicit = explicit_version(tag)
    subprocess.run(
        ["git", "merge-base", "--is-ancestor", sha, "origin/main"], check=True
    )
    prior_tag, base = release_base(release)
    body = ""
    bump = "patch"
    blank = not (release["body"] or "").strip()
    if blank or not explicit:
        changes = changes_since(prior_tag, sha)
        bump = version_bump(changes)
        if blank:
            body = notes(changes, prior_tag, sha)
    version = choose_version(tag, base, bump)
    Path("notes.md").write_text(body, encoding="utf-8")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print(f"version={version}", file=out)
    print(f"Release {tag} builds strato {version} (previous version {base})")


def finish(release, sha, version):
    """Re-read the release so edits made during the build always win."""
    numbers(version)
    path = f"releases/{release['id']}"
    latest = github(path)
    tag = release["tag_name"]
    validate(release, latest, sha)
    # Upload the index last. Its presence marks a completed release on reruns.
    existing = {asset["name"]: asset.get("digest") for asset in latest["assets"]}
    pending = []
    for file in sorted(Path("release").iterdir()):
        if file.name in existing:
            with file.open("rb") as stream:
                if (
                    existing[file.name]
                    != "sha256:" + hashlib.file_digest(stream, "sha256").hexdigest()
                ):
                    raise ValueError(f"Refusing to overwrite {file.name}")
        elif file.name != "wheels.html":
            pending.append(str(file))
    fields = []
    if not (latest["body"] or "").strip():
        body = Path("notes.md").read_text(encoding="utf-8")
        if body:
            fields.extend(["-f", f"body={body}"])
    if not (latest["name"] or "").strip():
        fields.extend(["-f", f"name=Strato v{version}"])
    if fields:
        github(path, "--method", "PATCH", *fields)
    if pending:
        subprocess.run(["gh", "release", "upload", tag, *pending], check=True)
    subprocess.run(["gh", "release", "upload", tag, "release/wheels.html"], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "operation", choices=["candidate", "find-ci", "plan", "stamp", "finish"]
    )
    args = parser.parse_args()
    if args.operation == "candidate":
        candidate(os.environ["GITHUB_SHA"])
    elif args.operation == "find-ci":
        run_id = find_ci(os.environ["GITHUB_SHA"])
        if run_id:
            print(f"Checking wheels from CI run {run_id}")
            with open(os.environ["GITHUB_OUTPUT"], "a") as out:
                print(f"run_id={run_id}", file=out)
        else:
            print("No successful main CI run for this commit. Running full checks.")
    elif args.operation == "stamp":
        stamp(os.environ["RELEASE_VERSION"])
    else:
        event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
        if args.operation == "plan":
            plan(event["release"], os.environ["GITHUB_SHA"])
        else:
            finish(
                event["release"],
                os.environ["GITHUB_SHA"],
                os.environ["RELEASE_VERSION"],
            )
