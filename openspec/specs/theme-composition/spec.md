# theme-composition Specification

## Purpose
定义 Shopify Theme Composer 如何把严格验证的多站点配置、共享 source、受治理 overlay 与 store-specific JSON 冻结为可复算 plan，并安全生成带结构化 evidence 的 Shopify theme artifact。

## Requirements

### Requirement: CLI 暴露明确的 composition 入口
系统 SHALL 通过唯一 `shopify-theme-composer` binary 暴露 `check` 与 `build` 命令；当前未实现的产品 slice 不得以成功 stub 出现在 CLI 中。

`check` SHALL 只接受默认值为 `.` 的 `--root`、必填 `--store` 与可选 `--json`；`build` SHALL 只接受默认值为 `.` 的 `--root`、必填 `--store` 与必填 `--out`。非空 patch/review 行为尚未审计和实现，因此 `--overlay-review-intent` MUST remain deferred，不得作为无语义的兼容 flag 暴露。

#### Scenario: 顶层帮助
- **GIVEN** 用户未请求任何远程能力
- **WHEN** 执行 `shopify-theme-composer --help`
- **THEN** stdout 列出 `check` 与 `build`，进程退出状态为 0
- **THEN** 不创建或修改项目文件

#### Scenario: 缺少或未知命令
- **GIVEN** 任意工作目录
- **WHEN** 不带命令或传入未知命令
- **THEN** stderr 给出 `missing command` 或 `unknown command` 类别与上下文
- **THEN** 进程退出状态为 1

#### Scenario: 命令级帮助保持冻结退出语义
- **GIVEN** `check` 或 `build` 命令
- **WHEN** 传入 `--help`
- **THEN** 帮助写入 stderr，错误类别为 `flag: help requested`
- **THEN** 进程退出状态为 1

#### Scenario: required flag 缺少可用 value
- **GIVEN** `--store` 或 `--out` 被省略、位于 argv 末尾、下一 token 是另一个 option、使用空 `--flag=`，或收到显式空字符串
- **WHEN** 解析 `check` 或 `build`
- **THEN** stderr 只输出产品类别 `--store is required` 或 `--out is required`，stdout 为空，进程退出状态为 1
- **THEN** 不泄露 parser-specific `a value is required` 文本，不调用 Git 或 Shopify

#### Scenario: 单个连字符保持为 flag value
- **GIVEN** `--store -` 或 `--out -` 已向 parser 提供 exact `-` value，后续 `--root` 自身缺少 value
- **WHEN** 解析 `check` 或 `build`，无论单个连字符使用独立 token 或 `--flag=-`
- **THEN** stderr 报告真正的 `--root` 缺值 parser category，stdout 为空，进程退出状态为 1
- **THEN** 不得把该失败改写为 `--store is required` 或 `--out is required`，不调用 Git 或 Shopify

### Requirement: Registry 使用严格的当前 YAML 合同
系统 SHALL 只从项目根目录读取 `stores-config.yaml`，拒绝未知字段、重复 key、多文档、credential-like key、缺失必填值与旧格式旁路。Registry SHALL 包含正版本号、`src`/runtime/dist defaults、至少一个 store、恰好一个已启用 golden store，以及安全且唯一的 store id。

#### Scenario: 有效多站点 Registry
- **GIVEN** defaults 指向 `src`、`.runtime/theme` 与 `dist`，并定义 `alpha-store`、`beta-store`
- **WHEN** 为已启用 `alpha-store` 生成 plan
- **THEN** plan 解析到 `src` 与 `stores/alpha-store`
- **THEN** evidence 包含 store id、`example.myshopify.com`、rollout 状态与 registry store 数量

#### Scenario: Registry 结构不确定
- **GIVEN** YAML 含未知字段、大小写归一后重复 key、第二个 YAML document 或 credential-like key
- **WHEN** 执行 `check` 或 `build`
- **THEN** 系统在读取 theme 文件前失败
- **THEN** stderr 保留 `validate store registry` 类别和具体字段上下文，退出状态为 1

#### Scenario: Registry 路径绕过 canonical source 模型
- **GIVEN** `sourcePath` clean 后未解析到 `<root>/src`，或目标 store 的 `overlayPath` clean 后未解析到 `<root>/stores/<store>`
- **WHEN** 生成 composition plan
- **THEN** 系统 fail-closed，不读取或写入该替代路径

#### Scenario: 旧 Registry 不形成兼容入口
- **GIVEN** 项目仅有 `stores.config.json`
- **WHEN** 执行 composition 命令
- **THEN** 系统报告缺少 `stores-config.yaml` 并退出 1
- **THEN** 不创建迁移文件或 legacy mode

