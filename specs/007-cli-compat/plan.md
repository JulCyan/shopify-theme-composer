# Implementation Plan — 主题检查与连续接入

2026-12-22，[需求](spec.md)

## Summary

把两个检查报告格式转成同一逐文件结果。统一模板与独立 CLI 的下一步操作。固定样例与用户编辑分别验证。保留目标、授权和覆盖限制。

## Technical Context

Go 1.26.4，模块下限 1.25，Python 3.13，Node 24，隔离的官方 Shopify CLI 4.9.4、5.2.0、5.2.9。使用 Folio、alpha、beta 和 minimal-theme。只用本机替身验证开发目标。

## Constitution Check

设计前核对产品与维护层，命令沿用现有冻结输入和边界，不引入外部运行依赖。设计后复查路径、诊断、重试、旧产物和错误证据，保留未执行的真实平台验收。无例外。

## Standards References

- docs/standards/engineering.md 的输入、诊断、验证要求约束检查与参数处理。
- docs/standards/theme.md 的双店验证、docs/reference/ownership.md 的权限表决定练习和回流验收。
- specs/product/spec.md 的接入、编辑和交付章节及 contracts/cli.md 同步结果约定。两级 AGENTS.md 和 CONTRIBUTING.md 决定测试与分发范围。

## Project Structure

composer/internal/quality 的冻结执行供本地及 delivery 共用，解析后核对文本、退出状态与路径。cli/args.go 和 template.go 负责帮助与计划误用。tests/template/experience.py 和 composer/tests/e2e 覆盖操作结果，starter/docs 与公开指南一起更新。先跑定向测试，再串行 make verify、同步比较与候选分发。

### 本地命令续用

复用 CLI 的调用名、显式配置根和已核验的参数，集中生成仅供复制的 POSIX shell 指令。人读提示和单对象 JSON 分开输出。不修改授权、执行、离线模块脚本或依赖。按 US5 先在临时副本用普通终端模式复现，再以 CLI 包、模板、独立模块和同步校验验收。本轮在已审候选上追加产品提交，完整 make verify 由独立验收执行。
