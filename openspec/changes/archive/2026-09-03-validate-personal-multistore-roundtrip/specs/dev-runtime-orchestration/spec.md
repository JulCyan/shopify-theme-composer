## MODIFIED Requirements

### Requirement: Shopify process argv、cwd、env 与 stdio

系统 SHALL 只使用structured `std::process::Command`，无shell、PTY、process group/session/pre-exec。四类argv exact：

1. `theme pull --store <shopify-store> --path <absolute-runtime-root> --no-color`
2. `theme dev --environment <environment> [--theme <explicit-theme>] --path <absolute-runtime-root> --nodelete --theme-editor-sync --port <port> --live-reload <mode> --no-color`
3. `theme list --store <shopify-store> --json --no-color`
4. `theme push --environment <environment> --path <absolute-runtime-root> --development --development-context <context> --nodelete --json --no-color`

List SHALL request the complete theme collection without `--role` or `--name`; after child status success, the typed Development parser SHALL select only exact context name、role `development`、nonempty decimal ID且恰一 match。成功摘要和 retained-state recovery guidance SHALL 同样输出 exact `shopify theme list --store <shopify-store> --json --no-color`，不得建议已移除的 server-side filters。Unique allocation把`--theme <id>`追加到dev argv末尾。Cwd均selected project root；parent env inherited，仅下列keys last-wins override且不`env_clear`：INFO=`n:shopify-theme-composer|v:<CARGO_PKG_VERSION>|p:none|m:none`；hydration IDS=`s:shopify-theme-composer|r:dev-runtime-hydration`；其它family IDS=`s:shopify-theme-composer|r:dev-hot-reload`。Version为compiled package version，`i` omitted。

Pull/dev inherit stdin/stdout/stderr；list/push inherit stdin/stderr且capture stdout，即使nonzero仍保留captured output。Declarations先flush。Missing executable只在对应family execution point出现。List 的真实 nonzero status 仍为失败；系统 MUST NOT 通过匹配 Shopify CLI stderr、忽略 status 或版本分支把错误转换为空集合。

#### Scenario: four process families
- **GIVEN** fake executable
- **WHEN** 各family执行
- **THEN** exact argv/cwd/env/stdio与capture/inherit semantics成立，无shell/PTY/group，list argv不含role/name filters

#### Scenario: zero Development collection bootstrap
- **GIVEN** Shopify完整theme collection调用status0，rows只包含non-Development roles且没有exact context
- **WHEN** worktree Development lookup解析该collection
- **THEN** 非匹配rows被忽略，系统恰执行一次Development push再启动dev，且不执行delete或Publish

#### Scenario: lifecycle guidance mirrors the executable list contract
- **GIVEN** Development theme lookup成功，或lookup/bootstrap失败后保留本地状态
- **WHEN** 系统输出成功摘要或人工恢复提示
- **THEN** list命令为exact完整collection argv，包含`--json --no-color`且不含`--role`/`--name`

#### Scenario: list nonzero remains terminal
- **GIVEN** 无过滤完整theme collection调用因network、auth或其它真实错误返回nonzero
- **WHEN** worktree Development lookup处理child结果
- **THEN** 系统保留已产生的本地证据并返回categorized failure，push/dev count均为0

#### Scenario: missing executable execution point
- **GIVEN** existing runtime local Prepare成功但无Shopify executable
- **WHEN** family开始
- **THEN** prior local artifacts/declarations保留，在该execution point返回status1