### Requirement: 输入树在 composition 边界被冻结
系统 SHALL 只接受 Shopify root `assets`、`blocks`、`config`、`layout`、`locales`、`sections`、`snippets`、`templates` 下的 canonical UTF-8 普通文件。系统 MUST 拒绝 root file、未知 root、hidden/generated segment、symlink、非普通文件、重复路径以及扫描期间发生身份变化的输入。

Canonical path MUST 拒绝 empty/absolute path、backslash、NUL、LF、empty segment、`.`/`..`、hidden segment 与大小写不敏感的 generated/dependency segment；CR 本身不是拒绝条件。当前 slice 的安全 scanner 只在 Unix 上受支持并完成 identity/mode 验证；非 Unix MUST 在读取输入树前 fail-closed，直到独立审计出等价的 filesystem identity 合同。

#### Scenario: 冻结合法 source 与空或 JSON-only store layer
- **GIVEN** `src` 含最小 Theme 文件与唯一有效 `theme_info`，store layer 只含允许的 JSON data path
- **WHEN** 生成 plan
- **THEN** plan 保存排序后的文件 bytes、Git mode、逐文件 SHA-256 与来源 layer
- **THEN** 后续 materialization 不重新打开 source、overlay 或 store 文件

#### Scenario: 输入含 symlink 或 runtime code
- **GIVEN** 任一输入层含 symlink，或 store layer 含 `.liquid`、JavaScript、CSS 等 runtime code
- **WHEN** 生成 plan
- **THEN** 系统以 `source-layer-invalid`、`store-layer-invalid` 或 `store_runtime_code` 类别 fail-closed
- **THEN** 不创建输出目录

#### Scenario: canonical path 保留 CR fidelity
- **GIVEN** allowed root 下的普通文件 path 含 CR，但不含 NUL、LF 或 backslash
- **WHEN** 冻结输入树并计算 root hash
- **THEN** path 保持原始 UTF-8 bytes 并参与 hash
- **THEN** 系统不因 CR 本身拒绝该 path

### Requirement: Overlay manifest 决定精确 payload selection
系统 SHALL 读取 exact-field、version 2 的 `overlays/manifest.json` 与 `overlays/patches.json`。Manifest SHALL 使用 `all` 或 `selected` include mode、canonical Shopify payload path、互斥的 all-store/explicit-store scope，并稳定产生 selected、excluded 与 scope-excluded 列表。

#### Scenario: all mode 的 managed additive overlay
- **GIVEN** version 2 manifest 对所有 store 启用，patch registry 为 version 2 空列表，overlay payload 在 source 中不存在
- **WHEN** 为 `alpha-store` 生成 plan
- **THEN** payload 出现在 `selectedFiles`，owner layer 为 `overlays`
- **THEN** control files 不进入 artifact

#### Scenario: selected 与 excluded
- **GIVEN** selected mode 精确 include 一个 payload，并 exclude 另一个存在的 payload
- **WHEN** 生成 plan
- **THEN** evidence 分别稳定列出 selected 与 excluded 路径
- **THEN** excluded bytes 不进入 artifact

#### Scenario: 未归属的 source intersection
- **GIVEN** managed additive overlay path 与 `src` 已有文件相交，且没有可验证 patch owner
- **WHEN** 生成 plan
- **THEN** evidence 包含 `unregistered_overlay_replacement` error finding
- **THEN** materialization 被阻断

#### Scenario: 尚未冻结的 patch entry fail-closed
- **GIVEN** patch registry 含非空 entry
- **WHEN** 当前 change 的实现生成 plan
- **THEN** manifest/registry module 只把 exact version-2 内容解析为 unsupported marker，不解释 entry 字段
- **THEN** 系统先完成只读 Git resolver startup，再返回 `patch-registry-entry-not-supported`，退出状态为 1
- **THEN** 不把 entry 当作 additive、ready 或已审查

### Requirement: 外部进程边界只支持 captured Git resolver startup
系统 SHALL 在本 slice 只通过 `external::process` 执行 captured short commands。`external::git` SHALL 使用 `std::process::Command` 和结构化 argv，绝不拼接 shell；Git executable lookup SHALL 使用维护中的 `which` 8.x，而不是手写 PATH parser。Interactive inherited-stdio、long-lived signal forwarding 与 PTY 模式 MUST remain deferred 到各自 behavior audit，当前不得创建 stub。

每次 Git 启动 SHALL 以大小写不敏感比较移除 inherited environment 中 key 以 `GIT_` 开头的所有 entry，再设置 `GIT_NO_REPLACE_OBJECTS=1`、`GIT_NO_LAZY_FETCH=1`、`GIT_TERMINAL_PROMPT=0`、`GIT_CONFIG_NOSYSTEM=1` 与 `GIT_CONFIG_GLOBAL=<platform null device>`。系统 SHALL 验证 project root 精确等于 repository/worktree root，冻结 canonical root、git-dir 与 common-dir identity，并且只接受 storage object format `sha1` 或 `sha256`。

