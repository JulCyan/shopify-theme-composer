# Implementation Plan — [FEATURE]

**日期** [DATE]　**需求** [spec.md](spec.md)

## Summary

说明用户可观察的变化、兼容边界与不做的事情。

## Technical Context

从 AGENTS.md 按任务选择主题、引擎或跨域规范。涉及引擎时同时读取 composer/AGENTS.md。列出实际店铺输入、CLI 入口与对应回归。记录涉及的语言、工具版本、可选依赖、数据归属和目标环境。未决事实放在 research.md。

## Constitution Check

对照 .specify/memory/constitution.md，设计前与实现前分别检查本地与远端边界、可恢复性、诊断和验证。记录例外、依据与处置。

## Standards References

从 docs/standards/index.md 选择会影响实现的规范章节。指出 specs/product/spec.md 的对应条款、由哪个文件负责维护、哪些契约要同步修订。

## Project Structure

列出真实路径、调用方向、数据结构和失败处理。按需补充 data-model.md、contracts/ 和 quickstart.md。列出可单独运行的验收命令。性能目标须写明相同环境和负载、两侧各至少三次、中位数和 ±5–10% 容差。
