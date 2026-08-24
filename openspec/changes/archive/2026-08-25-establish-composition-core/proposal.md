## Why

Shopify Theme Composer 需要先把多站点主题的 source、overlay 与 store-specific 输入冻结为可审计、可复算的 composition 行为合同，再以 Rust 建立首个可验证的端到端能力。这个 change 限定在本地文件系统与只读 Git resolver 启动边界内，为后续 dev、deploy、readback 与 backfill 提供同一份 artifact 事实，而不提前声称那些远程能力已经实现。

本项目由相关组织明确要求推进为开源项目；当前个人 private repository 是公开发布前的隔离开发与审查阶段，不是规避归属或隐藏来源。该授权事实不等于允许复制专属内容，也不替代 LICENSE、第三方版权与依赖、脱敏扫描及最终 public release 的独立审查。

## What Changes

- 建立单 Cargo package、单 `shopify-theme-composer` binary 的模块化单体骨架，并阻止 Cargo 意外 publish。
- 读取并严格验证当前 YAML 项目/store registry；只接受规范路径、单一 golden store、明确 enabled 与 rollout 状态，不增加旧配置兼容入口。
- 按固定 `src -> selected overlays -> stores/<store>` 顺序生成不可变 composition plan；拒绝越界路径、symlink、非普通文件、控制文件泄漏、非法 JSON 与未归属的冲突。
- 以 captured short-command process adapter 和结构化 argv 启动只读 Git resolver，冻结 repository/worktree root、git-dir、common-dir 与 `sha1`/`sha256` storage object format identity。
- 以 replacement artifact 语义把 plan 原子 materialize 到 store-scoped `.runtime` 或 `dist` 路径，受管文件覆盖旧文件，旧 artifact 中未再出现的文件被移除。
- 生成稳定排序的结构化 JSON evidence，并由 `CompositionPlan` API 提供逐文件 owner/hash/mode 与 `theme-tree-sha256-v2` 根 hash；`check --json` 不序列化 materialized owners，plan 阶段保持无 materialization 副作用。
- 使用 Rust unit/integration tests、Python CLI black-box tests 和可选 Go oracle differential tests冻结 stdout/stderr、退出状态、artifact bytes、deletion 与 hash 合同。
- 本 change 不调用 Shopify CLI、shell、Git write/remote、网络或任何远程 API；composition 只执行已审计的只读 Git resolver 启动。dev、deploy、target/readback、backfill 和完整 diagnostics 分别由后续 just-in-time audit change 实现。
- 保持 private 且不添加 LICENSE；公开前必须分别完成许可证选择、第三方版权/依赖、来源脱敏与发布授权审查。

## Capabilities

### New Capabilities

- `theme-composition`: 多站点项目配置、overlay 选择、composition plan、artifact materialization 与本地结构化 evidence 的可观察合同。

### Modified Capabilities

无。

## Impact

- 新增 Rust CLI、composition/project/evidence 模块、Cargo 原生测试与 Python 黑盒/差异测试。
- 新增 OpenSpec change artifacts；`openspec/specs/` 在实现验证和原生 archive 前保持为空。
- 运行时除只读 Git resolver 启动外，只写用户明确指定且通过 containment 检查的项目内 `.runtime/<...>/<store>` 或 `dist/<...>/<store>`；不会触达 Shopify、Git write/remote、网络、Connector、Publish 或 Live。
- 本 change 只建立可审计的独立实现与中性合成 fixtures；不会引入组织、品牌、真实店铺、账号、内部命名、业务数据、凭据或参考项目的专属代码与文档。
