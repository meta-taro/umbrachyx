"""Tests for guard.py, each in a throwaway git repository.

Run with:  python3 -m unittest discover -s .githooks -p 'test_*.py'
"""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

GUARD = Path(__file__).resolve().parent / "guard.py"

# Joined at run time so that this file does not itself hold the phrases the
# guard refuses, and can be edited under the same guard without an exception.
ORDERED = "の" + "指示"
ASKED = "の" + "依頼"


class Repo:
    def __init__(self, root: Path, deny: Path):
        self.root = root
        self.env = dict(os.environ, UMBRACHYX_DENY_WORDS=str(deny))

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True,
                       capture_output=True, env=self.env)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def stage(self, name, text):
        self.write(name, text)
        self.git("add", name)

    def guard(self, *args, stdin=None):
        return subprocess.run(
            [sys.executable, "-I", str(GUARD), *args], cwd=self.root,
            input=stdin, capture_output=True, text=True, env=self.env)


class GuardTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name).resolve()
        self.base = base
        self.deny = base / "deny-words.txt"
        self.deny.write_text("forbiddenword\nsecret[.]name\n", encoding="utf-8")
        root = base / "repo"
        root.mkdir()
        self.repo = Repo(root, self.deny)
        self.repo.git("init", "-q")
        self.repo.git("config", "user.email", "test@example.invalid")
        self.repo.git("config", "user.name", "test")
        self.repo.git("config", "core.hooksPath", "/dev/null")
        self.repo.write(".gitignore", "/notes/\n")
        self.repo.stage("README.md", "start\n")
        self.repo.git("commit", "-q", "-m", "start")

    def tearDown(self):
        self.tmp.cleanup()

    def tool(self, tool_input, tool_name="Write"):
        payload = json.dumps({"tool_name": tool_name, "tool_input": tool_input})
        return self.repo.guard("tool", stdin=payload)

    def message(self, text):
        path = self.repo.write(".git/MSG", text)
        return self.repo.guard("message", str(path))


class ToolHookTest(GuardTest):
    def test_a_write_holding_a_listed_word_is_stopped(self):
        out = self.tool({"file_path": str(self.repo.root / "a.md"),
                         "content": "made with forbiddenword\n"})
        self.assertEqual(out.returncode, 2, out.stderr)
        self.assertIn("forbiddenword", out.stderr)

    def test_a_clean_write_passes(self):
        out = self.tool({"file_path": str(self.repo.root / "a.md"),
                         "content": "nothing to see\n"})
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_an_edit_and_a_multi_edit_are_read_too(self):
        path = str(self.repo.root / "a.rs")
        edit = self.tool({"file_path": path, "old_string": "x",
                          "new_string": "let secret.name = 1;"}, "Edit")
        multi = self.tool({"file_path": path, "edits": [
            {"old_string": "a", "new_string": "fine"},
            {"old_string": "b", "new_string": "forbiddenword"}]}, "MultiEdit")
        self.assertEqual(edit.returncode, 2, edit.stderr)
        self.assertEqual(multi.returncode, 2, multi.stderr)

    def test_a_comment_naming_who_asked_is_stopped(self):
        cases = (("a.rs", f"// 管理者{ORDERED}で外した\n"),
                 ("a.sh", f"# 前の利用者{ASKED}\n"))
        for name, text in cases:
            out = self.tool({"file_path": str(self.repo.root / name),
                             "content": f"x = 1\n{text}"})
            self.assertEqual(out.returncode, 2, text)

    def test_a_comment_dated_and_nothing_more_is_stopped(self):
        out = self.tool({"file_path": str(self.repo.root / "a.rs"),
                         "content": "// changed (2026-12-25)\nfn main() {}\n"})
        self.assertEqual(out.returncode, 2, out.stderr)

    def test_the_same_phrase_in_prose_outside_a_comment_passes(self):
        out = self.tool({"file_path": str(self.repo.root / "a.md"),
                         "content": f"利用者{ORDERED}。 (2026-12-25)\n"})
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_files_git_ignores_or_outside_the_repository_are_left_alone(self):
        ignored = self.tool({"file_path": str(self.repo.root / "notes" / "a.md"),
                             "content": "forbiddenword\n"})
        outside = self.tool({"file_path": str(self.base / "b.md"),
                             "content": "forbiddenword\n"})
        self.assertEqual(ignored.returncode, 0, ignored.stderr)
        self.assertEqual(outside.returncode, 0, outside.stderr)

    def test_a_missing_list_stops_writes_in_the_repository(self):
        self.deny.unlink()
        out = self.tool({"file_path": str(self.repo.root / "a.md"),
                         "content": "nothing to see\n"})
        self.assertEqual(out.returncode, 2, out.stderr)


