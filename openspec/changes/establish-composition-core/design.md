## Context

见 `proposal.md`。本设计只实现 `specs/theme-composition/spec.md`，但单 package 边界必须允许后续以独立 OpenSpec changes 加入 dev、deploy、readback、backfill 与 diagnostics，而不重建 CLI 或 artifact authority。

### 治理与公开边界

- 相关组织已明确要求把该通用系统推进为开源项目；当前个人 private repository 是公开发布前的隔离开发与审查区，不是资产归属规避机制。
- 授权范围是对已验证通用方法和可观察行为进行来源可审计的独立实现，不包含复制组织专属代码、注释、内部文档、业务 fixtures、真实店铺/账号信息或凭据。
- 任何第三方源码、依赖和工具仍按各自许可证与版权条件独立审查；不能由开源目标反推“可直接复制”或“已满足许可证”。
- 本阶段不选择 LICENSE、不创建 public repository、不 push。LICENSE 选择、第三方版权/依赖清单、脱敏扫描结果与最终 public release 授权是四个独立的公开前 gate。

### 审计基线与来源定位

- 参考基线：`6fae358a6dcecb51dbc77ae775e2bf3fa665b850`。
- Graphify：`graphifyy 0.9.48`，仅对 56 个筛选后的 Go 代码文件执行 `extract --code-only --no-cluster`；raw graph 保存在项目外临时目录且不提交。
- 人工确认 locator：
  - `internal/storeconfig/config.go`：registry path、strict parse、required field、store identity 与 canonical path gate。
  - `internal/overlaymanifest/manifest.go`：manifest exact schema、payload path、store scope 与 selection。
  - `internal/overlay/materialize.go`：frozen inspection、layer precedence、preflight、owner evidence、output containment 与 replacement publish。
  - `internal/overlay/artifact.go`：theme tree path/mode contract 与 `theme-tree-sha256-v2`。
  - `internal/overlay/overlay_test.go`、`internal/overlay/materialize_test.go`：stale deletion、rollback、symlink、mode 与 replacement behavior。
  - `internal/projectcheck/check.go`：registry → theme validation → overlay inspection 的失败顺序与 machine report shape。
  - `cmd/shopify-theme/main.go`、`cmd/shopify-theme/main_test.go`：`check`/`build` flags、stdout/stderr 与退出状态。

Graphify 的 EXTRACTED/INFERRED 关系只用于找到上述入口；规范条目均由当前 source、test 或合成 fixture 的可执行观察确认。没有复制参考源码、注释、module path、fixtures 或业务数据。

## Goals / Non-Goals

**Goals:**

- 用一个 Rust package 和一个正式 binary 建立 config → frozen plan → replacement artifact → evidence 的完整本地 vertical slice。
- 让 plan 成为 artifact bytes、owner、mode 与 root hash 的唯一 authority；materializer 不重读输入。
- 保留 Go 合同中的 failure ordering、exit 1、store-scoped output、stale deletion、rollback 与 stable JSON 语义。
- 从第一天建立长期能力边界：`project/config`、`composition/materialization`、`evidence` 与 `external process` 是独立责任，CLI 只做适配。

**Non-Goals:**

- 本 change 不实现非空 patch entry 的 Git locator/evidence evaluator；遇到 entry 必须明确 fail-closed，后续 change 在 just-in-time audit 后替换该临时 current behavior。
- 不实现 dev、deploy、Shopify target/readback、backfill、Git lineage、PTY 或 signal forwarding；也不创建空 module/stub。
- 不支持 legacy registry、旧 binary alias、配置迁移或第二套 spec/plan 文档。
- 不安装或调用 Shopify CLI/Git，不读取认证状态，不执行远程写入。

## Decisions

### 1. 单 package 模块化单体

`src/lib.rs` 导出可测试的 product API；`src/main.rs` 只把进程 I/O/exit 交给 `cli`。实际实现按责任拆为：

- `project`：registry 类型、strict parse、store resolution 与 canonical path gate。
- `composition::tree`：安全扫描、frozen bytes/mode、owner 与 root hash。
- `composition::manifest`：overlay manifest/empty registry selection。
- `composition::plan`：不可变 plan、preflight、findings 与 machine report。
- `composition::materialize`：contained replacement transaction。
- `evidence`：稳定 wire structs 与 JSON serialization。

后续 changes 在同一 package 内增加 `external`、`dev`、`deploy`、`backfill` 与 `readback`；这些模块消费 composition/evidence contracts，不反向决定 source semantics。替代方案是 Cargo workspace/多 crates 或按参考 package 一比一拆分，都会提前固定依赖边界并增加审查面，因此拒绝。

### 2. 最小、成熟的同步 Rust 栈

- Rust 1.98.0 stable，edition 2024；`rust-toolchain.toml` 固定 toolchain 与 `rustfmt`/Clippy。
- `clap` 4.x 负责结构化 argv；不拼接 shell。CLI adapter 显式保留顶层 help=0、命令 help=1 的冻结退出语义。
- `serde`/`serde_json` 负责 exact wire schema；`serde_yaml_ng` 0.10 是保守维护的 serde-yaml continuation。解析前先走 YAML event/value duplicate/credential scan，derive 使用 `deny_unknown_fields`。
- `sha2` 只实现已冻结 SHA-256；`thiserror` 维护可分类错误链。
- `cap-std` 4.x 把用户给定的 theme root 在单一 ambient 边界打开为目录 capability；后续目录枚举、子目录打开、metadata 与文件读取都相对该 capability 完成，并配合 open 前后 identity 检查拒绝 symlink 与替换竞态。它只服务已审计的 filesystem 安全合同，不扩展产品流程；其许可证与传递依赖仍进入 public release 前的独立第三方审查。
- composition 同步执行，不引入 async runtime。外部长进程所需 signal/PTY crate 必须在对应 behavior audit 后选择。
- Rust integration tests 使用标准 `Command` 与 `tempfile`，Python 使用标准库 `unittest`，避免为测试安装全局 pytest。

