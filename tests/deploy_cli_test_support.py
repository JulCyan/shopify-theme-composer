"""Process-facing support for the high-level deploy CLI black-box contracts."""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
from typing import Any

from cli_test_support import FIXTURE_ROOT, composer_binary


SOURCE_HEAD = "a" * 40
CONNECTED_HEAD = "b" * 40
SOURCE_BRANCH = "main"
DEPLOY_BRANCH = "deploy/main/store/default"
ARTIFACT_NAMESPACE = "Shopify-Theme-Composer-Artifact-"
DEPLOY_NAMESPACE = "Shopify-Theme-Composer-Deploy-Lineage-"
SYNTHETIC_REMOTE_CREDENTIAL_SENTINEL = "synthetic-remote-credential-sentinel"
SYNTHETIC_CLI_CREDENTIAL_SENTINEL = "synthetic-cli-credential-sentinel"
SYNTHETIC_RAW_OUTPUT_SENTINEL = "synthetic-raw-output-sentinel"
SYNTHETIC_ORIGIN = (
    f"ssh://{SYNTHETIC_REMOTE_CREDENTIAL_SENTINEL}@example.invalid/theme.git"
)
SYNTHETIC_CREDENTIAL_SENTINEL = "synthetic-credential-sentinel"
INHERITANCE_SENTINEL_KEY = "COMPOSER_DEPLOY_INHERITANCE_SENTINEL"
SELECTED_ENV_KEYS = [
    INHERITANCE_SENTINEL_KEY,
    "GIT_TERMINAL_PROMPT",
    "GCM_INTERACTIVE",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "GIT_SSH_COMMAND",
    "GIT_MERGE_AUTOEDIT",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "SHOPIFY_CLI_AGENT_INFO",
    "SHOPIFY_CLI_AGENT_IDS",
]


