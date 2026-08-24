## Why

当前 `theme-composition` 只冻结本地 composition 与 replacement artifact；`dev` 尚无可实施的 Rust 行为合同。现在需要以固定基线 `6fae358a6dcecb51dbc77ae775e2bf3fa665b850` 的必要源码、测试和中性 fake/oracle 观察为证据，先冻结现有 dev 编排，再开始任何 production 实现。

## What Changes

- 新增唯一 `shopify-theme-composer dev` 的 flags、错误类别、启动顺序、stdout/stderr/exit 与三行 dry-run artifact matrix 合同。
- 冻结 missing-runtime hydration、preserving runtime materialization、`shopify.theme.toml`、unique worktree Development theme、watch/rebuild/runtime JSON 与 direct-child supervisor 的可观察行为。
- 冻结四类 Shopify CLI structured argv、project-root cwd、inherit/capture stdio、环境继承及两项脱敏 agent metadata；metadata 是经批准的 identity sanitization divergence，不复制旧 identity。
- 忠实保留 late wrong-suffix rejection、single-decode permissive JSON、existing-runtime dry-run 写入、ordinary-return watcher non-join、direct-child-only signal/kill 等现有边界，不借重写修正。
- 以 Rust/Cargo tests、临时 PATH fake Git/Shopify 与可选差异 harness 验证；所有真实 Shopify/auth/network/remote 结果保持 `Cannot Claim`。
- 不实现 early suffix fix、strict JSON、global dry-run filesystem purity、all-path watcher join、process-group/descendant cleanup、真实 PTY allocation、deploy、readback 或 backfill。

## Capabilities

### New Capabilities

- `dev-runtime-orchestration`: 本地 dev runtime 准备、Shopify CLI 编排、worktree Development 生命周期、watch 收敛及 direct-child supervision 的已审计合同。

### Modified Capabilities

- 无；现有 `theme-composition` current requirements 不在本 change 中修改。

## Impact

- 后续实现预计在单一 Cargo package 内扩展 CLI、dev orchestration、preserving materialization、Shopify process adapter、watcher 与 direct-child supervisor；不新增 Cargo workspace、async runtime、shell launcher 或 PTY 层。
- Unix signal 方案计划使用 `signal-hook` safe pending iterator，并为已有 `rustix` 启用 `process` feature 以只向 direct child 转发信号；非已验证平台 fail-closed。
- 测试只使用 `alpha-store`、`beta-store`、`example.myshopify.com`、合成 Development ID 与 fake executable，不执行真实 Shopify、Git write/remote 或网络动作。
- `signal-hook`、新增 feature 及全部传递依赖仍须进入 public release 前的独立许可证与第三方依赖审查；本 change 不创建 LICENSE。
