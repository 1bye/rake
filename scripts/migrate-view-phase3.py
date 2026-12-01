#!/usr/bin/env python3
"""Mechanical Phase 3 view migration helpers.

The script performs only source-preserving macro migrations. It prints manual
review items for semantic changes that cannot be proven locally, such as
backend-generic component signatures and GPUI-only event/style shapes.
"""

from __future__ import annotations

import argparse
import re
import sys
from dataclasses import dataclass
from pathlib import Path

RS_EXTENSIONS = {".rs"}


@dataclass
class Change:
    path: Path
    kind: str
    count: int


def insert_after_opening(source: str, start: int, insertion: str) -> tuple[str, bool]:
    """Insert after the delimiter following a macro bang at start."""
    index = start
    while index < len(source) and source[index] not in "([{":
        if not source[index].isspace():
            return source, False
        index += 1
    if index == len(source):
        return source, False
    return source[: index + 1] + insertion + source[index + 1 :], True


def migrate_source(source: str) -> tuple[str, dict[str, int]]:
    counts = {
        "native_view": len(re.findall(r"\brake::native_view!|\bnative_view!", source)),
        "zgx_view": len(re.findall(r"\brake_zgx::view!", source)),
    }

    source = re.sub(r"\brake::native_view!", "rake::view!", source)
    source = re.sub(r"(?<![:\w])native_view!", "view!", source)

    # Inject the explicit zgx backend selector immediately after the macro's
    # opening delimiter. Work from the end so byte offsets remain valid.
    matches = list(re.finditer(r"\brake_zgx::view!", source))
    for match in reversed(matches):
        source, inserted = insert_after_opening(source, match.end(), " zgx =>")
        if inserted:
            source = source[: match.start()] + "rake::view!" + source[match.end() :]
        else:
            counts["zgx_view"] -= 1

    return source, counts


def manual_review_items(source: str) -> list[str]:
    items = []
    if "Signal::entity" in source or ".entity()" in source:
        items.append("move portable Signal::entity/entity access behind the GPUI escape hatch")
    if re.search(r"<B\s*:\s*Backend>", source) and "gpui::Context" in source:
        items.append("replace GPUI context types in backend-generic components with neutral contexts")
    if "Vec<gpui::AnyElement>" in source:
        items.append("convert component children to Children<B>")
    if re.search(r"on:[a-z-]+\s*=\s*\{[^}]*\|[^,|]+,[^,|]+,[^,|]+\|", source):
        items.append("split three-argument GPUI handlers behind a native escape hatch")
    return items


def iter_files(paths: list[Path]) -> list[Path]:
    files = []
    for path in paths:
        if path.is_file() and path.suffix in RS_EXTENSIONS:
            files.append(path)
        elif path.is_dir():
            files.extend(
                item
                for item in path.rglob("*.rs")
                if "target" not in item.parts and not any(part.startswith(".") for part in item.parts)
            )
    return sorted(set(files))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+", type=Path)
    parser.add_argument("--write", action="store_true", help="rewrite files in place")
    args = parser.parse_args()

    changes: list[Change] = []
    manual: dict[Path, list[str]] = {}

    for path in iter_files(args.paths):
        original = path.read_text()
        migrated, counts = migrate_source(original)
        for kind, count in counts.items():
            if count:
                changes.append(Change(path, kind, count))
        items = manual_review_items(original)
        if items:
            manual[path] = items
        if args.write and migrated != original:
            path.write_text(migrated)

    for change in changes:
        action = "rewrote" if args.write else "would rewrite"
        print(f"{action}: {change.path}: {change.kind} ({change.count})")

    for path, items in manual.items():
        for item in items:
            print(f"manual review: {path}: {item}")

    if not changes and not manual:
        print("no phase 3 view migration work found")

    return 0


if __name__ == "__main__":
    sys.exit(main())
