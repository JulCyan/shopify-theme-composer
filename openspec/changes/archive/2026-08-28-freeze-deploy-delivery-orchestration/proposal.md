## Why

当前 Rust 产品已经能生成并验证本地多站点主题 artifact，但尚不能把 artifact、Git lineage、Shopify target、Connector 交付、readback 与结构化证据串成原系统已经验证过的 deploy 合同。现在需要先冻结 deploy 的可观察计划与安全门，再以 fake executable 和 dry-run 逐步实现完整交付流程，避免把“本地构建成功”误报为远程交付、Publish 或 Live。

## What Changes

- 新增 `deploy` 的 typed CLI、dry-run plan、source branch gate、ordered steps、确认门与结构化 report。
- 新增 deploy artifact/lineage、connected branch 同步、非 force exact-ref push、Theme Check 与失败顺序合同。
- 新增 Shopify target request/resolution、操作者声明的 Connector branch 一致性/role 复验、最小 pull readback 与 artifact bytes 比对；Shopify CLI不能提供canonical binding proof，故始终保留`binding_matched=false`与对应`Cannot Claim`。
- 明确 `local artifact`、`Git ref`、`Connector`、`readback`、`Preview/Editor`、`Publish` 与 `Live` 是不同证据层；没有对应 readback 时保留 `Cannot Claim`。
- 所有 Shopify/Git 进程先通过结构化 argv、fake executable、dry-run 与 hermetic tests 实现；本 change 不执行真实远程写入或 Publish。
- Connected remote URL按source的Unicode TrimSpace/LF规则规范化后只在当前process内做exact equality；source branch gate的raw current branch与noncanonical HEAD/origin identity、external Git/Shopify的unclassified/diagnostic stdout/stderr也只在memory内解析/比较，Plan只保留closed safe projection。Theme Check的raw version/check/message/text/JSON同样只在memory做identity与ratchet，report仅保留safe projection。这些tainted bytes不进入Plan、report、runtime、error、用户stdout/stderr或raw digest，避免内嵌credential被持久化；这是credential硬边界优先于来源原样字段/diagnostic的明确安全差异。由其它requirement明确声明的Git object/archive/theme bytes属于governed typed payload，仍可产生artifact/root/input hash，不与diagnostic output混用。
- 来源系统中不可公开的品牌化显示名称只保留通用命名规则，并改用中性 `Shopify Theme Composer` 文案；不引入旧 binary alias、迁移器或兼容模式。
- 来源runtime trace指向的non-OpenSpec evidence finalizer不迁移也不输出假command；本change保留runtime authority与`Cannot Claim`，OpenSpec-native finalization作为后续evidence slice单独审计。

## Capabilities

### New Capabilities

- `deploy-delivery-orchestration`: deploy CLI、source/Git safety gate、plan、artifact lineage、ordered execution、Theme Check、状态与结构化 evidence。
- `deploy-target-readback`: Shopify target resolution、declared Connector branch/role gate、pull readback、bytes 对比以及 Preview/Editor 证据边界。

### Modified Capabilities

无。

## Impact

- Rust 模块：project/config consumer、deploy plan/workflow、target/readback、evidence，以及外部 Git/Shopify process adapter。
- CLI：新增正式高层`deploy`能力，并保留Plan自调用的`deploy-plan`与`deploy-lineage-merge`低层步骤；dry-run可验证计划，execute仍受显式确认和远程证据门约束。
- 测试：Rust unit/integration、Python black-box/differential、fake `git`/`shopify`、filesystem artifact/readback 与 child-process teardown。
- 外部系统：Git、Shopify CLI 与 GitHub Connector 仅作为边界依赖；不会自动安装、读取认证内容或在本 change 验证阶段执行真实远程操作。
- 后续 change：backfill/反向同步仍独立实施，不在本 change 中伪装完成。
