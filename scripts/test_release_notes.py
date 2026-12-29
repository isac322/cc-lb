import re
import unittest

import release_notes as rn

URL = "https://example.test/CHANGELOG.md"
ART = "## Artifacts\n\n- Docker: x"


def changelog(section: str) -> str:
    return f"# Changelog\n\n## [Unreleased]\n\n## [3.0.0] - 2026-12-30\n\n{section}\n\n## [2.2.1] - 2026-11-04\n\n- old\n"


def big(entry_bytes: int, char: str = "x", fixed: int = 200) -> str:
    text = char * (entry_bytes // len(char.encode()))
    fixes = "\n".join(f"- fix {i} {text}" for i in range(fixed))
    return f"### Breaking\n\n- break\n\n### Added\n\n- add\n\n### Fixed\n\n{fixes}\n\n### Security\n\n- sec"


class ReleaseNotesTests(unittest.TestCase):
    def body(self, section: str, draft: str = ART, **kw) -> str:
        return rn.release_body(changelog(section), "3.0.0", draft, URL, **kw)

    def test_small_section_is_unchanged(self) -> None:
        self.assertEqual(self.body("### Fixed\n\n- a\n  - nested"), f"### Fixed\n\n- a\n  - nested\n\n{ART}\n")

    def test_oversized_sections_fit_and_keep_whole_priority_entries(self) -> None:
        # Above the 128 KiB env limit, between both limits, and multi-byte.
        for section in (big(800), big(640), big(800, "가")):
            with self.subTest(bytes=rn.size(section)):
                self.assertGreater(rn.size(section), rn.LIMIT_BYTES)
                body = self.body(section)
                self.assertLessEqual(rn.size(body), rn.LIMIT_BYTES)
                self.assertGreater(rn.size(body), rn.LIMIT_BYTES - 1_000)
                self.assertIn(URL, body.split("\n", 1)[0])
                self.assertLess(body.index("- sec"), body.index("### Added"))
                self.assertTrue(body.endswith(f"\n\n{ART}\n"))
                kept = re.findall(r"(?m)^- fix .*$", body)
                self.assertEqual(kept, re.findall(r"(?m)^- fix .*$", section)[: len(kept)])
                self.assertIn(f"[{200 - len(kept)} more entries]", body)

    def test_exact_limit_is_not_shortened(self) -> None:
        full = self.body("### Fixed\n\n- a\n- b")
        self.assertEqual(self.body("### Fixed\n\n- a\n- b", limit=rn.size(full)), full)

    def test_priority_overflow_fails(self) -> None:
        with self.assertRaisesRegex(ValueError, "Breaking"):
            self.body("### Breaking\n\n- " + "x" * 130_000)

    def test_missing_or_empty_section(self) -> None:
        for text in ("# Changelog\n", changelog("")):
            with self.assertRaises(rn.MissingSection):
                rn.release_body(text, "3.0.0", ART, URL)

    def test_bundle_marker_is_removed_and_empty_draft_fails(self) -> None:
        marker = '<!-- cc-lb-auth-bundle:{"tag":"t"} -->'
        self.assertNotIn("cc-lb-auth-bundle", self.body("- a", f"{ART}\n\n{marker}"))
        with self.assertRaisesRegex(ValueError, "Artifacts"):
            self.body("- a", marker)


if __name__ == "__main__":
    unittest.main()
