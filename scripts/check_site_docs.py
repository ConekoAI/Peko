#!/usr/bin/env python3
"""Check the website's guides in docs/site/.

English is the source. A translation's first line names the English text
it was made from (`<!-- en: <hash> -->`, the first 12 hex characters of the
SHA-256 of `en/<page>.md`). This fails when an English page has changed
since a translation was made, and prints the line to set once the
translation is updated.

    python3 scripts/check_site_docs.py
"""
import hashlib
import re
import sys
from pathlib import Path

SITE = Path(__file__).resolve().parent.parent / "docs" / "site"


def main() -> int:
    problems = []
    english = {p.name: p for p in sorted((SITE / "en").glob("*.md"))}
    for name, page in english.items():
        if not page.read_text(encoding="utf-8").startswith("# "):
            problems.append(f"en/{name} must start with its title (`# ...`)")
    for lang in sorted(p for p in SITE.iterdir() if p.is_dir() and p.name != "en"):
        for page in sorted(lang.glob("*.md")):
            source = english.get(page.name)
            if source is None:
                problems.append(f"{lang.name}/{page.name} has no en/{page.name}")
                continue
            want = hashlib.sha256(source.read_bytes()).hexdigest()[:12]
            mark = re.match(r"<!-- en: ([0-9a-f]+) -->\n", page.read_text(encoding="utf-8"))
            if not mark or mark.group(1) != want:
                problems.append(
                    f"{lang.name}/{page.name} was translated from an older en/{page.name}: "
                    f"update it, then set its first line to <!-- en: {want} -->"
                )
    for problem in problems:
        print(problem, file=sys.stderr)
    if not problems:
        print(f"ok: {len(english)} English pages, translations in step")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
