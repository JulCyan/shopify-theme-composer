# {{project}} 的主题开发指南

这是你的独立主题工程，初始主题为 {{starter}}。本地检查和构建可继续使用创建工程时的可执行文件，无需全局安装。连接真实 Preview 还需要 Shopify CLI 和店铺权限。源码、定制和店铺数据都保存在本工程，运行时无需访问 Composer 源码。

本文示例默认 `source: theme`。自定义时把命令里的 `theme/` 前缀换成配置的原版目录，保留 Shopify 文件名 `layout/theme.liquid`。

## 第一次使用

接着模板 README 操作时，在同一终端沿用 `composer_bin`。另开终端时，把它设为本机可执行文件的绝对路径，例如先在模板根目录执行 `composer_bin="$PWD/.composer/bin/shopify-theme-composer"`，再回到本工程。若已单独安装并加入 PATH，可设 `composer_bin=shopify-theme-composer`。以下命令均在本工程根目录执行。

```sh
"$composer_bin" check --store {{alias}}
"$composer_bin" build --store {{alias}}
```

两条命令只检查和构建本地文件，不访问 Shopify。产物位于 `dist/{{alias}}/`。使用 `"$composer_bin" version` 查看实际工具版本，`"$composer_bin" help <命令>` 查看参数。

连接 Preview 前，把 `composer.yaml` 中的 `domain` 改为你获准使用的实际 `myshopify.com` 域名。默认的 `example.myshopify.com` 只是本地占位值。单店时可以省略 `--store`，多店时需明确选择。

## 在哪里修改

| 路径 | 内容 |
|---|---|
| `theme/` | 共享主题源码及 vendor 基线 |
| `overlays/` | 公共新增文件、受治理的替换和选择范围 |
| `stores/{{alias}}/` | 此店的主题 JSON，例如 Editor 保存的配置、模板和 section group |
| `composer.yaml` | 主题标识、店铺关联与 `remote_owned_patterns` |
| `dist/{{alias}}/` | 可重新生成的主题产物 |
| `.composer/` | 本机运行、审阅与恢复记录 |

初始化时，`theme/` 保留完整主题内容，JSON 会按导入规则规范化；允许自动回流的店铺 JSON 已另存到 `stores/{{alias}}/`，使第一次 Editor 保存就有明确的店铺 owner。每店独立保存 settings data、模板 JSON 和普通 section group；共享 settings schema、locale 与需审阅的 context section group 不被复制进店铺层。

同路径已有店铺 JSON 时，构建采用 `stores/{{alias}}/` 的内容。修改本店公告、模板或设置，应编辑该店对应 JSON 或使用 Theme Editor；只改 `theme/` 同名 JSON 不会替换现有店铺数据。共享源码在 `theme/` 维护，构建后分别检查目标店铺和其它店铺，确认修改范围。

新增且不与源码重名的公共文件可以放在 `overlays/assets/`。替换既有主题文件或维护 direct-src patch 时，按 [本工程的 Patch 指南](patches.md) 保存 vendor 基线、变更范围及审阅证据，再运行 `patch check`。构建产物不作为日常编辑入口。

主题工程的 Git 历史由你管理。需要 patch anchors 时先按你已有的 Git 工作流提交主题基线。Composer 不初始化 Git，也不读取或修改 `.gitignore`。源码、配置、定制、店铺数据、必要的审阅证据、指南和许可应随工程保留。通常在主题根的 `.gitignore` 中排除 `/.composer/`、`/dist/` 和 `/snapshots/`。可复用的审阅证据可单独放入 `reviews/`，提交前检查是否包含敏感信息。使用 `--from` 时需自行保留原主题的许可与资料。

## 开发、预览和 Editor 回流

配置真实域名后，在本工程根目录重新预检。它只检查本地配置和工具，不访问店铺。

```sh
"$composer_bin" dev preflight --store {{alias}}
```

核对店铺和输出的 `context`。默认上下文以 `composer-` 开头，绑定工作区和店铺。原地开发、重启和停止后采集沿用同一上下文。若已有自定义绑定，把原值赋给变量 `context`，在预检、启动和采集时都追加 `--context "$context"`。切换工作区、身份或店铺后要重新核对目标。

