import base64
import glob
import importlib.machinery
import importlib.util
import io
import os
from pathlib import Path
import socket
import sys
import tempfile
import time
import unittest
from unittest import mock
import urllib.error

from PIL import Image


REPO_ROOT = Path(__file__).resolve().parents[2]
CGI_PATH = REPO_ROOT / "overlays/rootfs/usr/lib/czctl/chawan/cgi-bin/cz-help"
TINY_PNG_URI = (
    "data:image/png;base64,"
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"
)


def make_png_bytes(width: int, height: int) -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (width, height), (30, 144, 255)).save(buf, format="PNG")
    return buf.getvalue()


def load_cz_help():
    prev = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        loader = importlib.machinery.SourceFileLoader("cz_help", str(CGI_PATH))
        spec = importlib.util.spec_from_loader("cz_help", loader)
        mod = importlib.util.module_from_spec(spec)
        loader.exec_module(mod)
        return mod
    finally:
        sys.dont_write_bytecode = prev


cz_help = load_cz_help()


class CzHelpTests(unittest.TestCase):
    def test_loader_never_pollutes_rootfs_overlay_with_pycache(self):
        self.assertFalse((CGI_PATH.parent / "__pycache__").exists())

    def test_normalize_and_cache_paths_prevent_local_filesystem_escape(self):
        self.assertEqual(cz_help.normalize_repo_path(""), "docs/README.md")
        self.assertEqual(cz_help.normalize_repo_path("docs"), "docs/README.md")
        self.assertEqual(cz_help.normalize_repo_path("docs/"), "docs/README.md")
        self.assertEqual(cz_help.normalize_repo_path("../../etc/passwd"), "docs/README.md")
        self.assertEqual(cz_help.normalize_repo_path("/docs/security.md"), "docs/security.md")
        self.assertEqual(cz_help.normalize_repo_path("README.md"), "README.md")

        # Root-relative Markdown links/images stay inside the repo rather than local `/`.
        self.assertEqual(
            cz_help.resolve_relative_repo_path("docs/README.md", "/docs/media/a.png"),
            "docs/media/a.png",
        )
        self.assertIsNone(
            cz_help.resolve_relative_repo_path("docs/README.md", "../../etc/passwd.png")
        )

        with tempfile.TemporaryDirectory() as tmpdir:
            secret_host_file = Path(tmpdir) / "secret.png"
            secret_host_file.write_bytes(make_png_bytes(4, 4))
            cache_dir = Path(tmpdir) / "cache"
            with mock.patch.dict("os.environ", {"XDG_CACHE_HOME": str(cache_dir)}):
                for bad in ("", "/", "/etc/passwd", "../secret.png", "docs/../../secret.png"):
                    with self.assertRaises(ValueError):
                        cz_help.cache_file("main", bad)

                # Even a `<img src="/.../secret.png">` matching a real local path must never
                # read or overwrite the local file outside `cache_root()`.
                def always_404(req, timeout=0):
                    raise urllib.error.HTTPError(
                        req.full_url, 404, "Not Found", hdrs=None, fp=None
                    )

                with mock.patch("urllib.request.urlopen", side_effect=always_404):
                    rendered = cz_help.render_document(
                        f'![Leak]({secret_host_file.as_posix()})',
                        "docs/README.md",
                        "main",
                        md2html_bin="",
                    )
                self.assertIn("[Leak]", rendered)
                self.assertNotIn("data:image/", rendered)

    def test_candidate_refs_strip_dirty_and_fall_back_to_main(self):
        rel = cz_help.parse_cz_release(
            'CZ_VERSION="v0.10.0"\nCZ_COMMIT="3d11f20-dirty"\n'
        )
        self.assertEqual(
            cz_help.candidate_refs("", rel),
            ["3d11f20", "v0.10.0", "main"],
        )
        live_rel = cz_help.parse_cz_release(
            'CZ_VERSION="v2026.12.14"\nCZ_COMMIT="3d11f20"\n'
        )
        self.assertEqual(
            cz_help.candidate_refs("", live_rel),
            ["3d11f20", "main"],
        )

    def test_ipv4_first_getaddrinfo_retains_ipv6_fallback(self):
        v6_entry = (socket.AF_INET6, socket.SOCK_STREAM, 6, "", ("2606:50c0:8000::154", 443, 0, 0))
        v4_entry = (socket.AF_INET, socket.SOCK_STREAM, 6, "", ("185.199.108.133", 443))
        with mock.patch.object(cz_help, "_ORIG_GETADDRINFO", return_value=[v6_entry, v4_entry]):
            ordered = cz_help._ipv4_first_getaddrinfo("raw.githubusercontent.com", 443)
            self.assertEqual(ordered, [v4_entry, v6_entry])

        with mock.patch.object(cz_help, "_ORIG_GETADDRINFO", return_value=[v6_entry]):
            v6_only = cz_help._ipv4_first_getaddrinfo("raw.githubusercontent.com", 443)
            self.assertEqual(v6_only, [v6_entry])

    def test_pillow_downsizes_wide_images_and_rejects_oversized_or_corrupt_payloads(self):
        wide_png = make_png_bytes(600, 300)
        uri = cz_help.encode_image_data_uri(wide_png, "image/png", max_width=288)
        self.assertIsNotNone(uri)
        assert uri is not None
        self.assertTrue(uri.startswith("data:image/png;base64,"))
        decoded = base64.b64decode(uri.split(",", 1)[1])
        with Image.open(io.BytesIO(decoded)) as im:
            self.assertEqual(im.size, (288, 144))

        # Corrupt raster payload must return None instead of embedding raw bytes.
        self.assertIsNone(cz_help.encode_image_data_uri(b"not-an-image-at-all", "image/png"))

        # Pixel budget overflow must return None instead of falling back to raw bytes.
        with mock.patch.object(cz_help, "MAX_IMAGE_PIXELS", 10_000):
            self.assertIsNone(cz_help.encode_image_data_uri(wide_png, "image/png", max_width=288))

        # SVG containing `<script>` is rejected.
        bad_svg = b'<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>'
        self.assertIsNone(cz_help.encode_image_data_uri(bad_svg, "image/svg+xml"))

    def test_requests_streaming_path_and_byte_cap_enforcement(self):
        fake_resp = mock.MagicMock()
        fake_resp.status_code = 200
        fake_resp.headers = {"Content-Length": "18"}
        fake_resp.iter_content.return_value = [b"# Hello ", b"Requests\n"]
        fake_resp.__enter__.return_value = fake_resp

        fake_sess = mock.MagicMock()
        fake_sess.get.return_value = fake_resp
        cz_help._TLS_LOCAL.session = fake_sess
        try:
            code, body = cz_help._http_get_bytes("https://raw.githubusercontent.com/test")
            self.assertEqual(code, 200)
            self.assertEqual(body, b"# Hello Requests\n")

            # Exceeding max_bytes aborts streaming immediately.
            fake_resp.headers = {}
            fake_resp.iter_content.return_value = [b"x" * 128, b"y" * 128]
            with self.assertRaises(cz_help._FetchTooLargeError):
                cz_help._http_get_bytes("https://raw.githubusercontent.com/huge", max_bytes=200)
        finally:
            cz_help._TLS_LOCAL.session = None

    def test_embeds_inline_data_uri_images_sanitizes_html_and_tracks_table_widths(self):
        sample_md = """# Controls & Menus

[![Latest Release](https://img.shields.io/badge/release-v1-blue.svg)](https://github.com/on-my-machine-works/kali-on-cardputerzero/releases/latest)

[Kali Cyberdeck Edition](../README.md) / [Docs](README.md) / Controls

See [Lock the Device](security.md#lock-the-device), [External](https://chawan.net/), and [Bad](javascript:evil_link).

<table>
  <tr>
    <td width="33%" align="center"><img src="media/shared.png" alt="Cell 33">
    <td width="50%" align="center"><img src="media/shared.png" onclick="evil_click()" alt="Cell 50">
</table>

<p align="center">
  <img src="media/screen-web-browser.png" width="662" alt="Wide screenshot" />
  <img src="media/screen-web-browser.png" width="100%" alt="Percent screenshot" />
</p>
"""
        raw_png = make_png_bytes(400, 200)
        fetch_urls: list[str] = []

        def fake_urlopen(req, timeout=0):
            fetch_urls.append(req.full_url)
            resp = mock.MagicMock()
            resp.status = 200
            resp.headers = {"Content-Length": str(len(raw_png))}
            stream = io.BytesIO(raw_png)
            resp.read.side_effect = stream.read
            resp.__enter__.return_value = resp
            return resp

        with tempfile.TemporaryDirectory() as tmpdir:
            with mock.patch.dict("os.environ", {"XDG_CACHE_HOME": tmpdir}):
                with mock.patch("urllib.request.urlopen", side_effect=fake_urlopen):
                    rendered = cz_help.render_document(
                        sample_md,
                        "docs/controls.md",
                        "c3f7729",
                        md2html_bin="",
                    )
                # Shared image across 33% and 50% cells is downloaded once, and no `.tmp` leaks.
                self.assertEqual(
                    sorted(fetch_urls),
                    [
                        "https://raw.githubusercontent.com/on-my-machine-works/kali-on-cardputerzero/c3f7729/docs/media/screen-web-browser.png",
                        "https://raw.githubusercontent.com/on-my-machine-works/kali-on-cardputerzero/c3f7729/docs/media/shared.png",
                    ],
                )
                self.assertEqual(list(Path(tmpdir).rglob("*.tmp")), [])
                # Verify table width did not leak past `</table>` even with omitted `</td></tr>`.
                self.assertTrue(
                    (
                        Path(tmpdir)
                        / "czctl/help/c3f7729/docs/media/screen-web-browser.png.w288.datauri"
                    ).is_file()
                )
                self.assertTrue(
                    (
                        Path(tmpdir)
                        / "czctl/help/c3f7729/docs/media/shared.png.w87.datauri"
                    ).is_file()
                )
                self.assertTrue(
                    (
                        Path(tmpdir)
                        / "czctl/help/c3f7729/docs/media/shared.png.w136.datauri"
                    ).is_file()
                )

        self.assertIn("<title>Controls &amp; Menus</title>", rendered)
        self.assertIn("[Latest Release]", rendered)
        self.assertNotIn("shields.io", rendered)
        self.assertNotIn("onclick=", rendered.lower())
        self.assertNotIn("javascript:", rendered.lower())
        self.assertIn('href="#"', rendered)

        # Direct `_DocHTMLRewriter` pass over raw HTML emitted by C `md2html` must strip
        # `<script>`, `<iframe>`, and event attributes completely.
        rewriter = cz_help._DocHTMLRewriter("docs/controls.md", "c3f7729", {})
        rewriter.feed(
            '<p onload="bad()">Safe</p><script>evil_payload()</script>'
            '<iframe src="https://evil.example"></iframe><a href="data:text/html,hi">x</a>'
        )
        rewriter.close()
        sanitized = "".join(rewriter.out)
        self.assertEqual(sanitized, '<p>Safe</p><a href="#">x</a>')
        self.assertIn('href="cgi-bin:cz-help?ref=c3f7729&amp;p=README.md"', rendered)
        self.assertIn('href="cgi-bin:cz-help?ref=c3f7729&amp;p=docs/README.md"', rendered)
        self.assertIn(
            'href="cgi-bin:cz-help?ref=c3f7729&amp;p=docs/security.md#lock-the-device"',
            rendered,
        )
        self.assertIn('href="https://chawan.net/"', rendered)
        self.assertNotIn('width="100%"', rendered)
        self.assertNotIn('width="662"', rendered)
        self.assertNotIn('align="center"', rendered)

    def test_single_404_does_not_poison_valid_ref_and_offline_falls_back_to_cached_main(self):
        calls: list[str] = []

        def fake_urlopen(req, timeout=0):
            calls.append(req.full_url)
            if "/unpushed123/" in req.full_url:
                raise urllib.error.HTTPError(
                    req.full_url, 404, "Not Found", hdrs=None, fp=None
                )
            if req.full_url.endswith("/c3f7729/docs/missing.md"):
                raise urllib.error.HTTPError(
                    req.full_url, 404, "Not Found", hdrs=None, fp=None
                )
            body = f"# From {req.full_url}\n".encode("utf-8")
            resp = mock.MagicMock()
            resp.status = 200
            resp.headers = {}
            stream = io.BytesIO(body)
            resp.read.side_effect = stream.read
            resp.__enter__.return_value = resp
            return resp

        with tempfile.TemporaryDirectory() as tmpdir:
            with mock.patch.dict("os.environ", {"XDG_CACHE_HOME": tmpdir}):
                with mock.patch("urllib.request.urlopen", side_effect=fake_urlopen):
                    # 1. Valid commit caches docs/README.md at 200.
                    _, ref_ok = cz_help.fetch_raw_markdown(["c3f7729", "main"], "docs/README.md")
                    self.assertEqual(ref_ok, "c3f7729")

                    # 2. A single 404 on c3f7729/docs/missing.md must NOT blacklist c3f7729.
                    _, ref_fallback = cz_help.fetch_raw_markdown(
                        ["c3f7729", "main"], "docs/missing.md"
                    )
                    self.assertEqual(ref_fallback, "main")

                    text_other, ref_still_valid = cz_help.fetch_raw_markdown(
                        ["c3f7729", "main"], "docs/controls.md"
                    )
                    self.assertEqual(ref_still_valid, "c3f7729")
                    self.assertIn("/c3f7729/docs/controls.md", text_other)

                    # 3. Unpushed commit falls back to main and caches main/docs/README.md.
                    calls.clear()
                    text_main, ref_unpushed = cz_help.fetch_raw_markdown(
                        ["unpushed123", "main"], "docs/README.md"
                    )
                    self.assertEqual(ref_unpushed, "main")
                    self.assertEqual(len(calls), 2)

                # 4. Expire `.unpushed-unpushed123` and cache TTL, then go completely offline:
                #    `fetch_raw_markdown(["unpushed123", "main"], "docs/README.md")` must fail
                #    once on network and still serve the cached `main` document.
                unpushed_marker = Path(tmpdir) / "czctl/help/.unpushed-unpushed123"
                unpushed_marker.unlink(missing_ok=True)
                cached_main_doc = Path(tmpdir) / "czctl/help/main/docs/README.md"
                old_ts = time.time() - 7200
                os.utime(cached_main_doc, (old_ts, old_ts))

                offline_attempts = []

                def offline_urlopen(req, timeout=0):
                    offline_attempts.append(req.full_url)
                    raise urllib.error.URLError("Network is unreachable")

                with mock.patch("urllib.request.urlopen", side_effect=offline_urlopen):
                    offline_text, offline_ref = cz_help.fetch_raw_markdown(
                        ["unpushed123", "main"], "docs/README.md"
                    )
                    self.assertEqual(offline_ref, "main")
                    self.assertEqual(offline_text, text_main)
                    self.assertEqual(len(offline_attempts), 1)

    def test_cgi_main_emits_headers_rejects_non_docs_and_renders_error_page(self):
        with tempfile.TemporaryDirectory() as tmpdir:
            # Reject non-doc `?p=` before any network call.
            out_buf = io.StringIO()
            with mock.patch.dict(
                "os.environ",
                {"XDG_CACHE_HOME": tmpdir, "QUERY_STRING": "ref=main&p=docs/media/foo.png"},
            ):
                with mock.patch("sys.stdout", out_buf):
                    rc = cz_help.main()
            self.assertEqual(rc, 0)
            payload = out_buf.getvalue()
            self.assertTrue(payload.startswith("Content-Type: text/html; charset=utf-8\r\n\r\n"))
            self.assertIn("Help Unavailable", payload)
            self.assertIn("Only Markdown and license documentation files", payload)

    def test_all_repo_markdown_docs_render_cleanly(self):
        md_files = ["README.md"] + sorted(
            str(Path(p).relative_to(REPO_ROOT))
            for p in glob.glob(str(REPO_ROOT / "docs/*.md"))
        )
        self.assertGreaterEqual(len(md_files), 15)
        for rel_path in md_files:
            raw = (REPO_ROOT / rel_path).read_text(encoding="utf-8")
            html_out = cz_help.render_document(
                raw,
                rel_path,
                "main",
                md2html_bin="",
                image_loader=lambda _r, _p, _w: TINY_PNG_URI,
            )
            self.assertIn("<!DOCTYPE html>", html_out)
            self.assertIn("a.heading { display: none }", html_out)
            self.assertNotIn('width="100%"', html_out)


if __name__ == "__main__":
    unittest.main()
