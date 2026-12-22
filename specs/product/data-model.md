# 一份主题文件从哪里来，改动写到哪里

假如你在 `dist/alpha/templates/index.json` 里看到了「周末配送」，想把它改成「周六配送」，应该改哪个文件？

在仓库根目录运行 `make explain STORE=alpha FILE=templates/index.json`。`FILE` 填的是主题内的相对路径。下面是这次查询的部分结果。

```json
{
  "source": "stores/alpha/templates/index.json",
  "shadowed": "theme/templates/index.json",
  "affected_stores": ["alpha"],
  "editor_writable": true
}
```

- `source` 指出实际采用的文件。这里应改 [alpha 首页](../../stores/alpha/templates/index.json)。
- `shadowed` 是被盖住的[原版首页](../../theme/templates/index.json)。改它无法替换 alpha 已有的首页。
- `affected_stores` 列出使用同一份源文件的店。无法检查的店会单列在 `unknown_stores`。
- `editor_writable` 表示该文件允许接收编辑器的改动。真正写入前，还要检查内容、冲突和写入授权。

## 同一个文件出现了两次，用哪一份

构建 alpha 时，Composer 依次查看三个地方。这里的目录都相对于本套主题的根目录。

| 位置 | 放什么 | 示例中实际采用的文件 |
|---|---|---|
| [`theme/`](../../theme/) | 各店共用的原版 | [首页封面组件](../../theme/sections/cover.liquid) |
| [`overlays/`](../../overlays/) | 公共新增文件，或经过审阅的同名替换 | [公告栏组件](../../overlays/sections/store-message.liquid) |
| [`stores/alpha/`](../../stores/alpha/) | alpha 自己的页面、分区组、设置值和翻译 | [首页](../../stores/alpha/templates/index.json)和[页眉](../../stores/alpha/sections/header-group.json) |

店铺 JSON 会整份替换同路径的共享文件，缺少的字段不会从原版自动补齐。例如，想只改一个翻译词条，也要在该店的语言文件中保留其他仍需使用的词条。没有店铺副本时，才会沿用适用的共享文件。

[公共定制清单](../../overlays/manifest.json)决定哪些文件适用于哪些店。要替换原版中的同名文件或直接修改原版时，在 [patch 登记表](../../overlays/patches.json) 中记录原版、修改版、适用店铺和审阅依据。构建前会一起核对这些文件的版本和来源。直接修改原版且没有留下登记或标记时，工具可能无法发现。请另用可信的原版提交比对。[替换示例](../../composer/internal/starter/docs/patches.md)

## 配置里的几个名字怎么区分

| 名称 | 解决的问题 | 示例 |
|---|---|---|
| `--root` | 去哪个工程找 `composer.yaml` | 在仓库根运行时默认为当前目录 |
| `project` 和 `theme.key` | 如何标识本地工程和主题 | [示例配置](../../composer.yaml)中二者都叫 `storefront` |
| `theme.root` | 从配置所在目录往下，哪一层放这套主题的输入和输出 | `.` 表示和配置在同一层 |
| `source` | 哪个子目录存放原版 | `source: theme` 选中 `theme/` |
| `--store` | 选择配置中的哪家店 | `alpha` 默认选择 `stores/alpha/` |
| `domain` 和 Theme ID | 远端具体是哪家店、哪份主题 | 示例域名仅用于本地演示。开发预览按 `context` 查找目标，最终核对实际 ID |

一份 v2 配置对应一套主题，可以声明多家店。另一套主题用另一个工程目录，通过 `--root` 切换。Git 仓库根目录可以在工程上层。Git 中的文件使用仓库相对路径，本机运行记录还会核对实际工作目录。

显式指定的 `source` 适用于构建、监听、升级和写回。目录缺失时操作停止。旧工程只有 `src/` 时可以继续使用它。若 `src/` 和 `theme/` 同时存在，必须[明确选择](../../composer/docs/migration-v2.md#已有-v2-工程的原版目录)。输入和输出不得重叠，越界路径、符号链接和名称冲突会被拒绝。

## 为什么要确认共享数据

某家店导出的首页可能包含它自己的活动链接。若把那份首页当作原版，新店就可能直接拿到旧活动。模板工程和使用共享 JSON 的多店工程都需要检查这一点。

1. 运行 `make source`，逐项查看原版中可能供其他店使用的 JSON。
2. 把单店数据移到该店目录，在原版中恢复可共享内容，再检查一遍。
3. 核对后，将报告里的 `shared_data_sha256` 写到 `composer.yaml` 的 `theme` 下。

这个值是文件清单、内容和可执行权限的摘要。原版中参与计算的 JSON 有变动时，需要重新确认。只改 Liquid、样式或 `stores/` 里的数据不会改变它。`config/settings_schema.json` 定义可用设置，不计入这份摘要。

## 从构建到写回

### 构建时检查哪些内容

Composer 先确定每个文件的内容、来源和权限，再用这批文件检查模板继承、Section 引用以及区块排序。解释和构建使用同一套继承规则。JSON 文件扩展名须为 `.json`，重复键会被拒绝。结构字段区分大小写，商家设置和实例 ID 保留原有大小写。

### 哪些文件能够重新生成

`dist/alpha/` 是可重新生成的完整主题。`snapshots/alpha/<标识>/theme/` 保存一次独立构建。`.composer/` 存放运行记录、待审阅的计划和恢复信息。若有未确认的编辑器保存，先保留运行副本和这些记录。

### 写回前需要核对什么

计划记录主题、店铺、来源、目标文件、原值和新值。应用前重新读取来源和本地文件，检查修改后的主题能否正确组合。JSON 写入保留键的顺序，冲突、拒绝和暂缓处理的文件分开报告。项目和店铺的[远端保护规则](../../docs/reference/ownership.md)（`remote_owned_patterns`）同时生效，任一规则命中的文件都不会上传或写回。

### 如何避免两个工程同时改一家店

交付计划还会记录远端目标、检查结果和接收分支。分配 Theme ID 前按店铺与开发上下文防止重复创建。取得 ID 后，即使从不同工程发起，本机也只能有一个操作写入同一店铺的同一主题。历史运行记录只能说明当时的状态。

## 对应实现

[读取配置](../../composer/internal/project/project.go) · [主题路径](../../composer/internal/themecontext/context.go) · [共享摘要](../../composer/internal/theme/shared.go) · [定制检查](../../composer/internal/patchregistry/evaluate.go) · [文件组合](../../composer/internal/overlay/materialize.go) · [构建](../../composer/internal/theme/theme.go) · [写回计划](../../composer/internal/backfill/plan.go) · [JSON 合并](../../composer/internal/shopifyjson/reconcile.go) · [交付计划](../../composer/internal/delivery/model.go) · [目标锁](../../composer/internal/runstate/target_lock_unix.go)
