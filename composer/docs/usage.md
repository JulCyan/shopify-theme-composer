# 使用 Shopify Theme Composer

## 项目和店铺

模板项目无需初始化，直接从仓库根运行 `make demo`。独立使用时按 [README](../README.md) 安装工具。初始化在父目录进行，创建后进入主题工程根目录执行后续命令。也可在任意位置传 `--root <目录>`。命令前后均接受全局参数。店铺操作默认选择唯一别名，多店必须传 `--store`。`store init` 总要明确传别名。面向全工程的 `source`、`demo`、`adopt`、`upgrade` 不接受 `--store`。帮助和版本可在项目外查询。

```sh
shopify-theme-composer init --root my-storefront
cd my-storefront
shopify-theme-composer help backfill plan
shopify-theme-composer version
```

导入已有主题时，将第一条命令换成 `shopify-theme-composer init --root my-storefront --from /path/to/theme`，并自行保留原许可和素材说明。请传直接包含 `layout/theme.liquid` 与 `config/settings_schema.json` 的目录。后者的数组中必须恰有一个 `name` 为 `theme_info` 的条目，且 `theme_name`、`theme_author`、`theme_version` 都是非空字符串。导入会在临时副本中核对主题身份和引用，失败后可更正路径并在原目标重试。JSON 文件请使用小写 `.json` 扩展名。省略 `--from` 会从可执行文件中创建原创示例 Folio，无需联网、Shopify 登录或 Composer 源码目录。默认项目标识取目录名，店铺为 `alpha` / `example.myshopify.com` 占位值。指定 `--store` 时必须同时提供有效 `--domain`，避免新别名被静默绑定到占位目标。

工程会包含 `COMPOSER.md` 与 `COMPOSER-PATCHES.md`；默认 Folio 还保留 `FOLIO-LICENSE.txt`。初始 `theme/` 保留完整主题，允许回流的店铺 JSON 另外复制到各店 `stores/<alias>/`，从第一次 Preview 起就有明确的可写 owner；settings schema、locale、需要审阅的 section context 及匹配远端归属规则的文件不进入初始店铺层。init 会在已有 composer.yaml、输入目录或将生成的说明/许可前停止；不读取或改变 `.gitignore`，保留已有 README。若已有平坦主题，在另一个目录执行 init 并通过 `--from` 导入它。增加第二家店前，先运行 `shopify-theme-composer source`。逐项核对 `files`，把专属版本保留在原店 `stores/<alias>/`，将 `theme/` 中的对应文件恢复为可共享版本。再次检查并将报告的 `shared_data_sha256` 填在 `theme` 下，与 `key` 同级。下面的双店配置需替换摘要和目标后使用。

```yaml
version: 2
project: demo
theme:
  key: storefront
  root: .
  shared_data_sha256: "<经核对的摘要>"
source: theme
remote_owned_patterns:
  - assets/app-*
stores:
  alpha:
    domain: alpha.myshopify.com
    theme_id: "101"
    connector:
      remote: origin
      branch: theme-output
      theme_id: "101"
  beta:
    domain: beta.myshopify.com
```

域名和 ID 都是占位值，真实操作需替换成获准的确切目标。默认的 `example.myshopify.com` 仅供本地使用，Composer 会拒绝用它连接店铺。配置其他有效域名后仍可离线构建。可选 `auth_alias` 指定已有 Shopify CLI 登录别名。CLI 展示选定声明，`actor_verified=false` 表示尚未独立核验操作者。Connector 的仓库和分支关联由操作者在 Shopify 设置，并写入本地声明。

