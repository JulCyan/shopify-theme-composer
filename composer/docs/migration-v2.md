# 迁移到配置 v2

配置 v2 明确区分 Git 根、本地主题根、本地主题 key、店铺别名和 Shopify Theme ID。CLI 遇到 v1 配置会停止并提示迁移，不静默改写源码、配置或旧计划。

先提交或备份自己的工程，再在独立目录用 `init --from <旧主题目录>` 导入。也可手动整理原工程：

1. 将共享源码放在 `theme/`，共享定制放在 `overlays/`，各店数据放在 `stores/<alias>/`。
2. 将 composer.yaml 的 version 改为 2，声明 `theme.key` 和相对 `theme.root`。store 的 theme 默认关联当前主题；不支持一条命令同时调度多个主题。
3. 将旧 exact `remote_owned` 声明迁为 `remote_owned_patterns`。项目级与店铺级保护规则取并集。
4. 原有任意层列表与 `patches: <path:hash>` 不能直接执行。以 `overlays/manifest.json` 记录选择范围，以 `overlays/patches.json` 的成熟 registry v2 记录 anchors、scope 和审阅证据，再执行 `patch check` 与 `build`。

模板和多店工程请运行 `shopify-theme-composer source`，确认列出的所有 JSON 适合共享后，将报告的 `shared_data_sha256` 写在 `theme` 下。普通产物写入 `dist/<店铺>`，离线回流需使用两个本店独立快照，详见[使用说明](usage.md#构建状态和证据)。

可执行的空治理文件由 init 创建；空 registry 并不允许未经登记替换已有源码。成熟 registry v1 与 v2 由同一个 evaluator 读取，这与旧 Composer 配置 v1 是不同的 schema。

新运行清单与冻结计划按主题身份绑定。旧计划可以 `backfill show --plan`、`deploy show --plan` 审计；旧运行用 `run show --run` 查看。新内核不会执行旧计划的 apply、recover 或 resume，也不会替用户猜测迁移后的 owner。保留旧日志、事务见证和输入，在新模型下重新规划；存在未完成旧事务时先核实原写入结果，不直接重放。

新运行记录位于主题根 `.composer/runs/<identity>/<store>/`。切换主题 key 会得到独立记录命名空间。旧 `.composer/runs/<store>/` 仍保留只读审计。构建目录和运行记录属于工程，二进制升级不清理这些目录。忽略规则由工程所有者管理。

## 已有 v2 工程的原版目录

新工程声明 `source: theme`。已有的 `source: src` 无需迁移。省略该字段时，如果只有 `src/` 就继续使用它。若 `src/`、`theme/` 同时存在，先显式选择。显式配置指向缺失目录时构建会停止。

1. 停止开发会话，核对待回流和待恢复的事务。在独立提交或副本里保留旧版。
2. 在 `theme.root` 下重命名原版目录，更新 `source`。名称只用英文字母、数字、连字符和下划线。不能与 `stores`、`overlays`、`dist`、`snapshots` 或维护目录重叠。多套主题各自设工程根。
3. Git 补丁的 `treePath` 必须与选中的原版路径一致。若有旧补丁，先保持旧目录，或在新路径保存未改的原版提交并重新审阅锚点。升级时，若基线提交仍用旧路径，传入旧原版的独立目录。
4. 用 `source`、`check`、`explain` 和两店构建确认结果。重新建立快照与计划，保留原记录供审计。既有协议标识 `direct-src` 和 owner 的 `layer: src` 保持兼容，实际路径看 `source_path`。
