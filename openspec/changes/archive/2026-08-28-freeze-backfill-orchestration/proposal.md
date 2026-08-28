## Why

Shopify Theme Composer 已具备 composition、dev 与 deploy/readback 边界，但尚不能把已确认的 deploy-side routine JSON 变化安全地规划回 source owners。现在需要冻结参考实现的 backfill 可观察合同，补齐本地反向同步闭环，同时继续把任何远程写入、PR、cursor 推进和 Live 声明留在明确的外部确认门之后。

## What Changes

- 新增唯一产品名下的 `backfill-plan` CLI，以结构化 flags 生成 cursor-to-deploy backfill plan；移除的旧 flags/alias 不恢复为兼容层。
- 通过结构化 Git argv 冻结 cursor、deploy ref、first-parent window 与 commit/path provenance；区分可自动处理的 operational routine JSON、由 artifact 吸收的路径、未知 provenance 与必须人工处理的代码/应用路径。
- 将 store-owned JSON 规划到 `stores/<store>/...`，将 direct locale JSON 规划到共享 overlay owner；删除、非法 mode/path、应用专属路径和不确定 provenance 保持 rejected/deferred，不猜测 owner。
- 使用冻结的 base/current/candidate bytes 生成结构化 semantic summary，并在 `--apply` 时先完成全批次 preflight、source/governance 与 target preimage 复验，再执行 local-only 变更；任何失败不得产生已知的部分计划写入。
- 把 report、runtime manifest、Cannot Claim、退出码、文件结果与 source stability 纳入 evidence 合同；`remote_write` 始终为 `false`，不 push、不创建 PR、不推进 cursor、不调用 Shopify 写命令。
- 在同一 capability 的后续 slice 冻结 dev snapshot JSON backfill；首个 vertical slice 先完成 CLI surface、path ownership 和最小 dry plan，再接 cursor provenance、semantic merge、apply 与完整 evidence。
- 使用中性合成 fixture、fake Git、Rust integration tests 与 Go/Rust differential tests；真实 Git remote、Shopify/auth/Connector/Preview/Publish/Live 均保持 `Cannot Claim`。

## Capabilities

### New Capabilities

- `backfill-orchestration`: 覆盖 routine JSON 与 locale 的 cursor/snapshot backfill plan、local-only apply、安全停止边界、结构化 evidence 和反向同步结果。

### Modified Capabilities

无。该能力消费既有 composition structured API，但不改变已归档 composition requirements。

## Impact

- 在单 Cargo package 内新增 backfill capability module，并扩展正式 `shopify-theme-composer` binary 的 CLI dispatch；不拆 workspace 或新增正式 binary。
- 复用现有 project/config、composition owner、runtime evidence、structured Git process 与 JSON 语义组件；依赖选择保持最小并单独盘点许可证元数据。
- 新增 OpenSpec delta、Rust unit/integration tests、Python black-box/differential harness 和中性 fixture；只读审计基线为 `6fae358a6dcecb51dbc77ae775e2bf3fa665b850`，tracked artifacts 只记录相对 locator 与脱敏合同。
- 本 change 不授权真实 Shopify、Git remote、push、PR、Publish、Live、public repository、LICENSE 或 package publication。