#### Scenario: 空 registry 仍初始化只读 Git resolver
- **GIVEN** preliminary registry/theme validation、manifest selection 与 version-2 `patches: []` registry parse 均成功
- **WHEN** composition 初始化 patch evaluator
- **THEN** fake `git` 按顺序只收到以下 structured argv：
  1. `git --no-replace-objects -C <canonical-root> rev-parse --show-toplevel`
  2. `git --no-replace-objects -C <canonical-root> rev-parse --absolute-git-dir`
  3. `git --no-replace-objects -C <canonical-root> rev-parse --path-format=absolute --git-common-dir`
  4. `git --no-replace-objects --git-dir=<canonical-common-dir> rev-parse --show-object-format=storage`
- **THEN** 不调用 `shopify`、shell、Git write/remote、网络、Connector、Publish 或 Live action

#### Scenario: Git resolver startup 失败保留 partial evidence
- **GIVEN** registry/theme validation、manifest selection 与 patch registry parse 已成功，但 Git executable 不可用
- **WHEN** 执行 `check --json`
- **THEN** frozen source/store plan construction 与 materialization 尚未开始
- **THEN** stdout 先输出 governance status blocked、error code `patch-evaluator-unavailable` 的两空格缩进 partial JSON，并保留结尾换行
- **THEN** categorized error 随后写入 stderr，进程退出状态为 1

#### Scenario: repository identity 或 object format 不受支持
- **GIVEN** Git 返回的 project root 不是 exact repository/worktree root，identity 不一致，或 storage object format 不是 `sha1`/`sha256`
- **WHEN** 初始化 resolver
- **THEN** 系统以 `patch-evaluator-unavailable` fail-closed
- **THEN** 不构造 frozen source/store plan，不执行 materialization

### Requirement: Layer precedence 与 store data 冲突可判定
系统 SHALL 以 `src -> selected overlays -> stores/<store>` 的固定顺序构造虚拟 artifact。Store layer 只可覆盖 `config/settings_data.json`、顶层 `sections/*.json`、`locales/*.json` 与 `templates/**/*.json`；其它 overlay/store 同路径冲突 SHALL 阻断。

#### Scenario: store JSON 覆盖 source 或 overlay JSON
- **GIVEN** 三层都提供允许的同一路径 JSON
- **WHEN** 生成 plan
- **THEN** artifact 使用 store bytes
- **THEN** `CompositionPlan` owner 记录 `stores` layer、原始 source path、SHA-256、mode 与 runtime-sync-writable=true

#### Scenario: store 尝试覆盖 runtime code
- **GIVEN** store layer 与 source 或 overlay 的 Liquid/asset 路径冲突
- **WHEN** 生成 plan
- **THEN** 系统报告 store runtime code/conflict finding并阻断 materialization

### Requirement: Composition plan 与 JSON evidence 可复算
系统 SHALL 为相同 bytes、path 与 mode 产生稳定排序的 evidence，并使用 `theme-tree-sha256-v2`：先写入算法 header，再按 path 排序写入 `path NUL git-mode NUL sha256(file-bytes) LF`，最终对整个流做 SHA-256。Hash 输入 MUST 拒绝任何 file path 同时是另一 file path 的 ancestor prefix，即使两者在排序后被其它 path 隔开。

#### Scenario: 非相邻 ancestor file collision
- **GIVEN** hash 输入依次包含 `assets/a`、`assets/a-aux` 与 `assets/a/b`
- **WHEN** 计算 materialized root SHA-256
- **THEN** 系统以 file/path prefix collision fail-closed
- **THEN** 不产生可被 materialize 的 root hash

#### Scenario: check JSON 成功
- **GIVEN** 合法合成项目
- **WHEN** 执行 `check --root <root> --store alpha-store --json`
- **THEN** stdout 只包含缩进 JSON 与结尾换行，退出状态为 0
- **THEN** JSON 包含 common registry、theme identity、allowed roots、selected/excluded、findings、evaluation 与 hash-algorithm fields
- **THEN** JSON 不包含 materialized owner 或 `repository_hygiene`
- **THEN** preflight evidence 标记 `deliverable=false` 且不声称已经 materialize

#### Scenario: common evidence 尚不可构造的 early failure
- **GIVEN** `--store` 已通过 flag validation，但 registry、theme identity、顶层 source/store validation 或 preliminary store JSON 在 common evidence 可构造前失败
- **WHEN** 执行 `check --json`
- **THEN** stdout 先输出 typed generalized zero/pre-report：空 store/source/store-root/status/theme identity、计数为 0、`allowed_root_dirs=null`，且 governance schema/status 为空并标记 `materialization_allowed=false`
- **THEN** `shopify_store`、evaluation、error code、owners 与 `repository_hygiene` 均缺席，stdout flush 后 stderr 才输出 categorized error，进程退出状态为 1
- **THEN** 不调用 Git 或 Shopify，不创建 `.runtime`、`dist` 或其它 artifact

