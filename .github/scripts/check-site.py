#!/usr/bin/env python3
"""Checks the landing page's head, sitemap and structured data.

A missing canonical, a stale hreflang or a description that says something
the README no longer says still deploys without an error, and is noticed
only when a search result or a shared link looks wrong. This fails instead.

Run from the repository root:

    python3 .github/scripts/check-site.py            # check; exit 1 on a problem
    python3 .github/scripts/check-site.py --faq ja   # print the FAQPage JSON-LD
                                                     # for a page's visible FAQ

Only the standard library is used, so CI needs nothing installed.
"""

import json
import re
import sys
import xml.etree.ElementTree as ET
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SITE = ROOT / "site"
BASE_URL = "https://meta-taro.github.io/umbrachyx/"
GA_ID = "G-NQTG8SG4W4"
VERIFICATION = "rkE2Mg0ghcZ-H_UVv6_2hvQBgS3XpRj09SdzxDdAQlQ"
ROBOTS = "index,follow,max-image-preview:large"
MIN_EN_DESCRIPTION = 70
MIN_JA_DESCRIPTION = 40

# The one line that says what this is. Every surface below carries it word
# for word; change it here and on every surface in the same commit.
LINE = {
    "en": (
        "An in-memory database that keeps every change as history, where an AI "
        "agent's writes wait on a branch until a person approves them."
    ),
    "ja": (
        "すべての変更を履歴として持つインメモリのデータベースで、AI "
        "エージェントの書き込みは、人が承認するまで枝で待ちます。"
    ),
}
# The title is the brand and the line's first clause.
TITLE = {
    "en": "Umbrachyx — an in-memory database that keeps every change as history",
    "ja": "Umbrachyx — すべての変更を履歴として持つインメモリのデータベース",
}
PAGES = {
    "en": {"file": SITE / "index.html", "url": BASE_URL, "locale": "en_US"},
    "ja": {"file": SITE / "ja" / "index.html", "url": BASE_URL + "ja/", "locale": "ja_JP"},
}
HREFLANG = {"en": BASE_URL, "ja": BASE_URL + "ja/", "x-default": BASE_URL}
VOID = {"meta", "link", "img", "br", "hr", "input", "source", "wbr", "area", "base", "col"}


def squash(text):
    return re.sub(r"\s+", " ", text).strip()


