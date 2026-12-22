"""Fixture/aggregation self-checks only; never produces product performance claims."""
import copy
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import fixtures
import local
import summarize


class FixtureTests(unittest.TestCase):
    def test_dev_measures_native_renderer_on_both_models(self):
        args = ["--json", "dev", "--execute", "--context", "benchmark"]
        self.assertEqual(local.local_preview_args("v1", "9292"), args + ["--port", "9292"])
        self.assertEqual(local.local_preview_args("v2", "9393"), args + ["--preview", "local", "--port", "9393"])

    def test_uses_private_empty_home_for_each_consumer(self):
        with tempfile.TemporaryDirectory(prefix="composer-bench-home-") as tmp:
            for model in ["v1", "v2"]:
                root, env, _, _ = fixtures.setup(Path(tmp) / model, model, 0, 0, fixtures.payloads())
                self.assertIn("HOME", env)
                user_dir = Path(env["HOME"])
                self.assertTrue(user_dir.is_relative_to(root.parent))
                self.assertFalse(user_dir.is_relative_to(root))
                self.assertEqual(list(user_dir.iterdir()), [])

    def test_phase_reports_only_trace2_visible_starts(self):
        with tempfile.TemporaryDirectory(prefix="composer-bench-trace-") as tmp:
            root, env, _, _ = fixtures.setup(Path(tmp) / "case", "v2", 0, 0, fixtures.payloads())
            script = root.parent / "observed"
            script.write_text(f"#!{sys.executable}\n"
                              "import subprocess\n"
                              "subprocess.run(['git', 'rev-parse', 'HEAD'], stdout=subprocess.DEVNULL, check=True)\n"
                              "print('{}')\n")
            script.chmod(0o755)
            _, metrics = local.phase(script, root, env, [], "one-visible-git", timed=False)
            self.assertNotIn("git_processes", metrics)
            self.assertGreaterEqual(metrics["git_trace2_visible_starts"], 1)

    def test_histories_have_identical_endpoints_and_exact_depth(self):
        files = fixtures.payloads()
        with tempfile.TemporaryDirectory(prefix="composer-bench-selftest-") as tmp:
            for depth in [0, 100, 1000]:
                infos = []
                for model in ["v1", "v2"]:
                    root, env, expected, info = fixtures.setup(Path(tmp) / f"{depth}-{model}", model, depth, 0, files)
                    infos.append(info)
                    self.assertEqual(expected, files)
                    self.assertIn("source: src", (root / "composer.yaml").read_text())
                    if depth:
                        receiver = root.parent / "receiver.git"
                        count = fixtures.git(receiver, env, "rev-list", "--count", "artifact").decode().strip()
                        self.assertEqual(int(count), depth)
                        for name, body in files.items():
                            self.assertEqual(fixtures.git(receiver, env, "show", "artifact:" + name), body)
                for key in ["payload", "expected", "receiver_head", "fake_shopify_sha256"]:
                    self.assertEqual(infos[0][key], infos[1][key])

    def test_governed_rules_use_real_git_blobs_and_hashed_evidence(self):
        files = fixtures.payloads()
        with tempfile.TemporaryDirectory(prefix="composer-bench-rules-") as tmp:
            expected = []
            for model in ["v1", "v2"]:
                root, env, result, _ = fixtures.setup(Path(tmp) / model, model, 0, 16, files)
                expected.append(result)
                if model == "v1": continue
                registry = json.loads((root / "overlays/patches.json").read_text())
                self.assertEqual(len(registry["patches"]), 16)
                for patch in registry["patches"]:
                    change = patch["changes"][0]
                    vendor, current = change["oldVendor"], change["currentPatched"]
                    raw = fixtures.git(root, env, "show", vendor["locator"]["revision"] + ":" + vendor["locator"]["treePath"])
                    self.assertEqual(fixtures.digest(raw), vendor["sha256"])
                    raw = fixtures.git(root, env, "cat-file", "blob", current["locator"]["objectId"])
                    self.assertEqual(fixtures.digest(raw), current["sha256"])
                    evidence = patch["validationEvidence"][0]
                    body = (root / evidence["path"]).read_bytes()
                    self.assertEqual(fixtures.digest(body), evidence["sha256"])
                    self.assertEqual(json.loads(body)["schemaVersion"], registry["version"])
            self.assertEqual(expected[0], expected[1])

    def test_fake_cli_rejects_real_store_and_unknown_commands(self):
        with tempfile.TemporaryDirectory(prefix="composer-bench-fake-") as tmp:
            root, env, _, _ = fixtures.setup(Path(tmp) / "case", "v2", 0, 0, fixtures.payloads())
            good = subprocess.run(["shopify", "theme", "list", "--store", "composer-benchmark.myshopify.com", "--json"], cwd=root, env=env, capture_output=True)
            self.assertEqual(good.returncode, 0)
            self.assertEqual(json.loads(good.stdout)[0]["role"], "unpublished")
            for args in [["theme", "list", "--store", "example.myshopify.com"], ["theme", "list", "--store", "outside.invalid"], ["store", "execute"], ["theme", "publish"]]:
                bad = subprocess.run(["shopify", *args], cwd=root, env=env, capture_output=True)
                self.assertNotEqual(bad.returncode, 0)

    def test_external_input_rejects_symlinks(self):
        with tempfile.TemporaryDirectory(prefix="composer-bench-path-") as tmp:
            root = Path(tmp)
            (root / "assets").mkdir()
            (root / "assets/escape").symlink_to(root / "elsewhere")
            with self.assertRaises(ValueError): fixtures.payloads(theme_input=root)


