"""Checks for the v2 feedback comparison; these are not performance results."""
import copy
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import dev_feedback


def comparison():
    binaries = {"baseline": {"revision": "a" * 40, "sha256": "b" * 64, "tools": {"go": "same"}},
                "candidate": {"revision": "c" * 40, "sha256": "d" * 64, "tools": {"go": "same"}}}
    rows = [{"type": "metadata", "schema": 2, "mode": "v2-feedback-comparison", "samples": 3,
             "histories": [0, 100], "preview_modes": ["local", "remote"], "binaries": binaries,
             "payload": {"sha256": "e" * 64}, "tolerance_percent": 10,
             "network": "fake-Shopify; local-Git; loopback only"}]
    for sample, history, mode, side, phase in dev_feedback.sequence(3, [0, 100], ["local", "remote"]):
        row = {"type": "measurement", "model": "v2", "sample": sample, "history": history,
               "preview_mode": mode, "side": side, "phase": phase,
               "endpoint": "process-exit" if phase == "interrupt" else dev_feedback.ENDPOINTS[mode],
               "revision": binaries[side]["revision"], "binary_sha256": binaries[side]["sha256"],
               "ns": sample * 1000000, "exit": 130}
        row.update({field: "e" * 64 for field in dev_feedback.FIXTURE_FIELDS})
        row["receiver_head"] = "f" * 40 if history else ""
        if phase == "interrupt":
            row.update(terminal_status="incomplete" if side == "baseline" else "succeeded",
                       pending_count=1 if side == "baseline" else 0)
        rows.append(row)
    rows.append({"type": "completion", "complete": True, "measurements": len(rows) - 1})
    return rows


class ComparisonTests(unittest.TestCase):
    def test_same_v2_and_separate_endpoints(self):
        result = dev_feedback.summarize(comparison())
        self.assertIn("local / runtime-bytes", result)
        self.assertIn("remote / independent-fake-receiver-bytes", result)
        self.assertEqual(result.count("容差内"), 12)

    def test_incomplete_probe_or_wrong_identity_is_rejected(self):
        changes = [lambda rows: rows[0].update(mode="adapter-probe"),
                   lambda rows: rows[0].update(samples=1),
                   lambda rows: rows[0].update(preview_modes=["local", "local"]),
                   lambda rows: rows[0].update(histories=[False, 100]),
                   lambda rows: rows[-1].update(complete=False),
                   lambda rows: rows.pop(2),
                   lambda rows: rows.insert(2, copy.deepcopy(rows[1])),
                   lambda rows: rows[2].update(ns=True),
                   lambda rows: rows[2].update(model="v1"),
                   lambda rows: rows[2].update(endpoint="independent-remote-readback"),
                   lambda rows: rows[2].update(binary_sha256="f" * 64),
                   lambda rows: rows[2].update(payload_sha256="f" * 64),
                   lambda rows: rows[2].update(control_sha256="f" * 64),
                   lambda rows: rows[3].update(exit=0)]
        for change in changes:
            with self.subTest(change=change):
                rows = comparison()
                change(rows)
                with self.assertRaises(ValueError):
                    dev_feedback.summarize(rows)

    def test_pair_order_must_alternate(self):
        rows = comparison()
        index = next(i for i, row in enumerate(rows) if row.get("sample") == 2)
        rows[index:index + 6] = rows[index + 3:index + 6] + rows[index:index + 3]
        with self.assertRaises(ValueError):
            dev_feedback.summarize(rows)

    def test_terminal_fields_are_required_and_consistent(self):
        changes = [lambda row: row.pop("terminal_status"),
                   lambda row: row.pop("pending_count"),
                   lambda row: row.update(terminal_status="incomplete", pending_count=0),
                   lambda row: row.update(terminal_status="succeeded", pending_count=1),
                   lambda row: row.update(terminal_status="failed"),
                   lambda row: row.update(pending_count=True),
                   lambda row: row.update(pending_count=-1)]
        for change in changes:
            with self.subTest(change=change):
                rows = comparison()
                change(rows[3])
                with self.assertRaises(ValueError):
                    dev_feedback.summarize(rows)

    def test_legacy_report_does_not_claim_terminal_validation(self):
        rows = comparison()
        rows[0]["schema"] = 1
        for row in rows[1:-1]:
            row.pop("terminal_status", None)
            row.pop("pending_count", None)
        result = dev_feedback.summarize(rows)
        self.assertIn("停止终态未校验", result)
        self.assertEqual(result.count("容差内"), 12)
        rows[3].update(terminal_status="incomplete", pending_count=0)
        with self.assertRaises(ValueError):
            dev_feedback.summarize(rows)


