"""The benchmark receiver must observe native uploads without Composer evidence."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import unittest

import dev_modes


class NativeTransportTests(unittest.TestCase):
    def test_native_transport_updates_receiver_and_preserves_ignored_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            state, runtime = root / "state", root / "runtime"
            remote = state / "202/tree"
            for directory in (remote / "assets", runtime / "assets"):
                directory.mkdir(parents=True)
            (state / "202/name").write_text("benchmark")
            (state / "202/role").write_text("development")
            (runtime / "assets/site.css").write_bytes(b"before")
            (remote / "assets/site.css").write_bytes(b"before")
            (runtime / "assets/protected.css").write_bytes(b"local")
            (remote / "assets/protected.css").write_bytes(b"remote")
            with socket.socket() as reserved:
                reserved.bind(("127.0.0.1", 0))
                port = reserved.getsockname()[1]
            with (root / "stderr").open("w") as errors:
                child = subprocess.Popen([sys.executable, str(Path(__file__).with_name("fake_shopify.py")),
                                          "theme", "dev", "--store", "composer-benchmark.myshopify.com",
                                          "--theme", "202", "--path", str(runtime), "--port", str(port),
                                          "--nodelete", "--theme-editor-sync", "--live-reload", "hot-reload",
                                          "--ignore", "assets/protected.css"],
                                         env={**os.environ, "COMPOSER_BENCH_STATE": str(state)},
                                         stdout=subprocess.DEVNULL, stderr=errors)
                try:
                    deadline = time.monotonic() + 3
                    while not (state / "runtime").exists() and child.poll() is None and time.monotonic() < deadline:
                        time.sleep(.01)
                    self.assertIsNone(child.poll(), (root / "stderr").read_text())
                    (runtime / "assets/site.css").write_bytes(b"after")
                    while (remote / "assets/site.css").read_bytes() != b"after" and child.poll() is None and time.monotonic() < deadline:
                        time.sleep(.01)
                    self.assertEqual((remote / "assets/site.css").read_bytes(), b"after", (root / "stderr").read_text())
                    self.assertEqual((remote / "assets/protected.css").read_bytes(), b"remote")
                finally:
                    child.terminate()
                    child.wait(timeout=3)

    def test_receiver_observation_requires_the_exact_target(self):
        with tempfile.TemporaryDirectory() as temporary:
            state = Path(temporary)
            remote = state / "202/tree/assets"
            remote.mkdir(parents=True)
            (state / "202/name").write_text("benchmark")
            (state / "202/role").write_text("development")
            (remote / "site.css").write_bytes(b"new")
            self.assertFalse(dev_modes.observed_remote(state, "assets/site.css", b"old"))
            self.assertTrue(dev_modes.observed_remote(state, "assets/site.css", b"new"))
            (state / "202/role").write_text("main")
            with self.assertRaises(ValueError):
                dev_modes.observed_remote(state, "assets/site.css", b"new")


if __name__ == "__main__":
    unittest.main()