def summary_fixture(family="build"):
    phases = local.PHASES[family]
    identities = {"baseline": {"revision": "1" * 40, "sha256": "a" * 64},
                  "candidate": {"revision": "b" * 40, "sha256": "c" * 64}}
    rows = [{"type": "metadata", "schema": 2, "mode": "paired-measurement", "samples": 3,
             "input": "synthetic-selftest", "payload": {"sha256": "d" * 64, "files": 1},
             "binaries": identities, "workloads": [[family, 0, 0]], "expected_measurements": 6 * len(phases)}]
    for sample in range(1, 4):
        for side in (list(identities) if sample % 2 else reversed(identities)):
            for phase in phases:
                rows.append({"type": "measurement", "sample": sample, "side": side,
                             "model": "v1" if side == "baseline" else "v2", "family": family, "history": 0, "rules": 0,
                             "phase": phase, "revision": identities[side]["revision"], "binary_sha256": identities[side]["sha256"],
                             "payload_sha256": "d" * 64, "expected_sha256": "e" * 64, "receiver_head": "",
                             "fake_shopify_sha256": "f" * 64, "ns": sample * 1000000,
                             "control_sha256": identities[side]["sha256"], "overlay_sha256": "6" * 64,
                             "comparison": "different-semantics" if family in {"rules", "history"} else "same-payload"})
    rows.append({"type": "completion", "complete": True, "measurements": 6 * len(phases)})
    return rows


