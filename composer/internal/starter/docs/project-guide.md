# {{project}} 的主题开发指南

这是你的独立主题工程，初始主题为 {{starter}}。本地检查和构建只需要已安装的 `shopify-theme-composer`。连接真实 Preview 还需要 Shopify CLI 和店铺权限。源码、定制和店铺数据都保存在本工程，运行时无需访问 Composer 源码。

本文示例默认 `source: theme`。自定义时把命令里的 `theme/` 前缀换成配置的原版目录，保留 Shopify 文件名 `layout/theme.liquid`。

## 第一次使用

在本目录执行：

```sh
shopify-theme-composer check --store {{alias}}
shopify-theme-composer build --store {{alias}}
```

两条命令只检查和构建本地文件，不访问 Shopify。产物位于 `dist/{{alias}}/`。使用 `shopify-theme-composer version` 查看实际工具版本，`shopify-theme-composer help <命令>` 查看参数。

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

主题工程的 Git 历史由你管理。需要 patch anchors 时先按你已有的 Git 工作流提交主题基线。Composer 不初始化 Git，也不读取或修改 `.gitignore`。源码、配置、定制、店铺数据、必要的审阅证据、指南和许可应随工程保留。通常在主题根的 `.gitignore` 中排除 `/.composer/` 和 `/dist/`。可复用的审阅证据可单独放入 `reviews/`，提交前检查是否包含敏感信息。使用 `--from` 时需自行保留原主题的许可与资料。

## 开发、预览和 Editor 回流

