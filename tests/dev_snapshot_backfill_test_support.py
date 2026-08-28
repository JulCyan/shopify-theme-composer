from __future__ import annotations

from pathlib import Path

from backfill_cli_test_support import BackfillSandbox


GENERATED_TEMPLATE = b"""/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
{"sections":{"main":{"type":"hero","settings":{"heading":"Snapshot"}}},"order":["main"]}
"""


class DevSnapshotSandbox(BackfillSandbox):
    def seed_project(self) -> None:
        self._initialize_repository()
        owner = self.root / "stores/alpha-store/templates/index.json"
        owner.parent.mkdir(parents=True, exist_ok=True)
        owner.write_bytes(
            b'{"order":["main"],"sections":{"main":{"settings":{"heading":"Current"},"type":"hero"}}}\n'
        )
        self.git("add", ".")
        self._commit("synthetic dev snapshot base", "2024-01-01T00:00:00Z")

    def snapshot_root(self, run_id: str = "snapshot") -> Path:
        return self.root / ".runtime" / "pull" / "alpha-store" / run_id / "theme"

    def write_snapshot(
        self, relative: str, body: bytes, *, run_id: str = "snapshot", mode: int = 0o644
    ) -> Path:
        target = self.snapshot_root(run_id) / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body)
        target.chmod(mode)
        return target

    def seed_standard_snapshot(self, run_id: str = "snapshot") -> Path:
        files = {
            "templates/index.json": GENERATED_TEMPLATE,
            "sections/header-group.json": b'{"type":"header","sections":{},"order":[]}\n',
            "config/settings_data.json": b'{"current":{"heading":"Snapshot"}}\n',
            "config/settings_schema.json": b'[{"name":"Theme"},{"name":"Snapshot"}]\n',
            "locales/en.default.json": b'{"heading":"Review"}\n',
            "locales/nested/en.json": b'{"heading":"Nested"}\n',
            "assets/pagefly.json": b'{"public_app":true}\n',
            "config/markets.json": b'{"markets":[]}\n',
            "snippets/app.json": b'{"app":true}\n',
            "sections/main.liquid": b"<section></section>\n",
            "layout/data.json": b'{"unknown":true}\n',
        }
        for relative, body in files.items():
            self.write_snapshot(relative, body, run_id=run_id)
        return self.snapshot_root(run_id)

    def run_plan(
        self,
        binary: Path,
        run_id: str,
        *,
        snapshot: Path | None = None,
        apply: bool = False,
        json_output: bool = True,
        extra_environment: dict[str, str] | None = None,
    ):
        snapshot = self.snapshot_root() if snapshot is None else snapshot
        arguments = [
            "dev-json-backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(self.root),
            "--snapshot",
            str(snapshot),
            "--run-id",
            run_id,
        ]
        if apply:
            arguments.append("--apply")
        if json_output:
            arguments.append("--json")
        return self.run_cli(
            binary, *arguments, extra_environment=extra_environment
        )
