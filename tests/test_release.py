"""Exercise release behavior without writing to GitHub or PyPI."""

import io
import os
import shutil
import sys
import tempfile
import tomllib
import unittest
from contextlib import chdir
from pathlib import Path
from unittest.mock import call, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import release
import release_notes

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
                GITHUB_REPOSITORY="tasercake/strato",
                GITHUB_OUTPUT="output",
            )
        )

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

    def test_prs_are_deduplicated_and_direct_commits_survive(self):
        pr = {
            "merged_at": "today",
            "base": {"ref": "main"},
            "title": "Fix parsing",
            "number": 3,
        }
        with (
            patch("release.command", return_value="a First\nb Second\nc Docs"),
            patch("release.github", side_effect=[[pr], [pr], []]),
        ):
            changes = release.changes_since("autumn", SHA)
        self.assertEqual(changes, [("pull/3", "Fix parsing"), ("commit/c", "Docs")])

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
                return_value=[("pull/3", "Add support"), ("commit/" + SHA, "Docs")],
            ) as changes,
            patch(
                "release_notes.summarize",
                return_value=("minor", {0: "New checks are available."}),
            ) as model,
        ):
            release.plan(current, SHA)
            return changes, model

    def test_blank_release(self):
        changes, model = self.run_plan(CURRENT)
        changes.assert_called_once_with("autumn", SHA)
        model.assert_called_once_with(["Add support", "Docs"])
        self.assertEqual(Path("output").read_text(), "version=0.4.0\n")
        body = Path("notes.md").read_text()
        self.assertIn("New checks are available.", body)
        self.assertIn("/pull/3", body)
        self.assertIn("/commit/" + SHA, body)
        self.assertIn("/compare/autumn..." + SHA, body)

    def test_exact_tag_and_notes_need_no_model(self):
        _, model = self.run_plan(dict(CURRENT, tag_name="v0.5.0", body="Custom"))
        model.assert_not_called()
        self.assertEqual(Path("output").read_text(), "version=0.5.0\n")
        self.assertEqual(Path("notes.md").read_text(), "")

    def test_finish_preserves_edits_and_uploads_index_last(self):
        Path("notes.md").write_text("Generated")
        Path("release").mkdir()
        Path("release/wheels.html").touch()
        Path("release/overrides.json").touch()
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

    def test_offline_fallback(self):
        with patch("release_notes.download", side_effect=OSError):
            self.assertEqual(release_notes.summarize(["Docs"]), ("patch", {}))
        body = release.notes(
            [("commit/" + SHA, "Fix [docs](https://invalid.test) @all")], None, SHA, {}
        )
        self.assertIn("Fix docs", body)
        self.assertNotIn("@all", body)
        self.assertNotIn("invalid.test", body)

    def test_one_summary_per_source_and_any_feature_bumps_minor(self):
        with (
            patch("release_notes.download"),
            patch("release_notes.subprocess.run"),
            patch(
                "release_notes.infer",
                side_effect=[
                    ("minor", "Strato checks notebooks."),
                    ValueError("Bad response"),
                    ("patch", "Fix a crash."),
                ],
            ) as infer,
        ):
            titles = ["Add notebooks", "Docs", "Fix crash"]
            bump, summaries = release_notes.summarize(titles)
        self.assertEqual(bump, "minor")
        self.assertEqual(summaries, {0: "Strato checks notebooks.", 2: "Fix a crash."})
        self.assertEqual(
            [invocation.args[1] for invocation in infer.call_args_list], titles
        )

    def test_parse_summary_without_passing_workflow_credentials(self):
        with patch("release_notes.subprocess.run") as run:
            run.return_value.stdout = (
                "Feature\nStrato now checks notebooks. [end of text]\n"
            )
            self.assertEqual(
                release_notes.infer(Path("."), "Add notebooks"),
                ("minor", "Strato now checks notebooks."),
            )
            self.assertNotIn("GH_TOKEN", run.call_args.kwargs["env"])

    def test_reject_incomplete_or_invalid_model_output(self):
        with patch("release_notes.subprocess.run") as run:
            for reply in (
                "patch\nPartial response",
                "major\nInvalid output [end of text]",
                "patch [end of text]",
            ):
                run.return_value.stdout = reply
                with self.assertRaises(ValueError):
                    release_notes.infer(Path("."), "Docs")
