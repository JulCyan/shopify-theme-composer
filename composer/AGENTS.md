# 维护 Composer

在完整模板中遵循仓库根 AGENTS.md 和规范索引。维护分支另读项目原则和本次需求。在独立模块中参考 [README](README.md)，无需依赖外层协作文件。中文沟通，提交用 `type(scope): 中文描述`。测试只用合成数据与本地替身，不读凭据，不连接真实店铺。

## 从行为找到实现和测试

正式入口为 [main.go](cmd/shopify-theme-composer/main.go)。先在 [args.go](internal/cli/args.go) 看命令、处理函数、参数与帮助，再沿 [Run](internal/cli/cli.go) 定位输出与退出码。按表中路径选择验证范围。下文的 Go 命令均在模块根目录执行，完整模板中先 `cd composer` 并 `export GOWORK=off`。

| 改动 | 实现入口 | 首个回归入口 |
|---|---|---|
| 选项、帮助或诊断 | [命令表](internal/cli/args.go)、[摘要](internal/cli/summary.go) | [命令与帮助测试](internal/cli/args_test.go) |
| 创建项目、添加店铺 | [init](internal/cli/init.go) → [初始化事务](internal/project/init.go) → [内置资源与初始数据](internal/project/starter.go)，补店见 [store](internal/cli/store.go) | `go test -p 1 ./internal/project ./internal/cli -run TestInit` |
| 选择文件、patch 和构建 | [主题目录](internal/themefs/themefs.go) → [清单](internal/overlaymanifest/manifest.go) → [评估](internal/patchregistry/evaluate.go) → [物化](internal/overlay/materialize.go)，[theme](internal/theme/theme.go) 组装结果 | `go test -p 1 ./internal/themefs ./internal/overlaymanifest ./internal/patchregistry ./internal/overlay ./internal/theme` |
| 开发、编辑与停止 | [会话](internal/dev/run.go) → [原生进程](internal/dev/native.go) → [监听](internal/devworkflow/watch.go) → [运行目录](internal/devworkflow/runtime.go) 与 [Editor 处理](internal/devsync/devsync.go) | `go test -p 1 ./internal/devworkflow ./internal/devsync ./internal/dev` |
| 回流、合并与恢复 | [CLI](internal/cli/backfill.go) → [计划](internal/backfill/plan.go) → [应用](internal/backfill/apply.go) 和 [事务](internal/backfill/transaction.go)。[历史窗口](internal/backfillplan/backfillplan.go) 与 [JSON 三方合并](internal/shopifyjson/reconcile.go) 分别验证 | `go test -p 1 ./internal/backfill ./internal/backfillplan ./internal/shopifyjson` |
| 目标、交付与证据 | [远端分派](internal/cli/remote.go) → [delivery.Service](internal/delivery/model.go) → [质量门禁](internal/delivery/quality.go)、[冻结检查](internal/quality/themecheck_api.go)、[Git 来源](internal/artifactlineage/lineage.go)。[运行记录](internal/runstate/run.go) 与 [Shopify 适配器](internal/shopify/client.go) 负责外部边界 | `go test -p 1 ./internal/delivery ./internal/quality ./internal/shopify ./internal/runstate` |
| 模板与主题接入 | [入口](internal/cli/template.go)、[引用](internal/theme/references.go)、[隔离候选](internal/upgrade/plan.go) | `go test -p 1 ./internal/upgrade ./internal/theme ./internal/cli` |

## 容易混淆的调用路径

从命令表和实际调用点判断改动范围。`go list -deps` 能说明包被导入，不能说明某个函数由 CLI 执行。

- **开发**。[native.go](internal/dev/native.go) 将已绑定的目录交给 `devworkflow.Watch`，设置 `SessionRuntime: true`。修改日常开发会话的目录或归属时，先看 [runtime.go](internal/devworkflow/runtime.go)。上下文、身份和目标选择只由 [dev/scope.go](internal/dev/scope.go) 负责。监听器不分配端口、不写 Shopify 环境配置。
- **交付**。从 [remote.go](internal/cli/remote.go) 进入 `delivery.Service`。[quality.go](internal/delivery/quality.go) 复用 `quality` 的冻结检查和复验。修改用户能观察到的交付行为时，在 `delivery` 或 [e2e](tests/e2e) 验证。
- **回流**。[history.go](internal/backfill/history.go) 用 `backfillplan.Prepare` 计算历史窗口，复验原内容再取得待写文件。CLI 的实际写入和恢复由 [backfill](internal/backfill) 负责。[文件归属](internal/backfill/paths.go) 决定新建和快照候选，既有 Editor 归属由 devsync 复验。修改路径决策要同时检查计划和写入前的重新判定。

新行为先写失败回归，按职责放在现有包，平台差异用构建约束隔离。外部命令传递 context，测试覆盖取消与恢复。串行运行 `go test -p 1 ./...`、`go test -race -p 1 ./...` 和 `go vet ./...`，避免不同套件争用实体锁。保持 `GOWORK=off`。跨项目命令还需在模板根运行用户场景。
