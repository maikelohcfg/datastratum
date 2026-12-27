"""Check the actual Pages output, including app bookmarks and themed images."""

import json
import os
import re
import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit

ROOT = Path("site/.vitepress/dist")
BASE = "/datastratum/"
SITE = "https://maikelohcfg.github.io"
errors = []
images = set()
pages = {}


class Page(HTMLParser):
    def __init__(self, file):
        super().__init__()
        self.path = file.relative_to(ROOT).as_posix()
        self.links = []
        self.anchors = set()
        self.feed(file.read_text(encoding="utf-8"))
        self.close()

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.anchors.add(attrs["id"])
        for attr in ("href", "src"):
            url = attrs.get(attr)
            if url:
                self.links.append(url)
                if tag == "img" and url.startswith(BASE + "images/"):
                    if not attrs.get("alt", "").strip():
                        errors.append(f"{self.path} missing alt for {url}")
                    images.add(Path(url).name)


def check(source, url):
    link = urlsplit(urljoin(SITE + BASE + source, url))
    if link.scheme in ("mailto", "data") or link.hostname != urlsplit(SITE).hostname:
        return
    path = unquote(link.path)
    if not path.startswith(BASE) or ".." in path.split("/"):
        errors.append(f"{source} outside Pages base: {url}")
        return
    file = path[len(BASE):] or "index.html"
    if not (ROOT / file).is_file():
        errors.append(f"{source} missing file: {url}")
    elif link.fragment and (file not in pages or unquote(link.fragment) not in pages[file].anchors):
        errors.append(f"{source} missing heading: {url}")


for html in ROOT.rglob("*.html"):
    page = Page(html)
    pages[page.path] = page
for page in pages.values():
    for link in page.links:
        check(page.path, link)

topics = json.loads(Path("apps/desktop/src/help-topics.json").read_text(encoding="utf-8"))
for topic, entry in topics.items():
    path = entry["path"]
    if not re.fullmatch(r"[a-z0-9/-]+\.html(#[a-z0-9-]+)?", path) or not all(entry["steps"]):
        errors.append(f"Invalid help topic: {topic}")
    check("help-" + topic, path)

for file in Path("docs/images").glob("*-light.png"):
    if file.name not in images:
        errors.append(f"Unused screenshot: {file.name}")
    for variant in [file.name, file.name.replace("-light.png", "-dark.png")]:
        check("index.html", "images/" + variant)

if not pages or not images or not topics:
    errors.append("Missing pages, images or app topics")
if release := os.getenv("DOCS_RELEASE"):
    index = (ROOT / "index.html").read_text(encoding="utf-8")
    if release not in index:
        errors.append(f"Missing release label: {release}")
if errors:
    sys.exit("\n".join(sorted(set(errors))))
print(f"Verified {len(pages)} HTML files, {len(topics)} help links and {len(images)} screenshot pairs.")
