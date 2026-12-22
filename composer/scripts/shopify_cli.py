"""从固定公开源码准备隔离的 CLI 验证候选，不修改全局 CLI 或认证状态。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys

from git_boundary import GIT_ROUTING

REPOSITORY = "https://github.com/Shopify/cli.git"
SOURCE_REVISION = "66b4b8905f4569fb2ec50aea0a4fd42e3d965830"
UPSTREAM_VERSION = "4.9.4"
CANDIDATE_VERSION = "0.0.0-composer-auth.1-source.4.9.4"
PNPM_VERSION = "10.11.1"
REGISTRY = "https://registry.npmjs.org"
PATCH = Path(__file__).resolve().parents[1] / "integrations/shopify-cli/4.9.4-auth.patch"
PATCH_SHA256 = "2ab2f7a4c62b5074acc447f034e66aa5fefc030422ede834dc92a4447511b13a"


def safe_path(path):
    path = Path(path).absolute()
    if ".." in path.parts or any(p.is_symlink() for p in (path, *path.parents)):
        raise ValueError("安装路径不能穿过符号链接或包含 ..")
    return path


def files_below(root):
    safe_path(root)
    for path in sorted(root.rglob("*")):
        mode = path.lstat().st_mode
        if stat.S_ISREG(mode):
            yield path
        elif not stat.S_ISDIR(mode):
            raise ValueError("构建产物包含非普通文件：" + str(path.relative_to(root)))


def write_json(path, value):
    safe_path(path)
    pending = path.with_suffix(".pending")
    with pending.open("x") as output:
        json.dump(value, output, ensure_ascii=False, sort_keys=True, indent=2)
        output.write("\n")
    pending.replace(path)


class Build:
    def __init__(self, prefix, manifest):
        self.prefix = prefix
        self.manifest = manifest
        self.env = {key: value for key, value in os.environ.items()
                    if key.upper() not in GIT_ROUTING
                    and key.upper() != "SHOPIFY_CLI_FORCE_AUTO_UPGRADE"
                    and not key.upper().startswith(("GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_", "SHOPIFY_FLAG_"))}
        self.env.update(GIT_TERMINAL_PROMPT="0", GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1",
                        NX_DAEMON="false", SHOPIFY_CLI_NO_ANALYTICS="1",
                        SHOPIFY_CLI_BUILD_REPO="JulCyan/shopify-theme-composer")
        (prefix / "logs").mkdir()

    def run(self, label, args, cwd, capture=False):
        safe_path(self.prefix)
        number = len(self.manifest["commands"]) + 1
        log = self.prefix / "logs" / f"{number:02d}-{label}.log"
        command = {"step": label, "argv": [str(a) for a in args],
                   "cwd": str(cwd), "log": str(log.relative_to(self.prefix)), "status": "running"}
        self.manifest["commands"].append(command)
        write_json(self.prefix / "manifest.json", self.manifest)
        print(f"准备 CLI：{label}（{log}）", file=sys.stderr, flush=True)
        with log.open("x") as output:
            subprocess.run(command["argv"], cwd=cwd, env=self.env, stdin=subprocess.DEVNULL,
                           stdout=output, stderr=subprocess.STDOUT, text=True, check=True)
        command["status"] = "passed"
        write_json(self.prefix / "manifest.json", self.manifest)
        return log.read_text().strip() if capture else ""


def install_runtime(prefix, source):
    built = source / "packages/cli"
    installed = prefix / "runtime/node_modules/@shopify/cli"
    candidate = json.loads((built / "package.json").read_text())
    official = json.loads((installed / "package.json").read_text())
    if candidate["version"] != CANDIDATE_VERSION or official["version"] != UPSTREAM_VERSION:
        raise ValueError("CLI 元数据版本与固定候选不一致")
    if candidate.get("dependencies") != official.get("dependencies") or candidate.get("bin") != official.get("bin"):
        raise ValueError("候选 CLI 的运行依赖或入口与官方安装不一致")
    outputs = [*files_below(built / "dist"), built / "package.json",
               built / "oclif.manifest.json", built / "bin/run.js"]
    if not (built / "dist/bootstrap.js").is_file():
        raise ValueError("缺少 CLI bundle 入口")
    for path in outputs:
        safe_path(path)
        if not stat.S_ISREG(path.lstat().st_mode):
            raise ValueError("CLI 构建产物不是普通文件")
    safe_path(installed)
    backup = prefix / "official-cli"
    backup.mkdir()
    # 只替换本次新目录内刚安装的官方文件，保留原始字节供核对。
    for name in ["dist", "package.json", "oclif.manifest.json", "bin/run.js"]:
        target = safe_path(installed / name)
        saved = backup / name
        saved.parent.mkdir(parents=True, exist_ok=True)
        target.rename(saved)
    shutil.copytree(built / "dist", installed / "dist")
    for name in ["package.json", "oclif.manifest.json", "bin/run.js"]:
        with (installed / name).open("xb") as output:
            output.write((built / name).read_bytes())
    binary = prefix / "bin/shopify"
    binary.parent.mkdir()
    with binary.open("x") as output:
        output.write("#!/bin/sh\nset -eu\n")
        output.write("unset SHOPIFY_CLI_FORCE_AUTO_UPGRADE\n")
        output.write('root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)\n')
        output.write('exec node "$root/runtime/node_modules/@shopify/cli/bin/run.js" "$@"\n')
    binary.chmod(0o755)
    outputs = [installed / path.relative_to(built) for path in outputs] + [binary, prefix / "runtime/package-lock.json"]
    return {str(path.relative_to(prefix)): hashlib.sha256(path.read_bytes()).hexdigest() for path in outputs}


def prepare(destination):
    prefix = safe_path(destination)
    if prefix.exists():
        raise FileExistsError("目录已存在；请选择新目录，原有内容不会覆盖：" + str(prefix))
    patch_bytes = PATCH.read_bytes()
    if hashlib.sha256(patch_bytes).hexdigest() != PATCH_SHA256:
        raise ValueError("补丁摘要与已核定候选不一致；停止准备")
    tools = {name: shutil.which(name) for name in ["node", "npm", "git"]}
    if not all(tools.values()):
        raise ValueError("需要已安装的 Node.js、npm 和 Git；本入口不安装系统工具")
    node, npm, git = [Path(tools[name]).absolute() for name in ["node", "npm", "git"]]
    prefix.parent.mkdir(parents=True, exist_ok=True)
    safe_path(prefix)
    prefix.mkdir()
    manifest = {"schema_version": 1, "status": "building", "source_repository": REPOSITORY,
                "source_revision": SOURCE_REVISION, "upstream_version": UPSTREAM_VERSION,
                "candidate_version": CANDIDATE_VERSION, "patch_sha256": PATCH_SHA256,
                "node_version": None, "pnpm_version": None, "commands": [], "files": {}}
    build = Build(prefix, manifest)
    try:
        build.env["PATH"] = str(node.parent) + os.pathsep + build.env.get("PATH", "")
        manifest["node_version"] = build.run("node-version", [node, "--version"], prefix, capture=True)
        match = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", manifest["node_version"])
        if not match or tuple(map(int, match.groups())) < (22, 12, 0):
            raise ValueError("官方 4.9.4 构建要求 Node.js >= 22.12.0")
        manifest["npm_version"] = build.run("npm-version", [npm, "--version"], prefix, capture=True)
        (prefix / "applied.patch").write_bytes(patch_bytes)
        source = prefix / "source"
        build.run("clone", [git, "clone", "--depth=1", "--no-checkout", "--single-branch",
                            "--branch", UPSTREAM_VERSION, REPOSITORY, source], prefix)
        build.run("checkout", [git, "checkout", "--detach", SOURCE_REVISION], source)
        revision = build.run("source-revision", [git, "rev-parse", "HEAD"], source, capture=True)
        if revision != SOURCE_REVISION:
            raise ValueError("公开源码提交与固定基线不一致")
        if build.run("source-clean", [git, "status", "--porcelain"], source, capture=True):
            raise ValueError("应用补丁前源码工作区不是干净状态")
        build.run("patch-check", [git, "apply", "--check", prefix / "applied.patch"], source)
        build.run("patch-apply", [git, "apply", prefix / "applied.patch"], source)
        package = json.loads((source / "packages/cli/package.json").read_text())
        if package.get("version") != CANDIDATE_VERSION:
            raise ValueError("补丁未生成指定候选版本")
        npm_install = [npm, "install", "--global=false", "--registry=" + REGISTRY,
                       "--cache", prefix / "cache/npm", "--no-audit", "--no-fund"]
        build.run("install-pnpm", [*npm_install, "--prefix", prefix / "tooling", "pnpm@" + PNPM_VERSION], prefix)
        pnpm = [node, prefix / "tooling/node_modules/pnpm/bin/pnpm.cjs"]
        build.env["PATH"] = str(prefix / "tooling/node_modules/.bin") + os.pathsep + build.env["PATH"]
        manifest["pnpm_version"] = build.run("pnpm-version", [*pnpm, "--version"], prefix, capture=True)
        if manifest["pnpm_version"] != PNPM_VERSION:
            raise ValueError("pnpm 版本与固定工具链不一致")
        build.run("install-source", [*pnpm, "install", "--frozen-lockfile", "--registry=" + REGISTRY,
                                     "--store-dir", prefix / "cache/pnpm"], source)
        typescript = re.findall(r"^diff --git a/\S+ b/(\S+\.ts)$", patch_bytes.decode(), re.MULTILINE)
        if typescript:
            build.run("auth-lint", [*pnpm, "exec", "eslint", *typescript, "--max-warnings=0"], source)
        auth_tests = ["src/private/node/session.test.ts", "src/private/node/session/store.test.ts",
                      "src/private/node/session/store.lock.test.ts", "src/private/node/session/store.process.test.ts",
                      "src/public/node/session-prompt.test.ts"]
        build.run("auth-tests", [*pnpm, "exec", "vitest", "run", *auth_tests, "--maxWorkers=1"], source / "packages/cli-kit")
        build.run("theme-tests", [*pnpm, "exec", "vitest", "run", "src/cli/utilities/theme-environment",
                                  "--maxWorkers=1"], source / "packages/theme")
        nx = [*pnpm, "exec", "nx"]
        options = ["--parallel=1", "--output-style=stream", "--skip-nx-cache"]
        build.run("type-check", [*nx, "run-many", "--target=type-check", "--projects=cli-kit,theme", *options], source)
        build.run("build", [*nx, "run", "cli:build", *options], source)
        build.run("bundle", [*nx, "run", "cli:bundle", *options], source)
        build.run("oclif-manifest", [*pnpm, "exec", "oclif", "manifest"], source / "packages/cli")
        build.run("install-runtime", [*npm_install, "--prefix", prefix / "runtime",
                                      "@shopify/cli@" + UPSTREAM_VERSION], prefix)
        manifest["files"] = install_runtime(prefix, source)
        version = build.run("runtime-version", [prefix / "bin/shopify", "--version"], prefix, capture=True)
        if CANDIDATE_VERSION not in version:
            raise ValueError("独立 runtime 未报告指定候选版本")
        manifest["status"] = "ready"
        write_json(prefix / "manifest.json", manifest)
    except BaseException as error:
        manifest["status"] = "failed"
        manifest["failure_type"] = type(error).__name__
        write_json(prefix / "manifest.json", manifest)
        print("准备未完成；日志和现场保留于：" + str(prefix) + "。重新准备时请选择新目录。", file=sys.stderr)
        raise
    print(prefix / "bin/shopify")
    return prefix


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prefix", default=".composer/toolchains/shopify-cli-auth1", help="必须尚不存在的安装目录")
    args = parser.parse_args()
    try:
        prepare(args.prefix)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print("无法准备 CLI：" + str(error), file=sys.stderr)
        sys.exit(1)
    except KeyboardInterrupt:
        sys.exit(130)
