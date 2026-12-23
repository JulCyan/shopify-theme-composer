"""Check contributor entry points without changing the checkout or installing a CLI."""
import json
from pathlib import Path
import re
import unittest
import zipfile
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[2]


class Maintenance(unittest.TestCase):
    def test_public_module_and_starter_links(self):
        repository = "github.com/JulCyan/shopify-theme-composer"
        module = repository + "/composer"
        engine = ROOT / "composer"
        self.assertIn("module " + module, (engine / "go.mod").read_text().splitlines())
        self.assertIn("go install " + module + "/cmd/shopify-theme-composer@", (engine / "README.md").read_text())
        with zipfile.ZipFile(engine / "internal/starter/folio.zip") as starter:
            info = json.loads(starter.read("config/settings_schema.json"))[0]
        self.assertEqual(info["theme_documentation_url"], "https://" + repository)
        self.assertEqual(info["theme_support_url"], "https://" + repository + "/issues")

    def test_preview_guides_keep_the_preflight_target_and_default_to_review(self):
        for path in ("docs/guides/preview.md", "composer/docs/usage.md", "composer/internal/starter/docs/project-guide.md"):
            with self.subTest(path=path):
                text = (ROOT / path).read_text().replace("{{alias}}", "alpha")
                self.assertIn("dev --store alpha --execute", text)
                self.assertIn("--backflow apply", text)
                self.assertNotIn("--context preview", text)
                for line in text.splitlines():
                    if line.startswith(("shopify-theme-composer dev ", '"$composer_bin" dev ')):
                        self.assertNotIn("--backflow apply", line)

    def test_relative_links(self):
        docs = list(ROOT.glob("*.md"))
        docs.extend((ROOT / "composer").glob("*.md"))
        for directory in ("docs", "integrations/spec-kit", "specs/product", "composer/docs", "composer/integrations", "composer/benchmarks", "composer/tests/testdata"):
            docs.extend((ROOT / directory).rglob("*.md"))
        for doc in docs:
            prose = re.sub(r"^```.*?^```", "", doc.read_text(), flags=re.M | re.S)
            for href in re.findall(r"\]\(([^)\s]+)\)", prose):
                link = urlsplit(href)
                if link.scheme or link.netloc:
                    continue
                with self.subTest(doc=doc.relative_to(ROOT), link=href):
                    target = (doc.parent / unquote(link.path)).resolve() if link.path else doc
                    self.assertTrue(target.is_relative_to(ROOT) and target.exists(), target)
                    if link.fragment:
                        headings = re.findall(r"^#+ (.+)$", target.read_text(), re.M)
                        anchors = [re.sub(r"[^\w -]", "", h.lower()).replace(" ", "-") for h in headings]
                        self.assertIn(unquote(link.fragment), anchors)

    def test_workflow_and_route(self):
        agent = (ROOT/"AGENTS.md").read_text()
        for name in ("composer/AGENTS.md", "docs/standards/index.md", "docs/standards/theme.md",
                     "specs/product/spec.md", "make template-test", "make source-test"):
            self.assertIn(name, agent)
        workflow = (ROOT/".github/workflows/verify.yml").read_text()
        self.assertIn("go-version-file: composer/go.mod",workflow)
        self.assertIn("cache-dependency-path: composer/go.sum",workflow)
        self.assertFalse((ROOT/"go.mod").exists() or (ROOT/"go.work").exists())
        self.assertEqual((ROOT/"LICENSE").read_bytes(),(ROOT/"composer/LICENSE").read_bytes())


if __name__ == "__main__":
    unittest.main()
