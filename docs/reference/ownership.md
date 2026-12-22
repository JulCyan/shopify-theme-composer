# 文件归属与 Editor 保存

用 `make explain STORE=alpha FILE=templates/index.json` 查看实际来源、被覆盖的原版、静态引用、Section 与 block 实例 ID 和使用同一文件的店铺。查询 `sections/store-message.liquid` 可以反查本店的 JSON 模板。动态 Liquid、应用和浏览器中的实际渲染需另行确认。归属不明时保留文件，不能凭静态引用为空删除组件。

## 三层组合

1. `theme/` 是跨店共享的原版。远端持有的路径受项目级和本店 `remote_owned_patterns` 的共同保护。
2. `overlays/` 按 [manifest](../../overlays/manifest.json) 选择新增文件。覆盖已有路径或直接改原版需要[登记与审阅](../guides/adopt.md#升级原版)。
3. `stores/<alias>/` 提供店铺 JSON。同路径按整份文件选用，不逐字段拼接。店铺语言包需保留仍在使用的键。没有店铺副本时，先确认共享文件是否适合所有店。

直接编辑原版会影响使用该文件的所有店铺。`patch check` 核验登记项，无法识别所有未登记、无标记的直接编辑。请保留可信的原版提交，使用 `git diff <原版提交> -- theme/` 对照，并单独检查未跟踪的文件。自定义 `source` 时替换路径。共享数据摘要只覆盖报告中的 JSON。

**常见例子**。alpha 已有 `stores/alpha/templates/index.json`，所以在 `theme/templates/index.json` 修改标题不会改变 alpha 的首页。若只想让 beta 获得不同的翻译，可以从可信的共享语言包复制整份至 `stores/beta/locales/`，保留文件名和格式，再改目标键。重建两家店，比较原有 alpha 文件和新的 beta 文件。

## 权限按操作判断

所有允许写入的操作仍需核对归属、当前内容、基线和授权。默认开发会话只预演。

| 文件 | 补店 | 活动 Editor 写回 | 显式快照 | Connector 历史 |
|---|---|---|---|---|
| 设置值、普通模板、分区组 | 原版只补缺 | 已有可写归属或获准新增 | 审阅本店目标 | 按提交来源和路径核对 |
| 店铺 locale | 不复制 | 仅既有可写归属 | 拒绝 | 不能绕过店铺遮盖改共享层 |
| 共享 locale | 不复制 | 只允许既有可写的公共新增 | 拒绝 | 仅限已选共享归属或获准新增 |
| `config/settings_schema.json` | 不复制 | 禁止 | 单独审阅共享变更 | 拒绝 |
| `sections/*.context.*.json` | 不批量补 | 复验既有归属，不自动新增 | 不自动接管 | 单独核对 |
| 上下文模板 | 按模板规则 | 检查父模板和实际归属 | 按模板审阅 | 逐路径核对 |
| Liquid、CSS、JavaScript | 不复制 | 不自动写回 | 保留源码控制 | 不自动接管 |

文件可写仍需保护应用子树。含 `@app`、`shopify://apps/` 节点的新增、移动、删除父节点等变化须审阅。区域模板继承的应用区块也受保护。若 `block_order` 或 `order` 改变应用区块或其祖先的位置，也要审阅。没有触碰受保护节点的普通文案可继续按原归属处理。平台结构见 [JSON 模板](https://shopify.dev/docs/storefronts/themes/architecture/templates/json-templates)、[分区组](https://shopify.dev/docs/storefronts/themes/architecture/section-groups)和[设置值](https://shopify.dev/docs/storefronts/themes/architecture/config/settings-data-json)。
