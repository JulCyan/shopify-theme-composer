## Why

仓库根 `src/` 同时被 Cargo 默认布局和已冻结的 Shopify source 合同占用，阻止 Composer 在单仓库内以完整参考主题自举。现在需要在不改变任何产品行为合同的前提下腾出根 `src/`，并用固定 Dawn 快照验证真实规模的 composition、artifact 与外部进程边界。

## What Changes

- 将单 Cargo package 的 Rust 实现从根 `src/` 一次性迁移到 `composer/`，通过 Cargo target path 保持 package、crate、binary、CLI、JSON、exit status 与副作用合同不变；不保留旧目录或兼容入口。
- 固定 Shopify Dawn `v16.0.0`、commit `bc39a7d2024f1e5c14c42f855bd3552b4913e204`，只把标准 Theme runtime roots 放入根 `src/`，并单独保留上游许可证与来源记录。
- 使用中性 `alpha-store` / `beta-store` 配置建立单仓库自举输入，验证 `check`、`build`、重建删除、artifact hash、evidence 与本地 Theme Check。
- 以 Dawn artifact 运行 fake Shopify/Git 的 dev、deploy、readback 与 backfill 实验；真实远程实验仅允许显式个人 auth alias 与显式个人开发店同时存在，禁止默认认证、公司店、Publish 与 Live。
- 采用真实 Shopify CLI 4.7.1 已确认的显式 `--path` 合同：Composer 在 declaration 之后以 capability-relative、fail-closed 的方式创建并证明 exact 空 runtime root，再执行 pull；status 0 后还必须证明同一目录已实际获得主题文件。该行为直接替换旧假设，不增加版本探测或兼容层。
- 撤回尚不能独立复现的“零匹配 Development theme 查询必然非零”判断：保留现有 status-first 与 exact context-name 解析合同，通过新的真实零状态实验验证 list→push→dev，不以吞错绕过失败。
- Dawn 自身在 Shopify CLI 4.7.1 + 上游 `.theme-check.yml` 下的 0 error / 11 warning 记录为 baseline debt，不通过修改 Composer 或放宽门槛消除。

## Capabilities

### New Capabilities

无。本 change 增加自举语料、验证证据和内部目录重构，不新增产品能力。

### Modified Capabilities

- `dev-runtime-orchestration`：missing-runtime hydration 在 pull 前安全创建 exact 空目录，并在 pull 后验证目录 identity 与实际 hydration；Shopify argv、失败状态保留、two Prepare 和 late suffix 顺序保持不变。

## Impact

- 代码布局：`src/**/*.rs` 迁至 `composer/**/*.rs`，`Cargo.toml` 显式指定 library 与 binary target。
- 主题语料：根 `src/` 改为固定 Dawn runtime snapshot；新增中性 registry、overlay/store 输入及第三方来源文件。
- 测试：新增 Dawn 黑盒/实验入口并复用现有 Rust、Python differential、fake executable 与 OpenSpec 门。
- 外部系统：本地 Theme Check 不需要 Shopify store；个人开发店的两轮实验各留下一个非 Live 的 Development theme，并在 ignored 目录完成独立 readback 与 throwaway local backfill；未触及公司账号、theme delete、Publish 或 Live。
