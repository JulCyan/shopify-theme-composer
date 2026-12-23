# 可选的 Shopify CLI 认证补丁

这里保留 Shopify CLI 4.9.4 的补丁和独立安装入口，用于排查长期开发时的认证恢复。此实验版本由本项目构建，Shopify 未发布该版本。

补丁关注非交互刷新失败时的共享会话清理和多进程刷新互斥。设计背景见上游[问题 #8945](https://github.com/Shopify/cli/issues/8945)、[刷新互斥 PR #8946](https://github.com/Shopify/cli/pull/8946) 和[保留共享会话 PR #9097](https://github.com/Shopify/cli/pull/9097)。验证时应以实际安装版本为准。

## 准备

需要 Python 3.9 或更新版本、Git、Node.js 22.12.0 或更新版本，以及 npm；这些工具须在当前 PATH 中，需要访问公开 GitHub 和 `registry.npmjs.org`。从 Go 模块根目录执行下方脚本。使用完整模板时先 `cd composer`，独立模块从含 `go.mod` 的目录运行。

```sh
python3 -B scripts/shopify_cli.py --prefix /absolute/path/to/new-cli-runtime
```

省略 `--prefix` 时使用当前目录的 `.composer/toolchains/shopify-cli-auth1`。目录必须尚不存在，路径不能穿过符号链接或包含 `..`。再次执行时请选择新的目录；入口不会覆盖或清理已有安装、失败日志或源码现场。

入口执行以下固定步骤：

1. 获取官方公开源码，核对提交 `66b4b8905f4569fb2ec50aea0a4fd42e3d965830`，确认工作区干净；核对并应用 [4.9.4-auth.patch](4.9.4-auth.patch) 的固定 SHA256。
2. 在新目录内安装 pnpm 10.11.1，使用官方 npm registry 和 `--frozen-lockfile` 安装依赖；执行补丁范围 lint、认证测试、主题环境测试、类型检查、构建与 bundle。
3. 在新目录的 `runtime/` 中通过 npm 安装官方 4.9.4，以已验证的构建产物和元数据替换该新安装内的对应文件；保留官方原文件用于核对，生成 `bin/shopify` 入口。

不会安装全局 CLI，不调用 `npm pack`、上游 `prepack` 或发布流程，也不执行登录、退出、店铺查询或主题写入。正常依赖安装和上游构建校验保留。准备失败时退出并保留现场，最后一条未通过的命令及日志位置记录在 `manifest.json`。

## 使用和核对

```sh
/absolute/path/to/new-cli-runtime/bin/shopify --version
```

输出应包含 `0.0.0-composer-auth.1-source.4.9.4`。`manifest.json` 的 `status=ready` 仅表示本地准备步骤通过，含源码提交、候选版本、补丁摘要、Node/pnpm 版本、逐步日志及构建产物 SHA256；它不代表真实店铺长时间开发已验收。

通过当前终端的 PATH 选择此候选，再按用户工程原有命令运行 Composer：

```sh
export PATH="/absolute/path/to/new-cli-runtime/bin:$PATH"
shopify --version
```

入口相对自身定位独立的 `runtime/`，不依赖 `source/` 或其 `node_modules`，并从当前 PATH 执行 Node。切换符合上述版本要求的 Node 安装后，无需保留构建时的 Node 路径；CLI 安装目录移动后，将新目录的 `bin` 加入 PATH 即可。构建记录中的绝对路径只描述当次准备过程，不是运行依赖。源码与日志留作审计，不自动删除，也不写入用户 shell 配置。不要将整个安装目录加入公开源码或发布包。

若现有启动器依赖安装时的 Node 路径，切换 Node 时请在新目录重新准备，保留原安装及其记录。

## 已知边界

- 补丁仅协调采用同一补丁的 CLI 认证刷新与会话更新。全局旧 CLI、其它未修补的版本不遵循该锁；混用时无法承诺互斥。
- 其它 `Conf` 缓存写入仍可能改写同一配置文件，尚存在未解决窗口。保留共享会话及加入刷新互斥不能证明所有配置写入都已串行。
- 官方重试最终失败或登录无法恢复时仍须停止并由使用者完成官方认证；本入口不自动登录、不复制或维护第二套凭据、不用周期重启掩盖退出。
- 长时间开发仍可能发生登录失效。请分别核对两店的轮询、预览和回流，详见[已知限制和恢复方法](../../docs/support.md#同一身份跨店调用的已知限制)。
- 此入口只准备工具，店铺写入仍遵循项目的明确目标授权。部署、公开和 Release 不由本入口执行。

Shopify CLI 的第三方许可见 [LICENSE](../../third_party/shopify-cli/LICENSE)。
