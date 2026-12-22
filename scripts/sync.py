"""Review the public projection of a maintenance commit. Never change refs or a checkout."""
import argparse
from pathlib import Path
import subprocess
import sys

from public_source import checked_source, git, scan, source_path, tree_entries


def compare(main, maintainer, patch=None):
    if git("status", "--porcelain", "--untracked-files=normal"):
        raise ValueError("工作区有未提交的文件，请先审阅并保存改动")
    tip, selected = checked_source(maintainer)
    # Compare the previous version without imposing the new starter hashes
    # on it. Only the reviewed maintenance tree supplies the product to export.
    base = git("rev-parse", "--verify", "--end-of-options", main + "^{commit}").decode().strip()
    scan(base)
    public = tree_entries(base)
    before = {name: (mode, oid) for name, mode, oid in public}
    after = {name: (mode, oid) for name, mode, oid in selected}
    # Even a later deletion leaves the maintenance commit reachable. Include
    # merge parents and both paths of a rename in this history check.
    names = git("log", "-m", "--full-history", "--no-renames", "--format=",
                "--name-only", "-z", base).decode().split("\0")
    extra = {name for name in names if name and not source_path(name)}
    if extra:
        raise ValueError("主线历史含维护文件，请先审查 " + ", ".join(sorted(extra)))
    print(f"main {base}\nmaintainer {tip}")
    changed = sorted(name for name in before.keys() | after.keys() if before.get(name) != after.get(name))
    if not changed:
        print(f"公开文件一致，共 {len(after)} 个，未生成补丁")
        return 0
    for name in changed:
        action = "A" if name not in before else "D" if name not in after else "M"
        print(action, name)
    # A contribution on main must be reconciled on the maintenance side first.
    # A flat diff in the opposite direction would silently undo that contribution.
    if git("merge-base", base, tip).decode().strip() != base:
        raise ValueError("维护提交尚未接收当前主线，请先同步 main 并处理冲突")
    if patch is None:
        return 1
    out = Path(patch).absolute()
    if ".." in out.parts or any(p.is_symlink() for p in (out, *out.parents)):
        raise ValueError("补丁路径不能包含链接或父级跳转")
    if out.exists():
        raise FileExistsError(out)
    data = git("--literal-pathspecs", "diff", "--binary", "--full-index", "--no-renames",
               "--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/",
               base, tip, "--", *changed)
    if not data:
        raise ValueError("未能生成完整差异")
    with out.open("xb") as f:
        f.write(data)
    print(f"生成 {out}，请在 {base} 的独立工作区审阅并验证")
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--main", default="refs/heads/main", help="主线或待审阅的候选提交")
    parser.add_argument("--maintainer", default="refs/heads/maintainer", help="已提交的维护分支版本")
    parser.add_argument("--patch", type=Path, help="将可公开的变更写入新补丁文件")
    args = parser.parse_args()
    try:
        sys.exit(compare(args.main, args.maintainer, args.patch))
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))