替代方案包括已弃用 `serde_yaml`、自写 CLI parser、async-first runtime 或多套 error/report 框架；它们分别带来维护、安全或无行为收益的复杂度，因此拒绝。

### 3. Plan 冻结 bytes，materializer 不重读 source

安全 scanner 在 plan 阶段按排序目录遍历；对每个 entry 使用 symlink metadata、打开后 metadata、完整 read 与二次 verification read，冻结 bytes 与 Git mode。Plan 生成 `BTreeMap<path, FrozenFile>`，按 source → overlay → store 应用覆盖，并同时生成 `MaterializedOwner`。

当前 slice 只在 Unix 上以 dev/ino/mode/size/mtime 证明 root、directory 与 file identity；非 Unix 在读取输入树前明确 fail-closed，直到后续独立审计出等价 platform identity，不把固定普通 mode 冒充为安全扫描支持。

materializer 只消费 plan 的 frozen files。这样能够测试“plan 后修改 source 不改变本次 artifact”，也避免检查与写入之间重新解释配置。直接在 build 时递归 copy 的替代方案无法提供该一致性边界，因此拒绝。

### 4. Stable hash 与 JSON 是公开机器合同

根 hash 精确使用 `theme-tree-sha256-v2`，文件 mode 归一为 `100644`/`100755`。所有数组先按 path/patch/finding key 排序，JSON 使用确定字段名、两空格缩进和结尾换行。绝对临时路径只在 wire contract 允许的位置出现；differential tests 对机器相关 path 做字段级 normalization，不进行脆弱的全字节比较。

2026-08-24 的 just-in-time audit 在固定 baseline 上用中性输入复现了 adjacent-window prefix check 的缺陷：`assets/a`、`assets/a-aux`、`assets/a/b` 被错误接受，虽然 ancestor file 无法安全 materialize。用户明确授权 option B，把它记录为参考缺陷并由 Rust 拒绝任意 ancestor-file prefix collision；这是有意、可测试的安全修正，不复制参考源码。Path fidelity 仍按可执行观察保持：拒绝 NUL、LF 与 backslash，不额外拒绝 CR。

### 5. Replacement transaction 与恢复顺序

materializer 先验证输出相对 project root、首 segment、末 segment/store、输入层 overlap 和 symlink ancestor。随后在输出 sibling 创建 stage 与独占 lock：

1. 以 `create_new` 获得 lock；已有 lock 时 fail-closed。
2. 把全部 frozen files 写入 stage，设置 mode，同步文件和目录。
3. 重扫 stage 并验证 root hash。
4. 若旧 output 存在，rename 为 backup；rename stage 为 output。
5. publish 已 commit 后清理 backup；清理失败返回 warning/error但不得把已提交 artifact 说成未发布。
6. commit 前失败删除 stage；旧 output 已进入 backup时优先 restore。

测试通过注入 transaction hook 触发每个 failure stage。直接删除旧目录后 copy 会破坏 rollback，原地覆盖会保留 stale 文件，均拒绝。

### 6. Differential harness 不把来源项目变成依赖

Python differential test 只接受环境变量 `SHOPIFY_THEME_COMPOSER_GO_ORACLE` 指向本地、已固定 SHA 构建出的参考 binary；未设置时测试明确 skip，不下载、clone 或读取来源 repo。开发验证会在项目外临时快照构建 oracle 并实际运行 common-contract fixture。公开仓库只保留中性 fixture 与字段 normalization 逻辑。

## Risks / Trade-offs

- [首个 slice 暂不解释非空 patch registry] → 明确 exit 1，绝不把未知 entry materialize；下一个 composition change 必须先审计 locator/evidence evaluator再修改 current spec。
- [跨平台 filesystem metadata/rename 语义不同] → 当前 scanner 只支持并验证 Unix identity/mode；非 Unix 在读取输入树前 fail-closed，等待独立 platform identity 审计，不能由 CI compile 或固定普通 mode 推导安全支持。
- [YAML parser 对 duplicate key 的默认行为漂移] → 先做独立 duplicate/credential key scan，再做 typed deserialization，并用 contract fixture固定。
- [atomic rename 后 backup cleanup 失败] → report 区分 committed artifact 与 cleanup warning，测试两种状态；不重写成功事实。
- [differential oracle 属于私有来源] → oracle 路径只存在于运行环境，raw output与源码快照永不提交；泄漏扫描覆盖新仓库全部 tracked bytes。

## Migration Plan

这是全新 private 本地项目，没有旧 binary 或配置迁移。实施顺序为：原生 OpenSpec change → RED contracts → Rust vertical slice → Python black-box/differential → strict validation → OpenSpec native archive。若验证失败，保留 change 为 active；`openspec/specs/` 不同步未验证行为。回滚仅需回退本功能分支 commit，不修改参考项目或任何远端。
