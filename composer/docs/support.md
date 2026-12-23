# 运行与支持范围

主要支持 macOS 和 Linux。Windows 交叉编译只核对构建结果。原生锁、PTY、开发子进程与原子发布尚未在 Windows 验收。

本地 init、组合、patch 诊断和本地快照回流不需要 Shopify 账户。真实开发服务、身份权限、Theme Editor、直接部署及 GitHub Connector 同步需要精确目标的独立验收。模拟 Shopify、本地 Git 接收端和 Theme Check 不能证明真实平台已完成同步。

Connector 需要 Git 2.42 或更新版本。Composer 使用原生 hooks、签名与 merge，并保留冲突现场；不会通过关闭这些行为来取得成功结果。Shopify CLI 的 flag 与 JSON 合同由适配器和定向测试验证，升级工具后应复核目标发现、上传、Theme Check 和回读。

## 本地 Theme Check

在 Folio 两家示例店上用官方 Shopify CLI 4.9.4、5.2.0、5.2.9 验证过本地检查。4.9.4 按文件返回数组，5.2.0 和 5.2.9 返回带 `valid`、`issues` 和各级计数的单环境对象。Composer 将问题归到冻结主题的相对路径，JSON 证据的行列从 0 开始，报错摘要里的行号从 1 开始。

