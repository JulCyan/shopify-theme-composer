## Context

见 `proposal.md` 的 Why。实施基线为 Composer commit `b738db6166f2f0f61fb01db47746db4a1cde5807`；该基线的完整 Cargo suite 在新 worktree 中 exit 0。当前产品合同把项目 source 固定为根 `src/`，而 Cargo 仍从 `src/lib.rs` 与 `src/main.rs` 构建，因此只有内部代码布局需要改变。

Dawn 审计基线为官方 repository `https://github.com/Shopify/dawn.git` 的 tag `v16.0.0`、commit `bc39a7d2024f1e5c14c42f855bd3552b4913e204`。必要 locators 为 `assets/|config/|layout/|locales/|sections/|snippets/|templates/`、`config/settings_schema.json`、`.theme-check.yml` 与 `LICENSE.md`。临时合成项目观察到：Composer `check` 正确解析 Dawn 16.0.0；`build` 生成 345 个文件；Shopify CLI 4.7.1 使用上游 Theme Check 配置得到 0 error 与 11 个 warning。`/tmp` lexical alias 被 canonical output gate 拒绝，而 `/private/tmp` 成功，证明现有路径安全门不应修改。

Shopify CLI 4.7.1 的 `theme dev|pull|check` 都支持 `--auth-alias` / `SHOPIFY_FLAG_AUTH_ALIAS`。Composer 的 Shopify adapter 保留 parent environment，只覆盖自身 attribution keys，因此实验进程可以用环境变量绑定一个由用户确认属于个人账号的现有 alias，而不新增 Composer flag 或偏离冻结 argv。CLI 4.7.1 的 `auth login --alias` 是选择已有 alias，不是为新 session 命名；因此 tracked 设计不再硬编码虚构 alias，也不记录实际账号值。

## Goals / Non-Goals

**Goals:**

- 根 `src/` 成为真实、可复算的 Dawn source，Rust 仍是一个 package、一个 library target 和一个正式 binary。
- 同一 repository 能以中性配置完成 Dawn 的 check、build、重建、dev dry-run 及 fake external workflow 验证。
- 真实远程实验只能落在已由用户确认属于个人账号的 Development theme，并形成 dev、pull/readback、Preview/Editor 的分层证据。
- 第三方来源、版本和许可证可审计；公司/个人店铺身份与凭据不进入 tracked bytes、fixture 或提交日志。

**Non-Goals:**

- 不增加 sourcePath 兼容值、legacy mode、auth flag 或第二个 Cargo package；除本 change 明确修改的 missing-runtime hydration 外，不改变其它 current product requirements。
- 不把 Dawn warning 当成 Composer regression，也不修改 Dawn 来追求零 warning。
- 不执行公司店操作、默认认证操作、theme delete、Publish、Live、Connector、UAT 或 public release。
- 不选择本项目 LICENSE；Dawn 第三方许可证与未来项目许可证继续独立审查。

## Decisions

### 1. Rust 使用根 `composer/`，主题继续使用根 `src/`

`Cargo.toml` 增加 `[lib] path = "composer/lib.rs"`，现有 `[[bin]]` 改为 `composer/main.rs`，所有 Rust modules 保持相对结构整体迁移。Cargo package、crate import `shopify_theme_composer`、binary 与 integration tests API 不变。

没有选择改主题 source 名称：`src` 已进入 registry validation、evidence、Git locator、differential 与 current specs，改名属于产品行为漂移。没有选择 `crates/`，因为它暗示 workspace/multiple crates；没有选择 `cli/` 或 `core/`，因为现有模块还包含 dev、deploy、backfill、evidence/readback 与 external process integration。迁移后不保留 Rust 旧路径、symlink 或 forwarding module。

### 2. 固定并最小化导入 Dawn