class StagedTest(GuardTest):
    def test_a_staged_line_holding_a_listed_word_is_stopped(self):
        self.repo.stage("a.md", "made with forbiddenword\n")
        out = self.repo.guard("staged")
        self.assertEqual(out.returncode, 1, out.stderr)
        self.assertIn("a.md", out.stderr)

    def test_a_word_that_only_appears_inside_base64_passes(self):
        blob = "QUJD" * 40 + "forbiddenword" + "QUJD" * 40
        self.repo.stage("a.html", f'<img src="data:image/png;base64,{blob}">\n')
        out = self.repo.guard("staged")
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_a_staged_comment_naming_who_asked_is_stopped(self):
        self.repo.stage("a.rs", f"// 管理者{ORDERED}\nfn main() {{}}\n")
        out = self.repo.guard("staged")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_a_clean_staged_change_passes(self):
        self.repo.stage("a.md", "clean\n")
        self.assertEqual(self.repo.guard("staged").returncode, 0)


class MessageTest(GuardTest):
    BODY = "fix: keep the log open\n\nThe reader closed it before the last page.\n"

    def test_a_subject_with_no_body_is_stopped(self):
        out = self.message("fix: keep the log open\n")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_trailers_alone_are_not_a_body(self):
        out = self.message("fix: keep the log open\n\n"
                           "Co-Authored-By: someone <x@example.invalid>\n")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_a_subject_with_a_reason_passes(self):
        out = self.message(self.BODY)
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_a_merge_needs_no_body(self):
        out = self.message("Merge branch 'develop' into feat/x\n")
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_a_listed_word_in_the_message_is_stopped(self):
        out = self.message(self.BODY + "\nSeen by forbiddenword.\n")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_naming_who_asked_in_the_message_is_stopped(self):
        out = self.message(self.BODY + f"\n管理者{ORDERED}。\n")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_git_comment_lines_are_not_read(self):
        out = self.message(self.BODY + "# forbiddenword\n")
        self.assertEqual(out.returncode, 0, out.stderr)


class CommentIntentTest(GuardTest):
    BODY = "fix: keep the log open\n\nThe reader closed it before the last page.\n"

    def stage_two_comments(self):
        self.repo.stage("a.rs", "// The reader holds a weak handle.\n"
                                "// It must not keep the lock.\nfn a() {}\n\n"
                                "/* Windows locks other handles. */\nfn b() {}\n")

    def test_added_comments_without_a_section_are_stopped(self):
        self.stage_two_comments()
        out = self.message(self.BODY)
        self.assertEqual(out.returncode, 1, out.stderr)
        self.assertIn("2", out.stderr)

    def test_one_line_for_each_comment_passes(self):
        self.stage_two_comments()
        out = self.message(self.BODY + "\nComment intent:\n"
                           "- a.rs weak handle: why the lock is not held\n"
                           "- a.rs Windows: why the shared handle is read\n\n"
                           "Co-Authored-By: someone <x@example.invalid>\n")
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_a_count_that_does_not_match_is_stopped(self):
        self.stage_two_comments()
        out = self.message(self.BODY + "\nComment intent:\n- a.rs: one only\n")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_a_shebang_and_rust_attributes_are_not_comments(self):
        self.repo.stage("run.sh", "#!/bin/sh\necho hi\n")
        self.repo.stage("a.rs", "#[derive(Debug)]\nstruct A;\n")
        out = self.message(self.BODY)
        self.assertEqual(out.returncode, 0, out.stderr)


class ListTest(GuardTest):
    def test_a_list_with_words_passes(self):
        out = self.repo.guard("list")
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_an_empty_or_missing_list_fails(self):
        self.deny.write_text("\n", encoding="utf-8")
        empty = self.repo.guard("list")
        self.deny.unlink()
        missing = self.repo.guard("list")
        self.assertEqual(empty.returncode, 1, empty.stderr)
        self.assertEqual(missing.returncode, 1, missing.stderr)


class RangeTest(GuardTest):
    def test_a_pushed_commit_holding_a_listed_word_is_stopped(self):
        self.repo.stage("a.md", "forbiddenword\n")
        self.repo.git("commit", "-q", "-m", "docs: a\n\nWhy.")
        out = self.repo.guard("range", "HEAD~1", "HEAD")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_a_pushed_message_holding_a_listed_word_is_stopped(self):
        self.repo.stage("a.md", "clean\n")
        self.repo.git("commit", "-q", "-m", "docs: forbiddenword\n\nWhy.")
        out = self.repo.guard("range", "HEAD~1", "HEAD")
        self.assertEqual(out.returncode, 1, out.stderr)

    def test_a_clean_pushed_range_passes(self):
        self.repo.stage("a.md", "clean\n")
        self.repo.git("commit", "-q", "-m", "docs: a\n\nWhy.")
        out = self.repo.guard("range", "HEAD~1", "HEAD")
        self.assertEqual(out.returncode, 0, out.stderr)

    def test_a_public_log_names_the_file_but_not_the_word(self):
        self.repo.stage("a.md", "forbiddenword\n")
        self.repo.git("commit", "-q", "-m", "docs: secret.name\n\nWhy.")
        self.repo.env["UMBRACHYX_GUARD_HIDE_WORDS"] = "1"
        out = self.repo.guard("range", "HEAD~1", "HEAD")
        self.assertEqual(out.returncode, 1, out.stderr)
        self.assertIn("a.md", out.stderr)
        self.assertNotIn("forbiddenword", out.stderr)
        self.assertNotIn("secret.name", out.stderr)


if __name__ == "__main__":
    unittest.main()
