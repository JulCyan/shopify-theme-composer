# 检查、预览与回流

## 离线开发

在模板根目录执行以下命令。Make 会编译和调用项目内的工具，无需全局安装 Composer。没有 Make 时，先按 [README](../../README.md#先看两家店的差异) 用 Go 编译，再用 `./.composer/bin/shopify-theme-composer` 加上[对应子命令](../../specs/product/contracts/cli.md)。独立工程沿用导入时的 `"$composer_bin"`。

```sh
make check STORE=alpha
make build STORE=alpha
make theme-check STORE=alpha
make dev STORE=alpha
```

前两行检查输入、生成 `dist/alpha/`。第三行需要本机 Shopify CLI，针对本次冻结的文件运行 Theme Check，输出扫描数、错误与警告。该命令仅在检查通过后更新本店产物。想保留上次通过检查的结果时，请直接运行第三行，跳过第二行的独立构建。扫描数应大于零。[验证过的版本与报告格式](../../composer/docs/support.md#本地-theme-check)可用于排查升级后的检查失败。检查器按支持的文件类型扫描，数量可小于主题总文件数。第四行检查本店配置、命令是否存在和可回流路径，不登录、不创建开发主题。`context` 是本机依据工作区和店铺算出的默认上下文。`remote_verified=false` 表示尚未核对真实目标。

## 进入真实开发环境

仅在确认店铺、身份、开发上下文和写入授权后才执行。用自己有权限的店铺域名替换对应占位符，选择 [Shopify CLI](../../composer/README.md#选择-shopify-cli)，单独完成身份认证。替换域名后重新运行 `make dev STORE=alpha`，核对新的 `context`。不同工作区使用独立上下文。已有自定义绑定时，改用 `.composer/bin/shopify-theme-composer dev preflight --store alpha --context "$context"`，变量取原绑定值，启动和停止后采集也传同一参数。

以下命令**会同步远端 Development 主题**。默认沿用预检输出的上下文，禁止指向共享或 Live 主题。

```sh
.composer/bin/shopify-theme-composer dev --store alpha --execute
```

默认预览使用远端链接。若要本地渲染与热更新，在上面命令中追加 `--preview local --port 9292`，仍然会同步远端。只使用本次运行返回的 Storefront Preview 和 Theme Editor 链接核对同一个主题。先检查首页和页眉，调一次顺序，保存并观察回流提示。再到另一店检查内容隔离。

默认 `--backflow plan` 保留修改供审阅。只有确认[可回写范围](../reference/ownership.md)后，才在启动时追加 `--backflow apply`。共享文件可能影响多店。遇到认证失效、并发保存、目标重复或未知结果，先停止新的写入，保留 `.composer/`，检查 `status`、`run show` 和当时的保存结果。停止开发前后不要手工覆盖运行目录。

停止后按[回流步骤](../../composer/docs/usage.md#审阅并回流)采集和审阅。模板用户先在根目录执行 `composer_bin="$PWD/.composer/bin/shopify-theme-composer"`，独立工程沿用原变量。恢复时沿用原启动参数和写回模式，遇到目标丢失先核对原工作区、店铺与上下文。

## 交付与恢复

在 Git 中保存源文件，根据店铺构建并检查，审阅原版、定制和店铺 JSON 的差异。已授权的交付单独使用 `deploy plan` 和 `deploy apply`。规划也可能读远端。direct 写入和 Connector 传递各有独立目标、计划与证据。Git 分支更新、平台同步和发布分别核对。工具不会自动发布 Live。

遇到写入中断，按记录核实目标和回执，再决定是否恢复。先核对原计划、本地现状与远端结果，勿盲目重复应用。详见[运行、快照、回流和恢复](../../composer/docs/usage.md)及[已知限制](../../composer/docs/support.md)。
