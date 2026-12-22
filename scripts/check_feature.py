"""Resolve one Spec Kit feature read-only, from the template or module."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def verify(name):
    if not re.fullmatch(r"[0-9]+(?:-[A-Za-z0-9]+)+", name):
        raise ValueError("请提供完整任务目录名，例如 001-homepage")
    feature = ROOT / "specs" / name
    if feature.resolve() != feature or not (feature / "spec.md").is_file():
        raise ValueError("当前工作区缺少该任务或目录指向外部")
    pointer = ROOT / ".specify/feature.json"
    if pointer.is_symlink():
        raise ValueError("拒绝链接任务指针")
    if (ROOT / ".specify").is_symlink():
        raise ValueError("拒绝跨工作区的 Spec Kit 目录")
    if os.environ.get("SPECIFY_INIT_DIR") and Path(os.environ["SPECIFY_INIT_DIR"]).resolve() != ROOT:
        raise ValueError("SPECIFY_INIT_DIR 指向其他工作区")
    for key in ("SPECIFY_FEATURE_DIRECTORY", "SPECIFY_FEATURE"):
        if key in os.environ and os.environ[key] not in (name, "specs/"+name, str(feature)):
            raise ValueError(key + " 与本工作区任务不匹配")
    if pointer.exists():
        declared = json.loads(pointer.read_text())["feature_directory"]
        if ROOT / declared != feature:
            raise ValueError("本地任务指针指向其他需求，请先重新选择")
    for leaf in ("spec.md", "plan.md", "tasks.md", "review.md", "validation.md"):
        if (feature / leaf).is_symlink():
            raise ValueError("拒绝链接任务文件 " + leaf)
    env = dict(os.environ, SPECIFY_FEATURE_NO_PERSIST="1")
    result = subprocess.check_output([ROOT / ".specify/scripts/bash/check-prerequisites.sh",
                                      "--paths-only", "--json"], cwd=ROOT, env=env, text=True)
    info = json.loads(result)
    if Path(info["REPO_ROOT"]) != ROOT or Path(info["FEATURE_DIR"]) != feature:
        raise ValueError("原生 Spec Kit 解析到不同的工作区或任务")
    return feature


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("feature")
    try:
        print(verify(parser.parse_args().feature))
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