只导入 tag `v16.0.0` commit 中的标准 Theme runtime roots；不导入 Dawn 的 `.git`、GitHub 配置、README、release notes 或编辑器配置。上游 `.theme-check.yml` 与 `LICENSE.md` 保存在 `third_party/dawn/`，同时写入机器可读来源记录，列出 repository、tag、commit 与 included roots。导入后使用 exact commit 的浅克隆做逐文件 diff，不能通过重新格式化或本地修补消除差异。

Dawn 的许可证带 Shopify interoperate/use restriction，不能把它描述成无条件 permissive open-source license。当前用途限定于 Shopify theme composition/dev 实验；能否随项目 public release 仍是独立 `Cannot Claim`，公开前必须进行许可证审查。

### 3. Repository 自举数据保持中性

根 `stores-config.yaml` 只使用 `alpha-store`、`beta-store` 与 `example.myshopify.com`。`overlays/manifest.json` / `patches.json` 使用当前 version 2 合同；overlay 仅增加中性、不覆盖 Dawn 的 payload。Store layer 只放允许的中性 JSON，并确保 materialized theme 仍通过 Dawn Theme Check error gate。

真实个人 store domain 不写入 tracked registry。远程阶段从已提交状态建立一次性、ignored 的实验 worktree，在其中本地替换 registry store domain；该 worktree不提交、不 push，且日志/报告只输出脱敏 target。这样没有第二个长期项目，也不会污染公开语料。

### 4. 验证分为真实本地、fake remote 与个人 remote 三层

本地层用 Python stdlib black-box 创建临时 Git repository、复制 tracked Dawn/source controls，执行真实 binary，并断言 JSON schema、Dawn identity、artifact bytes/hash、store/overlay precedence 与 stale deletion。Theme Check 以 Shopify CLI 4.7.1 和 tracked upstream config 运行，error 必须为 0；11 个 upstream warning 作为固定 baseline debt单独报告。

fake 层使用临时 `PATH` executable，复跑 dev、deploy、readback、backfill 的结构化 argv、stdio、exit status、failure order 与 residue contracts；Dawn-specific smoke 只增加跨层输入规模，不改写既有 exact Go/Rust合同。

个人 remote 层必须同时满足：

1. 命令显式设置 `SHOPIFY_FLAG_AUTH_ALIAS=<user-confirmed-personal-alias>`，实际值不进入 tracked bytes；
2. 用户明确确认该现有 alias 登录的是个人账号；
3. registry 中 exact store domain 被用户明确确认是个人开发店；
4. 命令不含 `--live`、`--allow-live`、`--publish` 或现有公司 theme ID；
5. 使用 `--worktree-dev` 申请独立 Development context，避免替换其他开发主题。

任一条件缺失即停止 remote family，但本地/fake 流程继续。禁止运行 `shopify auth logout`，因为它会删除 Development themes 并可能干扰其它 CLI session。远程成功必须由随后 `theme pull --development` 的独立目录 readback 与 Preview/Editor URL 证据支持；没有 readback 不声称 remote success，没有 Publish 不声称 Live。

### 5. 真实 CLI 观察与最小行为裁决

2026-09-02 的个人开发店实验只使用用户确认的个人 alias 和 exact store。实际 alias、店铺域名、theme ID、店铺密码及 token 均不写入 tracked bytes；店铺密码只经交互 stdin 传给 Shopify CLI，没有写入文件或环境变量。实验观察如下：

