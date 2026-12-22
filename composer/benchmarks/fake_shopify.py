"""Deterministic local protocol substitute; never authenticates or opens a remote URL."""
import fnmatch
import json
import os
from pathlib import Path
import re
import shutil
import socket
import sys
import time


def main():
    state = Path(os.environ["COMPOSER_BENCH_STATE"])
    args = sys.argv[1:]
    if args == ["version"]:
        print("4.9.4")
        return
    if len(args) < 2 or args[0] != "theme":
        raise ValueError("unsupported fake command")
    action, args = args[1], args[2:]
    values, flags, only, ignored = {}, set(), [], []
    takes_value = {"store", "theme", "path", "config", "development-context", "port", "output",
                   "auth-alias", "host", "reconciliation-strategy", "live-reload", "fail-level", "only", "ignore"}
    while args:
        key = args.pop(0).removeprefix("--")
        if key in takes_value:
            value = args.pop(0)
            if key == "only": only.append(value)
            elif key == "ignore": ignored.append(value)
            else: values[key] = value
        elif key in {"development", "unpublished", "json", "no-input", "no-color", "theme-editor-sync", "nodelete"}:
            flags.add(key)
        else:
            raise ValueError("unsupported fake flag: " + key)
    domain = values.get("store", "composer-benchmark.myshopify.com")
    if domain != "composer-benchmark.myshopify.com":
        raise ValueError("benchmark refuses a non-neutral store")
    with (state / "actions.jsonl").open("a") as log:
        log.write(json.dumps({"action": action, "domain": domain}) + "\n")
    target_id = values.get("theme", "")

    def info():
        target = state / target_id
        return {"theme": {"id": int(target_id), "name": (target / "name").read_text().strip(),
                          "role": (target / "role").read_text().strip(), "shop": domain,
                          "preview_url": f"https://{domain}/?preview_theme_id={target_id}",
                          "editor_url": f"https://{domain}/admin/themes/{target_id}/editor"}}

    def matches(name, patterns):
        return any(re.search(p[1:-1], name) is not None if p.startswith("/") and p.endswith("/")
                   else fnmatch.fnmatchcase(name, p) for p in patterns)

    if action == "list":
        rows = []
        for target in sorted(state.iterdir()):
            if target.name.isdecimal() and (target / "name").is_file():
                rows.append({"id": int(target.name), "name": (target / "name").read_text().strip(),
                             "role": (target / "role").read_text().strip()})
        print(json.dumps(rows))
    elif action == "info":
        print(json.dumps(info()))
    elif action == "check":
        if values.get("output", "json") == "text":
            count = sum(p.is_file() for p in Path(values["path"]).rglob("*"))
            print(f"Theme Check Summary.\n{count} files inspected with no offenses found.")
        else:
            print("[]")
    elif action == "push":
        if (state / "delay").exists(): time.sleep(.12)
        if "development" in flags or "unpublished" in flags:
            role = "development" if "development" in flags else "unpublished"
            target_id = "202" if role == "development" else "101"
            target = state / target_id
            target.mkdir(exist_ok=False)
            (target / "name").write_text(values.get("development-context", values.get("theme", "draft")))
            (target / "role").write_text(role)
        target = state / target_id / "tree"
        target.mkdir(parents=True, exist_ok=True)
        source = Path(values["path"])
        names = {p.relative_to(source).as_posix() for p in source.rglob("*") if p.is_file()}
        names |= {p.relative_to(target).as_posix() for p in target.rglob("*") if p.is_file()}
        for name in sorted(names):
            if only and not matches(name, only) or matches(name, ignored): continue
            src, dst = source / name, target / name
            if src.is_file():
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(src, dst)
            elif dst.is_file() and "nodelete" not in flags:
                dst.unlink()
        print(json.dumps(info()))
    elif action == "pull":
        if (state / "delay").exists(): time.sleep(.12)
        shutil.copytree(state / target_id / "tree", values["path"], dirs_exist_ok=True)
    elif action == "dev":
        source, target = Path(values["path"]), state / target_id / "tree"
        fingerprints = {}

        def upload_changes():
            changes = []
            for src in source.rglob("*"):
                if not src.is_file(): continue
                name = src.relative_to(source).as_posix()
                if only and not matches(name, only) or matches(name, ignored): continue
                stat = src.stat()
                fingerprint = (stat.st_ino, stat.st_size, stat.st_mtime_ns)
                if fingerprints.get(name) != fingerprint:
                    changes.append((name, src, fingerprint))
            if changes and (state / "delay").exists(): time.sleep(.12)
            for name, src, fingerprint in changes:
                dst = target / name
                dst.parent.mkdir(parents=True, exist_ok=True)
                temporary = dst.with_name(dst.name + ".native-upload")
                temporary.write_bytes(src.read_bytes())
                temporary.replace(dst)
                fingerprints[name] = fingerprint

        upload_changes()
        (state / "runtime").write_text(values["path"])
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", int(values["port"])))
            listener.listen()
            listener.settimeout(.02)
            print("http://127.0.0.1:" + values["port"], flush=True)
            print(f"https://{domain}/?preview_theme_id={target_id}", flush=True)
            while True:
                try:
                    connection, _ = listener.accept()
                    connection.close()
                except socket.timeout:
                    pass
                upload_changes()
    else:
        raise ValueError("unsupported fake action: " + action)


if __name__ == "__main__":
    main()
