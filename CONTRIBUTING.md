# 持续开发

先读 [AGENTS.md](AGENTS.md) 和 [规范索引](docs/standards/index.md)。请在自己的分支或工作区使用合成数据。提交只包含与需求相关的内容，遵循 `type(scope): 中文描述`。安全问题见[私密反馈](SECURITY.md)。

## 第一次改动

| 任务 | 修改位置 | 怎么证明完成 |
|---|---|---|
| 新增取货提示，只在 alpha 首页启用 | [Section 实例教程](docs/guides/section.md) | 两店均能构建。只有 alpha 首页增加实例，beta 首页内容不变 |
| 改一条 CLI 诊断 | [Go 入口](composer/AGENTS.md) 中的命令表与对应测试 | 先运行失败断言，再修改诊断、重跑包测试和独立二进制，主题内容不变 |
| 找出一段翻译是谁提供的 | [文件归属](docs/reference/ownership.md)、`make explain` 和引擎规则 | 修改一店 locale，构建对照店，按路径和内容核对另一店不变 |

## 提交贡献

从 `main` 创建任务分支。说明复现步骤，在受影响的层补上回归测试，附上验证命令和结果。影响稳定行为时同步[产品契约](specs/product/spec.md)。提交前检查不含店铺数据、构建目录或本机状态。

`maintainer` 额外提供 Spec Kit 和 `docs/maintenance.md`。常规贡献无需安装协作工具。维护者先接收主线贡献，再从维护提交导出可审阅的产品差异，避免覆盖已接收的修改。

## 本地检查

运行示例只需 Go。下列维护检查还需要 GNU Make、Python 3.10+、Git 和 Bash。运行本机网络替身需要回环端口。不同测试套件串行执行，避免争用同一实体锁。

```sh
make verify
```

`make verify` 执行模块测试、race、vet、基准自测、`make template-test` 和 `make source-test`。完成 README 的文案练习或取货提示教程后，可在模板根运行 `make template-test`，按当前首页验证两店输出。两项练习也可以连续做。`adopt` 会拒绝移除改动过的样例，请在未编辑的模板副本上练习首次接入。分发检查仍会核对上游固定样例与权限。

如需验证独立模块的模拟安装，在仓库根目录依次运行以下命令。冷缓存只执行 `go build` 可能缺少 `gopkg.in/check.v1` 等依赖。第一行可联网准备缓存，第二行仍只使用本地缓存和临时文件代理。

```sh
GOWORK=off go -C composer mod download
python3 -B tests/template/module.py
```

CI 默认手动触发本地冒烟检查，不连接店铺。性能结论遵循[配对跑分协议](composer/benchmarks/README.md)。未运行的真实目标测试注明原因。

## 仅上游维护者准备公开候选

只在核对后的主线候选上打包。先审查干净提交及拟公开引用，准备 Go 依赖缓存。下面的命令会创建本机临时目录，从同一提交独立导出和打包，并逐项比对源码。输出路径应使用真实路径，不能含父目录跳转或符号链接。

```sh
review_dir="$(mktemp -d)" && review_dir="$(cd "$review_dir" && pwd -P)"
revision="$(git rev-parse HEAD)"
python3 -B scripts/starter.py
python3 -B scripts/public_source.py "$revision" --export "$review_dir/source"
python3 -B scripts/release.py --revision "$revision" --out "$review_dir/candidate"
python3 -B tests/template/source.py "$review_dir/candidate/shopify-theme-composer-development-source.tar.gz" "$revision" --export "$review_dir/source"
```

固定样例和内置资源各有独立摘要，用户接入自己的主题无需更新这两个上游约束。工具包、版本信息及 `SHA256SUMS` 在 `"$review_dir/candidate"`。用 `composer/tests/integration/installed.py` 验证解包后的本机工具。演练时从导出的模板新建独立仓库，不沿用原仓引用。不要将包含工作记录的旧分支直接公开。发布、创建远端、推送和打标签均需单独决定。