`source` 字段选择 `theme.root` 下的单个原版目录。下文用默认的 `theme/`，可替换为自己的目录。旧项目的 `src/` 和补丁路径见[迁移说明](migration-v2.md#已有-v2-工程的原版目录)。

主题依次组合共享 `theme/`、受 manifest 选择的 `overlays/` 和 `stores/<alias>/` 店铺 JSON。同路径已有店铺 JSON 时，构建采用该店数据；修改本店公告、模板或设置，应编辑 `stores/<alias>/` 对应文件或使用 Theme Editor，只改 `theme/` 同名 JSON 不会替换现有店铺数据。共享源码在 `theme/` 维护，公共新增文件放在 `overlays/`；替换与 direct-src 修改需登记不可变 anchors 和审核证据，见 [Patch 治理](../internal/starter/docs/patches.md)。公共定制通过 manifest 和 patch scope 指定店铺范围，不会把某店数据目录借给另一店。有多店声明和共享 JSON 时，缺少摘要或摘要失效会阻止组合和补店。独立单店可直接开始。原版 JSON 变化后需重新核实已填的摘要。

新增 beta 前先停止该工程的开发会话，确认没有待处理的回流。按上例添加配置后，第一行只预演，核对路径再运行第二行。它从 `theme/` 补齐可回流的店铺数据，跳过已有文件、适用 patch、共享新增文件及远端保护路径。中断后可重复预演和补缺。只针对已在配置声明的别名，不写配置，也不复制其它店铺的 Editor 保存内容。

```sh
shopify-theme-composer store init --store beta
shopify-theme-composer store init --store beta --execute
```

## 构建、状态和证据

`check` 的摘要用于复核输入，预检的 `materializedRootSha256` 为空。正式 `build` 回读通过后才报告可交付。`status` 默认展示最近记录，历史 `running` 不能证明进程仍在线。若出现挂起事务，等待写入结束，再次查询并按提示审阅该店铺的原计划。完整历史与诊断可加 `--json`。

```sh
shopify-theme-composer check --store alpha
shopify-theme-composer build --store alpha --json
shopify-theme-composer build --store beta --out dist/beta
shopify-theme-composer status --store alpha
shopify-theme-composer doctor --store alpha
shopify-theme-composer run show --store alpha --run "$run_id"
shopify-theme-composer evidence export --store alpha --run "$run_id" --out ./review-evidence
```

构建只写当前主题的 `dist/<店铺>` 或新建 `snapshots/<店铺>/<标识>/theme`。标识可含英文字母、数字、短横线和下划线。已有快照不会被覆盖。请在自己的 Git 工程中忽略 `.composer/`、`dist/` 和 `snapshots/`，已跟踪的输出会阻止初始化。

`check` 与 `build` 检查组合后的模板、分区组、上下文继承和嵌套区块排序，已保存设置中的区块顺序也会检查。引用错误时按报告的路径与 ID 定位，修复来源后重新构建。动态 Liquid 及店铺实际渲染仍需另行验证。

build 返回 `out`、`run_id`、`build.digest` 和 `build.semantic_digest`。证据中的 build.json 还包含各文件归属和来源路径。仅主题文件进入 dist。运行证据保存在当前项目的 .composer。doctor 独立检查 Shopify CLI 与 Connector Git 的实际版本，列出本店运行及工具缺失的处理方式。`available=true` 表示本机版本查询通过。要验证实际检查结果，另行运行 `shopify-theme-composer theme-check --store alpha`。证据导出要求已终止的 run 和一个尚不存在的输出目录。

## 自行导入 Dawn

Composer 不包含 Dawn，也不会自动获取。先阅读 [Shopify Dawn v16.0.0 的许可](https://github.com/Shopify/dawn/blob/v16.0.0/LICENSE.md)，确认你的用途和分发方式符合条款，再从 [Shopify 官方仓库](https://github.com/Shopify/dawn/tree/v16.0.0) 选择 Code → Download ZIP，自行解压。使用其他版本时请核对相应版本的许可。

以下示例从模板仓库根执行。将解压后的目录放在仓库旁边，确认能直接看到 `layout/theme.liquid` 和 `LICENSE.md`。选用尚不存在的工程目录。已安装独立 CLI 时，可省略第一行并使用安装后的命令名。

```sh
make tool
.composer/bin/shopify-theme-composer init --from ../dawn-16.0.0 --root ../my-dawn
cp -n ../dawn-16.0.0/LICENSE.md ../my-dawn/DAWN-LICENSE.md
.composer/bin/shopify-theme-composer check --root ../my-dawn --store alpha
.composer/bin/shopify-theme-composer build --root ../my-dawn --store alpha
```

`init --from` 仅读取本地主题目录，JSON 报告中的 `starter` 为 `import`，不会替你确认许可。请在工程中保留对应版权、许可和素材声明。查看 `../my-dawn/COMPOSER.md` 继续开发。单店导出的首页、设置和应用数据不能直接作为多店共享原版。

## 隔离开发

先在主题工程根目录执行本地预检。替换占位域名、切换工作区或调整店铺身份后应重新预检。

```sh
shopify-theme-composer dev preflight --store alpha
```

记下输出的 `context`（默认 `composer-…`）。新工程的 `dev` 和停止后的 `backfill plan` 都可以省略 `--context`。已有自定义绑定时，给预检、启动、查询和采集都传同一个 `--context "$context"`。重启沿用原工作区、店铺、身份、上下文、预览和回流模式。

按 [README](../README.md#选择-shopify-cli) 选择 Shopify CLI，所有相关终端用 `shopify --version` 核对同一版本。真实预览需要获准的店铺和身份，尚未登录时先通过 `shopify auth login` 完成认证。可选[认证修补版](../integrations/shopify-cli/README.md)有独立的使用限制。

若要先查询开发目标，把预检输出的完整值赋给 shell 变量 `context`，获准读取后运行 `shopify-theme-composer target inspect --store alpha --context "$context"`。此处显式选择开发上下文，避免查到配置中的交付 `theme_id`。已有绑定却返回 `target=null` 时，先核对身份和上下文，暂停创建或上传。

**以下命令会同步 Development 主题。** 确认目标与写入授权后执行。默认 `--backflow plan` 只列出 Editor 保存产生的源码差异。只有明确需要自动写回且已核对文件归属时，才追加 `--backflow apply`。

```sh
shopify-theme-composer dev --store alpha --execute
```

默认 `--preview remote`，自动分配本机内部端口并输出远端 Preview 与 Editor 链接。两种 Preview 选择都通过官方 `theme dev` 常驻进程传输修改，并使用 Theme Editor sync 接收保存；Composer 监听源码和 runtime、核对归属并执行允许的回流。开发期间不为每次保存重新拉取完整主题。启动和恢复阶段仍需核对唯一目标、持久基线与未确认的修改。就绪后打开输出的链接，远端页面更新需要刷新浏览器。

需要本地 renderer 和 HMR 时，运行 `shopify-theme-composer dev --store alpha --preview local --port 9292 --execute`。只有 local 接受显式端口。多店使用各自明确的 `--store`、context 和独立 runtime。持续开发前请了解[跨店调用的已知限制](support.md#同一身份跨店调用的已知限制)。首次访问有密码保护的店铺时参见[官方 CLI 交互说明](support.md#首次访问密码保护的店铺)。

dev 选择项目、主题、店铺和 context 对应的唯一 development 主题。首次写入需要 `--execute`。只有成功发现空目标集合才可 bootstrap，重复目标、异常角色和未知查询结果都会停止。`remote_owned_patterns` 匹配的文件不上传或回流。就绪后 stderr 打印 Storefront Preview 与 Theme Editor 的实际地址。target inspect 的链接仅表示已查询到目标，`ready=false`。结束时默认显示摘要，`dev --json` 在 stdout 返回一个完整结果对象。

### 给已绑定的开发主题增加保护规则

共用一份 `composer.yaml` 的所有店铺都需要进入维护窗口。每个 dev 会话会复验启动时的整份配置。即使只编辑 alpha，仍在运行的 beta 也会因配置漂移而结束，上传中的路径可能需要独立回读。

保留当前配置，先停止所有店铺的 dev 会话。对未正常结束或有待确认路径的运行，按所属店铺执行 `shopify-theme-composer run resume --store <店铺> --run <运行ID>`，独立观察远端结果；它不重发上传，也不代替本地事务恢复。若有未完成的回流事务，按原计划另行执行 `backfill recover --store <店铺> --plan <计划摘要> --execute`。plan 会在本地检查其他店铺的活动会话和待确认绑定。从开始规划到全部店铺完成 apply，保持各店会话停止。

该命令需要显式指定已绑定的上下文。核对原运行记录，把实际值赋给 `context`，保留 `composer-` 前缀（如有）。

```sh
shopify-theme-composer dev policy plan --store alpha --context "$context" --add 'assets/external-*.css' --add 'templates/external/**'
shopify-theme-composer dev policy show --store alpha --plan "$plan"
```

从输出的 `plan` 取摘要赋给 `plan`，也可使用 `plan_file`。审阅目标、旧新规则和 `maintenance_contexts` 列出的全部店铺/context。`other_affected_contexts` 列出同店需要分别生成计划的其他 context。同店有多个 context 需要迁移时，在改配置前用同样的新增规则为每个 context 分别生成计划，改配置后逐个 apply。将输出的完整 `remote_owned_patterns` 数组按顺序填入 `composer.yaml` 的 `stores.alpha.remote_owned_patterns`，再执行：

```sh
shopify-theme-composer dev policy apply --store alpha --plan "$plan" --execute
```

迁移只向所选店铺追加保护。apply 复验完整配置、原绑定、两套规则下的源码与 owner、以及独立拉取的远端快照。已有 active patch 与新保护冲突时须先审阅 patch。计划生成后的输入或远端内容漂移会中止执行，此时恢复旧配置并重新规划。新增保护允许两侧保留各自内容，未变更的 Editor 回流沿用原基线。部署计划按新规则重新生成。

迁移不同店铺时，先为第一家店完成规划、编辑配置和 apply，再从此时的配置为下一家店规划。其它店铺的旧计划仍可用 `dev policy show` 审阅。即使之后编辑的规则符合旧计划，该计划的整份配置摘要已过期，apply 会拒绝执行。

所有店铺完成迁移后，分别重启维护前运行的各个 context，包括此次规则未变更的店铺。分别核对原启动命令，保留各店自己的上下文与回流模式。

中断后保持该次配置，重跑同一条 apply。已发布新绑定的 context 只补齐回执；未完成迁移期间普通 dev 会给出恢复命令。当前完整配置与计划的迁移后配置一致时，可对同一代绑定重复确认已完成的计划。旧运行保留作审计，各 context 分别迁移。计划记录创建工具身份，回执记录执行工具身份；支持该计划格式的版本在实际切换前重新计算冻结输入。

未指定 `--backflow` 时默认为 plan。`--backflow plan` 保留运行中的 Editor 修改并报告需要审阅的路径，不自动写入源码；停止后通过 snapshot 生成和审阅冻结计划。启动阶段产生的回流计划仍以 `review_file` 提供。显式启用自动写回时，watcher 会先校验内容、归属和修改前的源码，再写回获准路径并重新组合产物。

实时开发的 `--backflow apply` 可写回已有且允许同步的 JSON，包括显式放在店铺层的 locale 和共享新增 JSON。修改共享文件会影响其它使用它的店铺。默认 `--backflow plan` 仅供审阅。停止后使用显式 snapshot 时可审阅共享 settings schema，该入口拒绝 locale。发生并发保存冲突时先核对本地修改。若停止本工程开发后 `status --store alpha` 仍提示 `.composer/devsync-*/` 残留，先备份保留目录和 `owner` 指向的主题文件。`original` 可能是尚未写入的候选或被移出的原件，`original.undo` 可能保留再次保存的内容。核对差异并人工合并后，把保留目录移到工程外留存，再次检查状态。

Theme Editor 提示页面已过期或其他修改已保存时，先刷新并核对当前内容，再重新填写这次改动；不要强制覆盖远端新内容。等待明确的保存成功提示，再核对 Composer 的实际 owner 回流日志和 Preview。保存按钮暂时禁用也可能只是请求处理中，不能单凭按钮状态认定已保存。

Ctrl-C 后等待 writer/watcher 回收及必要的独立回读结束，停止过程有界等待，可能不会立即返回。退出码 130 只表示收到停止信号。终端会给出停止摘要，使用 `dev --json` 时正常停止还需最终结果中 `run.status=succeeded` 且 `pending_paths` 为空。若回读超时、认证失败或仍有待确认路径，查看诊断及 `run show --store alpha --run "$run_id"`，再执行 `run resume --store alpha --run "$run_id"` 观察同一目标。原运行终态保留作历史。以此次 resume 的观察结果判断是否仍有 pending，不盲目重放未知写入。本地回流事务仍按原计划另行 `backfill recover --execute`。

开发日志只展开实际变化和需要审阅的路径，另列未变化数量与正常远端保护数量。回流计划的完整判定留在 `review_file`、运行证据和最终 `--json` 结果中。“源码已写入本地 runtime”表示本地组合完成，不表示远端已确认；Editor 回流日志会给出实际写入的 `stores/<alias>/...` 目的路径。

本地 runtime 发布前会记录所选路径、前后内容和归属见证。官方 CLI 的启动提示或本地发布事件不构成逐路径远端确认。停止时尝试独立回读；若认证失效、超时或某些路径仍未确认，保留运行和 pending 记录，再用 `run resume` 观察同一目标。原值和第三种值继续保留供审阅，不盲目补发。确认后重新执行原启动命令，默认示例为 `shopify-theme-composer dev --store alpha --execute`，同步后续本地修改。此前命令已持有成功上传回执时，对平台有限 JSON 规范化的核验规则仍适用；没有成功回执不能据此接受任意差异。

## 审阅并回流

停止开发后，从同一开发主题采集快照。自定义上下文在第一行追加原来的 `--context "$context"`。将输出的 `plan` 摘要赋给同名变量，核对目标和逐文件差异。最后一行会写入源码，确认后单独执行。

```sh
shopify-theme-composer backfill plan --store alpha --origin snapshot
shopify-theme-composer backfill show --store alpha --plan "$plan"
shopify-theme-composer backfill apply --store alpha --plan "$plan"
```

- **dev** 来自开发目标的实际采样。启动阶段的计划在 stderr 报告 `review_file` 与 `applied`；活动期则报告本地 runtime 变化和实际 owner 回流事件。有需要时可在服务停止后用 `shopify-theme-composer backfill plan --store alpha --origin dev` 重采同类来源。apply 可接收已生成的受管 review 文件，保留原上下文并重新读取目标。服务持锁期间，独立命令会提示占用。
- **snapshot** 在省略两目录时要求已绑定并停止的开发目标。CLI 复验目标和持久基线后从 Shopify 拉取当前主题。离线演练需同时传入同一主题、同一店铺、标识不同的两份快照。这种计划的 `local_snapshot=true`、`origin.target` 缺省，来源仅是本地目录。apply 按冻结的路径重新读取两棵树。换路径或改变候选内容须重新规划。
- **connector** 另行运行 `shopify-theme-composer backfill plan --store alpha --origin connector --base "$base_commit" --candidate "$current_branch_head"`，使用已声明接收分支、完整提交 ID、原生产物 lineage 和 first-parent 窗口。candidate 必须是当前接收分支头；apply 重验逐路径来源、接收端、提交头和主题身份。不能用两端树差异替代治理窗口。

冻结记录分别保存 active-dev、dev-snapshot、connector-history。开发快照可治理地回写共享 settings schema，但不自动回流 locale；Connector 运营窗口可回写获准公共 locale，拒绝 settings schema。三类来源不等同于“全部 JSON 自动回流”。

```sh
base=snapshots/alpha/base01/theme
candidate=snapshots/alpha/edit01/theme
shopify-theme-composer build --store alpha --out "$base"
shopify-theme-composer build --store alpha --out "$candidate"
# 在 "$candidate/config/settings_data.json" 修改一个设置
shopify-theme-composer backfill plan --store alpha --origin snapshot --base "$base" --candidate "$candidate"
# 逐项审阅后，将输出的计划摘要赋给 plan
shopify-theme-composer backfill apply --store alpha --plan "$plan"
```

本地目录无法证明文件的店铺来源。手工导入快照时需自行核对内容，不能将其他店铺的导出改名复用。旧版任意目录计划需要先保留原材料，按新目录约定准备两份快照，再重新规划。

`plan` 是输出中的完整摘要，也可使用 `plan_file`。回流输出按路径给出 accepted、unchanged、conflict、rejected 及理由。apply 成功仅确认 accepted 子集，conflict 和 rejected 仍需逐项处置。`applied.replayed=true` 表示核实了上次已写入的结果。

计划文件名须与正文中的完整摘要相同。回流与部署都会先核对计划归属和冻结的店铺声明。若店铺域名、身份别名或目标 ID 已变化，先核对原配置，再决定是否为新目标重新规划。

回流运行中的 `counts` 是计划分类，`transaction_outcome` 记录实际事务结果。

| transaction_outcome | 含义与下一步 |
| --- | --- |
| `not_started` | 本次尚未开始写入。查看返回的诊断。 |
| `rolled_back` | 已核实回滚。核对原计划和目的文件后可重新应用。 |
| `unconfirmed` | 写入或回滚尚待确认。执行 `run show`，保留本店 pending journal、见证和目标文件供核对。 |
| `committed_cleanup_pending` | 已有持久回执，`applied` 记录已提交数量。核对写后文件，对同一摘要执行 `backfill recover --plan "$plan" --execute` 复验并清理。 |
| `committed` | accepted 子集已提交，具体数量见 `applied`。 |

若半批回流中断后，Editor、Connector 或候选目录已变化，可用原摘要或保存的计划文件执行本地恢复。

```sh
shopify-theme-composer backfill recover --store alpha --plan "$plan" --execute
```

恢复在本店锁内核对原事务，仅访问本地文件。独立 run 的 `transaction_outcome` 显示已回滚（rolled_back）、已核验回执并完成清理（committed_cleanup）、已无挂起事务（no_pending）或需人工核对的冲突（conflict）。遇到冲突请保留 pending、见证与外部保存，核对错误中的目的路径。恢复成功后根据当前来源重新生成计划。对恢复 run 执行 `run resume` 可查看原记录的 `recorded_transaction_outcome`。当前挂起事务须按原计划另行显式恢复。

连续对 build 的观察记录执行 `run resume` 会重新读取最初的输出目录并核对内容。收到 SIGINT 时，进程码为 130；已取得的事务结果与运行状态见 `run show` 和运行证据。

## 直接交付与 Connector

```sh
shopify-theme-composer target create --store alpha --name preview-draft --role unpublished --execute
shopify-theme-composer target inspect --store alpha --theme 101
shopify-theme-composer deploy plan --store alpha --mode direct --theme 101
shopify-theme-composer deploy apply --store alpha --plan "$plan" --execute
shopify-theme-composer readback --store alpha --plan "$plan"
```

请将示例 ID 替换为 target inspect 核对的实际目标。检查 plan 的源、目标、增改删、归属、Theme Check 和有效期。远端漂移须先处理。需要接受具体文件的本地内容时，在 plan 阶段传可重复的 `--take-local <主题路径>`。将远端管理的路径列入 `remote_owned_patterns`。归属匹配使用大小写和 Unicode NFC 的可携带身份，传输保留实际路径拼写；受保护文件不进入上传或回流。规则变化后须重新规划。

```sh
shopify-theme-composer deploy plan --store alpha --mode connector
shopify-theme-composer deploy apply --store alpha --plan "$plan" --execute
shopify-theme-composer deploy apply --store alpha --plan "$plan" --execute --push
shopify-theme-composer run resume --store alpha --run "$run_id"
```

Connector 的 `--execute` 准备仅含主题文件的本地分支。传 `--push` 才向计划锁定的唯一 Git 接收端推送。首次准备可能需要获取已有产物历史。保留 Git 配置的签名和传统 hooks。项目文件系统应允许执行 pre-push 检查；若诊断指出 Git 2.54 或更新版本注册了配置式 pre-push（含已停用的定义），按团队批准的原生 Git 流程推送已准备的提交，再用 resume 进行独立核对。

| 字段 | 表示的事实 |
| --- | --- |
| connector_declared | 操作者已声明 Connector 绑定 |
| prepared_commit | 本次核对的本地产物提交 |
| git_push_attempted | 已发起 Git 推送 |
| git_push_acknowledged | Git 推送命令得到成功应答 |
| git_head_verified | 独立查询证明接收分支头等于预期提交 |
| readback_verified | 从指定 Shopify 主题独立读取的完整内容与预期语义一致 |
| publish | 是否执行发布，本工具返回 false |

若 Git 已完成但 Shopify 内容尚未同步，先用 run show 查看原 run，待同步后执行 run resume。恢复重新观察实际分支与主题；历史终态记录继续保留。需要明确的新推送或创建时重新审阅对应操作。真实发布由操作者在 Shopify 另行完成。

## 返回码

`--json` 的 stdout 始终为一个 version=1 对象，stderr 用于进度。失败对象含 code、message、next_action，已取得的运行或目标事实也会一并返回。0 成功，2 用法，3 冲突或漂移，4 依赖，5 外部工具，1 其他错误，130 表示收到停止信号。

## 离线与发布的状态

使用 `version --json` 核对实际执行文件的版本标签、`source_revision` 和二进制摘要。[性能测试](../benchmarks/README.md)会为对比构建注入 `benchmark` 标签和对应的来源提交。普通源码构建可能显示 `(devel)` 且没有来源提交，不采用外层目录的 Git 版本。若交付时附有 `BUILD.json`，可交叉核对身份，运行和创建工程不依赖该文件。旧运行记录保留原有身份字段，不转记为新构建的结果。

Connector 计划使用 Git 文件模式：根据常规文件的 owner execute 位记录为 100644 或 100755。读写权限和其他用户的执行位不改变 artifact 身份。若 Git 的 core.fileMode 配置使暂存区丢失所需执行位，prepare 会在提交前报告差异。请核对项目配置与团队约定；工具使用仓库正常的签名和 hook 流程。

## 主题检查政策

`check` 验证本地工作区、来源和可构建性。`theme-check` 对本次组合的冻结文件执行[官方 Theme Check](https://shopify.dev/docs/api/shopify-cli/theme/theme-check)，只有通过才更新本店产物。`deploy plan` 与 `deploy apply` 使用相同的冻结检查和解析规则。兼容范围见[支持说明](support.md#本地-theme-check)。目标产物只含 Shopify 主题目录。上游仓库根目录的 .theme-check.yml 不在交付树内，检查其 checkout 与检查纯主题目录可能产生不同诊断。可对提取的同一批主题文件单独运行以下命令，并比较 Composer 门禁中的计数。

```sh
shopify theme check --path dist/alpha --output json --fail-level error --no-input
```

部署冻结基线和候选文件、逐文件 offense、工具版本及二进制 hash、配置内容与 hash。变动文件不得带来 error；未变文件的 error 集合必须与冻结基线一致，不能用错误总数减少抵消新增问题。没有可核对基线时不能继承未知旧错误。这个判定与本地组合 check、远端 readback 是不同步骤。

项目如已审核自己的原生政策，可将现有配置放在 Composer 项目根或独立治理目录，在创建 unpublished 新目标或 plan 时显式选择。路径必须是项目内普通相对 .yml/.yaml 文件，不能与主题输入、输出或控制状态重叠。

```sh
shopify-theme-composer target create --store alpha --role unpublished --name draft --execute --theme-check-config .theme-check.yml
shopify-theme-composer deploy plan --store alpha --mode direct --theme 101 --theme-check-config .theme-check.yml
```

计划与创建意向冻结路径、SHA-256 和原始内容。创建意向恢复时先核对原策略，再观察实际结果。apply 复验冻结文件、配置、工具和逐路径判定；改变原件或工具身份需要新计划。检查正文留在本地计划，运行摘要和导出证据只包含可审阅的声明与摘要。

支持单个最大 64 KiB 的 YAML mapping。extends 可选择 theme-check:recommended、theme-check:all 或 theme-check:theme-app-extension。4.9.4 和 5.2.0 共同 all.yml 中的 89 个规则可覆盖 enabled（true/false）与 severity（error/warning/info、0/1/2、suggestion/style）。两版分别把 suggestion 与 style 报为 warning 和 info。外部依赖、自定义代码、root、ignore、其它选项、引用、重复字段与多文档均会给出本地诊断。未列入已核验目录的 PascalCase 规则只能单独声明 enabled: false；此类名称进入 unrecognized_disabled_rules，便于核对历史配置。默认启用哪些检查仍由原生 CLI 决定。
