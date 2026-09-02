## Context

见 `proposal.md` 的 Why。实施基线为 Composer commit `b738db6166f2f0f61fb01db47746db4a1cde5807`；该基线的完整 Cargo suite 在新 worktree 中 exit 0。当前产品合同把项目 source 固定为根 `src/`，而 Cargo 仍从 `src/lib.rs` 与 `src/main.rs` 构建，因此只有内部代码布局需要改变。

Dawn 审计基线为官方 repository `https://github.com/Shopify/dawn.git` 的 tag `v16.0.0`、commit `bc39a7d2024f1e5c14c42f855bd3552b4913e204`。必要 locators 为 `assets/|config/|layout/|locales/|sections/|snippets/|templates/`、`config/settings_schema.json`、`.theme-check.yml` 与 `LICENSE.md`。临时合成项目观察到：Composer `check` 正确解析 Dawn 16.0.0；`build` 生成 345 个文件；Shopify CLI 4.7.1 使用上游 Theme Check 配置得到 0 error 与 11 个 warning。`/tmp` lexical alias 被 canonical output gate 拒绝，而 `/private/tmp` 成功，证明现有路径安全门不应修改。

Shopify CLI 4.7.1 的 `theme dev|pull|check` 都支持 `--auth-alias` / `SHOPIFY_FLAG_AUTH_ALIAS`。Composer 的 Shopify adapter 保留 parent environment，只覆盖自身 attribution keys，因此实验进程可以用环境变量绑定一个独立 alias，而不新增 Composer flag 或偏离冻结 argv。

## Goals / Non-Goals

**Goals:**

- 根 `src/` 成为真实、可复算的 Dawn source，Rust 仍是一个 package、一个 library target 和一个正式 binary。
- 同一 repository 能以中性配置完成 Dawn 的 check、build、重建、dev dry-run 及 fake external workflow 验证。
- 真实远程实验只能落在已由用户确认属于个人账号的 Development theme，并形成 dev、pull/readback、Preview/Editor 的分层证据。
- 第三方来源、版本和许可证可审计；公司/个人店铺身份与凭据不进入 tracked bytes、fixture 或提交日志。

**Non-Goals:**

- 不修改已归档或 current product requirements，不增加 sourcePath 兼容值、legacy mode、auth flag 或第二个 Cargo package。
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

1. 命令显式设置 `SHOPIFY_FLAG_AUTH_ALIAS=composer-personal-lab`；
2. 用户明确确认该 alias 登录的是个人账号；
3. registry 中 exact store domain 被用户明确确认是个人开发店；
4. 命令不含 `--live`、`--allow-live`、`--publish` 或现有公司 theme ID；
5. 使用 `--worktree-dev` 申请独立 Development context，避免替换其他开发主题。

任一条件缺失即停止 remote family，但本地/fake 流程继续。禁止运行 `shopify auth logout`，因为它会删除 Development themes 并可能干扰其它 CLI session。远程成功必须由随后 `theme pull --development` 的独立目录 readback 与 Preview/Editor URL 证据支持；没有 readback 不声称 remote success，没有 Publish 不声称 Live。

### 5. OpenSpec 与 Git 状态

该 change 使用 `skip_specs: true`，因为实现不改变对外 requirements。正式计划只在 proposal/design/tasks 中维护。完成全部本地、fake 与个人 remote 验证后才 archive；若个人认证或 store domain 尚未提供，change 保持 active 并把 remote、Preview/Editor、Publish、Live 标为 `Cannot Claim`。

工作分支为 `codex/dawn-end-to-end-validation`，基于 `codex/core-product-foundation` 的 `b738db6`。允许创建本地 commits；本 change 不继承之前功能分支的 push/PR/merge 授权。

## Risks / Trade-offs

- [Dawn 许可证不是无条件开源许可证] → 原样保留许可证与来源，限制当前用途为 Shopify interoperate 实验，public release 前独立审查。
- [345 个上游文件放大仓库与测试时间] → 只导入 runtime roots，black-box 采用一次临时复制并复用已构建 binary。
- [Dawn 固定版本会落后 upstream] → 使用 tag+commit明确可复算性；升级必须通过新的 OpenSpec change 与全量回归。
- [真实店铺身份误入 Git] → tracked registry 永远中性；真实 domain 只进入 ignored 一次性 worktree，提交前做 count-only敏感扫描。
- [auth alias 指向错误账号] → 不读取现有默认认证，不使用 default session；只有用户明确确认新 alias 与个人店铺后才执行 remote child。
- [Development theme 留在个人店] → 不调用 delete/logout；交付时明确列出留下的个人 Development theme 与其非 Live 状态。
- [Dawn upstream warning 被误判为失败或被掩盖] → error=0 是门，warning=11 是独立 baseline；任何新增 warning 作为 regression调查。

## Migration Plan

1. 先把 Cargo target path 指向尚不存在的 `composer/` 并观察 expected RED，再整体迁移 Rust modules 使 focused/full tests GREEN。
2. 写 Dawn repository black-box RED；导入固定 snapshot、第三方记录和中性自举输入后使其 GREEN。
3. 运行 local composition/build/rebuild、Theme Check 与 fake external matrix；任何产品合同冲突停止 change，不修复 Dawn 或增加兼容层。
4. 在 remote hard gates 满足后运行个人 Development theme、readback 与 URL验证。
5. 运行全量 Rust/Python/differential/OpenSpec/泄漏/许可证门，创建本地 commits；未经新授权不 push、merge 或创建 PR。

回滚是回退本功能分支的本地 commits；不修改 `main`、原功能分支、Dawn upstream 或任何公司 Shopify 资源。
