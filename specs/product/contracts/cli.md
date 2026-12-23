# 命令会改动哪些文件，会连接店铺吗？

仓库根目录的 Make 快捷命令会编译并调用本地工具。也可直接[用 Go 编译](../../../README.md#先看两家店的差异)。下表中的命令都在本地运行。直接调用时，在第二列命令前加 `./.composer/bin/shopify-theme-composer`。已导入的独立工程沿用 `"$composer_bin"`，已安装并加入 PATH 时也可用 `shopify-theme-composer`。

| 在示例仓库执行 | 对应的 CLI 命令 | 结果 |
|---|---|---|
| `make demo` | `demo` | 构建示例中的 alpha 和 beta，显示两店首页的文案和顺序 |
| `make source` | `source` | 列出原版中需要确认的共享 JSON 和摘要，配置由你更新 |
| `make explain STORE=alpha FILE=templates/index.json` | `explain --store alpha --file templates/index.json` | 查看实际源文件、被覆盖的原版、受影响店铺和写回权限 |
| `make check STORE=alpha` | `check --store alpha` | 检查组合后的文件和引用，保留原有 `dist/alpha/` |
| `make build STORE=alpha` | `build --store alpha` | 生成并核对 `dist/alpha/` |
| `make theme-check STORE=alpha` | `theme-check --store alpha` | 用本机 Shopify CLI 检查本次构建的文件，检查通过才更新 `dist/alpha/`。扫描数为零或失败时保留原结果 |
| `make dev STORE=alpha` | `dev preflight --store alpha` | 预检本机依赖、配置和写回范围。没有启动预览，也没有验证远端店铺 |

例如，先编译工具，再从当前目录检查指定工程。

```sh
make tool
.composer/bin/shopify-theme-composer check --root . --store alpha
```

- `--root` 指向包含 `composer.yaml` 的目录。切换主题请用它选择另一份配置。Make 不接受 `THEME=`。
- 单店工程通常可以省略 `--store`，多店工程需选择店铺。`store init` 始终要求显式选择。`demo`、`source`、`adopt` 和 `upgrade` 面向整个工程，不接受 `--store`。
- 全局参数可放在命令前后。已有兼容的可执行文件时，`make demo COMPOSER=/绝对路径/shopify-theme-composer` 可以跳过编译。
- 终端给出的后续命令沿用本次调用的程序路径和显式 `--root`，适合在同一目录复制执行。涉及写入时先核对范围和授权。`--json` 仍输出单个对象，`next_action` 为提示文本。

## 创建和更换主题

| 命令 | 什么时候写入 |
|---|---|
| `init --root my-shop` | 立即创建含 Folio 的单店工程，报告 `starter=folio`。加 `--from` 则导入本地主题，报告 `starter=import`。若指定 `--store`，还需提供 `--domain`。已有文件冲突时列出 `proposed_paths` 并保留原件 |
| `store init --store gamma` | 先列出新店缺少的文件。店铺须已声明，跨店共享数据须已确认。加 `--execute` 才补齐本地文件 |
| `adopt --from ../my-theme` | 预演接入现有主题，列出将移除的样例和冲突 |
| `upgrade --base ../original --from ../next` | 比较旧原版、当前工程与新原版，列出升级影响 |

`adopt` 和 `upgrade` 的 `--plan` 只接受当次预演的 `plan.digest`。文件路径或格式错误退出 2，摘要与当前输入不匹配退出 3。只有同时提供 `--execute --plan <摘要> --out <新目录>` 才会生成一套供比较的输入文件。冲突未解决或输入已变化时停止，原工程保持原样。[完整接入步骤](../../../docs/guides/adopt.md)

## 检查定制和保存构建结果

- `patch list`、`patch show`、`patch check` 查看和检查已登记的替换。`patch prepare` 从已提交的原版和修改版生成供[登记和审阅](../../../composer/internal/starter/docs/patches.md)使用的版本信息，不会代替审核人批准。
- `build --store alpha --out snapshots/alpha/before/theme` 新建一份快照。输出只允许写入本店的 `dist/alpha/` 或新的 `snapshots/alpha/<标识>/theme/`，已有快照不会被覆盖。
- `build --review-intent <理由>` 将待审阅的版本放到独立目录。它不能用于交付，也不能与 `--out` 同用。

## 启动真实预览

**`make dev STORE=alpha` 只做预检。`./.composer/bin/shopify-theme-composer dev --store alpha --execute` 会向 Shopify 开发主题同步文件。** 先按[预览指南](../../../docs/guides/preview.md#进入真实开发环境)确认身份、店铺和开发主题。示例域名仅供本地使用。

- `dev preflight`、`dev` 和停止后以 `dev` 或远端 `snapshot` 为来源的 `backfill plan` 沿用同一默认上下文。自定义时给这三步都传原 `--context`，预检仍仅检查本机。应用时按计划中冻结的目标复验。
- 默认 `--preview remote`。`--preview local` 支持 `--port` 和本机热更新，两种模式都需要连接 Shopify。等工具报告就绪后，再打开本次运行给出的店铺预览与 Theme Editor 链接。
- 默认 `--backflow plan` 只列出编辑器保存带来的源码差异。`--backflow apply` 允许将符合规则的改动写回源码。这个选项控制写回方向，预览本身仍会上传。
- `dev policy plan`、`dev policy show`、`dev policy apply` 用于[增加远端文件保护规则](../../../composer/docs/usage.md#给已绑定的开发主题增加保护规则)。规划与应用会核对远端，应用还需要 `--execute`。

## 把编辑器的修改写回源码

`backfill plan` 生成差异清单，`backfill show` 查看已有计划。能否离线使用取决于来源。

| 来源 | 如何取得修改 |
|---|---|
| `--origin snapshot` 同时提供 `--base` 和 `--candidate` | 只读本地的两份快照。必须属于同一主题、同一家店，且快照标识不同 |
| `--origin snapshot` 省略两条路径 | 从已绑定的 Shopify 开发主题读取当前内容 |
| `--origin dev` | 读取已停止开发的目标，重新核对编辑器的修改 |
| `--origin connector` | 核对接收分支、提交和主题。按 Git 合并提交的两个父提交及第一父链，逐个文件追溯来源 |

**`backfill apply --plan <摘要>` 会写入源码，无需再加 `--execute`。** 它会重新核对来源、当前文件和应用后的主题。只写入计划中已接受的改动，冲突和被拒绝的文件仍需处理。中断后用 `backfill recover --plan <摘要> --execute` 核对本地写入进度并恢复。[离线演练和恢复步骤](../../../composer/docs/usage.md#审阅并回流)

## 交付到指定主题

| 命令 | 操作范围 |
|---|---|
| `target inspect`、`readback` | 查询目标或重新读取远端文件，核对实际结果 |
| `target create` | 需要 `--execute`，只创建未发布的主题 |
| `deploy plan`、`deploy show` | 前者可能读取远端并保存计划，后者查看已有计划。旧版计划仅供查阅 |
| `deploy apply` 搭配 `--execute` | `direct` 模式写入指定主题。`connector` 模式准备本地 Git 提交，另加 `--push` 才推送接收分支 |

这些操作都不会自动发布 Live 主题。[交付步骤与结果字段](../../../composer/docs/usage.md#直接交付与-connector)

## 排查失败和接入脚本

`help` 和 `version` 在工程外也能运行。在模板根目录用 `./.composer/bin/shopify-theme-composer help backfill plan` 查询具体参数。本地源码构建的版本可能显示 `(devel)`。

- `doctor` 检查本机工具版本。`available=true` 不代表 [Theme Check](../../../composer/docs/support.md#本地-theme-check) 已通过。`status` 列出运行记录，`run show` 查看一次运行。历史记录中的 `running` 无法证明进程仍在运行。
- `run resume` 重新核实结果，可能读取远端。它不会重发上传。`evidence export` 将已结束的运行记录导出到新目录，不包含登录信息。
- `--json` 让标准输出只返回一个带 `version` 的 JSON 对象。进度和诊断进入标准错误。失败时读取 `code`、`message` 和 `next_action`。

| 退出码 | 含义 |
|---|---|
| `0` | 命令成功。回流时仍要查看逐文件结果 |
| `1` | 其他执行错误 |
| `2` | 命令或参数用法错误 |
| `3` | 冲突，或输入、目标已变化 |
| `4` | 依赖或 Git 检查失败 |
| `5` | 外部工具、认证或网络错误 |
| `130` | 收到停止信号 |

修改命令时，请一并核对[参数定义](../../../composer/internal/cli/args.go)、[退出码](../../../composer/internal/cli/cli.go)、[使用示例](../../../composer/docs/usage.md)和[独立命令测试](../../../composer/tests/e2e)。