class SummaryTests(unittest.TestCase):
    def test_accepts_two_explicit_v2_revisions_and_checks_the_same_controls(self):
        rows = summary_fixture()
        rows[0]["baseline_model"] = "v2"
        rows[0]["binaries"]["baseline"]["revision"] = "a" * 40
        for row in rows[1:-1]:
            row["model"] = "v2"
            row["control_sha256"] = "6" * 64
            row["revision"] = rows[0]["binaries"][row["side"]]["revision"]
        summarize.validate(rows)
        for row in rows[1:-1]:
            if row["side"] == "candidate":
                row["control_sha256"] = "7" * 64
        with self.assertRaises(ValueError):
            summarize.validate(rows)


    def test_only_driver_workloads_and_matching_receiver_heads(self):
        for family, depth, rules, head, valid in [
                ("history", 100, 0, "", False), ("history", 0, 0, "1" * 40, False),
                ("history", 100, 0, "A" * 40, False), ("history", 100, 0, "1" * 39, False),
                ("history", 100, 0, "0" * 40, False),
                ("history", 100, 0, "1" * 40, True), ("dev", 1000, 0, "2" * 40, True),
                ("build", 0, 16, "", False), ("history", 99, 0, "1" * 40, False),
                ("rules", 100, 16, "1" * 40, False), ("rules", 0, 1, "", False),
                ("rules", 0, 64, "", True), ("build", False, 0, "", False)]:
            with self.subTest(family=family, history=depth, rules=rules, head=head):
                rows = summary_fixture(family)
                rows[0]["workloads"] = [[family, depth, rules]]
                for row in rows[1:-1]:
                    row.update(history=depth, rules=rules, receiver_head=head)
                if valid:
                    summarize.validate(rows)
                else:
                    with self.assertRaises(ValueError): summarize.validate(rows)

    def test_rejects_consistently_malformed_hashes(self):
        for field, invalid in [("fake_shopify_sha256", None), ("expected_sha256", "a" * 63),
                               ("control_sha256", "A" * 64), ("overlay_sha256", "!" * 64),
                               ("payload_sha256", ""), ("binary_sha256", "b" * 40),
                               ("revision", "b" * 39)]:
            with self.subTest(field=field):
                rows = summary_fixture()
                if field == "payload_sha256":
                    rows[0]["payload"]["sha256"] = invalid
                if field in {"binary_sha256", "revision"}:
                    key = "sha256" if field == "binary_sha256" else "revision"
                    rows[0]["binaries"]["candidate"][key] = invalid
                for row in rows[1:-1]:
                    if field in {"binary_sha256", "revision"} and row["side"] != "candidate":
                        continue
                    row[field] = invalid
                with self.assertRaises(ValueError): summarize.validate(rows)

    def test_valid_pairs_and_no_ratio_for_different_semantics(self):
        self.assertIn("容差内", summarize.summarize(summary_fixture()))
        self.assertIn("不可直接对比", summarize.summarize(summary_fixture("rules")))

    def test_rejects_one_pair_with_a_different_condition(self):
        for field, value in [("expected_sha256", "1" * 64), ("receiver_head", "2" * 40),
                             ("fake_shopify_sha256", "3" * 64), ("control_sha256", "4" * 64),
                             ("overlay_sha256", "5" * 64), ("comparison", "same-payload")]:
            with self.subTest(field=field):
                rows = summary_fixture("rules")
                for row in rows:
                    if row.get("sample") == 2:
                        row[field] = value
                with self.assertRaises(ValueError): summarize.summarize(rows)

    def test_rejects_non_alternating_pairs(self):
        rows = summary_fixture()
        second_pair = [row for row in rows if row.get("sample") == 2]
        start = rows.index(second_pair[0])
        rows[start:start + len(second_pair)] = sorted(second_pair, key=lambda row: row["side"])
        with self.assertRaises(ValueError): summarize.summarize(rows)

    def test_rejects_probe_incomplete_duplicate_and_drift(self):
        mutations = [lambda rows: rows[0].update(mode="adapter-probe"),
                     lambda rows: rows[0].update(samples=1), lambda rows: rows[-1].update(complete=False),
                     lambda rows: rows.pop(2), lambda rows: rows.insert(2, copy.deepcopy(rows[1])),
                     lambda rows: rows[2].update(expected_sha256="wrong"),
                     lambda rows: rows[2].update(binary_sha256="wrong")]
        for mutation in mutations:
            rows = summary_fixture(); mutation(rows)
            with self.assertRaises(ValueError): summarize.validate(rows)


if __name__ == "__main__":
    unittest.main()
