# 维护与双向同步

`main` 面向直接使用和外部贡献。`maintainer` 包含相同的产品和引擎，另带维护工具、受审的需求记录和同步测试。两条分支及其历史均对外可读。只使用可以公开的样例和记录。分支过滤无法隐藏 Git 历史。

先读[项目原则](../.specify/memory/constitution.md)、[领域规范](standards/index.md)和当前任务的 spec、plan、tasks。每项需求只在自己的目录记录。使用原生脚本选择任务，运行 `python3 -B scripts/check_feature.py <编号-简名>` 核对路径。不要手改受管技能、脚本或清单。Spec Kit 1.4.7 的[许可](../licenses/spec-kit/LICENSE)和[可选预设](../integrations/spec-kit/README.md)留在此分支。可运行 `make preset-test` 单独验证预设。

## 从规格到回归

维护分支保留原生 Spec Kit 和 Codex skills。用 `$speckit-specify` 建需求，按需 `$speckit-clarify`，依次走 `$speckit-plan`、`$speckit-tasks`、`$speckit-analyze`、`$speckit-implement` 和 `$speckit-converge`。每项需求的 spec、plan、tasks、review、validation 只放在同一 `specs/<编号>-<简名>/` 中。更新稳定约定时同步[产品规格](../specs/product/spec.md)。

无 AI 时从根目录执行原生脚本。先检查自己处于正确的工作区。脚本会创建本地任务目录，Git 工程需先核对分支状态。

```sh
kit=.specify/scripts/bash
"$kit/create-new-feature.sh" --json --short-name pickup-note "增加取货提示"
```

用输出的实际任务名替换下方 `001-pickup-note`。填写 spec 中的用户结果、拒绝路径和验收步骤，再做计划。新副本没有活动指针时，可以在当前 shell 中显式指定 `SPECIFY_FEATURE_DIRECTORY="$PWD/specs/001-pickup-note"` 并导出。旧指针有误时，先检查环境变量和本工作区 `.specify/feature.json`，确认本工作区存在目标 spec 后，从根目录运行 `SPECIFY_FEATURE_DIRECTORY="$PWD/specs/001-pickup-note" .specify/scripts/bash/check-prerequisites.sh --json --paths-only`，由原生脚本重新选择任务。不能沿用另一个工作区的绝对路径。

```sh
python3 -B scripts/check_feature.py 001-pickup-note
"$kit/setup-plan.sh" --json
# 完成 plan.md 的 Standards References、依赖、失败场景和验证方法
"$kit/setup-tasks.sh" --json
# 按返回的 TASKS_TEMPLATE_CONTENT 编写同一目录的 tasks.md
"$kit/check-prerequisites.sh" --json --require-spec --require-tasks --include-tasks
```

先对照需求、计划和任务，消除遗漏与冲突，再写失败回归。执行者逐项更新任务，独立复核人检查影响面和未验证项，由指定写入者合并记录。不要改原生脚本、技能或集成清单，必要的仓库级模板调整放在 `.specify/templates/overrides/`。

## 两个工作区

仓库根目录保留在 `main`。如果本地已有 `maintainer` 分支并且尚未检出，运行以下命令。在新克隆里若只有远端跟踪分支，先用 `git branch --track maintainer origin/maintainer` 创建本地引用。复用已有工作区时可用 `git worktree list` 定位。

```sh
git worktree add .codex/worktrees/maintainer maintainer
cd .codex/worktrees/maintainer
python3 -B scripts/sync.py
```

## 先接收主线贡献

使用独立的维护工作区，先确认本地引用对应要维护的版本。默认比较本地 `main` 与 `maintainer`，可显式用 `--main`、`--maintainer` 选择已取得的分支或完整提交。检查和生成补丁均不联网，不修改分支、索引或工作区文件。

```sh
git status -sb
git log --oneline maintainer..main
python3 -B scripts/sync.py
```

退出码 0 表示两侧产品文件和执行权限一致，1 表示有待审阅的产品差异，2 表示无法安全比较。即使产品文件相同，下一轮开发前仍应接收新的主线提交，确保包含其历史。

若主线已有新贡献，先审核它的提交和差异。在获准的维护工作区，确认当前分支为 `maintainer` 且无本地改动后，执行 `git merge --no-ff main`。冲突时保留双方意图，逐项核对并解决，完成合并后再验证。若从远端跟踪分支起步，统一使用同一个已核对的主线引用。禁止直接把维护分支合入主线，维护提交和工作记录会随历史进入主线。

## 准备主线候选

维护改动完成后，先审查并提交，再从维护工作区运行以下命令。在已忽略的工作区目录下创建新的临时目录存放补丁。每轮换用未占用的任务名。先确认输出的 main 和 maintainer 提交与预期一致。若没有差异，不会生成文件，直接结束。

```sh
make verify
patch_dir="$(mktemp -d "$(dirname "$(pwd -P)")/sync.XXXXXXXX")"
patch_file="$patch_dir/product.patch"
python3 -B scripts/sync.py --patch "$patch_file"
```

确认命令成功，且本次有变更时再继续。沿用刚才的 shell 变量。

```sh
git apply --stat "$patch_file"
git worktree add -b codex/product-sync .codex/worktrees/product-sync main
candidate=.codex/worktrees/product-sync
git -C "$candidate" apply --check --index "$patch_file"
git -C "$candidate" apply --index "$patch_file"
git -C "$candidate" diff --cached --check
git -C "$candidate" diff --cached
```

审阅暂存差异。若主线或维护分支有新提交，先重新比较，勿把旧补丁套在新基线上。核对产品契约、两级 AGENTS、示例和许可证，确认无维护记录。候选通过验证后，在获准的任务工作区提交。

```sh
make -C "$candidate" verify
git -C "$candidate" commit -m 'chore(sync): 同步已审阅的产品变更'
python3 -B scripts/sync.py --main codex/product-sync
```

最后一条必须显示完全一致。只在审阅确认后将候选整合进主线。之后从主线准备分发并将该提交接回维护分支。若同时有人向主线贡献，返回接收步骤。推送、打标签和发布均是另行授权的动作。

## 维护边界

- 两侧使用同一份 `composer/`、模板、文档与产品契约。原生 Spec Kit、预设、维护说明、同步工具、维护测试和 feature 资料仅随维护分支保留。使用 [public_source.py](../scripts/public_source.py) 的 `source_path` 统一选择公开产品，新增维护文件先补排除测试。
- 模板只分发已审阅的 Folio 和示例店。若有意变更样例，逐文件审阅内容和权限，核对 `python3 -B scripts/starter.py` 后再更新固定摘要。比较时旧版主线按历史和路径规则检查，待同步的产品按当前的固定摘要检查。在候选上重新执行公开导出，校验其自身的摘要。禁止以业务工程生成上游样例或快照。
- 生成差异只从两侧已提交的 Git 对象取数。发布之前按[贡献指南](../CONTRIBUTING.md)对主线候选重新导出、验证和打包，逐个检查所有公开引用。同步检查会拒绝曾经包含维护专用文件的主线历史，即使最新目录已经删去这些文件。主线源码归档不包含维护专属资料。
