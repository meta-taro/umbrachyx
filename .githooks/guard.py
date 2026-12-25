#!/usr/bin/env python3
"""Keeps names and in-house terms out of what this public repository holds.

The words come from a list kept outside the repository, since the list is
itself made of the names it keeps out (UMBRACHYX_DENY_WORDS, by default
~/.claude/deny-words.txt; one extended regular expression a line).

  guard.py tool            Claude Code PreToolUse hook (Edit, Write,
                           MultiEdit); JSON on stdin, exit 2 to refuse
  guard.py staged          pre-commit: the lines a commit adds
  guard.py message <file>  commit-msg: the message, its body, and one
                           "Comment intent:" line for each comment added
  guard.py list            the list is there and not empty
  guard.py range <a> <b>   pre-push: what commits a..b add, and their messages
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Iterable, List, Optional, Sequence, Tuple

DEFAULT_LIST = Path.home() / ".claude" / "deny-words.txt"

# A long run of base64 (an embedded screenshot in a saved report) can spell
# any short word by chance, so such runs are not read.
BASE64_RUN = re.compile(r"[A-Za-z0-9+/=]{100,}")

# Who asked, or a date with nothing else: a comment says why, the history
# says who and when.
SOURCE_PHRASE = re.compile("の(指示|依頼|要望|指摘)")
DATE_ONLY = re.compile(r"[(（]\s*\d{4}-\d{2}-\d{2}\s*[)）]")

SLASH_FILES = {".rs", ".js", ".mjs", ".ts", ".css", ".c", ".h", ".go", ".swift"}
HASH_FILES = {".sh", ".py", ".yml", ".yaml", ".toml", ".rb", ".conf"}
HTML_FILES = {".html", ".htm", ".svg", ".xml"}
HOOK_NAMES = {"pre-commit", "commit-msg", "pre-push"}

TRAILER = re.compile(r"^[A-Za-z][A-Za-z-]*: \S")
INTENT_HEADS = ("Comment intent:", "コメントの意図:")


class ListMissing(Exception):
    pass


def deny_list() -> re.Pattern:
    path = Path(os.environ.get("UMBRACHYX_DENY_WORDS", str(DEFAULT_LIST)))
    try:
        words = [w.strip() for w in path.read_text(encoding="utf-8").splitlines()]
    except OSError:
        raise ListMissing(f"the list of words to keep out is not at {path}")
    words = [w for w in words if w]
    if not words:
        raise ListMissing(f"the list of words to keep out at {path} is empty")
    return re.compile("|".join(f"(?:{w})" for w in words))


def listed_words(pattern: re.Pattern, text: str) -> List[str]:
    found = sorted({m.group(0) for m in pattern.finditer(BASE64_RUN.sub(" ", text))})
    # A public CI log is read by anyone, and the runner masks only the whole
    # list, not each word in it, so there the word itself is not printed.
    if found and os.environ.get("UMBRACHYX_GUARD_HIDE_WORDS"):
        return ["(not shown in this log)"]
    return found


def comment_kind(path: str) -> Optional[str]:
    p = Path(path)
    if p.suffix in SLASH_FILES:
        return "slash"
    if p.suffix in HASH_FILES or p.name in HOOK_NAMES:
        return "hash"
    if p.suffix in HTML_FILES:
        return "html"
    return None


def is_comment(kind: Optional[str], line: str) -> bool:
    text = line.strip()
    if kind == "slash":
        return text.startswith(("//", "/*", "* ", "*/")) or text == "*"
    if kind == "hash":
        return text.startswith("#") and not text.startswith(("#!", "#["))
    if kind == "html":
        return text.startswith("<!--")
    return False


def source_problems(kind: Optional[str], lines: Iterable[str]) -> List[str]:
    found = []
    for line in lines:
        if not is_comment(kind, line):
            continue
        if SOURCE_PHRASE.search(line):
            found.append(f"a comment names who asked: {line.strip()}")
        elif DATE_ONLY.search(line):
            found.append(f"a comment carries a bare date: {line.strip()}")
    return found


def count_comments(kind: Optional[str], lines: Sequence[Optional[str]]) -> int:
    """Consecutive comment lines are one comment; None marks a break."""
    count, inside = 0, False
    for line in lines:
        now = line is not None and is_comment(kind, line)
        if now and not inside:
            count += 1
        inside = now
    return count


def written_text(tool_input: dict) -> str:
    parts = [tool_input.get("content"), tool_input.get("new_string")]
    parts += [e.get("new_string") for e in tool_input.get("edits") or []]
    return "\n".join(p for p in parts if isinstance(p, str))


def in_public_tree(path: Path) -> bool:
    root = Path(git_out(["rev-parse", "--show-toplevel"]).strip()).resolve()
    try:
        rel = path.resolve().relative_to(root)
    except ValueError:
        return False
    ignored = subprocess.run(["git", "check-ignore", "-q", "--no-index", str(rel)],
                             cwd=root, capture_output=True)
    return ignored.returncode != 0


def run_tool() -> int:
    payload = json.load(sys.stdin)
    tool_input = payload.get("tool_input") or {}
    path = tool_input.get("file_path")
    if not path or not in_public_tree(Path(path)):
        return 0
    try:
        pattern = deny_list()
    except ListMissing as e:
        return refuse(2, [str(e)])
    text = written_text(tool_input)
    problems = [f"holds a listed word: {w}" for w in listed_words(pattern, text)]
    problems += source_problems(comment_kind(path), text.splitlines())
    return refuse(2, [f"{path} {p}" for p in problems]) if problems else 0


def git_out(args: List[str], cwd: Optional[Path] = None) -> str:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                          text=True, encoding="utf-8", errors="replace").stdout


def added_lines(diff_args: List[str]) -> List[Tuple[str, List[Optional[str]]]]:
    """Each file a diff touches, with its added lines; None between hunks."""
    files: List[Tuple[str, List[Optional[str]]]] = []
    for line in git_out(["diff", "--no-color", "--no-ext-diff", "-U0", *diff_args]).splitlines():
        if line.startswith("+++ "):
            name = line[4:]
            files.append((name[2:] if name.startswith("b/") else name, []))
        elif line.startswith("@@") and files:
            files[-1][1].append(None)
        elif line.startswith("+") and files:
            files[-1][1].append(line[1:])
    return [(n, ls) for n, ls in files if n != "/dev/null"]


def diff_problems(pattern: re.Pattern, diff_args: List[str]) -> List[str]:
    problems = []
    for name, lines in added_lines(diff_args):
        text = [l for l in lines if l is not None]
        for word in listed_words(pattern, "\n".join(text)):
            problems.append(f"{name} adds a listed word: {word}")
        problems += [f"{name}: {p}" for p in source_problems(comment_kind(name), text)]
    return problems


def run_staged() -> int:
    try:
        pattern = deny_list()
    except ListMissing as e:
        return refuse(1, [str(e)])
    return refuse(1, diff_problems(pattern, ["--cached"]))


def message_lines(text: str) -> List[str]:
    return [l for l in text.splitlines() if not l.startswith("#")]


def intent_lines(lines: List[str]) -> Optional[int]:
    for i, line in enumerate(lines):
        if line.strip() in INTENT_HEADS:
            entries = 0
            for item in lines[i + 1:]:
                if not item.strip().startswith("- "):
                    break
                entries += 1
            return entries
    return None


def has_body(lines: List[str]) -> bool:
    for line in lines[1:]:
        text = line.strip()
        if text and not TRAILER.match(text) and text not in INTENT_HEADS \
                and not text.startswith("- "):
            return True
    return False


def message_problems(pattern: re.Pattern, text: str) -> List[str]:
    lines = message_lines(text)
    body = "\n".join(lines)
    problems = [f"the message holds a listed word: {w}" for w in listed_words(pattern, body)]
    if SOURCE_PHRASE.search(body):
        problems.append("the message names who asked; say why instead")
    subject = lines[0] if lines else ""
    if not subject.startswith("Merge ") and not has_body(lines):
        problems.append("the message has no body; say why the change is needed")
    return problems


def staged_comment_count() -> int:
    return sum(count_comments(comment_kind(n), ls) for n, ls in added_lines(["--cached"]))


def run_message(path: str) -> int:
    try:
        pattern = deny_list()
    except ListMissing as e:
        return refuse(1, [str(e)])
    text = Path(path).read_text(encoding="utf-8")
    problems = message_problems(pattern, text)
    added = staged_comment_count()
    given = intent_lines(message_lines(text)) or 0
    if added and given != added:
        problems.append(
            f"the commit adds {added} comment(s) but 'Comment intent:' has {given} "
            "line(s); give one '- file, comment: why it is needed' line for each")
    return refuse(1, problems)


def run_list() -> int:
    try:
        deny_list()
    except ListMissing as e:
        return refuse(1, [str(e)])
    return 0


def run_range(start: str, end: str) -> int:
    try:
        pattern = deny_list()
    except ListMissing as e:
        return refuse(1, [str(e)])
    problems = diff_problems(pattern, [f"{start}..{end}"])
    messages = git_out(["log", "--format=%H%n%B%x00", f"{start}..{end}"])
    for entry in filter(str.strip, messages.split("\0")):
        sha, _, body = entry.strip().partition("\n")
        for word in listed_words(pattern, body):
            problems.append(f"commit {sha[:9]} message holds a listed word: {word}")
    return refuse(1, problems)


def refuse(code: int, problems: List[str]) -> int:
    if not problems:
        return 0
    for p in problems:
        print(f"guard: {p}", file=sys.stderr)
    return code


def main(argv: List[str]) -> int:
    commands = {"tool": (run_tool, 0), "staged": (run_staged, 0),
                "message": (run_message, 1), "list": (run_list, 0),
                "range": (run_range, 2)}
    if not argv or argv[0] not in commands or len(argv) - 1 != commands[argv[0]][1]:
        print(__doc__, file=sys.stderr)
        return 2
    run, _ = commands[argv[0]]
    return run(*argv[1:])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