class Page(HTMLParser):
    """Collects what the checks read: the head's tags, JSON-LD, headings,
    images, and the text of each FAQ entry."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.lang = None
        self.title = ""
        self.meta = {}
        self.links = []
        self.scripts = []
        self.jsonld = []
        self.headings = []
        self.images = []
        self.ids = set()
        self.faq = []
        self._stack = []
        self._buf = None
        self._in_faq = 0
        self._faq_item = None
        self._faq_bold = None
        self._text_parts = []

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if "id" in a:
            self.ids.add(a["id"])
        if tag == "html":
            self.lang = a.get("lang")
        elif tag == "meta":
            key = a.get("name") or a.get("property")
            if key:
                self.meta.setdefault(key, []).append(a.get("content", ""))
        elif tag == "link":
            self.links.append(a)
        elif tag == "img":
            self.images.append(a)
        elif tag == "script":
            self.scripts.append(a)
        if tag in ("title", "script") or re.fullmatch(r"h[1-6]", tag):
            self._buf = (tag, a, [])
        if tag == "section" and a.get("id") == "faq":
            self._in_faq = 1
        elif self._in_faq and tag not in VOID:
            self._in_faq += 1
        if self._in_faq and tag == "li":
            self._faq_item = {"q": [], "a": []}
        elif self._faq_item is not None and tag == "b" and not self._faq_item["q"]:
            self._faq_bold = True
        if tag not in VOID:
            self._stack.append(tag)

    def handle_endtag(self, tag):
        if self._buf and self._buf[0] == tag:
            name, attrs, parts = self._buf
            text = "".join(parts)
            if name == "title":
                self.title = squash(text)
            elif name == "script" and attrs.get("type") == "application/ld+json":
                self.jsonld.append(text)
            elif name.startswith("h"):
                self.headings.append((int(name[1]), squash(text)))
            self._buf = None
        if self._faq_item is not None and tag == "b" and self._faq_bold:
            self._faq_bold = False
        if self._faq_item is not None and tag == "li":
            self.faq.append(
                ("".join(self._faq_item["q"]).strip(), squash("".join(self._faq_item["a"])))
            )
            self._faq_item = None
        if self._in_faq and tag not in VOID:
            self._in_faq -= 1
        if self._stack and tag not in VOID:
            self._stack.pop()

    def handle_data(self, data):
        if self._buf:
            self._buf[2].append(data)
        if self._faq_item is not None:
            self._faq_item["q" if self._faq_bold else "a"].append(data)


def parse(path):
    page = Page()
    page.feed(path.read_text(encoding="utf-8"))
    return page


def faq_jsonld(page):
    return {
        "@context": "https://schema.org",
        "@type": "FAQPage",
        "mainEntity": [
            {
                "@type": "Question",
                "name": squash(q),
                "acceptedAnswer": {"@type": "Answer", "text": a},
            }
            for q, a in page.faq
        ],
    }


class Problems:
    def __init__(self):
        self.items = []

    def check(self, ok, where, message):
        if not ok:
            self.items.append(f"{where}: {message}")
        return ok


def one(page, key):
    values = page.meta.get(key, [])
    return values[0] if len(values) == 1 else None


def link_hrefs(page, rel):
    return [l.get("href") for l in page.links if rel in (l.get("rel") or "").split()]


def check_head(lang, spec, page, p):
    where = spec["file"].relative_to(ROOT)
    p.check(page.lang == lang, where, f"<html lang> is {page.lang!r}, not {lang!r}")
    p.check(page.title == TITLE[lang], where, f"title is {page.title!r}")
    for key in ("og:title", "twitter:title"):
        p.check(one(page, key) == TITLE[lang], where, f"{key} differs from the title")
    minimum = MIN_EN_DESCRIPTION if lang == "en" else MIN_JA_DESCRIPTION
    description = one(page, "description") or ""
    p.check(description.startswith(LINE[lang]), where, "description does not start with the line")
    p.check(len(description) >= minimum, where, f"description is under {minimum} characters")
    p.check(description.rstrip().endswith(("." , "。")), where, "description is not a sentence")
    for key in ("og:description", "twitter:description"):
        p.check(one(page, key) == description, where, f"{key} differs from the description")
    canonical = link_hrefs(page, "canonical")
    p.check(canonical == [spec["url"]], where, f"canonical is {canonical}")
    p.check(one(page, "og:url") == spec["url"], where, "og:url is not the canonical URL")
    p.check(one(page, "og:locale") == spec["locale"], where, "og:locale is wrong")
    for key in ("og:type", "og:site_name", "og:image", "og:image:alt", "twitter:image"):
        p.check(bool(one(page, key)), where, f"{key} is missing")
    p.check(one(page, "twitter:card") == "summary_large_image", where, "twitter:card is wrong")
    p.check(one(page, "robots") == ROBOTS, where, f"robots is not {ROBOTS!r}")
    alternates = {
        l.get("hreflang"): l.get("href")
        for l in page.links
        if l.get("rel") == "alternate" and l.get("hreflang")
    }
    p.check(alternates == HREFLANG, where, f"hreflang alternates are {alternates}")
    p.check(bool(link_hrefs(page, "sitemap")), where, "no <link rel=sitemap>")
    llms = [l for l in page.links if (l.get("href") or "").endswith("llms.txt")]
    p.check(bool(llms), where, "llms.txt is not linked from the head")
    verification = page.meta.get("google-site-verification", [])
    expected = [VERIFICATION] if lang == "en" else []
    p.check(verification == expected, where, f"google-site-verification is {verification}")
    gtag = [s for s in page.scripts if GA_ID in (s.get("src") or "")]
    p.check(not gtag, where, "gtag.js must be loaded by the host check, not a src attribute")
    p.check("analytics-notice" in page.ids, where, "the analytics notice is missing")


def check_body(spec, page, p):
    where = spec["file"].relative_to(ROOT)
    levels = [level for level, _ in page.headings]
    p.check(levels.count(1) == 1, where, f"{levels.count(1)} h1 elements, not 1")
    for before, after in zip(levels, levels[1:]):
        p.check(after <= before + 1, where, f"heading jumps from h{before} to h{after}")
    for img in page.images:
        p.check("alt" in img, where, f"<img src={img.get('src')!r}> has no alt")


def check_jsonld(lang, spec, page, p):
    where = spec["file"].relative_to(ROOT)
    blocks = []
    for raw in page.jsonld:
        try:
            blocks.append(json.loads(raw))
        except json.JSONDecodeError as err:
            p.check(False, where, f"JSON-LD does not parse: {err}")
    by_type = {b.get("@type"): b for b in blocks if isinstance(b, dict)}
    for kind in ("WebSite", "SoftwareApplication", "FAQPage"):
        p.check(kind in by_type, where, f"JSON-LD has no {kind}")
    for block in blocks:
        p.check(block.get("@context") == "https://schema.org", where, "JSON-LD @context is wrong")
    site = by_type.get("WebSite", {})
    p.check(site.get("url") == spec["url"], where, "WebSite.url is not the canonical URL")
    p.check(site.get("description") == LINE[lang], where, "WebSite.description is not the line")
    p.check(site.get("inLanguage") == lang, where, "WebSite.inLanguage is wrong")
    app = by_type.get("SoftwareApplication", {})
    p.check(app.get("description") == LINE[lang], where, "SoftwareApplication.description drifts")
    offer = app.get("offers", {})
    p.check(str(offer.get("price")) == "0", where, "SoftwareApplication offer price is not 0")
    p.check(bool(offer.get("priceCurrency")), where, "the offer has no priceCurrency")
    faq = by_type.get("FAQPage")
    if faq is not None:
        p.check(bool(page.faq), where, "FAQPage JSON-LD but no visible FAQ")
        p.check(faq == faq_jsonld(page), where, "FAQPage JSON-LD differs from the visible FAQ")


def check_sitemap(p):
    path = SITE / "sitemap.xml"
    where = path.relative_to(ROOT)
    if not p.check(path.exists(), where, "missing"):
        return
    ns = {"s": "http://www.sitemaps.org/schemas/sitemap/0.9", "x": "http://www.w3.org/1999/xhtml"}
    try:
        tree = ET.parse(path)
    except ET.ParseError as err:
        p.check(False, where, f"does not parse: {err}")
        return
    urls = {}
    for url in tree.getroot().findall("s:url", ns):
        loc = url.findtext("s:loc", default="", namespaces=ns).strip()
        urls[loc] = {
            l.get("hreflang"): l.get("href")
            for l in url.findall("x:link", ns)
            if l.get("rel") == "alternate"
        }
    expected = {spec["url"] for spec in PAGES.values()}
    p.check(set(urls) == expected, where, f"lists {sorted(urls)}")
    for loc, alternates in urls.items():
        p.check(alternates == HREFLANG, where, f"{loc} alternates are {alternates}")
    robots = SITE / "robots.txt"
    # A project site cannot serve /robots.txt, so the sitemap is found from
    # the heads and from Search Console rather than from robots.txt.
    p.check(not robots.exists(), robots.relative_to(ROOT), "would not be served at the root")


def check_other_surfaces(p):
    surfaces = {
        "site/llms.txt": squash(re.sub(r"^> ?", "", (SITE / "llms.txt").read_text(encoding="utf-8"), flags=re.M)),
        "README.md": squash((ROOT / "README.md").read_text(encoding="utf-8").replace("**", "")),
    }
    for where, text in surfaces.items():
        p.check(LINE["en"] in text, where, "does not carry the line word for word")


def main(argv):
    if len(argv) == 3 and argv[1] == "--faq" and argv[2] in PAGES:
        page = parse(PAGES[argv[2]]["file"])
        print(json.dumps(faq_jsonld(page), ensure_ascii=False, indent=2))
        return 0
    p = Problems()
    for lang, spec in PAGES.items():
        page = parse(spec["file"])
        check_head(lang, spec, page, p)
        check_body(spec, page, p)
        check_jsonld(lang, spec, page, p)
    check_sitemap(p)
    check_other_surfaces(p)
    for item in p.items:
        print(item)
    print(f"check-site: {len(p.items)} problem(s)")
    return 1 if p.items else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