`doctor` 的 `available` 只说明版本探测成功。更新 CLI 后请单独运行 `make theme-check STORE=alpha`。独立工程用[同一份工具](usage.md#项目和店铺)执行 `"$composer_bin" theme-check --store alpha`。零扫描、未知格式、文件不在冻结输入中、报告与文本或退出状态不一致都会停止检查，保留上次产物。仅有警告可通过。上述版本验证限于本地检查，真实预览、上传与回读需另行验收。

## 首次访问密码保护的店铺

如果 dev 返回 `storefront_password`，先用官方 Shopify CLI 在已确认的同一隔离 Development 目标完成交互提示，再重启 Composer。商店访问密码位于后台「在线商店 → 偏好设置 → 密码保护」。保持店铺密码保护，不把密码写入 composer.yaml、命令参数或验收材料。Composer 不继承可改变目标和上传行为的 `SHOPIFY_FLAG_*` 环境参数。

官方交互设置时，使用失败记录中的实际 runtime 路径和确切 Theme ID。仅对已授权的隔离 Development 目标操作，先独立核实远端已有 `config/settings_schema.json`、`layout/password.liquid` 和 `layout/theme.liquid`；以下参数屏蔽常规文件同步，不能当作任意目标上的只读保证。官方 CLI 会补建缺失的必需文件，也可能建立 crawler signature：

```sh
shopify theme dev --store "$authorized_domain" --theme "$development_id" --path "$runtime" --host 127.0.0.1 --port 9393 --nodelete --only '/^$/'
```

若该店配置了 `auth_alias`，上述官方命令也传入相同的 `--auth-alias`，保持执行身份一致。未配置时继续使用默认会话。

在官方隐藏输入提示中完成密码验证，出现本地预览地址后 Ctrl-C，再运行原 Composer dev 命令。此步骤依赖 Shopify CLI 的正常会话管理，不能省略目标核对；遇到账号或权限提示按官方流程处理。

## 本地预览返回认证错误

官方 CLI 打印本地地址不等于页面已能渲染。若浏览器实际返回 401，而同一主题的 `theme info` 可用，先区分后台 API 与 storefront renderer 的独立认证会话。保持上述精确目标及完整性核对步骤，实际打开本地页面核验。

确有认证失效时，可通过官方 `shopify auth login` 重新登录同一身份。交互中的 “Log in with a different account” 是启动新登录的入口，浏览器仍须选择原账号；再次选择已缓存账号或 `--alias` 只切换会话，不保证刷新。登录会更新该账号的 CLI 会话及全局当前账号选择，执行前核对身份并停止相关开发实例。不要用全局 `auth logout` 代替针对本次问题的处理，不读取或手改凭据文件。重新登录后仍须核对目标并验证页面，不能把此方法套用于所有 `external_tool` 错误。

### 同一身份跨店调用的已知限制

使用 Shopify CLI 4.9.4 时，同一身份在另一家店执行 `theme info` 可能导致原店的本机预览页面和 section 请求返回 401。重启原目标可以暂时恢复，后续跨店查询仍可能触发。

使用 `--preview local` 时保持单店独占 CLI 会话，换店前停止原 renderer。同一身份下混合 local 与另一家店的 remote 同样可能触发上述问题。`--auth-alias` 选择身份。

当前 `--preview remote` 和 `--preview local` 都由官方常驻 `theme dev` 负责增量上传与 Editor 同步，Composer 负责本地组合、归属和回流。remote 自动分配内部端口，用户访问 Shopify Preview；local 提供显式端口上的 localhost renderer 与 HMR。两种模式均需验证官方 CLI 的跨店会话稳定性，切换预览方式不构成认证问题已解决的证据。

启动、显式检查、停止与恢复仍使用独立远端读取。Composer 对同一操作系统用户的 CLI 远端短命令实施跨进程互斥，等待期间可取消；native dev 长进程、外部直接执行的 Shopify CLI 和 CLI 自身的后台刷新位于此互斥范围外。

遇到本机预览错误时，分别检查会话、section 渲染和实际浏览器画面。即使首页返回 200，页面也可能由 storefront proxy 回退提供。使用双店认证补丁后仍可能发生轮询停止、登录失效。请按[故障恢复](#故障恢复)逐店核实待处理的修改，避免重复上传。

## 锁目录与版本升级

macOS 和 Linux 按系统 UID 在 `/var/tmp/shopify-theme-composer-<uid>/` 保存 context、物理主题和 CLI 会话的文件锁。目录须归当前 UID 所有，权限为 0700。运行时需要在本机保留这些 inode，包括父进程退出后仍有 CLI 子进程持锁的时间。配置了定时清理 `/var/tmp` 的机器应为该目录设置保留规则。所有持锁进程退出后，内核自动释放锁，锁文件可以继续保留。

从使用缓存目录锁的版本升级前，请先正常停止旧版 Composer 及其持锁的 CLI 子进程，再启动新版。新版会探测当前工程、当前缓存目录和已知用户默认缓存中的旧锁。旧进程单独设置的 HOME 或 XDG_CACHE_HOME 可能无法从新进程发现。混跑新旧二进制或在运行中移除锁文件可能产生两个独立 inode。

## 故障恢复

先用 `status` 查看当前主题与店铺的运行，再用 `run show` 核对源码指纹、目标、工具版本、已完成步骤和下一步。上传结果未知时，`run resume` 先独立观察；不会重放可能已经成功的写入。

开发运行已建立 run 后，已识别的外部失败会在该 run 的 evidence 中保存 `external-failure.json`，包含命令类别、`bootstrap` / `native-dev` / `reconcile` 来源、失败阶段及已取得的退出码或信号。响应校验失败使用固定原因码；证据不保存原始输出、命令参数或凭据。进程被强制终止、尚未建立 run 的前置失败，以及未导致进程退出的上传错误，可能没有该证据，仍须独立回读，不能据缺少证据判定成功。

`backfill show` 与 `deploy show` 可审计冻结计划。回流恢复在主题和店铺作用域中核对前像、后像、持久见证及当前用户修改；不能验证时保留现场并要求审阅。旧版记录保持只读，见 [迁移说明](migration-v2.md)。

同一物理 Shopify domain 和 Theme ID 由跨本地工程的锁保护；bootstrap 前使用 domain 和确切 context。发现重复 target、异常 role 或不明网络结果时停止。开发运行结束不等于主题已删除或已发布。

## 验收分层

|层次|可以证明的事实|
|---|---|
|组合与单元测试|冻结内容、owner、冲突、路径与状态规则|
|独立消费者安装|二进制和示例可在工具 checkout 外运行|
|本地 Git 集成|产物 lineage、双亲 merge、first-parent 与冲突现场|
|真实 Development|确切隔离主题的源码同步、Editor 回流、重启和实际页面|
|真实部署与 Connector|分别观察 Git 接收端、平台处理和精确主题回读|
|浏览器观察|明确页面、视口和交互下的视觉结果|

性能比较在相同环境、负载与历史规模下，基线和候选各至少三次取中位数，使用约 ±5–10% 容差；本地处理时间与浏览器可见时间分开。一次快跑、HTTP 200 或文件 hash 不作为视觉验收。
