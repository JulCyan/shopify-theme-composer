# Shopify Theme Composer 协作入口

- 开始工作先读取 `openspec/config.yaml`、相关 `openspec/changes/<change>/` artifacts，以及已归档同步到 `openspec/specs/` 的当前行为。
- OpenSpec 是唯一规范系统；不要创建第二个 `specs/`、constitution、ADR 或 `docs/superpowers/` 计划目录。
- 产品核心、正式 CLI 和运行逻辑使用 Rust，并保持单 Cargo package、单正式 binary。
- 先冻结可观察行为，再按 RED → GREEN → refactor 实施；不得凭命名或历史文档猜测行为。
- 所有 fixture、示例与日志使用中性合成数据，禁止写入来源组织、品牌、store、域名、theme ID、人员或凭据。
- Shopify CLI 与 Git 只能通过结构化 argv 调用；默认使用 fake executable、fixture 和 dry-run，不执行真实远程写入。
- local、artifact、deploy、readback、Connector、Publish 与 Live 证据必须分层陈述，未执行的远程层级标记为 `Cannot Claim`。
- commit message 使用 `type(scope): 中文描述`；push、merge、rebase、Publish 与首次远端仓库创建需要单独确认。
