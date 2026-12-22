"""Exercise an installed package in independent two-store consumer projects."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

PATCH_ID = "alpha-layout-banner"
PATCH_PATH = "layout/theme.liquid"


def sha(body):
    return hashlib.sha256(body).hexdigest()


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")


def git(root, env, *args):
    return subprocess.check_output(["git", *args], cwd=root, env=env,
                                   stderr=subprocess.PIPE).decode().strip()


def governed_patch(consumer, env, run):
    """A real local Git registry, with explicitly synthetic review evidence."""
    source = consumer / "theme" / PATCH_PATH
    overlay = consumer / "overlays" / PATCH_PATH
    vendor = source.read_bytes()
    git(consumer, env, "init")
    git(consumer, env, "config", "user.name", "Consumer Fixture")
    git(consumer, env, "config", "user.email", "fixture@example.com")
    git(consumer, env, "add", "theme")
    git(consumer, env, "commit", "-m", "test(theme): 保存中性 vendor 基线")
    revision = git(consumer, env, "rev-parse", "HEAD")
    assert len(revision) in (40, 64)
    addition = ("{% comment %}composer-patch:" + PATCH_ID + ":begin{% endcomment %}\n"
                '<p data-composer-example="alpha">Example customization</p>\n'
                "{% comment %}composer-patch:" + PATCH_ID + ":end{% endcomment %}\n").encode()
    assert vendor.count(b"</body>") == 1
    payload = vendor.replace(b"</body>", addition + b"</body>")
    overlay.parent.mkdir(parents=True, exist_ok=True)
    overlay.write_bytes(payload)
    oid = git(consumer, env, "hash-object", "-w", "overlays/" + PATCH_PATH)
    manifest_path = consumer / "overlays/manifest.json"
    manifest = {"version": 2, "id": "alpha-selection", "includeMode": "selected",
                "includes": [PATCH_PATH], "excludes": [], "stores": ["alpha"], "allStores": False}
    write_json(manifest_path, manifest)
    review_dir = "reviews/" + PATCH_ID
    validation_path = consumer / review_dir / "validation.json"
    assert payload.replace(addition, b"", 1) == vendor
    assert payload.count(("composer-patch:" + PATCH_ID + ":begin").encode()) == 1
    assert payload.count(("composer-patch:" + PATCH_ID + ":end").encode()) == 1
    write_json(validation_path, {"check": "marker-and-vendor-preservation", "result": "pass",
                                "path": PATCH_PATH, "vendor_sha256": sha(vendor),
                                "payload_sha256": sha(payload)})
    locator = {"kind": "git-blob", "objectId": oid}
    review_path = consumer / review_dir / "review.json"
    review = {"schemaVersion": 2, "patchId": PATCH_ID, "result": "approved",
              "reviewedVendorHashes": {PATCH_PATH: sha(vendor)},
              "reviewedPayloadLocators": {PATCH_PATH: locator},
              "reviewedPayloadHashes": {PATCH_PATH: sha(payload)},
              "validations": [{"kind": "test", "evidence": {
                  "path": review_dir + "/validation.json", "sha256": sha(validation_path.read_bytes())},
                  "result": "pass"}],
              "reviewer": "synthetic installed-consumer fixture",
              "reviewedAt": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")}
    write_json(review_path, review)
    registry_path = consumer / "overlays/patches.json"
    registry = {"version": 2, "patches": [{
        "id": PATCH_ID, "declaredState": "active", "placement": "overlay-replacement",
        "scope": {"stores": ["alpha"], "allStores": False},
        "reason": "验证独立工程中仅 alpha 生效的中性定制", "risk": "low",
        "changes": [{"path": PATCH_PATH,
                     "oldVendor": {"locator": {"kind": "git-object", "revision": revision,
                                                "treePath": "theme/" + PATCH_PATH}, "sha256": sha(vendor)},
                     "currentPatched": {"locator": locator, "sha256": sha(payload)}}],
        "validationEvidence": [{"path": review_dir + "/review.json", "sha256": sha(review_path.read_bytes())}],
        "exitCondition": "移除示例定制时退休此 patch"}]}
    write_json(registry_path, registry)
    git(consumer, env, "add", "composer.yaml", "overlays", "stores", "reviews")
    git(consumer, env, "commit", "-m", "test(patch): 登记单店治理示例")
    assert git(consumer, env, "cat-file", "-t", oid) == "blob"
    assert git(consumer, env, "cat-file", "-t", revision) == "commit"

    alpha = run("patch", "show", "--store", "alpha", "--id", PATCH_ID)
    beta = run("patch", "show", "--store", "beta", "--id", PATCH_ID)
    assert alpha["patch"]["changes"] == registry["patches"][0]["changes"]
    for shown, layer in ((alpha, "overlays"), (beta, "src")):
        owners = shown["effective_owners"]
        assert [(x["runtime_path"], x["layer"]) for x in owners] == [(PATCH_PATH, layer)]
        assert not shown["assessment"]["materialized"]
    checked = run("check", "--store", "alpha")["build"]["evaluation"]
    assert not checked["deliverable"] and checked["materializedRootSha256"] is None
    assert not checked["patches"][0]["materialized"] and checked["purpose"] == "check"
    run("build", "--store", "alpha", "--review-intent", "no pending patch", expected=None)
    for key in ("applicable", "selected"):
        assert alpha["assessment"][key] is True, alpha
        assert beta["assessment"][key] is False, beta
    assert alpha["assessment"]["effectiveState"] == "ready"
    for prefix, body in (("Vendor", vendor), ("Payload", payload)):
        assert alpha["assessment"]["reviewed" + prefix + "Hashes"] == {PATCH_PATH: sha(body)}
        assert alpha["assessment"]["current" + prefix + "Hashes"] == {PATCH_PATH: sha(body)}
    listed = run("patch", "list", "--store", "alpha")
    assert [p["id"] for p in listed["registry"]["patches"]] == [PATCH_ID]
    run("patch", "check", "--store", "alpha")
    run("patch", "check", "--store", "beta")
    first = run("build", "--store", "alpha")
    second = run("build", "--store", "beta")
    assert (consumer / "dist/alpha" / PATCH_PATH).read_bytes() == payload
    assert (consumer / "dist/beta" / PATCH_PATH).read_bytes() == vendor

    # Selection and patch applicability are independent gates.
    write_json(manifest_path, dict(manifest, stores=["alpha", "beta"]))
    beta_selected = run("patch", "show", "--store", "beta", "--id", PATCH_ID)["assessment"]
    assert beta_selected["selected"] is True and beta_selected["applicable"] is False
    run("build", "--store", "beta")
    assert (consumer / "dist/beta" / PATCH_PATH).read_bytes() == vendor
    write_json(manifest_path, dict(manifest, includeMode="all", includes=[], excludes=[PATCH_PATH]))
    alpha_excluded = run("patch", "show", "--store", "alpha", "--id", PATCH_ID)["assessment"]
    assert alpha_excluded["selected"] is False and alpha_excluded["applicable"] is True
    run("build", "--store", "alpha")
    assert (consumer / "dist/alpha" / PATCH_PATH).read_bytes() == vendor
    write_json(manifest_path, manifest)
    rebuilt = run("build", "--store", "alpha")
    assert rebuilt["build"]["digest"] == first["build"]["digest"]
    last_good = snapshot(consumer / "dist/alpha")

    rejected = []
    for label, path, altered, finding, state in (
        ("vendor drift", source, vendor + b"\n{% comment %}vendor changed{% endcomment %}\n",
         "vendor_content_drift", "review-required"),
        ("payload drift", overlay, payload + b"\n{% comment %}unreviewed{% endcomment %}\n",
         "payload_content_drift", "review-required"),
        ("review tampering", review_path, review_path.read_bytes() + b"\n", "review_evidence_invalid", "invalid"),
        ("validation tampering", validation_path, b'{"result":"not-run"}\n', "validation_evidence_invalid", "invalid"),
    ):
        original = path.read_bytes()
        try:
            path.write_bytes(altered)
            blocked = run("patch", "check", "--store", "alpha", expected=3)
            assessment = blocked["evaluation"]["patches"][0]
            assert assessment["effectiveState"] == state, blocked
            assert finding in {f["code"] for f in assessment["findings"]}, blocked
            failed = run("build", "--store", "alpha", expected=None)
            assert not failed["build"]["evaluation"]["deliverable"]
            args = ("build", "--store", "alpha", "--review-intent", label)
            if state == "review-required":
                result = run(*args)
                evaluation = result["build"]["evaluation"]
                assert not evaluation["deliverable"] and evaluation["reviewIntent"] == label
                assert evaluation["materializedRootSha256"] == result["build"]["digest"]
                folder = consumer / ".composer/review/alpha" / result["run_id"]
                assert Path(result["out"]) == folder
                assert (folder / PATCH_PATH).read_bytes() == overlay.read_bytes()
                assert result["remote_write"] is False
                observation = run("run", "resume", "--store", "alpha", "--run", result["run_id"])
                assert observation["verified"]
                (folder / PATCH_PATH).write_bytes(b"changed")
                run("run", "resume", "--store", "alpha", "--run", observation["run_id"], expected=3)
                run(*args, "--out", "dist/alpha", expected=2)
            else:
                run(*args, expected=None)
            assert snapshot(consumer / "dist/alpha") == last_good, label
            rejected.append({"case": label, "state": state, "finding": finding})
        finally:
            path.write_bytes(original)
    wrong_anchor = json.loads(registry_path.read_text())
    wrong_anchor["patches"][0]["changes"][0]["oldVendor"]["locator"]["treePath"] = "other/theme/" + PATCH_PATH
    write_json(registry_path, wrong_anchor)
    blocked = run("patch", "check", "--store", "alpha", expected=3)
    assert "vendor_locator_invalid" in {f["code"] for f in blocked["evaluation"]["patches"][0]["findings"]}
    run("build", "--store", "alpha", expected=None)
    assert snapshot(consumer / "dist/alpha") == last_good
    write_json(registry_path, registry)
    final = run("build", "--store", "alpha")
    assert final["build"]["digest"] == first["build"]["digest"]
    assert git(consumer, env, "diff", "--name-only", "HEAD", "--", "theme", "overlays", "reviews", "stores") == ""
    clone = consumer.with_name(consumer.name + "-clone")
    git(consumer, env, "clone", "--no-hardlinks", str(consumer), str(clone))
    run("patch", "check", "--store", "alpha", root=clone)
    for store, original in (("alpha", first), ("beta", second)):
        cloned = run("build", "--store", store, root=clone)
        assert cloned["build"]["digest"] == original["build"]["digest"]
    return first, second, {"id": PATCH_ID, "vendor_commit": revision, "payload_blob": oid,
                           "vendor_sha256": sha(vendor), "payload_sha256": sha(payload),
                           "alpha_state": alpha["assessment"]["effectiveState"],
                           "beta_applicable": beta["assessment"]["applicable"],
                           "selection_gates": "passed", "blocked_cases": rejected,
                           "wrong_theme_anchor": "rejected", "last_good": "preserved",
                           "independent_clone": "passed"}


def snapshot(root):
    return {str(p.relative_to(root)): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in root.rglob("*") if p.is_file()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("package", type=Path)
    parser.add_argument("expected_commit")
    args = parser.parse_args()
    package = args.package.resolve()
    binary = package / "shopify-theme-composer"
    assert {child.name for child in package.iterdir()} == {
        binary.name, "BUILD.json", "LICENSE", "THIRD_PARTY_NOTICES.md"}
    repo = Path(__file__).resolve().parents[2]
    for notice in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
        assert (package / notice).read_bytes() == (repo / notice).read_bytes()
    metadata = json.loads((package / "BUILD.json").read_text())
    with tempfile.TemporaryDirectory(prefix="composer-installed-") as tmp:
        workspace = Path(tmp).resolve()
        env = {"HOME": str(workspace), "PATH": os.defpath,
               "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        assert shutil.which("git", path=env["PATH"]), "Git is required for governed patches"
        for optional in ("shopify", "specify"):
            assert shutil.which(optional, path=env["PATH"]) is None, optional
        reports = []
        for example in ("minimal-theme", "folio"):
            consumer = workspace / example
            consumer.mkdir()
            ignore = consumer / ".gitignore"
            ignore.write_text("# consumer owns this file\nuser-local/\n")
            def run(*command, expected=0, root=None):
                result = subprocess.run([binary, "--json", *command], cwd=root or consumer, env=env,
                                        capture_output=True)
                assert (result.returncode != 0 if expected is None else result.returncode == expected), (
                    command, result.returncode, result.stdout.decode(), result.stderr.decode())
                return json.loads(result.stdout)
            assert "help" in run("help")
            tools = run("version")["tools"]
            assert tools["source_revision"] == metadata["commit"] == args.expected_commit
            assert tools["composer"] == metadata["version"]
            assert tools["composer_sha256"] == hashlib.sha256(binary.read_bytes()).hexdigest()
            if example == "folio":
                assert run("init")["starter"] == "folio"
                assert (consumer / "FOLIO-LICENSE.txt").read_bytes() == (repo / "LICENSE").read_bytes()
                assert (consumer / "FOLIO-LICENSE.txt").read_bytes().strip() in (package / "LICENSE").read_bytes()
            else:
                imported = workspace / "my-theme"
                shutil.copytree(repo / "tests/testdata" / example, imported)
                assert run("init", "--from", imported)["starter"] == "import"
                assert not (consumer / "FOLIO-LICENSE.txt").exists()
            assert not any((consumer / path).exists() for path in
                           (".specify", ".agents", "specs", "AGENTS.md", ".github", ".git"))
            assert "](COMPOSER-PATCHES.md)" in (consumer / "COMPOSER.md").read_text()
            assert (consumer / "COMPOSER-PATCHES.md").is_file()
            assert ignore.read_text() == "# consumer owns this file\nuser-local/\n"
            source_hash = run("source")["shared_data_sha256"]
            (consumer / "composer.yaml").write_text(
                "version: 2\nproject: consumer\ntheme:\n  key: storefront\n  root: .\n"
                f"  shared_data_sha256: {source_hash}\n"
                "source: theme\nstores:\n  alpha:\n    domain: alpha.myshopify.com\n"
                "  beta:\n    domain: beta.myshopify.com\n")
            proposed = run("store", "init", "--store", "beta")
            assert "stores/beta/config/settings_data.json" in proposed["proposed_paths"]
            assert not (consumer / "stores/beta/config/settings_data.json").exists()
            created = run("store", "init", "--store", "beta", "--execute")
            assert created["created_paths"] == proposed["proposed_paths"]
            beta = consumer / "stores/beta/config"
            data = json.loads((consumer / "theme/config/settings_data.json").read_text())
            if isinstance(data["current"], str):
                data["current"] = dict(data["presets"][data["current"]])
            data["current"]["composer_consumer_marker"] = "beta"
            (beta / "settings_data.json").write_text(json.dumps(data))
            run("check", "--store", "alpha")
            first, second, patch = governed_patch(consumer, env, run)
            inputs = {name: snapshot(consumer / name) for name in ("theme", "overlays", "stores", "reviews")}
            rebuilt = run("build", "--store", "alpha")
            assert first["build"]["digest"] == rebuilt["build"]["digest"]
            assert first["build"]["digest"] != second["build"]["digest"]
            for store in ("alpha", "beta"):
                assert (consumer / "dist" / store / "layout/theme.liquid").is_file()
                run("status", "--store", store)
            assert inputs == {name: snapshot(consumer / name) for name in inputs}
            run("run", "show", "--store", "alpha", "--run", first["run_id"])
            run("evidence", "export", "--store", "alpha", "--run", first["run_id"],
                "--out", consumer / "evidence")
            reports.append({"example": example, "source_files": len(inputs["theme"]),
                            "alpha": first["build"]["digest"], "beta": second["build"]["digest"],
                            "governed_patch": patch})
        print(json.dumps({"commit": metadata["commit"], "version": metadata["version"],
                          "binary": tools["composer_sha256"], "consumers": reports,
                          "install_smoke": "passed"}, indent=2))


if __name__ == "__main__":
    main()