- runtime root 不存在时，冻结 Go 会规划 `theme pull --path <missing-runtime>`，fake pull 会自行创建目录；真实 CLI 4.7.1 则在启动 pull 前拒绝显式不存在的 `--path`。调用方先创建空目录后，同一 read-only pull 成功。
- 之后以不存在的 context name 重新执行 read-only `theme list --role development --name <context> --json`，CLI exit 0 且仍返回已有 Development theme，说明 CLI 的 name filter 不能承担 exact context selection；Composer 现有 parser 会自行忽略 name 不匹配的 row。由于 delete 被禁止且当前已有 Development theme，无法在本轮再次构造远端绝对空集合；已安装 CLI 的执行路径也未显示空数组应转成非零。此前一次非零观察缺少可复现的零集合证据，不能提升为产品合同冲突。
- 为继续验证不依赖上述冲突的后续层，实验在 ignored worktree 中人工预置 Dawn runtime，并以直接 Shopify CLI 命令创建一个隔离 Development theme；这只是实验编排，不是 Composer 实现、兼容层或零状态自举成功证据。
- 预置后 Composer `dev --worktree-dev --watch=false` 复用该 Development theme，输出 Preview/Editor URL；本地代理主页和 additive overlay asset 均为 HTTP 200。受控 SIGINT 后 Composer 与 Shopify direct child 均被回收，端口关闭，Development theme 仍保持 development role。
- 独立 `theme pull --development` exit 0，回读与 runtime 都有 347 个文件且 relative file set 完全相同。60 个 raw byte diff 全部来自 Shopify 给 `locales/` 与 `templates/` 增加的自动生成 block comment；剥离该平台注释后 JSON 语义差异为 0。additive overlay 与 `alpha-store` 专属模板均存在，其中 overlay bytes 与输入完全一致。
- 没有执行默认认证、公司店命令、theme delete、Publish 或 Live。Preview/Editor URL 生成、本地代理和远端 readback 已证明；由于浏览器扩展不能访问指定无痕窗口，远端 Preview/Editor 的视觉验收仍为 `Cannot Claim`。

裁决实现后的 fresh experiment 不复用上述 runtime/state，并再次只使用显式个人 alias/store：

- Composer 在 declaration 后自行创建 exact 空 runtime root；真实 pull 不再因缺失 `--path` 停止。Shopify CLI 的交互式 source selection 由实验操作者确认，pull 成功后 final Prepare 完成 Dawn/overlay/store materialization。
- 店内已有另一个 Development theme 时，CLI name filter 返回的非匹配 row 被 Composer 忽略；随后 bootstrap 创建了 distinct context，read-only list 证明新旧两个 theme 都保持 development role，未误复用旧 theme。
- `theme dev` reconciliation 明确选择 local Composer artifact；本地代理主页与 additive overlay 均 HTTP 200，served/runtime overlay bytes 与输入一致，store 专属模板存在。受控 SIGINT 后 Composer 与 direct Shopify child 均被回收，端口关闭。
- 独立 explicit-theme readback exit 0；runtime/readback 均为 408 files、relative set 完全相同，60 raw JSON diffs 剥离 Shopify 自动生成头后 semantic diff 为 0，overlay bytes exact，store template present。
- 该真实 readback 随后进入 throwaway local `dev-json-backfill-plan`：24 accepted、384 rejected、22 semantic changed、2 semantic equal；`--apply` 后 24 个 Git path 全部属于 accepted target、JSON semantic mismatch=0、mode mismatch=0、remote_write=false。再 `check`/`build` 得到 Dawn 16.0.0、ready、0 finding、354-file roundtrip artifact。该 apply 不提交、不 push，也不改变 Shopify。
- 真实绝对空 Development-theme 集合仍无法在不删除个人 theme 的前提下重建，因此只证明“已有非匹配 theme → distinct bootstrap”，不扩大为“空店 list”结论。远端 Preview/Editor 视觉、真实第二个人店、Publish 与 Live 继续为 `Cannot Claim`。

missing-runtime 的三层证据冻结为：

1. source baseline `6fae358a6dcecb51dbc77ae775e2bf3fa665b850`：`internal/devworkflow/devworkflow.go:158-214` 在 runtime 缺失时直接规划 pull 到该路径；`cmd/shopify-theme/main.go:1673-1694,1868-1900` 执行该命令且不先创建目录。
2. baseline tests：`cmd/shopify-theme/main_test.go:1727-1765` 的 fake pull 自行 `mkdir -p`，因此没有覆盖真实 CLI 的目标目录前置条件。
3. runtime observation：真实 CLI 对缺失的显式 `--path` 在网络选择前 exit 1；调用方创建空目录后，同一 pull 成功，人工预置后的 Composer dev、受控停止和独立 readback 也成功。

