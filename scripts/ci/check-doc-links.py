"""Check inline local links, images and heading anchors in project Markdown."""

from functools import lru_cache
from html import unescape
from pathlib import Path
import posixpath
import re
import subprocess
import sys
from urllib.parse import unquote, urlsplit


@lru_cache(maxsize=None)
def contents(path):
    # Preserve line numbers and skip links in fenced examples.
    source = Path(path).read_text(encoding="utf-8")
    return re.sub(r"^ {0,3}(`{3,}|~{3,})[^\n]*\n.*?^ {0,3}\1[ \t]*$",
                  lambda match: "\n" * match[0].count("\n"), source, flags=re.M | re.S)


@lru_cache(maxsize=None)
def anchors(path):
    body = contents(path)
    result = set(re.findall(r'<a\b[^>]*?(?:name|id)="([^"]+)"', body))
    for title in re.findall(r"^#{1,6} +(.+)", body, re.M):
        title = unescape(re.sub(r"!?\[([^]]*)\]\([^)]+\)|<[^>]+>", r"\1", title)).strip().lower()
        key = re.sub(r"[^\w -]", "", title).replace(" ", "-")
        slug = key
        suffix = 0
        while slug in result:
            suffix += 1
            slug = f"{key}-{suffix}"
        result.add(slug)
    return result


def check():
    # Include contributors' new files before staging. Ignored build products
    # must never satisfy a link that would break in a fresh checkout.
    names = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    ).decode("utf-8", errors="surrogateescape")
    files = {name for name in names.split("\0") if name and Path(name).is_file()}
    folders = {parent.as_posix() for name in files for parent in Path(name).parents}
    docs = sorted(path for path in files if path.endswith(".md") and not Path(path).is_symlink())
    links = re.compile(r'\]\(([^\s()]+)\)|(?:src|href)="([^"]+)"')
    checked = bad = 0
    for doc in docs:
        for number, line in enumerate(contents(doc).splitlines(), 1):
            for inline, html in links.findall(line):
                link = inline or html
                url = urlsplit(link)
                if url.scheme or url.netloc:
                    continue
                path = unquote(url.path)
                target = posixpath.normpath(posixpath.join(posixpath.dirname(doc), path)) if path else doc
                fragment = unquote(url.fragment)
                checked += 1
                if target not in files and target not in folders:
                    reason = "file or directory"
                elif target in docs and fragment and fragment not in anchors(target):
                    reason = "anchor"
                else:
                    continue
                bad += 1
                print(f"{doc}:{number}: Missing {reason} for {link}")
    print(f"Checked {checked} local links in {len(docs)} Markdown files. {bad} unresolved.")
    return bool(bad)


if __name__ == "__main__":
    sys.exit(check())
