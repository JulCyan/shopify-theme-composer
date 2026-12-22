# 让组件只在一家店显示

先运行 `make demo`，观察两店引用同一个 [公告组件](../../overlays/sections/store-message.liquid)。新增页面组件时，区分组件定义和页面实例。

## 新增组件

在 `overlays/sections/` 下把 `store-message.liquid` 复制为 `pickup-note.liquid`。将 schema 的 `name` 和 `presets` 中的显示名称改成 `Pickup note`。保留文本设置 `message` 和空值处理。新名字未占用时，默认清单会把它加入两店主题。

## 只在 alpha 首页启用

在 [alpha 首页](../../stores/alpha/templates/index.json) 的 `sections` 对象增加独立实例，保持其它键不变。

```json
"pickup": {
  "type": "pickup-note",
  "settings": { "message": "下午可到店取货" }
}
```

把 `"pickup"` 插入同一文件的 `order` 数组中，放在希望出现的位置。Section 的类型来自文件名。实例 ID 是模板内的键，同一个组件可有多个实例。若只更新页眉，请编辑[本店页眉组](../../stores/alpha/sections/header-group.json)，不要在首页重复挂载。

```sh
make build STORE=alpha
make build STORE=beta
make explain STORE=alpha FILE=sections/pickup-note.liquid
make explain STORE=beta FILE=templates/index.json
```

两个输出目录都应有新组件。只有 alpha 的 `templates/index.json` 包含 `pickup` 实例。删除实例时同时移除对应的 `order` 项，保留另一家店仍在引用的组件。`overlays/manifest.json` 的店铺范围对整组文件生效。把它缩到 alpha 会让 beta 同时失去原有的 `store-message.liquid`。按上例仅在一家店显示组件时，请保留共享清单，只改这家店的实例。若另一家店连组件文件都不能包含，当前单份清单无法单独排除它。

## 验证编辑体验

在[获准的开发预览](preview.md)中验证公告的排序、隐藏、空值、复制和重载。给两份实例设置不同文案，保存一次，再修改其中一份。回到源码检查实际写入路径，重建并确认另一份的值未变。脚本或交互组件还需按[主题规范](../standards/theme.md)检查键盘和实例生命周期。
