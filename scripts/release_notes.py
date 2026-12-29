#!/usr/bin/env python3
"""Write the GitHub Release body: the CHANGELOG section plus the Artifacts block.

Exit codes: 0 written, 1 cannot build a valid body, 2 usage, 3 no section for
the version (the caller may retry with another CHANGELOG).
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

# GitHub rejects bodies over 125,000 characters. UTF-8 bytes are never fewer
# than characters, so a byte limit is safe however GitHub counts them.
LIMIT_BYTES = 125_000
PRIORITY = ("### Breaking", "### Upgrade notes", "### Security")
BUNDLE_MARKER = re.compile(r"(?m)^[ \t]*<!--\s*cc-lb-auth-bundle:\{.*?\}\s*-->[ \t]*\n?")


class MissingSection(ValueError):
    pass


def size(text: str) -> int:
    return len(text.encode("utf-8"))


def changelog_section(changelog: str, version: str) -> str:
    match = re.search(
        rf"^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^## \[|^\[[^\]\n]+\]: |\Z)",
        changelog,
        re.MULTILINE | re.DOTALL,
    )
    if match is None or not match[1].strip():
        raise MissingSection(f"CHANGELOG has no '## [{version}]' section with content")
    return match[1].strip()


def release_body(changelog: str, version: str, draft_body: str, url: str, limit: int = LIMIT_BYTES) -> str:
    section = changelog_section(changelog, version)
    artifacts = BUNDLE_MARKER.sub("", draft_body).strip()
    if not artifacts:
        raise ValueError("draft Release body has no Artifacts block")
    tail = f"\n\n{artifacts}\n"
    if size(section + tail) <= limit:
        return section + tail

    head = f"> These notes are shortened. Read the [complete {version} changelog]({url})."
    blocks = [b.strip() for b in re.split(r"(?m)^(?=### )", section) if b.strip()]
    # Stable sort: priority headings first, the rest in CHANGELOG order.
    blocks.sort(key=lambda b: PRIORITY.index(t) if (t := b.split("\n", 1)[0].strip()) in PRIORITY else len(PRIORITY))
    entries: list[tuple[str, str]] = []
    for block in blocks:
        first, *rest = re.split(r"\n+(?=- )", block)
        entries += [(first, entry) for entry in rest] or [(first, "")]

    body, heading = head, None
    for index, (title, entry) in enumerate(entries):
        added = ("" if title == heading else f"\n\n{title}\n") + (f"\n{entry}" if entry else "")
        note = f"\n\n[{len(entries) - index} more entries]({url})"
        if size(body + added + note + tail) > limit:
            if title.split("\n", 1)[0].strip() in PRIORITY:
                raise ValueError(f"'{title}' does not fit in {limit} bytes; shorten the CHANGELOG")
            return body + note + tail
        body, heading = body + added, title
    return body + tail


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--changelog", required=True, type=Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--draft-body", required=True, type=Path)
    parser.add_argument("--url", required=True, help="complete CHANGELOG, linked when shortened")
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    try:
        body = release_body(
            args.changelog.read_text(encoding="utf-8"),
            args.version,
            args.draft_body.read_text(encoding="utf-8"),
            args.url,
        )
    except MissingSection as error:
        print(error, file=sys.stderr)
        return 3
    except (OSError, ValueError) as error:
        print(f"::error::{error}", file=sys.stderr)
        return 1
    args.output.write_text(body, encoding="utf-8")
    print(f"release body: {len(body)} characters, {size(body)} bytes (limit {LIMIT_BYTES})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
