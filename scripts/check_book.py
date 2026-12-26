"""Smoke-test the built book with Chrome, including links, search and navigation."""

import os
import re
import shutil
import threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import unquote, urlsplit

from playwright.sync_api import sync_playwright

BOOK = Path(__file__).resolve().parents[1] / "docs/book"
MOUNT = "/strato/docs/"


class Handler(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def check_pages(page, origin):
    targets, links = {}, []
    for entry in (BOOK.parents[1] / "README.md", BOOK / "audit.md"):
        markdown = entry.read_text(encoding="utf-8")
        for path in re.findall(r"\]\(https://missingtools\.dev(/strato/[^)]*)\)", markdown):
            if path != "/strato/":
                assert path.startswith(MOUNT), (entry.name, path)
                links.append((entry.name, origin + path.removeprefix(MOUNT)))
    for source in sorted((BOOK / "src").glob("*.md")):
        if source.name == "SUMMARY.md":
            continue
        name = source.with_suffix(".html").name
        page.goto(origin + name)
        assert page.locator("main h1").count() == 1, name
        level = 0
        for tag in page.locator("main :is(h1,h2,h3,h4,h5,h6)").evaluate_all(
            "es => es.map(e => e.tagName)"
        ):
            assert int(tag[1]) <= level + 1, (name, tag)
            level = int(tag[1])
        assert "{{#include" not in page.locator("main").inner_text(), name
        if name == "architecture-overview.html":
            page.wait_for_selector(".mermaid svg.flowchart")
        if name == "appendix-b-acceptance-test-cases.html":
            assert page.locator("main tbody tr").count() == len(
                list((BOOK.parents[1] / "tests/fixtures").glob("a[0-9][0-9]_*"))
            )
        targets[name] = set(
            page.locator("main [id]").evaluate_all("es => es.map(e => e.id)")
        )
        urls = page.locator("main a:not(.header)").evaluate_all(
            "es => es.map(e => e.href)"
        )
        links.extend((name, url) for url in urls if url.startswith(origin))
    for name, url in links:
        target = urlsplit(url)
        path = target.path.removeprefix(MOUNT) or "intro.html"
        assert path in targets, (name, url)
        ids = targets[path]
        assert not target.fragment or unquote(target.fragment) in ids, (name, url)
    page.goto(origin + "404.html")
    assert page.locator("base").get_attribute("href") == MOUNT
    page.goto(origin + "open-questions-reviewers.html")
    page.wait_for_url(
        origin + "appendix-e-repository-structure-implementation-plan.html#report-a-problem"
    )
    assert page.locator("#report-a-problem").is_visible()
    print(f"Verified {len(targets)} pages and {len(links)} internal links")


def check_navigation(page, origin, width):
    page.set_viewport_size({"width": width, "height": 840})
    page.goto(origin + "#quickstart")
    assert page.locator("#quickstart:target").is_visible()
    example = BOOK.parents[1] / "tests/fixtures/a02_transitive_blocking/main.py"
    assert page.locator("main code.language-python").text_content() == example.read_text()
    prompt = page.locator("main pre:has(code.language-text)")
    audit = "https://missingtools.dev/strato/docs/audit.md"
    assert prompt.locator("a").get_attribute("href") == audit
    line = prompt.locator("code").inner_text().strip()
    assert len(line.splitlines()) == 1 and audit in line and "read-only" in line
    assert "this project" in line
    assert prompt.locator(".clip-button").is_visible()
    assert prompt.locator("code").evaluate("e => e.scrollWidth <= e.clientWidth"), width
    page.keyboard.press("Control+k")
    search = page.locator("#mdbook-searchbar")
    search.press_sequentially("baseline")
    page.locator('#mdbook-searchresults a[href*="suppressions.html"]').first.click()
    page.wait_for_url("**/suppressions.html*")
    page.keyboard.press("ArrowRight")
    page.wait_for_url("**/ci.html")
    page.goto(origin + "appendix-d-configuration-schema.html")
    page.evaluate("document.fonts.ready")
    for control in ["#mdbook-search-toggle", 'a[title="Git repository"]']:
        box = page.locator(control).bounding_box()
        assert box and 0 <= box["x"] <= width - box["width"], (width, control, box)
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), width
    home = page.get_by_role("link", name="Strato home")
    box = home.bounding_box()
    assert box and 0 <= box["x"] <= width - box["width"], (width, box)
    home.press("Enter")
    page.wait_for_url(origin.removesuffix("docs/"))
    print(f"Verified search, result navigation and header at {width}px")


def main():
    with TemporaryDirectory() as root:
        mount = Path(root) / MOUNT.strip("/")
        mount.parent.mkdir()
        (mount.parent / "index.html").write_text("<title>Strato</title>", encoding="utf-8")
        mount.symlink_to(BOOK / "book", target_is_directory=True)
        check_site(partial(Handler, directory=root))


def check_site(handler):
    with (
        ThreadingHTTPServer(("127.0.0.1", 0), handler) as server,
        sync_playwright() as pw,
    ):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_port}{MOUNT}"
        chrome = os.environ.get("CHROME_BIN") or shutil.which("google-chrome")
        browser = pw.chromium.launch(executable_path=chrome)
        page = browser.new_page()
        page.set_default_timeout(8000)
        errors = []
        page.on("pageerror", lambda exc: errors.append(str(exc)))
        page.on("response", lambda r: errors.append(r.url) if r.status >= 400 else None)
        try:
            check_pages(page, origin)
            for width in (1440, 390, 360, 320):
                check_navigation(page, origin, width)
            assert not errors, errors
        finally:
            browser.close()
            server.shutdown()


if __name__ == "__main__":
    main()
