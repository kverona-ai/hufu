"""Brings the text of published releases in step with doc/releases/<tag>.md.

A release's text is the file's text followed by GitHub's generated list of changes. When the file
was corrected after the release, the part before the list is replaced; the list stays. The release
being published now ($TAG) is left alone, and so is every release whose text already matches.
`latest` is never moved by this. With DRY_RUN=1 it only prints what it would change.
"""

import json
import os
import pathlib
import subprocess
import sys
import tempfile

GENERATED = "\n## What's Changed"


def release(repo: str, tag: str) -> dict | None:
    view = subprocess.run(["gh", "api", f"repos/{repo}/releases/tags/{tag}"], capture_output=True, text=True)
    return json.loads(view.stdout) if view.returncode == 0 else None


def main() -> int:
    repo = os.environ.get("GITHUB_REPOSITORY", "kverona-ai/hufu")
    now = os.environ.get("TAG", "")
    dry = os.environ.get("DRY_RUN") == "1"
    for path in sorted(pathlib.Path("doc/releases").glob("v*.md")):
        tag = path.stem
        if tag == now:
            continue
        found = release(repo, tag)
        if found is None:
            continue
        body = (found.get("body") or "").replace("\r", "")
        cut = body.find(GENERATED)
        written, generated = (body, "") if cut < 0 else (body[:cut], body[cut:].lstrip("\n"))
        text = path.read_text(encoding="utf-8").replace("\r", "").rstrip()
        if written.rstrip() == text:
            continue
        print(f"{tag}: the release text differs from {path}; replacing it")
        if dry:
            continue
        new = f"{text}\n\n\n{generated}" if generated else f"{text}\n"
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as f:
            json.dump({"body": new, "make_latest": "false"}, f)
        subprocess.run(
            ["gh", "api", "-X", "PATCH", f"repos/{repo}/releases/{found['id']}", "--input", f.name],
            check=True,
            stdout=subprocess.DEVNULL,
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
