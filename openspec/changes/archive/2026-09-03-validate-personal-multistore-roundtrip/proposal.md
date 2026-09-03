## Why

此前 Dawn 验证只在一个个人开发店完成真实 `dev → readback → backfill`，因此真实远程多店仍为 `Cannot Claim`。现在两个相互独立、由用户确认属于个人账号的开发店均可通过显式个人 auth alias 访问，其中中性 `beta-store` 目标在预检时恰好没有 Development theme，可以补齐绝对空集合的 bootstrap 证据。真实观察同时证明 Shopify CLI 对带 Development role filter 的零集合查询返回非零状态，与当前 bootstrap 预期冲突，因此本 change 还要修正该根行为。

## What Changes

- 在 ignored 一次性实验仓库中把中性 `alpha-store`、`beta-store` 分别绑定到两个个人开发店；真实 domain、账号、theme ID 与密码不得进入 tracked bytes。
- 对两个 store 各自执行 missing-runtime hydration、composition、Development context lookup/bootstrap、`theme dev`、本地 HTTP smoke、受控停止和独立 explicit-theme readback。
- 对两个 readback 分别计算 raw/semantic diff、artifact/overlay/store-specific 隔离证据，并在 throwaway local Git 仓库运行 backfill plan/apply/rebuild。
- 比较两个 store 的 context、theme ID、artifact hash、readback tree 与回流路径，证明没有跨店复用或污染。
- 将 Development lookup 改为读取成功的完整 theme JSON collection，再由 Composer 按 exact context 与 role 过滤；不解析特定版本的错误文本，也不把真实 list/network/auth 非零转换为成功。
- 只记录脱敏结构化证据；不使用默认认证或公司店，不执行 theme delete、Publish、Live、Connector 或 deploy。
- 通过 RED→GREEN 合同和真实零集合店验证有意偏离已确认存在缺陷的 Go argv；不修改测试来掩盖，也不增加兼容层。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `dev-runtime-orchestration`：Development lookup 不再把 `--role`/`--name` server-side filters 交给 Shopify CLI；成功完整列表由 Composer 做 exact role/context 筛选，真实非零仍 fail closed。

## Impact

- Tracked 影响包括 OpenSpec delta、Development list process adapter、生命周期合同与必要的中性验收测试。
- 本地影响限于 ignored/temp 实验仓库、runtime、readback 和日志。
- 远端影响限于两个个人店各自的非 Live Development theme；Development theme 将保留供后续复验，不执行删除。