连接前用 `shopify --version` 核对 [Shopify CLI](https://shopify.dev/docs/api/shopify-cli)，确认获准的身份和店铺。尚未登录时先执行 `shopify auth login` 并在浏览器完成认证。若出现 `storefront_password`，请在官方 CLI 的交互提示中完成该店的访问验证，别把密码写进工程。

**下一条命令会向远端 Development 主题同步文件。** 首次连接时，只有核实没有匹配目标且获准创建才可继续。若已有绑定却找不到目标，或出现 `baseline_review`，先核对工作区、上下文和原运行记录，按提示比较两份快照。保留远端和本地修改，避免重复上传。

```sh
"$composer_bin" dev --store {{alias}} --execute
```

就绪后打开本次输出的 Storefront Preview 和 Theme Editor。保持进程运行，修改源码后刷新预览。默认 `--preview remote` 自动分配内部端口。需要本机渲染与热更新时，追加 `--preview local --port 9292`，仍会同步远端。两种模式都不会发布 Live。

Editor 保存后，默认 `--backflow plan` 只列出差异供审阅。**仅在明确允许自动写回源码时**，才在启动命令追加 `--backflow apply`。自动写回可处理已有且允许的店铺 JSON、店铺 locale 和共享新增 JSON。修改共享文件会影响其它使用它的店铺。停止后采集快照可另行审阅共享 settings schema，快照入口拒绝 locale。

运行日志显示变化计数、实际修改路径和审阅记录位置。“源码已写入本地 runtime”只表示本地组合完成；远端是否已收到修改，需要在 Preview 中检查或独立回读。回流计划的完整路径与判定保留在审阅文件和最终 JSON 结果中，未变化的文件不会反复刷屏。

按 Ctrl-C 并等待停止结果。第一行会从已绑定的开发主题读取快照。将输出的 `plan` 摘要赋给同名变量，再用第二行核对目标、路径与冲突。**最后一行会写入源码**，确认后再执行。

```sh
"$composer_bin" backfill plan --store {{alias}} --origin snapshot
"$composer_bin" backfill show --store {{alias}} --plan "$plan"
"$composer_bin" backfill apply --store {{alias}} --plan "$plan"
```

回流成功只确认其中 accepted 的路径，conflict 和 rejected 仍需按原因处理。不要用另一店的计划、运行记录或远端 Theme ID 处理当前店铺。

## 增加店铺和保护远端文件

先停止同一工程的开发会话并核对回流状态。运行 `"$composer_bin" source`，核对列出的每份 JSON 都适合给新店使用。专属版本保存在 `stores/{{alias}}/`，并将 `theme/` 对应文件恢复为共享原版。再次运行 `source`，确认后将输出的 `shared_data_sha256` 填在 `composer.yaml` 的 `theme` 下，与 `key` 对齐。多店工程存在共享 JSON 时必须先完成这一步。以后改动共享 JSON 也需重新确认。

在 `stores` 下增加独立别名与域名。把以下内容追加到初始配置末尾，确保 `second` 与已有的 `{{alias}}` 对齐。若已使用该别名，请为新店选择另一个别名并同步替换下文命令。示例域名只供离线演练，连接前换成获准的实际域名。

```yaml
    second:
        domain: example.myshopify.com
```

在新店第一次开发前，先预演，再确认要补齐的路径。以下命令只读取共享源码和本店配置、定制。只有第二行会新增店铺文件。

```sh
"$composer_bin" store init --store second
"$composer_bin" store init --store second --execute
"$composer_bin" check --store second
"$composer_bin" build --store second
```

`store init` 从 `theme/` 补齐本店缺少的 settings data、模板 JSON 和普通 section group。已有定制、适用的 patch、共享新增文件和远端保护文件会保留。不会复制其它店铺的 Editor 数据。执行中断后可重新预演，核对剩余路径再继续。

开发第二家店时，先配置并核对真实域名，单独执行 `"$composer_bin" dev preflight --store second`。明确授权后才执行 `"$composer_bin" dev --store second --execute`。保留该店自己的上下文和运行目录。

由远端应用维护的文件，可通过 `remote_owned_patterns` 配置主题相对 glob，例如 `assets/app-*`。匹配文件不会被上传或自动回流。初次 Preview 前先配置需要的规则；已有开发绑定的规则变化需要停止相关运行，再通过 `dev policy plan` / `dev policy apply` 迁移，不能直接抹掉旧运行状态。

## 失败、停止与继续

运行 `status --store {{alias}}` 可查看本店最近的开发记录及本主题未完成的回流。`running` 仅代表历史状态，完整记录见 `status --store {{alias}} --json`。若其它店铺有未完成的回流，请先等它结束，仍挂起时按提示核对原店铺与计划，再执行恢复。

Ctrl-C 后需要等待 writer/watcher 回收及必要的独立回读完成，停止过程有界等待。退出码 130 只表示收到停止信号。终端会提示是否正常停止。若启动时加了 `--json`，正常停止还需最终结果为 `run.status=succeeded` 且 `pending_paths` 为空。若超时、认证失败或有待确认路径，先按诊断查看原运行，再独立观察结果。将第一行输出中要核对的运行 ID 赋给变量 `run_id`。

```sh
"$composer_bin" status --store {{alias}}
"$composer_bin" run show --store {{alias}} --run "$run_id"
"$composer_bin" run resume --store {{alias}} --run "$run_id"
```

`run resume` 只独立观察原操作的结果，不重发远端写入，也不代替本地事务恢复。原运行终态保留作历史，以此次 resume 的观察结果判断是否仍有 pending。确认后按原启动命令重启，保留原工作区、店铺、身份、上下文、预览和回流模式。默认仍只预演。若本地回流事务中断，按照原计划另行执行 `backfill recover --store {{alias}} --plan <计划摘要> --execute`。保留诊断指向的 pending、见证文件及用户新修改，直到恢复结果清楚。

## 工具升级与可选协作规范

升级 Composer 时替换工具可执行文件即可，然后执行 `version`、`check` 和 `build` 核对工程。不要为升级工具重新运行 `init` 或重新导入主题；现有源码、配置和定制继续由当前工程维护。

Composer 不附带 Vite、TypeScript 或 Sass 编译流水线；需要时由项目自行接入。
