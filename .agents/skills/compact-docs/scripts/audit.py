# /// script
# dependencies = ["markdown-it-py>=3,<5"]
# ///
"""Report structural findings in Runner's tracked Markdown without editing files."""

from collections import Counter, defaultdict
from pathlib import Path
import posixpath
import re
import subprocess
from urllib.parse import unquote, urlsplit

from markdown_it import MarkdownIt


ROOT = Path(__file__).resolve().parents[4]
INDEXES = (
    "docs/features",
    "docs/features/archive",
    "docs/impls",
    "docs/impls/archive",
    "docs/tech",
    "docs/tests/regression",
    "docs/guide",
    "docs/guide/zh-CN",
)
CODE_PATH = re.compile(
    r"(?:crates/runner-[\w-]+|docs|script|\.github|\.agents)/[\w./-]+\.(?:md|rs|py|sql|toml|ya?ml)"
)


def category(path):
    if path.startswith(("docs/tests/archive/", "docs/tests/runs/")):
        return "Test records"
    if path.startswith(("docs/features/archive/", "docs/impls/archive/")):
        return "Archived specs, plans and logs"
    if path.startswith("docs/tests/regression/"):
        return "Live regression suite"
    if path.startswith("docs/guide/"):
        return "Generated CLI" if path.endswith("/reference/cli.md") else "Guide"
    if path.startswith(("docs/features/", "docs/impls/")):
        return "Planning and briefs"
    if path.startswith("docs/"):
        return "Other docs"
    return "Outside docs/"


def local_target(source, href):
    url = urlsplit(href)
    if url.scheme or url.netloc or url.path.startswith("/"):
        return None
    path = posixpath.join(posixpath.dirname(source), unquote(url.path)) if url.path else source
    return posixpath.normpath(path), unquote(url.fragment)


def add_heading(used, title):
    base = re.sub(r"[^\w -]", "", title.lower()).replace(" ", "-")
    slug = base
    n = 0
    while slug in used:
        n += 1
        slug = f"{base}-{n}"
    used.add(slug)


def largest_section(data, sections):
    if not sections:
        return ""
    lines = data.splitlines(keepends=True)
    ends = [start for start, _ in sections[1:]] + [len(lines)]
    size, title = max(
        (sum(map(len, lines[start:end])), title) for (start, title), end in zip(sections, ends)
    )
    return f"  ({size:,} bytes under {title})"


def audit(root=ROOT):
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=root).decode().split("\0")
    tracked = {p for p in files if p and (root / p).is_file()}
    targets = tracked | {parent.as_posix() for p in tracked for parent in Path(p).parents}
    parser = MarkdownIt().enable(["table", "strikethrough"])
    pages, counts, totals = {}, Counter(), Counter()
    links, paths = [], []
    headings, outbound, paragraphs = defaultdict(set), defaultdict(set), defaultdict(list)

    for path in sorted(tracked):
        if (
            not path.endswith(".md")
            or path.startswith("vendor/libghostty-vt/")
            or (root / path).is_symlink()
        ):
            continue
        group = category(path)
        data = (root / path).read_bytes()
        counts[group] += 1
        totals[group] += len(data)
        review = group in {"Other docs", "Planning and briefs", "Outside docs/", "Guide"}
        sections = []
        tokens = parser.parse(data.decode("utf-8"))
        for i, block in enumerate(tokens):
            if block.type != "inline":
                continue
            line = block.map[0] + 1
            parent = tokens[i - 1]
            if parent.type == "heading_open":
                title = "".join(t.content for t in block.children)
                add_heading(headings[path], title)
                if parent.tag == "h2":
                    sections.append((block.map[0], title))
            if review and parent.type == "paragraph_open" and len(block.content) >= 180:
                paragraphs[" ".join(block.content.split())].append(f"{path}:{line}")
            for token in block.children:
                if token.type in ("softbreak", "hardbreak"):
                    line += 1
                elif token.type in ("link_open", "image"):
                    href = token.attrs.get("href") or token.attrs.get("src", "")
                    target = local_target(path, href)
                    if target:
                        outbound[path].add(target[0])
                        links.append((f"{path}:{line}", unquote(href), *target))
                elif review and token.type == "code_inline":
                    if CODE_PATH.fullmatch(token.content) and token.content not in tracked:
                        paths.append((f"{path}:{line}", token.content))
        if review:
            pages[path] = len(data), largest_section(data, sections)

    print(f"{sum(counts.values())} first-party Markdown files, {sum(totals.values()):,} bytes")
    for group, size in totals.most_common():
        print(f"{counts[group]:4}  {size:10,}  {group}")
    print("\nLargest pages outside archives, runs, regression and generated CLI")
    for path in sorted(pages, key=pages.get, reverse=True)[:10]:
        size, section = pages[path]
        print(f"{size:10,}  {path}{section}")

    print(f"\nChecking {len(links)} relative links and images")
    for location, href, target, fragment in links:
        if target not in targets:
            print(f"Missing target  {location}  {href}")
        elif fragment and target.endswith(".md") and fragment not in headings[target]:
            print(f"Check fragment  {location}  {href}")
    for path in sorted(tracked):
        directory, name = posixpath.split(path)
        if path.startswith("docs/guide/"):
            directory = "docs/guide/zh-CN" if path.startswith("docs/guide/zh-CN/") else "docs/guide"
        if directory in INDEXES and name.endswith(".md") and name != "README.md":
            index = directory + "/README.md"
            if path not in outbound[index]:
                print(f"Check index  {index}  {path}")
    for location, path in paths:
        print(f"Check inline path  {location}  {path}")
    repeats = [(len(text), places) for text, places in paragraphs.items() if len(places) > 1]
    print(f"\nRepeated paragraphs of 180+ characters ({len(repeats)}), showing up to five")
    for length, places in sorted(repeats, reverse=True)[:5]:
        print(f"{length} characters  {', '.join(places)}")


if __name__ == "__main__":
    audit()