class DeploySandbox:
    """A neutral project with serial, observable fake Git and Shopify tools."""

    def __init__(
        self,
        *,
        artifact_namespace: str = ARTIFACT_NAMESPACE,
        deploy_namespace: str = DEPLOY_NAMESPACE,
    ) -> None:
        self._temporary = tempfile.TemporaryDirectory(prefix="composer-deploy-cli-")
        temporary_root = Path(self._temporary.name).resolve()
        self.root = temporary_root / "project"
        shutil.copytree(FIXTURE_ROOT, self.root)
        self.root = self.root.resolve()
        self.connected = temporary_root / "connected root"
        self.connected.mkdir()
        self.connected = self.connected.resolve()
        self.caller_cwd = temporary_root / "caller context"
        self.caller_cwd.mkdir()
        self.caller_cwd = self.caller_cwd.resolve()
        self.bin = temporary_root / "bin"
        self.bin.mkdir()
        self.git_dir = temporary_root / "git-dir"
        self.git_dir.mkdir()
        self.common_dir = temporary_root / "git-common-dir"
        self.common_dir.mkdir()
        self.event_log = temporary_root / "events.jsonl"
        self.event_count = temporary_root / "event-count"
        self.git_count = temporary_root / "git-count"
        self.shopify_count = temporary_root / "shopify-count"
        self.version_count = temporary_root / "version-count"
        self.pull_count = temporary_root / "pull-count"
        self.reap_barrier = temporary_root / "reap-barrier"
        self._write_fake_git()
        self._write_fake_shopify()

        self.environment = {
            "PATH": str(self.bin),
            "COMPOSER_DEPLOY_EVENT_LOG": str(self.event_log),
            "COMPOSER_DEPLOY_EVENT_COUNT": str(self.event_count),
            "COMPOSER_DEPLOY_GIT_COUNT": str(self.git_count),
            "COMPOSER_DEPLOY_SHOPIFY_COUNT": str(self.shopify_count),
            "COMPOSER_DEPLOY_VERSION_COUNT": str(self.version_count),
            "COMPOSER_DEPLOY_PULL_COUNT": str(self.pull_count),
            "COMPOSER_DEPLOY_PROJECT_ROOT": str(self.root),
            "COMPOSER_DEPLOY_CONNECTED_ROOT": str(self.connected),
            "COMPOSER_DEPLOY_GIT_DIR": str(self.git_dir),
            "COMPOSER_DEPLOY_COMMON_DIR": str(self.common_dir),
            "COMPOSER_DEPLOY_SOURCE_HEAD": SOURCE_HEAD,
            "COMPOSER_DEPLOY_SOURCE_BRANCH": SOURCE_BRANCH,
            "COMPOSER_DEPLOY_DEPLOY_BRANCH": DEPLOY_BRANCH,
            "COMPOSER_DEPLOY_CONNECTED_HEAD": CONNECTED_HEAD,
            "COMPOSER_DEPLOY_ORIGIN": SYNTHETIC_ORIGIN,
            "COMPOSER_DEPLOY_THEME_ROLE": "unpublished",
            "COMPOSER_DEPLOY_ARTIFACT_NAMESPACE": artifact_namespace,
            "COMPOSER_DEPLOY_DEPLOY_NAMESPACE": deploy_namespace,
            INHERITANCE_SENTINEL_KEY: "inherited-parent",
            "GIT_ASKPASS": "/synthetic/askpass",
            "SSH_ASKPASS": "/synthetic/ssh-askpass",
            "SSH_ASKPASS_REQUIRE": "force",
            "GIT_SSH_COMMAND": "ssh -F /synthetic/config -o BatchMode=yes",
            "GIT_MERGE_AUTOEDIT": "inherited",
            "GIT_EDITOR": "inherited",
            "GIT_SEQUENCE_EDITOR": "inherited",
            "SHOPIFY_CLI_AGENT_INFO": "poison-parent-info",
            "SHOPIFY_CLI_AGENT_IDS": "poison-parent-ids",
        }

    def close(self) -> None:
        self.release_all_reap_barriers()
        self._temporary.cleanup()

    def _write_executable(self, name: str, body: str) -> None:
        executable = self.bin / name
        executable.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
        executable.chmod(stat.S_IRUSR | stat.S_IWUSR | stat.S_IXUSR)

    def _write_fake_git(self) -> None:
        self._write_executable(
            "git",
            r'''import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tarfile
import time

SELECTED_ENV_KEYS = [
    "COMPOSER_DEPLOY_INHERITANCE_SENTINEL",
    "GIT_TERMINAL_PROMPT",
    "GCM_INTERACTIVE",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "GIT_SSH_COMMAND",
    "GIT_MERGE_AUTOEDIT",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "SHOPIFY_CLI_AGENT_INFO",
    "SHOPIFY_CLI_AGENT_IDS",
]

def next_count(name):
    path = Path(os.environ[name])
    count = int(path.read_text(encoding="ascii")) + 1 if path.exists() else 1
    path.write_text(str(count), encoding="ascii")
    return count

call = next_count("COMPOSER_DEPLOY_GIT_COUNT")
sequence = next_count("COMPOSER_DEPLOY_EVENT_COUNT")
stdin_bytes = sys.stdin.buffer.read()
stdout_stat = os.fstat(sys.stdout.fileno())
stderr_stat = os.fstat(sys.stderr.fileno())
taint_value = os.environ.get("COMPOSER_DEPLOY_TAINT_VALUE", "")
logged_argv = [
    value.replace(taint_value, "<tainted-identity>") if taint_value else value
    for value in sys.argv[1:]
]
event = {
    "argv": logged_argv,
    "call": call,
    "combined_output": (stdout_stat.st_dev, stdout_stat.st_ino) == (stderr_stat.st_dev, stderr_stat.st_ino),
    "cwd": os.getcwd(),
    "env": {key: os.environ.get(key) for key in SELECTED_ENV_KEYS},
    "sequence": sequence,
    "stdin": "data" if stdin_bytes else "eof",
    "tool": "git",
}
barrier_root = os.environ.get("COMPOSER_DEPLOY_REAP_BARRIER")
if barrier_root:
    event["pid"] = os.getpid()
if taint_value:
    event["tainted_argv"] = any(taint_value in value for value in sys.argv[1:])
with Path(os.environ["COMPOSER_DEPLOY_EVENT_LOG"]).open("a", encoding="utf-8") as log:
    log.write(json.dumps(event, sort_keys=True, separators=(",", ":")) + "\n")
if barrier_root:
    barrier = Path(barrier_root)
    release = barrier / f"{sequence}.release"
    release_all = barrier / "release-all"
    while not release.exists() and not release_all.exists():
        time.sleep(0.001)

fail_calls = {
    value.strip()
    for value in os.environ.get("COMPOSER_DEPLOY_GIT_FAIL_CALLS", "").split(",")
    if value.strip()
}
single_fail_call = os.environ.get("COMPOSER_DEPLOY_GIT_FAIL_CALL")
if single_fail_call:
    fail_calls.add(single_fail_call)
if str(call) in fail_calls:
    print("synthetic-credential-sentinel", end="")
    print("synthetic-credential-sentinel", end="", file=sys.stderr)
    raise SystemExit(23)

source_head = os.environ["COMPOSER_DEPLOY_SOURCE_HEAD"]
source_branch = os.environ["COMPOSER_DEPLOY_SOURCE_BRANCH"]
deploy_branch = os.environ["COMPOSER_DEPLOY_DEPLOY_BRANCH"]
connected_head = os.environ["COMPOSER_DEPLOY_CONNECTED_HEAD"]
origin = os.environ["COMPOSER_DEPLOY_ORIGIN"]
project_root = Path(os.environ["COMPOSER_DEPLOY_PROJECT_ROOT"])
connected_root = os.environ["COMPOSER_DEPLOY_CONNECTED_ROOT"]
artifact_commit = "c" * 40
first_parent = "d" * 40
tree_id = "e" * 40

arguments = sys.argv[1:]
if arguments[:2] == ["--no-replace-objects", "-C"]:
    command_root = arguments[2]
    command = arguments[3:]
elif arguments and arguments[0] == "--no-replace-objects" and arguments[1].startswith("--git-dir="):
    command_root = str(project_root)
    command = arguments[2:]
elif arguments and arguments[0] == "-C":
    command_root = arguments[1]
    command = arguments[2:]
else:
    command_root = os.getcwd()
    command = arguments

def artifact_inventory():
    root = project_root / "dist" / "alpha-store"
    inventory = []
    if not root.exists():
        return inventory
    for path in sorted(root.rglob("*")):
        if not path.is_file() or path.is_symlink():
            continue
        relative = path.relative_to(root).as_posix()
        mode = "100755" if path.stat().st_mode & 0o111 else "100644"
        blob = hashlib.sha1(("synthetic-blob:" + relative).encode()).hexdigest()
        inventory.append((relative, mode, blob, path.read_bytes()))
    return inventory

def artifact_root_sha256(inventory):
    stream = hashlib.sha256()
    stream.update(b"theme-tree-sha256-v2\n")
    for relative, mode, _blob, body in inventory:
        stream.update(relative.encode())
        stream.update(b"\0")
        stream.update(mode.encode())
        stream.update(b"\0")
        stream.update(hashlib.sha256(body).hexdigest().encode())
        stream.update(b"\n")
    return stream.hexdigest()

inventory = artifact_inventory()
root_sha256 = artifact_root_sha256(inventory)
artifact_namespace = os.environ["COMPOSER_DEPLOY_ARTIFACT_NAMESPACE"]
deploy_namespace = os.environ["COMPOSER_DEPLOY_DEPLOY_NAMESPACE"]
artifact_message = (
    "build(artifact): materialize alpha-store theme\n\n"
    + artifact_namespace + "Lineage-Version: 1\n"
    + artifact_namespace + "Store: alpha-store\n"
    + artifact_namespace + "Source: " + source_head + "\n"
    + artifact_namespace + "Root-SHA256: " + root_sha256 + "\n"
)
deploy_message = (
    "chore(deploy): merge alpha-store artifact lineage\n\n"
    + deploy_namespace + "Version: 1\n"
    + deploy_namespace + "Store: alpha-store\n"
    + deploy_namespace + "Branch: " + deploy_branch + "\n"
    + deploy_namespace + "Artifact: " + artifact_commit + "\n"
    + deploy_namespace + "Artifact-Root-SHA256: " + root_sha256 + "\n"
    + deploy_namespace + "Source: " + source_head + "\n"
    + deploy_namespace + "Bootstrap: false\n"
)

def full_tree_listing():
    return b"".join(
        (mode + " blob " + blob + "\t" + relative).encode() + b"\0"
        for relative, mode, blob, _body in inventory
    )

def path_listing(relative):
    for path, mode, blob, _body in inventory:
        if path == relative:
            return (mode + " blob " + blob + "\t" + path).encode() + b"\0"
    config = project_root / relative
    if relative == "config/theme-check.deploy.yml" and config.is_file():
        blob = hashlib.sha1(b"synthetic-theme-check-config").hexdigest()
        return ("100644 blob " + blob + "\t" + relative).encode() + b"\0"
    return b""

def blob_bytes(blob):
    for _path, _mode, candidate, body in inventory:
        if candidate == blob:
            return body
    config = project_root / "config/theme-check.deploy.yml"
    if (
        blob == hashlib.sha1(b"synthetic-theme-check-config").hexdigest()
        and config.is_file()
    ):
        return config.read_bytes()
    return None

def baseline_roots():
    return sorted({relative.split("/", 1)[0] for relative, _mode, _blob, _body in inventory})

def baseline_archive():
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as archive:
        for relative, mode, _blob, body in inventory:
            entry = tarfile.TarInfo(relative)
            entry.mode = 0o755 if mode == "100755" else 0o644
            entry.mtime = 0
            entry.size = len(body)
            archive.addfile(entry, io.BytesIO(body))
    return stream.getvalue()

output = None
exit_status = 0
if command == ["rev-parse", "HEAD"]:
    output = (connected_head if command_root == connected_root else source_head) + "\n"
elif command == ["status", "--porcelain"]:
    output = (
        " M synthetic-runtime-source-state\n"
        if os.environ.get("COMPOSER_DEPLOY_PERSISTENT_SOURCE_DIRTY") == "1"
        or (
            call == 2
            and os.environ.get("COMPOSER_DEPLOY_INITIAL_SOURCE_DIRTY") == "1"
        )
        else ""
    )
elif command == ["symbolic-ref", "--quiet", "HEAD"]:
    if (
        os.environ.get("COMPOSER_DEPLOY_PERSISTENT_SOURCE_DETACHED") == "1"
        or (
            call == 3
            and os.environ.get("COMPOSER_DEPLOY_INITIAL_SOURCE_DETACHED") == "1"
        )
    ):
        output = ""
        exit_status = 1
    else:
        output = "refs/heads/" + source_branch + "\n"
elif command == ["branch", "--show-current"]:
    output = (deploy_branch if command_root == connected_root else source_branch) + "\n"
elif command[:2] == ["fetch", "origin"]:
    output = "  synthetic-raw-output-sentinel  \n"
elif command == ["rev-parse", "origin/" + source_branch]:
    output = source_head + "\n"
elif command == ["rev-parse", "origin/" + deploy_branch]:
    output = connected_head + "\n"
elif command[:3] == ["rev-list", "--left-right", "--count"]:
    output = "0 0\n"
elif command == ["remote", "get-url", "origin"]:
    output = origin
elif command == ["remote", "get-url", "--push", "--all", "origin"]:
    output = origin + "\n"
elif command == ["rev-parse", "--abbrev-ref", "HEAD"]:
    output = deploy_branch + "\n"
elif command[:2] == ["status", "--porcelain"]:
    output = ""
elif command[:2] == ["pull", "--no-rebase"]:
    output = ""
elif command[:2] == ["merge-base", "--is-ancestor"]:
    output = ""
elif command[:2] == ["cat-file", "-e"]:
    output = ""
elif command[:3] == ["ls-remote", "--refs", "origin"]:
    remote_scenario = os.environ.get("COMPOSER_DEPLOY_REMOTE_SCENARIO")
    if (
        (remote_scenario == "post-push-unavailable" and call == 117)
        or (remote_scenario == "final-cas-unavailable" and call == 122)
    ):
        print("synthetic-credential-sentinel", end="")
        print("synthetic-credential-sentinel", end="", file=sys.stderr)
        raise SystemExit(29)
    remote_head = (
        "f" * 40
        if (
            (remote_scenario == "post-push-mismatch" and call == 117)
            or (remote_scenario == "final-cas-mismatch" and call == 122)
        )
        else connected_head
    )
    output = remote_head + "\t" + command[3] + "\n"
elif command == ["rev-parse", "--show-toplevel"]:
    output = str(project_root) + "\n"
elif command == ["rev-parse", "--absolute-git-dir"]:
    output = os.environ["COMPOSER_DEPLOY_GIT_DIR"] + "\n"
elif command == ["rev-parse", "--path-format=absolute", "--git-common-dir"]:
    output = os.environ["COMPOSER_DEPLOY_COMMON_DIR"] + "\n"
elif command == ["rev-parse", "--show-object-format=storage"]:
    output = "sha1\n"
elif command == ["rev-parse", "--is-inside-work-tree"]:
    output = "true\n"
elif command == ["rev-parse", "-q", "--verify", "MERGE_HEAD"]:
    output = ""
    exit_status = 1
elif command[:3] == ["ls-tree", "-r", "-z"] and command[3] == "--full-tree":
    output = full_tree_listing()
elif command[:3] == ["ls-tree", "-z", "--name-only"]:
    output = b"".join(root.encode() + b"\0" for root in baseline_roots())
elif command[:2] == ["archive", "--format=tar"]:
    output = baseline_archive()
elif command[:2] == ["ls-tree", "-z"] and "--" in command:
    relative = command[command.index("--") + 1]
    if os.environ.get("COMPOSER_DEPLOY_TAINT_READBACK_OID") == "1":
        output = ("100644 blob " + taint_value + "\t" + relative).encode() + b"\0"
    else:
        output = path_listing(relative)
elif command[:2] == ["cat-file", "blob"]:
    output = blob_bytes(command[2])
elif command[:2] == ["rev-list", "--first-parent"]:
    output = connected_head + "\n"
elif command[:3] == ["show", "-s", "--format=%B"]:
    output = deploy_message if command[3] == connected_head else artifact_message
elif command == ["interpret-trailers", "--parse"]:
    output = b"\n".join(
        line
        for line in stdin_bytes.splitlines()
        if line.startswith(artifact_namespace.encode())
        or line.startswith(deploy_namespace.encode())
    ) + b"\n"
elif command[:3] == ["show", "-s", "--format=%P"]:
    if command[3] == connected_head:
        output = first_parent + " " + artifact_commit + "\n"
    elif command[3] == artifact_commit:
        output = ""
    else:
        output = ""
elif command == ["rev-parse", connected_head + "^{tree}"] or command == ["rev-parse", artifact_commit + "^{tree}"]:
    output = tree_id + "\n"
elif command[:4] == ["diff", "--no-renames", "--name-only", "-z"]:
    output = (
        b""
        if os.environ.get("COMPOSER_DEPLOY_NO_CONTENT") == "1"
        and command[4:6] == [connected_head, connected_head]
        else b"layout/theme.liquid\0"
    )
elif command == ["diff", "--name-only", "--diff-filter=U", "-z"]:
    output = b""
elif command[:1] == ["push"]:
    output = "synthetic push accepted\n"
elif command[:3] == ["show", "-s", "--format=%ct"]:
    output = "1700000000\n"

if output is None:
    print("unexpected fake Git invocation", file=sys.stderr)
    raise SystemExit(97)
if isinstance(output, str):
    sys.stdout.write(output)
else:
    sys.stdout.buffer.write(output)
raise SystemExit(exit_status)
''',
        )

    def _write_fake_shopify(self) -> None:
        self._write_executable(
            "shopify",
            r'''import json
import os
from pathlib import Path
import sys
import time

SELECTED_ENV_KEYS = [
    "COMPOSER_DEPLOY_INHERITANCE_SENTINEL",
    "GIT_TERMINAL_PROMPT",
    "GCM_INTERACTIVE",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "GIT_SSH_COMMAND",
    "GIT_MERGE_AUTOEDIT",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "SHOPIFY_CLI_AGENT_INFO",
    "SHOPIFY_CLI_AGENT_IDS",
]

def next_count(name):
    path = Path(os.environ[name])
    count = int(path.read_text(encoding="ascii")) + 1 if path.exists() else 1
    path.write_text(str(count), encoding="ascii")
    return count

call = next_count("COMPOSER_DEPLOY_SHOPIFY_COUNT")
sequence = next_count("COMPOSER_DEPLOY_EVENT_COUNT")
arguments = sys.argv[1:]
theme_check_text = (
    arguments[:2] == ["theme", "check"]
    and "--output" in arguments
    and arguments[arguments.index("--output") + 1] == "text"
)
stdin_bytes = None if theme_check_text else sys.stdin.buffer.read()
stdout_stat = os.fstat(sys.stdout.fileno())
stderr_stat = os.fstat(sys.stderr.fileno())
event = {
    "argv": sys.argv[1:],
    "call": call,
    "combined_output": (stdout_stat.st_dev, stdout_stat.st_ino) == (stderr_stat.st_dev, stderr_stat.st_ino),
    "cwd": os.getcwd(),
    "env": {key: os.environ.get(key) for key in SELECTED_ENV_KEYS},
    "sequence": sequence,
    "stdin": "pty-not-read" if stdin_bytes is None else ("data" if stdin_bytes else "eof"),
    "tool": "shopify",
}
barrier_root = os.environ.get("COMPOSER_DEPLOY_REAP_BARRIER")
if barrier_root:
    event["pid"] = os.getpid()
with Path(os.environ["COMPOSER_DEPLOY_EVENT_LOG"]).open("a", encoding="utf-8") as log:
    log.write(json.dumps(event, sort_keys=True, separators=(",", ":")) + "\n")
if barrier_root:
    barrier = Path(barrier_root)
    release = barrier / f"{sequence}.release"
    release_all = barrier / "release-all"
    while not release.exists() and not release_all.exists():
        time.sleep(0.001)

fail_calls = {
    value.strip()
    for value in os.environ.get("COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS", "").split(",")
    if value.strip()
}
if (
    os.environ.get("COMPOSER_DEPLOY_SHOPIFY_FAIL") == "1"
    or str(call) in fail_calls
):
    print("synthetic-credential-sentinel", end="")
    print("synthetic-credential-sentinel", end="", file=sys.stderr)
    raise SystemExit(23)

if arguments == ["version"]:
    version_call = next_count("COMPOSER_DEPLOY_VERSION_COUNT")
    if (
        os.environ.get("COMPOSER_DEPLOY_THEME_CHECK_SCENARIO") == "identity-mismatch"
        and version_call > 1
    ):
        sys.stdout.write("3.99.1-synthetic-drift\n")
    else:
        sys.stdout.write("3.99.0-synthetic\n")
    raise SystemExit(0)

if arguments == ["theme", "list", "--store", "example.myshopify.com", "--json"]:
    sys.stdout.write(json.dumps([{
        "id": "42",
        "name": "Target Theme",
        "role": os.environ["COMPOSER_DEPLOY_THEME_ROLE"],
        "credential_marker": "synthetic-cli-credential-sentinel",
    }], separators=(",", ":")))
    raise SystemExit(0)

if arguments[:2] == ["theme", "check"]:
    output_kind = arguments[arguments.index("--output") + 1]
    scenario = os.environ.get("COMPOSER_DEPLOY_THEME_CHECK_SCENARIO")
    if output_kind == "text":
        if scenario == "text-parse-failure":
            sys.stdout.write("synthetic Theme Check text without a summary marker\n")
            raise SystemExit(0)
        if scenario == "consistency-severity-failure":
            sys.stdout.write(
                "synthetic Theme Check consistency raw sentinel\n"
                "Theme Check Summary.\n1 file inspected\n"
                "with 1 total offenses found across 1 files.\n"
                "1 errors.\n"
            )
            raise SystemExit(1)
        theme_root = Path(arguments[arguments.index("--path") + 1])
        inspected = sum(1 for path in theme_root.rglob("*") if path.is_file())
        noun = "file" if inspected == 1 else "files"
        if scenario == "inherited-error":
            sys.stdout.write(
                f"Theme Check Summary.\n{inspected} {noun} inspected\n"
                "with 1 total offenses found across 1 files.\n"
                "1 errors.\n"
            )
            raise SystemExit(1)
        sys.stdout.write(
            f"Theme Check Summary.\n{inspected} {noun} inspected\n"
            "with no offenses found.\n"
        )
        raise SystemExit(0)
    if output_kind == "json":
        if os.environ.get("COMPOSER_DEPLOY_THEME_CHECK_SCENARIO") == "json-parse-failure":
            sys.stdout.write("synthetic invalid Theme Check JSON payload")
            raise SystemExit(0)
        if scenario == "inherited-error":
            theme_root = Path(arguments[arguments.index("--path") + 1])
            sys.stdout.write(json.dumps([{
                "path": str(theme_root / "layout" / "theme.liquid"),
                "offenses": [{
                    "check": "SyntheticInheritedError",
                    "severity": "error",
                    "start_row": 1,
                    "start_column": 1,
                    "end_row": 1,
                    "end_column": 2,
                    "message": "synthetic inherited Theme Check error",
                }],
                "errorCount": 1,
                "warningCount": 0,
                "infoCount": 0,
            }], separators=(",", ":")))
            raise SystemExit(1)
        if scenario in {"config-drift", "config-missing"}:
            config = (
                Path(os.environ["COMPOSER_DEPLOY_PROJECT_ROOT"])
                / "config"
                / "theme-check.deploy.yml"
            )
            if scenario == "config-drift":
                config.write_text(
                    "root: .\n# synthetic Theme Check config drift raw sentinel\n",
                    encoding="utf-8",
                )
            else:
                config.write_text(
                    "root: .\n# synthetic Theme Check missing config raw sentinel\n",
                    encoding="utf-8",
                )
                config.unlink()
        sys.stdout.write("[]")
        raise SystemExit(0)
    print("unexpected Theme Check output mode", file=sys.stderr)
    raise SystemExit(98)

if arguments[:2] == ["theme", "pull"]:
    pull_call = next_count("COMPOSER_DEPLOY_PULL_COUNT")
    target_root = Path(arguments[arguments.index("--path") + 1])
    only_paths = [
        arguments[index + 1]
        for index, argument in enumerate(arguments)
        if argument == "--only"
    ]
    mismatch = (
        os.environ.get("COMPOSER_DEPLOY_PULL_SCENARIO") == "eventual"
        and pull_call == 1
    )
    project_root = Path(os.environ["COMPOSER_DEPLOY_PROJECT_ROOT"])
    for relative in only_paths:
        destination = target_root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        source = project_root / "dist" / "alpha-store" / relative
        destination.write_bytes(
            b"synthetic eventual mismatch\n" if mismatch else source.read_bytes()
        )
    print("synthetic-cli-credential-sentinel", end="")
    print("synthetic-cli-credential-sentinel", end="", file=sys.stderr)
    raise SystemExit(0)

print("unexpected Shopify invocation", file=sys.stderr)
raise SystemExit(98)
''',
        )

    def _deploy_invocation(
        self,
        run_id: str,
        *,
        binary: Path | None = None,
        source_class: str = SOURCE_BRANCH,
        dry_run: bool = False,
        configured: bool = True,
        json_output: bool = False,
        target_theme_id: str | None = None,
        extra_arguments: list[str] | None = None,
    ) -> tuple[list[str], dict[str, str]]:
        deploy_branch = f"deploy/{source_class}/store/default"
        arguments = [
            "deploy",
            "--root",
            str(self.root),
            "--store",
            "alpha-store",
            "--source-class",
            source_class,
            "--run-id",
            run_id,
        ]
        if not dry_run:
            arguments.append("--yes")
        if configured:
            arguments.extend(
                [
                    "--target-theme-id",
                    target_theme_id or "42",
                    "--target-connected-branch",
                    deploy_branch,
                    "--connected-root",
                    str(self.connected),
                ]
            )
        elif target_theme_id is not None:
            arguments.extend(["--target-theme-id", target_theme_id])
        if extra_arguments:
            arguments.extend(extra_arguments)
        if dry_run:
            arguments.append("--dry-run")
        if json_output:
            arguments.append("--json")

        environment = self.environment.copy()
        environment["COMPOSER_DEPLOY_SOURCE_BRANCH"] = source_class
        environment["COMPOSER_DEPLOY_DEPLOY_BRANCH"] = deploy_branch
        return [str(binary or composer_binary()), *arguments], environment

    def run_deploy(
        self,
        run_id: str,
        *,
        binary: Path | None = None,
        source_class: str = SOURCE_BRANCH,
        dry_run: bool = False,
        configured: bool = True,
        json_output: bool = False,
        target_theme_id: str | None = None,
        extra_arguments: list[str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        command, environment = self._deploy_invocation(
            run_id,
            binary=binary,
            source_class=source_class,
            dry_run=dry_run,
            configured=configured,
            json_output=json_output,
            target_theme_id=target_theme_id,
            extra_arguments=extra_arguments,
        )
        return subprocess.run(
            command,
            cwd=self.caller_cwd,
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="strict",
            timeout=30,
            check=False,
        )

    def start_deploy(
        self,
        run_id: str,
        *,
        binary: Path | None = None,
        source_class: str = SOURCE_BRANCH,
        dry_run: bool = False,
        configured: bool = True,
        json_output: bool = False,
        target_theme_id: str | None = None,
        extra_arguments: list[str] | None = None,
        reap_barrier: bool = False,
    ) -> subprocess.Popen[str]:
        command, environment = self._deploy_invocation(
            run_id,
            binary=binary,
            source_class=source_class,
            dry_run=dry_run,
            configured=configured,
            json_output=json_output,
            target_theme_id=target_theme_id,
            extra_arguments=extra_arguments,
        )
        if reap_barrier:
            shutil.rmtree(self.reap_barrier, ignore_errors=True)
            self.reap_barrier.mkdir()
            environment["COMPOSER_DEPLOY_REAP_BARRIER"] = str(self.reap_barrier)
        return subprocess.Popen(
            command,
            cwd=self.caller_cwd,
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="strict",
        )

    def release_reap_barrier(self, sequence: int) -> None:
        self.reap_barrier.mkdir(exist_ok=True)
        (self.reap_barrier / f"{sequence}.release").write_text(
            "release\n", encoding="ascii"
        )

    def release_all_reap_barriers(self) -> None:
        if not self.reap_barrier.exists():
            return
        (self.reap_barrier / "release-all").write_text("release\n", encoding="ascii")

    def reset_observations(self) -> None:
        for path in (
            self.event_log,
            self.event_count,
            self.git_count,
            self.shopify_count,
            self.pull_count,
        ):
            path.unlink(missing_ok=True)

    def events(self) -> list[dict[str, Any]]:
        if not self.event_log.exists():
            return []
        return [
            json.loads(line)
            for line in self.event_log.read_text(encoding="utf-8").splitlines()
        ]

    def tool_names(self) -> list[str]:
        return [event["tool"] for event in self.events()]

    def assert_live_delivery_temp_cleanup(self, test_case: Any) -> None:
        events = self.events()
        theme_checks = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        test_case.assertEqual(len(theme_checks), 2)
        theme_roots = {
            Path(event["argv"][event["argv"].index("--path") + 1])
            for event in theme_checks
        }
        config_paths = {
            Path(event["argv"][event["argv"].index("--config") + 1])
            for event in theme_checks
        }
        test_case.assertEqual(len(theme_roots), 1)
        test_case.assertEqual(len(config_paths), 1)
        theme_root = next(iter(theme_roots))
        config_path = next(iter(config_paths))
        snapshot_parent = theme_root.parent
        test_case.assertEqual(config_path.parent, snapshot_parent)
        test_case.assertFalse(theme_root.exists())
        test_case.assertFalse(config_path.exists())
        test_case.assertFalse(snapshot_parent.exists())

        pulls = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "pull"]
        ]
        test_case.assertEqual(len(pulls), 1)
        pull_root = Path(pulls[0]["argv"][pulls[0]["argv"].index("--path") + 1])
        test_case.assertFalse(pull_root.exists())

    def runtime_root(self, run_id: str) -> Path:
        return self.root / ".runtime" / "deploy" / "alpha-store" / run_id

    def report(self, run_id: str) -> dict[str, Any]:
        return json.loads(
            (self.runtime_root(run_id) / "reports" / "deploy.json").read_bytes()
        )

    @staticmethod
    def canonical_json(value: Any) -> str:
        encoded = json.dumps(value, ensure_ascii=False, indent=2)
        return (
            encoded.replace("&", "\\u0026")
            .replace("<", "\\u003c")
            .replace(">", "\\u003e")
            .replace("\u2028", "\\u2028")
            .replace("\u2029", "\\u2029")
            + "\n"
        )

    def assert_process_basics(
        self,
        test_case: Any,
        *,
        expected_git_calls: int,
        expected_shopify_calls: int = 0,
    ) -> None:
        events = self.events()
        test_case.assertEqual(
            [event["sequence"] for event in events],
            list(range(1, len(events) + 1)),
        )
        test_case.assertEqual(
            sum(event["tool"] == "git" for event in events), expected_git_calls
        )
        test_case.assertEqual(
            sum(event["tool"] == "shopify" for event in events),
            expected_shopify_calls,
        )
        for event in events:
            test_case.assertEqual(event["stdin"], "eof")
            test_case.assertEqual(set(event["env"]), set(SELECTED_ENV_KEYS))
            test_case.assertEqual(
                event["env"][INHERITANCE_SENTINEL_KEY], "inherited-parent"
            )
        for event in events:
            if event["tool"] != "shopify":
                continue
            test_case.assertEqual(
                event["env"]["SHOPIFY_CLI_AGENT_INFO"],
                "n:shopify-theme-composer|v:0.1.0|p:none|m:none",
            )
            test_case.assertEqual(
                event["env"]["SHOPIFY_CLI_AGENT_IDS"],
                "s:shopify-theme-composer|r:deploy-execution",
            )

    def assert_initial_invocations(
        self,
        test_case: Any,
        *,
        source_class: str,
        include_shopify: bool,
        connected_git_calls: int,
    ) -> None:
        source_root = str(self.root)
        expected: list[tuple[str, list[str], bool]] = [
            ("git", ["-C", source_root, "rev-parse", "HEAD"], False),
            ("git", ["-C", source_root, "status", "--porcelain"], False),
            (
                "git",
                ["-C", source_root, "symbolic-ref", "--quiet", "HEAD"],
                True,
            ),
            ("git", ["-C", source_root, "branch", "--show-current"], True),
            (
                "git",
                ["-C", source_root, "fetch", "origin", source_class],
                True,
            ),
            ("git", ["-C", source_root, "rev-parse", "HEAD"], True),
            (
                "git",
                ["-C", source_root, "rev-parse", f"origin/{source_class}"],
                True,
            ),
            (
                "git",
                [
                    "-C",
                    source_root,
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                ],
                True,
            ),
            (
                "git",
                [
                    "-C",
                    source_root,
                    "rev-list",
                    "--left-right",
                    "--count",
                    f"HEAD...origin/{source_class}",
                ],
                True,
            ),
        ]
        if include_shopify:
            expected.append(
                (
                    "shopify",
                    [
                        "theme",
                        "list",
                        "--store",
                        "example.myshopify.com",
                        "--json",
                    ],
                    True,
                )
            )
        connected_root = str(self.connected)
        connected = [
            (
                "git",
                ["-C", connected_root, "remote", "get-url", "origin"],
                True,
            ),
            (
                "git",
                [
                    "-C",
                    connected_root,
                    "remote",
                    "get-url",
                    "--push",
                    "--all",
                    "origin",
                ],
                True,
            ),
            (
                "git",
                ["-C", connected_root, "rev-parse", "--abbrev-ref", "HEAD"],
                True,
            ),
            (
                "git",
                [
                    "-C",
                    connected_root,
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored=matching",
                ],
                True,
            ),
            ("git", ["-C", connected_root, "rev-parse", "HEAD"], False),
        ]
        expected.extend(connected[:connected_git_calls])

        events = self.events()
        test_case.assertEqual(
            [
                (event["tool"], event["argv"], event["combined_output"])
                for event in events
            ],
            expected,
        )
        test_case.assertEqual(
            [event["cwd"] for event in events],
            [str(self.caller_cwd)] * len(events),
        )

        parent_env = {
            key: self.environment.get(key)
            for key in SELECTED_ENV_KEYS
        }
        shopify_env = parent_env.copy()
        shopify_env.update(
            {
                "SHOPIFY_CLI_AGENT_INFO": (
                    "n:shopify-theme-composer|v:0.1.0|p:none|m:none"
                ),
                "SHOPIFY_CLI_AGENT_IDS": (
                    "s:shopify-theme-composer|r:deploy-execution"
                ),
            }
        )
        test_case.assertEqual(
            [event["env"] for event in events],
            [shopify_env if event["tool"] == "shopify" else parent_env for event in events],
        )

    def assert_no_remote_mutation_argv(self, test_case: Any) -> None:
        for event in self.events():
            arguments = event["argv"]
            if event["tool"] == "git":
                test_case.assertNotIn("push", arguments)
                test_case.assertNotIn("commit", arguments)
            else:
                for forbidden in ("push", "pull", "publish", "delete", "dev"):
                    test_case.assertNotIn(forbidden, arguments)

    def assert_sentinel_absent(
        self,
        test_case: Any,
        run_id: str,
        completed: subprocess.CompletedProcess[str],
        sentinel: str,
    ) -> None:
        visible = completed.stdout.encode() + completed.stderr.encode()
        runtime = self.runtime_root(run_id)
        if runtime.exists():
            for path in sorted(runtime.rglob("*")):
                if path.is_file() and not path.is_symlink():
                    visible += path.read_bytes()
        test_case.assertEqual(visible.count(sentinel.encode()), 0)
