# 接入自己的主题

先确认当前目录中的 `composer.yaml` 属于要接入的工程。用 `init --from` 创建的新工程走[独立工程](#独立工程)路线。保留模板 Makefile 的工程走[手工接入](#手工接入)或[辅助接入](#辅助接入)路线。先保存旧版本并保留第三方原始声明。

## 导入条件

传入本地主题根目录，直接包含 `layout/theme.liquid` 和 `config/settings_schema.json`。后者必须是数组，且恰有一个 `name` 为 `theme_info` 的条目，`theme_name`、`theme_author`、`theme_version` 均为非空字符串。重复键、悬空排序、缺失的组件引用及同名 JSON 与 Liquid 模板会阻止接入。可以对照[最小示例](../../composer/tests/testdata/minimal-theme/config/settings_schema.json)。

## 独立工程

接着 [README 的导入示例](../../README.md#接入已有主题)，留在 `storefront/`。下文的 `"$composer_bin"` 指向先前构建的绝对路径。如果另开终端，重新设置这个变量。已安装独立 CLI 时可用 `composer_bin=shopify-theme-composer`。生成的 `COMPOSER.md` 也可独立阅读。

1. 核对 `"$composer_bin" source` 输出的 `files`。把专属版本留在 `stores/alpha/`，让 `theme/` 中的每份 JSON 都能给新店使用。修改后重跑 `source`，逐项审阅。
2. 将核准的 `shared_data_sha256` 写在本工程 `composer.yaml` 的 `theme` 下，与 `key` 对齐。再次运行 `"$composer_bin" source`，确认 `matches` 为 `true`。原版共享数据改变后须重新审阅，不要自动认可新摘要。
3. 在 `stores` 下增加 `gamma`，与已有的 `alpha` 对齐。以下缩进对应新生成的配置。占位域名只供离线演练。

```yaml
    gamma:
        domain: example.myshopify.com
```

先预演，核对 `proposed_paths` 后再执行第二行。原版和 alpha 的专属数据都应保留。

```sh
"$composer_bin" store init --store gamma
"$composer_bin" store init --store gamma --execute
"$composer_bin" check --store gamma
"$composer_bin" build --store gamma
"$composer_bin" explain --store gamma --file templates/index.json
```

最后一行适用于有首页 JSON 的主题。检查 `source` 是否为 `stores/gamma/templates/index.json`。无新缺口时，再次预演不会列出待补文件，重复执行的 `created_paths` 为空。切换终端或交叉操作多个工程时，可在每条 CLI 命令上追加 `--root` 和对应工程的绝对路径。

## 手工接入

以下操作在带 Makefile 的模板根目录完成。无需再次运行 `init`。

1. 用完整原版替换整个 `theme/`。在这一层直接放 `layout/`、`config/`、`sections/` 等主题目录，允许 `blocks/`。Composer 通过 `config/settings_schema.json` 的 `theme_info` 识别原版身份，并检查 `layout/theme.liquid`。这是本工具的接入约定。勿把一店的整份导出直接用作其它店的默认值。
2. 将共享定制放到 `overlays/`，路径与 Shopify 主题一致。先移出 `sections/store-message.liquid` 样例，保留两个控制文件。独名新增可直接使用。覆盖原版同名文件需[登记审阅](#升级原版)。
3. 把原有的示例店铺目录移出，编辑 `composer.yaml` 的 `project`、`theme.key` 与 `stores`。每家店在 `stores/<alias>/` 下放本店的 `templates/*.json`、`sections/*.json`、`config/settings_data.json` 和需要专用的 `locales/*.json`。别名与配置一致。检查所有引用是否存在，尤其是旧主题的 Section 类型和设置 ID。

运行 `make source` 并逐项确认列出的原版 JSON 适合所有店以及将来的新店。发现专属数据时先恢复共享原版，把专属版本放入本店。将报告中的 `shared_data_sha256` 写到 `composer.yaml` 的 `theme` 下。摘要绑定原始字节、路径与模式。原版数据后来有变化时需重新核对。勿写脚本自动认可新摘要。

```sh
make check STORE=alpha
make build STORE=alpha
make explain STORE=alpha FILE=templates/index.json
```

`make demo` 只针对原始样例。自有工程请将命令中的 alpha 替换成实际别名。主题导出如带 Shopify 的标准生成头，构建会识别它，原文件保留。额外注释、重复键、悬空排序、缺失引用或同名 JSON 与 Liquid 模板需要人工处理。

## 迁移已有多店工程

先用原工具停止会话，确认待处理的保存、回流和事务。保留旧工程、未接收内容和原始 Git 对象。请勿把旧 `.composer/` 复制到新工作区。迁移前为每家店保留一份可比较的本地构建结果。

**已经使用 Composer v2** 的团队若继续使用独立 CLI，可沿用现有布局。多店工程在使用共享 JSON 前需要按上文确认摘要，在对应工程运行 `"$composer_bin" source`。旧版自定义输出目录和离线快照请按[当前规则](../../composer/docs/usage.md#构建状态和证据)迁移并重新规划。要加入模板命令，请按以下顺序迁移。

1. 在独立分支引入 `composer/`，合并根 Makefile 和需要的协作文件。保留自己的 `composer.yaml`、三层输入和审阅记录，不运行 `init`。
2. 核对项目名、`theme.key`、`theme.root`、各店别名和审阅锚点。工程引入 `composer/go.mod` 后会启用模板的共享数据检查。旧配置缺少摘要时，先运行 `make source`，按上文核实每份原版 JSON，再补入 `theme.shared_data_sha256`。
3. 按本节末尾的方法逐店构建并比对。嵌套主题按原配置构建，暂不使用辅助升级。旧配置另见 [v1 迁移说明](../../composer/docs/migration-v2.md)。

**从其他分层方案迁入** 时，先从当前配置列出别名、加载顺序及远端保护范围。用 `git ls-files -- theme overlays stores` 列出已跟踪的输入，目录名不同就改用原工程实际路径。把尚未提交的输入单列，按每家店的最终结果填写下面的对照表。将表留在自己的私有需求记录中。

| 旧工程的生效来源 | 迁入位置 | 核对点 |
|---|---|---|
| 原版、所有店可用的默认 JSON | `theme/` | 核对原版身份和共享摘要 |
| 共享组件、按店选择的定制 | `overlays/` 和 manifest | 记录层顺序、同名覆盖的旧锚点及适用店铺 |
| 每家店的首页、设置、分区组和语言包 | `stores/<alias>/` | 按最终生效的整份文件迁移，保留上下文和应用节点 |
| 店铺别名、域名和远端持有的路径 | `composer.yaml` | 对照实际别名与保护范围，开发上下文在新工作区重新预检 |
| 无法映射的脚本、合并规则或历史依据 | 原工程保留 | 逐项列出受影响的路径、店铺和待确认事项，先不切换 |

逐店执行 `make check`、`make build` 并指定 `STORE=别名`。用 `git diff --no-index -- ../old-output/alpha dist/alpha` 对比同一家店的文件，再用 `make explain` 定位差异。差异未解释清楚时继续使用旧版本。核对完毕后只维护新配置。

旧自动化只编译引擎时改用 `make tool`。过渡期无参 `make build` 仍会编译工具。构建店铺请直接运行 `make build STORE=alpha`。继承的 Make 参数可能来自上层任务，遇到歧义会退出。清除外层传入的主题参数后再显式调用。

## 新增空店

在模板根目录运行 `make source` 并按[手工接入](#手工接入)的说明核对共享数据。独立工程请用[独立工程的 CLI 流程](#独立工程)。在 `composer.yaml` 的 `stores` 增加 `gamma` 及其域名。没有店铺目录也能预演。停止活动会话，解决未完成的回流，再运行下面的命令。第二行只在确认列表后执行。

```sh
make store-init STORE=gamma
.composer/bin/shopify-theme-composer store init --store gamma --execute
make build STORE=gamma
```

补店只从已确认的共享原版补缺。已有文件、远端保护路径、受审替换和公共新增都会跳过，语言文件与上下文分区组不批量复制。中断后重新预演，已创建内容会保留。

## 辅助接入

`adopt` 和 `upgrade` 的本地输入要求纯主题目录。若下载包附带 `LICENSE.md`、`README.md` 等文件，保留完整原件和许可，另将 Shopify 主题子目录复制到用于比对的目录。`init --from` 则只导入支持的主题目录，忽略附加说明文件。

在未修改的模板根目录运行 `make adopt FROM=../theme`，检查 `removed_samples`、`conflicts` 和 `review_shared_data`。确认移除的都是原样示例、保留的数据符合预期，再把预演输出中 `plan.digest` 的值赋给变量 `digest`。若做过示例练习，`adopt` 会保护改过的样例，请保留修改，在另一份干净模板中比较。

`adopt` 和 `upgrade` 的 `--plan` 都只接受本次预演的 64 位小写十六进制摘要。传报告文件路径属于用法错误（退出 2）。摘要不匹配或输入发生变化时会停止（退出 3），需重新预演和审阅。

Make 快捷命令只做预演。确认后可直接在原目录执行下方的本地工具命令。也可先设置 `out=../trial-inputs`，再复制预演提示中带有实际摘要的命令。升级时同理，另选全新目录。若输入路径含字面量 `$`，Make 会展开变量，请直接用本地工具预演，例如 `.composer/bin/shopify-theme-composer adopt --from "$from"`，其中 `from` 为原版目录。

```sh
.composer/bin/shopify-theme-composer adopt --from ../theme --plan "$digest" --execute --out ../trial-inputs
```

候选目录仅包含输入和配置，会组合验证各店。请将其与独立工作区的整套输入做替换比较，按手工接入的第三步配置实际店铺，检查全部受影响的输出。不要将候选叠拷回旧样例。候选不含引擎、Git 或运行记录。原工程不改变。

## 升级原版

先固定旧原版目录或含 `theme/` 的本地 Git 提交。在模板根目录运行 `make upgrade BASE=../original FROM=../next` 查看新增、修改、删除、本地保留和冲突。留意上游新增文件是否与定制重名。核对共享 JSON，解决冲突后重新预演，使用这次升级的 `plan.digest` 设置 `digest`，再生成隔离候选。

```sh
.composer/bin/shopify-theme-composer upgrade --base ../original --from ../next --plan "$digest" --execute --out ../review-inputs
```

缺少基线、编辑过的示例、受审 patch 或无法确定归属时保留当前工程，先在分支人工核对。候选生成只支持主题根为 `.`。中断后核对原工程和候选状态，重新预演并选择从未使用的空路径。原工作区和旧工具可直接继续使用。

若需覆盖原版 Header，先将原版和 `overlays/sections/header.liquid` 的改动提交到本地分支，运行 `.composer/bin/shopify-theme-composer patch prepare --store alpha --file sections/header.liquid`。按输出查看差异，依照 [Patch 说明](../../composer/internal/starter/docs/patches.md) 填写适用范围、风险、原因、退出条件和真实审阅依据。工具不代填批准结论。只升级工具时见[引擎更新](../../composer/README.md)。
