## MODIFIED Requirements

### Requirement: missing-runtime hydration、two Prepare 与 late suffix

系统 SHALL 使用 hydration argv exact `theme pull --store <shopify-store> --path <absolute-runtime-root> --no-color`。Initial `Lstat` 仅以 not-exist 判 required；existing directory 跳过，file/symlink 拒绝。

| Missing-live phase | Required action |
|---:|---|
| 1 | initial hydration plan 冻结 required/command/remote-read |
| 2 | independent preliminary `Prepare(DryRun=true)` 完整重读/evaluate；missing runtime 不 materialize 但可写 TOML/state |
| 3 | 丢弃 preliminary Plan，flush hydration declaration |
| 4 | 沿已验证 project capability 逐级检查/创建缺失目录，以 mode `0755` exclusive 创建 exact 空 runtime root，并冻结其 real-directory identity；既存/raced final path、symlink、非目录或 unsafe ancestor 必须在 Shopify 前 fail closed |
| 5 | child start 前重验同一 root identity，执行 pull |
| 6 | status 0 后重验 root 仍为同一 real directory，且其递归 tree 至少包含一个 regular file；missing、empty、file、symlink 或 replaced identity 均失败 |
| 7 | independent final `Prepare(DryRun=false)` 重新读取 registry/source/governance并 wins/fails，preserving publish |
| 8 | 仅把 initial hydration required/command/remote-read 覆盖到 final Plan |

Source/registry 在两个 Prepare 间改变时 final re-read 必须观察 later state；不得复用 preliminary Plan。目录创建、pull nonzero/start failure 与 status-0 invalid/no-op root 都保留已创建或 partial tree 和真实 status；不自动 cleanup/rollback hydration artifacts。TOML final symlink 在 phase 2 任何目录/remote effect 前失败。Contained wrong-suffix 保持 TOML→hydration declaration→empty-root creation→pull→retained tree→final materialization suffix reject→0 dev。

#### Scenario: final evaluation wins
- **GIVEN** fake pull 在两个 Prepare 间修改 managed source 或 registry
- **WHEN** final Prepare
- **THEN** final runtime/report 使用 later state，preliminary Plan reuse mutant 失败，而三 hydration fields 仍来自 initial plan

#### Scenario: pull receives exact empty root
- **GIVEN** initial runtime root 及其部分安全 ancestors 缺失
- **WHEN** Composer flush hydration declaration 并准备执行 pull
- **THEN** Shopify child 观察到 exact runtime root 已是 mode `0755` 的空 real directory，且 argv 保持冻结值

#### Scenario: creation race precedes remote
- **GIVEN** final runtime path 在 initial plan 后被并发创建、替换为 symlink/非目录或 ancestor 变得不安全
- **WHEN** Composer 尝试 capability-relative 创建并证明 root
- **THEN** 以 categorized status 1 fail closed，pull/list/push/dev count 全 0，现场保留供人工处理

#### Scenario: status0 runtime gate
- **GIVEN** pull status 0 但 runtime missing/empty/file/symlink、identity 被替换或递归 tree 没有 regular file
- **WHEN** post-child gate
- **THEN** retained local path、0 dev、status 1 与 manual cleanup category

#### Scenario: late wrong suffix
- **GIVEN** contained out 末级不等于 alpha-store 且 initial missing
- **WHEN** live dev
- **THEN** TOML、empty-root creation 和一次 pull 先发生，tree retained，suffix error 后 0 dev

#### Scenario: TOML symlink precedes remote
- **GIVEN** final `shopify.theme.toml` 是 symlink
- **WHEN** preliminary Prepare
- **THEN** startup artifact unsafe，runtime root 未创建且 pull/list/push/dev count 全 0