用户已裁决以当前 Shopify CLI 的真实前置条件为新项目合同。Composer SHALL 在 preliminary Prepare 与 hydration declaration 之后、pull 之前，沿已验证 project capability 创建 exact 空 runtime root，记录 root identity，并在 child start 前再次验证；任何既存/raced final path、symlink、非目录或不安全 ancestor 都在 Shopify 前 fail closed。Pull status 0 后必须证明 root 仍是同一真实目录且递归包含至少一个 regular theme file；空目录或替换目录仍失败并保留现场。这个根行为直接替换旧假设，不做 CLI 版本探测、双路径、吞错或 legacy mode。`theme list` 不做未经证实的改动，随后用 fresh context 的 list→push→dev 实验验证。

### 6. OpenSpec 与 Git 状态

该 change 包含 `dev-runtime-orchestration` delta spec，因为 pull 前目录创建及 pull 后实际 hydration 证明改变了可观察失败顺序。完成实现、全部本地/fake 与个人 remote 验证后使用 OpenSpec native archive/sync；Preview/Editor 视觉、Publish、Live 与真实第二个人店仍可作为独立 `Cannot Claim`，不得伪装成已验证产品行为。

工作分支为 `codex/dawn-end-to-end-validation`，基于 `codex/core-product-foundation` 的 `b738db6`。允许创建本地 commits；本 change 不继承之前功能分支的 push/PR/merge 授权。

## Risks / Trade-offs

- [Dawn 许可证不是无条件开源许可证] → 原样保留许可证与来源，限制当前用途为 Shopify interoperate 实验，public release 前独立审查。
- [345 个上游文件放大仓库与测试时间] → 只导入 runtime roots，black-box 采用一次临时复制并复用已构建 binary。
- [Dawn 固定版本会落后 upstream] → 使用 tag+commit明确可复算性；升级必须通过新的 OpenSpec change 与全量回归。
- [真实店铺身份误入 Git] → tracked registry 永远中性；真实 domain 只进入 ignored 一次性 worktree，提交前做 count-only敏感扫描。
- [auth alias 指向错误账号] → 不读取现有默认认证，不使用 default session；只有用户明确确认新 alias 与个人店铺后才执行 remote child。
- [真实 CLI 要求显式 pull path 已存在] → 以 capability-relative identity proof 创建 exact 空 root，并用 TDD 覆盖 race、no-op status 0 与 retained residue；不做版本兼容。
- [theme list 的远端空集合尚不可重建] → 不修改 parser 或吞掉非零；以 fresh context 验证 exact-name miss 后的 push 分支，并保留真实全空店为 `Cannot Claim`。
- [Development theme 留在个人店] → 不调用 delete/logout；交付时明确列出留下的个人 Development theme 与其非 Live 状态。
- [Dawn upstream warning 被误判为失败或被掩盖] → error=0 是门，warning=11 是独立 baseline；任何新增 warning 作为 regression调查。

## Migration Plan

1. 先把 Cargo target path 指向尚不存在的 `composer/` 并观察 expected RED，再整体迁移 Rust modules 使 focused/full tests GREEN。
2. 写 Dawn repository black-box RED；导入固定 snapshot、第三方记录和中性自举输入后使其 GREEN。
3. 运行 local composition/build/rebuild、Theme Check 与 fake external matrix；任何产品合同冲突停止 change，不修复 Dawn 或增加兼容层。
4. 先写 pull 前目录状态与 status-0 no-op 的失败合同测试，再实现 capability-relative 创建、identity proof 与 post-pull hydration gate。
5. 在 remote hard gates 满足后，用 fresh context 运行个人 Development theme 的 list→push→dev、readback 与回流验证；再运行全量 Rust/Python/differential/OpenSpec/泄漏/许可证门并创建本地 commits。未经新授权不 push、merge 或创建 PR。

回滚是回退本功能分支的本地 commits；不修改 `main`、原功能分支、Dawn upstream 或任何公司 Shopify 资源。
