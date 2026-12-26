"""Exercise release behavior without writing to GitHub or PyPI."""

import io
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from contextlib import chdir
from pathlib import Path
from unittest.mock import call, patch
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import release
import release_wheels
from release import Change

SHA = "a" * 40
CURRENT = {
    "id": 4,
    "tag_name": "winter",
    "name": "",
    "body": None,
    "assets": [],
    "draft": False,
    "prerelease": False,
    "published_at": "2026-12-18T00:00:00Z",
}
PREVIOUS = dict(
    CURRENT,
    id=2,
    tag_name="autumn",
    published_at="2026-11-18T00:00:00Z",
    assets=[{"name": "strato-0.3.2-py3-none-win_amd64.whl"}],
)


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.directory = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(chdir(self.directory))
        self.enterContext(
            patch.dict(
                os.environ,
                GITHUB_SERVER_URL="https://github.com",
                GITHUB_REPOSITORY="bureauofmissingtools/strato",
                GITHUB_OUTPUT="output",
            )
        )

    def test_platform_catalog_check_uses_only_the_embedded_revision(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"][
            "package"
        ]["version"]
        artifacts = Path("artifacts")
        for runner, platform in release_wheels.PLATFORMS.items():
            directory = artifacts / f"wheels-{runner}"
            directory.mkdir(parents=True)
            (directory / f"strato-{version}-py3-none-{platform}.whl").touch()
            (directory / "catalog-revision.txt").write_text("1234567890abcdef\n")
        output = Path("release")
        release_wheels.collect(artifacts, output, "https://example.com")
        self.assertEqual(len(list(output.glob("*.whl"))), 3)
        self.assertEqual(list(output.glob("*.txt")), [])
        for value in ("", "1234567890abcdeg", "1234567890abcdee"):
            with (
                self.subTest(value=value),
                self.assertRaisesRegex(ValueError, "catalog"),
            ):
                (directory / "catalog-revision.txt").write_text(value)
                release_wheels.collect(artifacts, Path("bad"), "https://example.com")

    def test_candidate_matches_automatic_release_with_pending_pypi_upload(self):
        with (
            patch(
                "release.github", return_value=[[PREVIOUS, dict(CURRENT, draft=True)]]
            ),
            patch(
                "release.urlopen",
                return_value=io.BytesIO(b'{"info":{"version":"0.3.1"}}'),
            ),
            patch(
                "release.changes_since", return_value=[Change(SHA, "Fix a bug")]
            ) as history,
        ):
            release.candidate(SHA)
        history.assert_called_once_with("autumn", SHA)
        self.assertEqual(Path("output").read_text(), "version=0.3.3\n")
        self.assertFalse(Path("notes.md").exists())

    def test_unavailable_prediction_keeps_source_version(self):
        with patch("release.release_base", side_effect=TimeoutError):
            release.candidate(SHA)
        self.assertFalse(Path("output").exists())

    def test_reuse_requires_successful_main_push_for_exact_commit(self):
        repo = {"full_name": os.environ["GITHUB_REPOSITORY"]}
        valid = {
            "id": 12,
            "path": ".github/workflows/ci.yml",
            "event": "push",
            "head_branch": "main",
            "head_sha": SHA,
            "status": "completed",
            "conclusion": "success",
            "repository": repo,
            "head_repository": repo,
        }
        with patch("release.github", return_value={"workflow_runs": [valid]}) as gh:
            self.assertEqual(release.find_ci(SHA), 12)
            gh.assert_called_once_with(
                f"actions/workflows/ci.yml/runs?event=push&branch=main&head_sha={SHA}&per_page=1"
            )
        with patch("release.github", return_value={"workflow_runs": []}):
            self.assertIsNone(release.find_ci(SHA))
        for key, value in [
            ("path", ".github/workflows/other.yml"),
            ("event", "pull_request"),
            ("head_branch", "other"),
            ("head_sha", "b" * 40),
            ("status", "in_progress"),
            ("conclusion", "cancelled"),
            ("conclusion", "failure"),
            ("repository", {"full_name": "other/repo"}),
            ("head_repository", {"full_name": "fork/strato"}),
            ("head_repository", None),
        ]:
            with (
                self.subTest(key=key, value=value),
                patch(
                    "release.github",
                    return_value={"workflow_runs": [{**valid, key: value}]},
                ),
            ):
                self.assertIsNone(release.find_ci(SHA))

    def make_wheels(self, root):
        for runner, platform in release_wheels.PLATFORMS.items():
            folder = root / f"wheels-{runner}"
            folder.mkdir(parents=True)
            (folder / "catalog-revision.txt").write_text("0123456789abcdef")
            with ZipFile(
                folder / f"strato-0.6.2-py3-none-{platform}.whl", "w"
            ) as wheel:
                wheel.writestr(
                    "strato-0.6.2.dist-info/METADATA", "Name: strato\nVersion: 0.6.2\n"
                )
        return folder

    def test_stage_preserves_tested_bytes_and_only_promotes_release_files(self):
        root = Path("candidate")
        folder = self.make_wheels(root)
        expected = {p.relative_to(root): p.read_bytes() for p in root.glob("*/*")}
        (folder / "unrelated.txt").touch()
        output = Path("plan/artifacts")
        self.assertTrue(release_wheels.stage(root, output, "0.6.2"))
        self.assertEqual(
            {p.relative_to(output): p.read_bytes() for p in output.glob("*/*")},
            expected,
        )

    def test_stage_rejects_the_entire_set_on_any_mismatch(self):
        for problem in (
            "missing",
            "extra",
            "version",
            "catalog",
            "corrupt",
            "metadata",
        ):
            with self.subTest(problem=problem):
                root = Path(problem)
                folder = self.make_wheels(root)
                wheel = next(folder.glob("*.whl"))
                if problem == "missing":
                    wheel.unlink()
                elif problem == "extra":
                    (folder / "other.whl").touch()
                elif problem == "version":
                    wheel.rename(folder / wheel.name.replace("0.6.2", "0.6.1"))
                elif problem == "catalog":
                    (folder / "catalog-revision.txt").write_text("f" * 16)
                elif problem == "corrupt":
                    wheel.write_bytes(b"invalid archive")
                else:
                    with ZipFile(wheel, "w") as archive:
                        archive.writestr(
                            "strato-0.6.2.dist-info/METADATA",
                            "Name: strato\nVersion: 0.6.1\n",
                        )
                output = Path("plan/artifacts")
                self.assertFalse(release_wheels.stage(root, output, "0.6.2"))
                self.assertFalse(output.exists())

    def test_versions(self):
        self.assertEqual(release.choose_version("v1.0.0", "0.3.2", "patch"), "1.0.0")
        self.assertEqual(release.choose_version("winter", "0.3.2", "minor"), "0.4.0")
        self.assertEqual(release.choose_version("winter", "0.3.2", "patch"), "0.3.3")
        for tag in (
            "v0.3.2",
            "0.3.1",
            "01.3.1",
            "v1.0",
            "v1.0.0rc1",
            "--help",
            "bad/tag",
        ):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                release.choose_version(tag, "0.3.2", "minor")

    def test_previous_stable_release(self):
        records = [
            dict(PREVIOUS, id=3, draft=True),
            dict(PREVIOUS, id=5, prerelease=True),
            CURRENT,
            PREVIOUS,
            dict(CURRENT, id=7),
        ]
        self.assertEqual(release.previous_release(records, CURRENT), PREVIOUS)

    def test_stamp_only_workspace_members(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
        for name in [
            "Cargo.toml",
            "Cargo.lock",
            *(m + "/Cargo.toml" for m in workspace["members"]),
        ]:
            Path(name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, name)
        release.stamp("2.3.4")
        self.assertEqual(
            tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"][
                "version"
            ],
            "2.3.4",
        )
        locked = tomllib.loads(Path("Cargo.lock").read_text())["package"]
        original = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
        for package in original:
            if "crates/" + package["name"] in workspace["members"]:
                package["version"] = "2.3.4"
        self.assertEqual(locked, original)

    def test_git_history_since_tag(self):
        def git(*args):
            return subprocess.check_output(["git", *args], text=True).strip()

        git("init", "-q", "-b", "main")
        git("config", "user.email", "test@example.org")
        git("config", "user.name", "Release test")
        git("config", "commit.gpgSign", "false")
        git("commit", "--allow-empty", "-m", "feat!: previous release")
        git("tag", "autumn")
        self.assertEqual(release.changes_since("autumn", "HEAD"), [])
        git("commit", "--allow-empty", "-m", "Fix docs")
        direct = git("rev-parse", "HEAD")
        git("commit", "--allow-empty", "-m", "Fix invalid input (#12)")
        git("switch", "-q", "-c", "feature")
        git("commit", "--allow-empty", "-m", "Internal implementation")
        git("switch", "-q", "main")
        git(
            "merge",
            "--no-ff",
            "feature",
            "-m",
            "Merge pull request #13 from example/feature",
            "-m",
            "feat(cli): print details",
        )
        changes = release.changes_since("autumn", "HEAD")
        self.assertEqual(
            [(change.subject, change.pr) for change in changes],
            [
                ("feat(cli): print details", "13"),
                ("Fix invalid input", "12"),
                ("Fix docs", None),
            ],
        )
        self.assertEqual(release.version_bump(changes), "minor")
        body = release.notes(changes, "autumn", SHA)
        self.assertIn("/pull/12", body)
        self.assertIn("/pull/13", body)
        self.assertIn("/commit/" + direct, body)
        self.assertNotIn("Internal implementation", body)
        self.assertNotIn("previous release", body)

    def test_feature_and_maintenance_rules(self):
        for title in [
            "feat: lint",
            "feat(cli): lint",
            "Add a check",
            "Introduce rules",
            "Redesign output",
        ]:
            with self.subTest(title=title):
                self.assertEqual(release.version_bump([Change(SHA, title)]), "minor")
        for title in [
            "Fix a bug",
            "Address a typo",
            "docs: Add details",
            "refactor: move features",
        ]:
            with self.subTest(title=title):
                self.assertEqual(release.version_bump([Change(SHA, title)]), "patch")

    def test_breaking_markers_take_priority(self):
        for change in [
            Change(SHA, "fix!: changed"),
            Change(SHA, "feat(cli)!: remove option"),
            Change(SHA, "Change command", "Details\n\nBREAKING CHANGE: removed"),
            Change(SHA, "Change command", "BREAKING-CHANGE: removed"),
        ]:
            with self.subTest(change=change):
                bump = release.version_bump([Change(SHA, "Add a feature"), change])
                self.assertEqual(
                    release.choose_version("winter", "0.3.2", bump), "0.4.0"
                )
                self.assertEqual(
                    release.choose_version("winter", "1.3.2", bump), "2.0.0"
                )
                self.assertEqual(
                    release.choose_version("v1.3.3", "1.3.2", bump), "1.3.3"
                )

    def run_plan(self, current):
        with (
            patch("release.command", return_value=SHA),
            patch("release.subprocess.run"),
            patch("release.github", side_effect=[current, [[current, PREVIOUS]]]),
            patch(
                "release.urlopen",
                return_value=io.BytesIO(b'{"info":{"version":"0.3.1"}}'),
            ),
            patch(
                "release.changes_since",
                return_value=[Change(SHA, "Add support", pr="3"), Change(SHA, "Docs")],
            ) as changes,
        ):
            release.plan(current, SHA)
            return changes

    def test_blank_release(self):
        changes = self.run_plan(CURRENT)
        changes.assert_called_once_with("autumn", SHA)
        self.assertEqual(Path("output").read_text(), "version=0.4.0\n")
        body = Path("notes.md").read_text()
        self.assertIn("Add support", body)
        self.assertIn("/pull/3", body)
        self.assertIn("/commit/" + SHA, body)
        self.assertIn("/compare/autumn..." + SHA, body)

    def test_explicit_version_and_supplied_notes(self):
        changes = self.run_plan(dict(CURRENT, tag_name="v0.5.0", body="Custom"))
        changes.assert_not_called()
        self.assertEqual(Path("output").read_text(), "version=0.5.0\n")
        self.assertEqual(Path("notes.md").read_text(), "")

    def test_automatic_version_with_supplied_notes(self):
        self.run_plan(dict(CURRENT, body="Custom"))
        self.assertEqual(Path("output").read_text(), "version=0.4.0\n")
        self.assertEqual(Path("notes.md").read_text(), "")

    def test_finish_preserves_edits_and_uploads_index_last(self):
        Path("notes.md").write_text("Generated")
        Path("release").mkdir()
        Path("release/wheels.html").touch()
        Path("release/strato-0.4.0-py3-none-win_amd64.whl").touch()
        for live in (
            CURRENT,
            dict(CURRENT, name="Custom", body="Written during build"),
        ):
            with (
                patch("release.github", return_value=live) as gh,
                patch("release.command", return_value=SHA),
                patch("release.subprocess.run") as run,
            ):
                release.finish(CURRENT, SHA, "0.4.0")
                if live["body"]:
                    gh.assert_called_once_with("releases/4")
                else:
                    self.assertEqual(
                        gh.call_args,
                        call(
                            "releases/4",
                            "--method",
                            "PATCH",
                            "-f",
                            "body=Generated",
                            "-f",
                            "name=Strato v0.4.0",
                        ),
                    )
                self.assertEqual(run.call_args.args[0][-1], "release/wheels.html")

    def test_changed_or_completed_release_stops(self):
        for live in (
            dict(CURRENT, tag_name="other"),
            dict(CURRENT, prerelease=True),
            dict(CURRENT, assets=[{"name": "wheels.html"}]),
        ):
            with (
                patch("release.command", return_value=SHA),
                self.assertRaises(ValueError),
            ):
                release.validate(CURRENT, live, SHA)
        with (
            patch("release.command", return_value="different"),
            self.assertRaises(ValueError),
        ):
            release.validate(CURRENT, CURRENT, SHA)

    def test_untrusted_titles_are_literal_text(self):
        body = release.notes(
            [Change(SHA, "Fix [docs](https://invalid.test) @all <img>")], None, SHA
        )
        self.assertIn(r"Fix \[docs\]", body)
        self.assertNotIn("@all", body)
        self.assertNotIn("<img>", body)
        self.assertNotIn("invalid.test", body)

    def test_long_history_still_counts_early_features(self):
        changes = [Change(SHA, "Fix " + "x" * 200)] * 300 + [Change(SHA, "Add support")]
        self.assertEqual(release.version_bump(changes), "minor")
        body = release.notes(changes, "autumn", SHA)
        self.assertLess(len(body.encode()), 65536)
        self.assertIn("See all commits", body)
        self.assertIn("/compare/autumn...", body)