在同一个终端执行 `shopify --version`，确认已选好 [Shopify CLI](https://shopify.dev/docs/api/shopify-cli)。尚未登录时先执行 `shopify auth login` 并在浏览器完成认证。Composer 以非交互方式调用 CLI。若出现 `storefront_password`，请在官方 CLI 的交互提示中完成该店的访问验证，别把密码写进工程。

以下 `preview` 是远端 Development 主题名。新项目请选本人独占的名称，在下面的命令中保持一致。已有项目沿用原 context。第一次执行 `dev --execute` 会在没有同名目标时创建开发主题。若首次连接的同名主题与本地内容不同，命令会停止并在 `baseline_review` 中列出差异文件和两份快照的引用。先核对项目归属和远端改动。若从其它工程的产物导入，检查导入前是否在原工程重新构建了最新版本。

```sh
shopify-theme-composer dev --store {{alias}} --context preview --preview remote --backflow apply --execute
```

就绪后打开终端里的 Storefront Preview 和 Theme Editor 链接。保持开发进程运行，修改源码后刷新远端页面，Editor 保存后在终端核对写回路径。Ctrl-C 后等待停止结果，正常结束后使用原命令继续开发。初始化、开发与重启不会发布 Live。

默认 remote 自动分配内部端口。需要本机 renderer 与 HMR 时，可改为 `--preview local --port 9292`；两种选择使用同一套组合、传输和回流能力。多店应分别使用明确的店铺、context 和独立 runtime；实际并发支持范围以当前工具版本的验收记录为准。

在返回的 Theme Editor 中保存本店配置后，运行时会按归属将允许的店铺 JSON 写回 `stores/{{alias}}/`。实时开发的 `--backflow apply` 可写回已有且允许同步的 JSON，包括显式放在店铺层的 locale 和共享新增 JSON。修改共享文件会影响其它使用它的店铺。默认 `--backflow plan` 仅供审阅。停止后使用显式 snapshot 时可审阅共享 settings schema，该入口拒绝 locale。遇到冲突先审阅，再次 `build` 后检查本店及其它店铺的产物。

运行日志显示变化计数、实际修改路径和审阅记录位置。“源码已写入本地 runtime”只表示本地组合完成；远端是否已收到修改，需要在 Preview 中检查或独立回读。回流计划的完整路径与判定保留在审阅文件和最终 JSON 结果中，未变化的文件不会反复刷屏。

希望先审阅再写入时，把 `--backflow apply` 改成 `--backflow plan`，重启也保留这个选择；不传 `--backflow` 时默认为 plan。停止运行后也可显式采集、审阅与应用：

```sh
shopify-theme-composer backfill plan --store {{alias}} --origin snapshot --context preview
shopify-theme-composer backfill show --store {{alias}} --plan <上一步输出的计划摘要>
shopify-theme-composer backfill apply --store {{alias}} --plan <已审阅的计划摘要>
```

回流成功只确认其中 accepted 的路径，conflict 和 rejected 仍需按原因处理。不要用另一店的计划、运行记录或远端 Theme ID 处理当前店铺。

## 增加店铺和保护远端文件

先停止同一工程的开发会话并核对回流状态。运行 `shopify-theme-composer source`，核对列出的每份 JSON 都适合给新店使用。专属版本保存在 `stores/{{alias}}/`，并将 `theme/` 对应文件恢复为共享原版。再次运行 `source`，确认后将输出的 `shared_data_sha256` 填在 `composer.yaml` 的 `theme` 下，与 `key` 对齐。多店工程存在共享 JSON 时必须先完成这一步。以后改动共享 JSON 也需重新确认。

在 `stores` 下增加独立别名与域名。把以下内容追加到初始配置末尾，确保 `second` 与已有的 `{{alias}}` 对齐，并换成自己的域名。

```yaml
    second:
        domain: second.myshopify.com
```

在新店第一次开发前，先预演，再确认要补齐的路径。以下命令只读取共享源码和本店配置、定制。只有第二行会新增店铺文件。

```sh
shopify-theme-composer store init --store second
shopify-theme-composer store init --store second --execute
shopify-theme-composer check --store second
shopify-theme-composer build --store second
```

`store init` 从 `theme/` 补齐本店缺少的 settings data、模板 JSON 和普通 section group。已有定制、适用的 patch、共享新增文件和远端保护文件会保留。不会复制其它店铺的 Editor 数据。执行中断后可重新预演，核对剩余路径再继续。

需要双店开发时，在另一终端使用 `dev --store second --context preview --preview remote --backflow apply --execute`；各店拥有独立的 Development 目标和 `stores/<alias>/` 数据。每个真实域名和写入目标都需要你自己的明确授权。

由远端应用维护的文件，可通过 `remote_owned_patterns` 配置主题相对 glob，例如 `assets/app-*`。匹配文件不会被上传或自动回流。初次 Preview 前先配置需要的规则；已有开发绑定的规则变化需要停止相关运行，再通过 `dev policy plan` / `dev policy apply` 迁移，不能直接抹掉旧运行状态。

## 失败、停止与继续

运行 `status --store {{alias}}` 可查看本店最近的开发记录及本主题未完成的回流。`running` 仅代表历史状态，完整记录见 `status --store {{alias}} --json`。若其它店铺有未完成的回流，请先等它结束，仍挂起时按提示核对原店铺与计划，再执行恢复。

Ctrl-C 后需要等待 writer/watcher 回收及必要的独立回读完成，停止过程有界等待。退出码 130 只表示收到停止信号。终端会提示是否正常停止。若启动时加了 `--json`，正常停止还需最终结果为 `run.status=succeeded` 且 `pending_paths` 为空。若超时、认证失败或有待确认路径，先按诊断查看原运行，再独立观察结果。

```sh
shopify-theme-composer status --store {{alias}}
shopify-theme-composer run show --store {{alias}} --run <运行ID>
shopify-theme-composer run resume --store {{alias}} --run <运行ID>
```

`run resume` 只独立观察原操作的结果，不重发远端写入，也不代替本地事务恢复。原运行终态保留作历史，以此次 resume 的观察结果判断是否仍有 pending。确认后用原来的店铺、context 和 `--backflow apply` 启动新的 `dev`；如果原来使用 plan 模式，则保留 `--backflow plan`。若本地回流事务中断，按照原计划另行执行 `backfill recover --store {{alias}} --plan <计划摘要> --execute`。保留诊断指向的 pending、见证文件及用户新修改，直到恢复结果清楚。

## 工具升级与可选协作规范

升级 Composer 时替换工具可执行文件即可，然后执行 `version`、`check` 和 `build` 核对工程。不要为升级工具重新运行 `init` 或重新导入主题；现有源码、配置和定制继续由当前工程维护。

Composer 不附带 Vite、TypeScript 或 Sass 编译流水线；需要时由项目自行接入。