class TerminalOutcomeTests(unittest.TestCase):
    def outcome(self, result):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "project"
            root.mkdir()
            (root.parent / "dev.stdout.json").write_text(json.dumps(result))
            return dev_feedback.terminal_outcome(root)

    def test_accepts_confirmed_stop_and_preserves_old_pending_stop(self):
        for status, pending in [("succeeded", []), ("succeeded", None),
                                ("incomplete", ["assets/example.css"])]:
            with self.subTest(status=status, pending=pending):
                result = {"code": "interrupted", "run": {"status": status}, "pending_paths": pending}
                self.assertEqual(self.outcome(result),
                                 {"terminal_status": status, "pending_count": len(pending or [])})

    def test_rejects_incomplete_without_pending_despite_interrupt_code(self):
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.outcome({"code": "interrupted", "run": {"status": "incomplete"}, "pending_paths": []})

    def test_rejects_unverifiable_or_contradictory_terminal_json(self):
        results = [{"code": "external_tool", "run": {"status": "succeeded"}, "pending_paths": []},
                   {"code": "interrupted", "run": {"status": "succeeded"}, "pending_paths": ["assets/a.css"]},
                   {"code": "interrupted", "run": {"status": "running"}, "pending_paths": []},
                   {"code": "interrupted", "run": {"status": "succeeded"}},
                   {"code": "interrupted", "run": {"status": "succeeded"}, "pending_paths": "assets/a.css"},
                   {"code": "interrupted", "run": None, "pending_paths": []},
                   []]
        for result in results:
            with self.subTest(result=result), self.assertRaises(ValueError):
                self.outcome(result)

    def test_probe_reads_each_saved_stdout_before_accepting_measurements(self):
        for candidate_status in ["succeeded", "incomplete"]:
            with self.subTest(candidate_status=candidate_status), tempfile.TemporaryDirectory() as directory:
                directory = Path(directory)
                binary = directory / "composer"
                binary.write_bytes(b"test executable identity; never executed")
                output = directory / "probe.jsonl"
                info = {"payload": {"sha256": "e" * 64}, "expected": {"sha256": "e" * 64},
                        "receiver_head": "", "fake_shopify_sha256": "e" * 64,
                        "control_inventory": {"sha256": "e" * 64},
                        "overlay_inventory": {"sha256": "e" * 64}}

                def identity(path, revision):
                    return {"path": str(path), "revision": revision,
                            "sha256": dev_feedback.fixtures.digest(path.read_bytes()), "tools": {"go": "same"}}

                def setup(path, *args):
                    root = path / "project"
                    root.mkdir(parents=True)
                    return root, {}, {}, info

                def observe(path, root, *args):
                    baseline = root.parent.name.endswith("baseline")
                    result = {"ready": True, "code": "interrupted",
                              "run": {"status": "incomplete" if baseline else candidate_status},
                              "pending_paths": ["assets/example.css"] if baseline else []}
                    (root.parent / "dev.stdout.json").write_text(json.dumps(result))
                    return [(phase, {"ns": 123, "exit": 130}) for phase in dev_feedback.PHASES]

                argv = ["dev_feedback.py", str(binary), str(binary), "--baseline-revision", "a" * 40,
                        "--candidate-revision", "c" * 40, "--histories", "0", "--probe", "--out", str(output)]
                with (mock.patch("sys.argv", argv),
                      mock.patch.object(dev_feedback.local, "binary_identity", side_effect=identity),
                      mock.patch.object(dev_feedback.fixtures, "payloads", return_value={}),
                      mock.patch.object(dev_feedback.fixtures, "inventory", return_value=info["payload"]),
                      mock.patch.object(dev_feedback.fixtures, "setup", side_effect=setup),
                      mock.patch.object(dev_feedback.local, "observe_dev", side_effect=observe),
                      mock.patch.object(dev_feedback.dev_modes, "remote", side_effect=observe),
                      mock.patch.object(dev_feedback.platform, "platform", return_value="test platform"),
                      mock.patch.object(dev_feedback.subprocess, "check_output", return_value="git version test"),
                      contextlib.redirect_stdout(io.StringIO())):
                    if candidate_status == "incomplete":
                        with self.assertRaisesRegex(ValueError, "incomplete"):
                            dev_feedback.main()
                    else:
                        dev_feedback.main()
                rows = [json.loads(line) for line in output.read_text().splitlines()]
                self.assertEqual(rows[0]["schema"], 2)
                self.assertEqual(rows[-1]["complete"], candidate_status == "succeeded")
                for row in rows:
                    if row.get("phase") == "interrupt":
                        baseline = row["side"] == "baseline"
                        self.assertEqual(row["terminal_status"], "incomplete" if baseline else "succeeded")
                        self.assertEqual(row["pending_count"], 1 if baseline else 0)
                        self.assertNotIn("ns", row)


if __name__ == "__main__":
    unittest.main()