#### Scenario: manifest 或 patch registry control failure 保留 common partial
- **GIVEN** registry、theme identity、顶层 source/store validation 与 preliminary store JSON 已成功，但 manifest 或 patch registry parse/selection 失败
- **WHEN** 执行 `check --json`
- **THEN** stdout 先输出已知 common project/theme fields 与 blocked governance，并使用该 control failure 的 exact category 作为 `error_code`
- **THEN** stdout flush 后 stderr 才输出 categorized error，进程退出状态为 1
- **THEN** Git resolver、frozen source/store plan construction 与 materialization 均未开始

#### Scenario: preliminary 与 control input 同时无效
- **GIVEN** theme identity 或 preliminary store JSON 无效，同时 manifest 或 patch registry 也无效
- **WHEN** 执行 `check --json`
- **THEN** earlier preliminary category 精确获胜，stdout 为 generalized zero/pre-report，`PlanError` 尚无 common evidence
- **THEN** manifest/patch selection 与 Git 均未开始

#### Scenario: owners 保留为 structured plan API
- **GIVEN** source、selected overlay 与 store JSON layer 已完成 Git resolver startup 和 frozen plan construction
- **WHEN** composition consumer 读取 `CompositionPlan`
- **THEN** owners 以 path 稳定排序，并包含 layer、原始 source path、SHA-256、mode 与 runtime-sync-writable
- **THEN** 后续 materialization/dev/backfill tests 可消费该 structured API，不要求 `check --json` 序列化 owners

#### Scenario: plan 阶段无副作用
- **GIVEN** `.runtime` 与 `dist` 均不存在
- **WHEN** 执行 `check`
- **THEN** 两个目录保持不存在
- **THEN** 不调用 `shopify`、shell、Git write/remote、网络、Connector、Publish 或 Live action
- **THEN** 只执行已冻结的四条只读 Git resolver startup 命令

#### Scenario: 同 bytes 不受遍历顺序影响
- **GIVEN** 两个项目包含相同 path、mode 与 bytes，但创建顺序不同
- **WHEN** 分别生成 plan
- **THEN** materialized root SHA-256 完全相同

### Requirement: Materialization 是受 containment 保护的 replacement transaction
系统 SHALL 只把 build 输出写到项目内 store-scoped `.runtime/.../<store>` 或 `dist/.../<store>`，拒绝根目录、项目根、输入层重叠、store 不匹配、symlink ancestor 与项目外路径。系统 SHALL 先完整写入 sibling stage、复核 root hash，再以可恢复 transaction 发布。

#### Scenario: 首次 build
- **GIVEN** 合法 plan 与不存在的 `dist/alpha-store`
- **WHEN** 执行 `build --root <root> --store alpha-store --out <root>/dist/alpha-store`
- **THEN** artifact bytes、mode 与 plan 一致，control files 缺席
- **THEN** stdout 包含 store、输出路径、preflight status、deliverable=true 与 root SHA-256，退出状态为 0

#### Scenario: replacement 删除 stale artifact 文件
- **GIVEN** 已有输出包含上次 artifact 的受管文件与本次 plan 不再包含的 stale 文件
- **WHEN** build 成功发布新 artifact
- **THEN** stale 文件与未知 root 均不再存在
- **THEN** 新 artifact root hash 等于 plan hash

#### Scenario: 发布前失败保留旧 artifact
- **GIVEN** 已有可读旧 artifact
- **WHEN** staging、hash 或 publish 在 commit 前失败
- **THEN** 旧 artifact bytes 保持不变
- **THEN** 进程退出状态为 1，并给出 failure stage 与恢复建议

#### Scenario: 不安全输出没有部分副作用
- **GIVEN** 输出位于项目外、输入层内、symlink 下或不以目标 store 结尾
- **WHEN** 执行 build
- **THEN** 系统在创建 stage/backup/lock 前拒绝
- **THEN** 输入与已有输出均不变

### Requirement: 本 change 的证据层级保持本地
系统 SHALL 把本 change 的成功声明限定为 config、只读 Git resolver identity、plan、artifact 与本地测试证据；不得从这些结果推导 Shopify CLI、Git write/remote、网络、Connector、readback、Publish 或 Live 状态。

#### Scenario: 本地 composition 全部通过
- **GIVEN** Rust、Python 与 differential tests 全部通过
- **WHEN** 生成阶段交付报告
- **THEN** 报告可声明 local artifact contract 与已测试的只读 Git resolver startup 已验证
- **THEN** Shopify、Git write/remote、网络、deploy、readback、Connector、Publish 与 Live 均标记 `Cannot Claim`
