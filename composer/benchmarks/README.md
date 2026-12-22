# 本地性能验收

本页命令在 Go 模块根目录（完整模板的 `composer/`）执行。使用两个显式的完整 Git 提交和对应二进制，默认两边都用配置 v2。要测旧配置时仅为支持它的基线追加 `--baseline-model v1`。它生成中性独立 Git 消费者，只使用本地 Git 接收端、loopback socket 和自带 fake Shopify，不连接真实店铺。正式跑分前先停止本任务的编译和测试负载；所有采样串行运行。

## 输入与可比较边界

两侧使用相同主题相对路径、原始 bytes、0644 文件模式、初始接收端与确定性历史。同模型检查控制文件摘要一致。以下 v1 与 v2 的差异只适用于跨模型比较。

| 维度 | 输入 | 记录 | 可比较边界 |
|---|---|---|---|
| build | 无 patch，相同主题；接收历史 0/100/1000 | 新消费者第一次与同消费者再次 build | 可以报告相同 payload 的总成本变化；v2 仍执行完整 inspection/owner gate |
| 本地 dev | 同上；单次编辑及 60 ms 内四次编辑 | 源码写入到 runtime bytes 可见、SIGINT 退出 | 只比较本地反馈；第二场景 fake pull 延迟 120 ms，不表示真实上传或浏览器可见时间 |
| history plan/prepare | 相同 0/100/1000 个普通单亲接收提交 | fresh/repeat 的 plan 与 prepare、Trace2 可见启动数及 Git 对象变化 | 两侧分别报中位数；v2 prepare 产生真实双亲治理 lineage，禁止计算纯加速比例 |
| rules | 相同源文件和相同 replacement bytes；0/16/64 条 | check 与 build 分开，控制文件和 overlay 读取规模 | v1 source hash map 与 v2 anchors/scope/review/evidence 不是等价规则；禁止计算纯加速比例 |

small 为 83 个主题文件、18 个 JSON；large 为 1003 个主题文件、202 个 JSON。可通过 `--theme-input` 使用完整固定 Dawn，目录中只读取 Shopify roots，拒绝 symlink。完整主题由测试者按许可自行准备。从 `composer/` 运行时，模板的 `../theme` 是 Folio，只可作为独立示例测量，不能代替完整 Dawn 的数据。

历史 0 表示接收端分支不存在；100/1000 的 HEAD tree 相同，中间修改一个真实 asset。每个消费者有独立空用户目录，两侧 source Git 各有 vendor 与配置提交。治理 patch 的 Git anchors、blob 和 synthetic review evidence 都是实际存在且可验证的输入，不关闭检查来求速度。治理材料标为纯 benchmark fixture，不表示真实功能验收。

这里没有将普通单亲历史伪造成长期治理部署历史。基线不能表达后者；候选的累计治理历史、operational first-parent 回流以及真实 Theme Check ratchet 性能仍须用单独候选负载记录，不可拿本表替代。

## 固定二进制与自检

两侧从相应固定提交在隔离源码目录中用同一 Go toolchain、相同参数构建。构建结束后再开始计时，不使用 `go run`。使用实际完整 SHA 替换下例占位符：

```sh
GOWORK=off GOTOOLCHAIN=local CGO_ENABLED=0 go build -trimpath -buildvcs=false \
  -ldflags "-X $(go list -m)/internal/runstate.revision=<完整提交> -X $(go list -m)/internal/runstate.version=benchmark" \
  -o /absolute/path/composer-benchmark ./cmd/shopify-theme-composer
python3 -B benchmarks/selftest.py
```

harness 会核对 `version --json` 返回的 source_revision 和二进制 SHA-256，每次样本前再次核对二进制没有变化。候选工作区未提交时，不应将旧 HEAD 写入新 binary 冒充该提交；请等本轮候选提交确定。

probe 的 measurement 行省略计时字段。CLI 和 Git 原始日志仍可能带时间戳。汇总器拒绝 probe。

```sh
python3 -B benchmarks/local.py /absolute/path/baseline /absolute/path/candidate \
  --baseline-revision <完整基线提交> --candidate-revision <完整候选提交> --probe --out /tmp/composer-probe.jsonl
```

正式运行每个条件两侧各至少三次，每轮交换先后顺序。同文件系统、同机器、同工具、同负载与接近时段运行，不同时执行其它 benchmark、build 或 test：

```sh
python3 -B benchmarks/local.py /absolute/path/baseline /absolute/path/candidate \
  --baseline-revision <完整基线提交> --candidate-revision <完整候选提交> --samples 3 --out /tmp/composer-small.jsonl
python3 -B benchmarks/local.py /absolute/path/baseline /absolute/path/candidate \
  --baseline-revision <完整基线提交> --candidate-revision <完整候选提交> --samples 3 --scale large --out /tmp/composer-large.jsonl
python3 -B benchmarks/local.py /absolute/path/baseline /absolute/path/candidate \
  --baseline-revision <完整基线提交> --candidate-revision <完整候选提交> --samples 3 --theme-input /absolute/path/dawn-theme \
  --out /tmp/composer-dawn.jsonl
python3 -B benchmarks/summarize.py /tmp/composer-small.jsonl /tmp/composer-large.jsonl /tmp/composer-dawn.jsonl
```

可用 `--families build,history`、`--histories 0,100,1000` 和 `--rules 0,16,64` 分阶段执行；缩小矩阵必须保留在报告中，不能声称完整协议已通过。默认矩阵每种主题是 12 个条件 × 两侧 × 三次，共 72 个独立消费者和 198 个阶段观测；完整 small/large/Dawn 为 216 个消费者、594 个阶段观测。

## 结果解释与诊断

输出 JSONL 及相邻 `.samples/` 保存完整 fixture manifest、逐阶段 stdout/stderr、Git Trace2 和失败现场。目录必须不存在；脚本不覆盖旧证据，不自动清理失败目录。汇总逐行确认采样矩阵、阶段、交替顺序和二进制身份。一次运行内所有样本共享主题和 fake 摘要，同一历史深度共享接收 HEAD，同一规则数共享预期产物和 overlay 摘要，控制文件按模型和规则数核对摘要。每组中位数均要求两侧到齐。比较资格由维度决定。

每个阶段报告中位数与最小/最大值，使用约 ±10% 容差。超出容差先看运行负载与阶段证据，不把一次快或慢当结论。OS 页缓存保留；fresh 仅表示新消费者/无既存受管产物，不能称磁盘冷缓存。夹具生成、验证产物和对象计数在计时边界外。

`profile.py` 不再修改 Go 源码或注入旧内核 ReadFile/Sync 计数。它记录正式 binary 的原生阶段时间、CLI 及其后代的用户/系统 CPU 时间、Trace2 可见启动数（`git_trace2_visible_starts`）及 loose+packed 对象增量。registry 读取对象时会清理 GIT_* 环境变量，这些 Git 子进程不会写入 trace。该指标为零也可能有 Git 调用。原生 `read_source/compose_layers/digest` 与候选 `inspect` 的意义不同，分别分析，不能逐项冒充对应值。没有文件系统 syscall/物理 I/O 计数、RSS 或 pprof 结果时，不推定其瓶颈。

```sh
python3 -B benchmarks/profile.py /absolute/path/candidate --model v2 \
  --revision <完整候选提交> --family history --history 1000 --samples 3 \
  --out /tmp/composer-history-diagnostic.jsonl
```

这个诊断也必须与正式计时串行，不能为了诊断重跑远端或移除任何产品验证。fake Theme Check 的零错误响应只验证调用成本，不代表真实 Theme Check 成本或质量通过。

## 开发会话的远端回读端点

开发矩阵沿用 `--families dev`。额外的双模式对照使用同一固定 v2 候选、small payload 和空接收历史，每轮交替启动两个独立消费者。local 的终点是 runtime 文件字节可见；remote 的终点是独立 fake 接收端出现本次修改的完整字节，并核对隔离 development target。fake 通过短命令 push 或常驻 native dev 更新接收端；harness 不直接写入接收端。两个端点分别报告中位数，均不是实际 Shopify 回读或浏览器可见时间。

同为配置 v2 的改动前后比较使用 `dev_feedback.py`。每侧以相同 Go 工具链从不可变提交构建，记录 binary、payload、配置、fake 协议与接收历史 SHA；small、large、完整 Dawn 均跑历史 0/100/1000，每个条件交替至少 3 次，以 ±10% 容差比较中位数。local 与 remote 不相互比较。burst 场景为 fake 的每次 pull、push、native 增量上传增加相同 120 ms 请求延迟；不声称它等价于真实网络。

该矩阵的修改是 asset 文件，只计源码上行和停止，不计 Editor 保存到 runtime 再写入 owner 的延迟。双向回流速度必须在另一个明确测量中报告。

```sh
python3 -B benchmarks/dev_feedback.py /absolute/path/baseline /absolute/path/candidate \
  --baseline-revision <完整基线提交> --candidate-revision <完整候选提交> \
  --samples 3 --histories 0,100,1000 --modes local,remote \
  --out /tmp/composer-feedback-small.jsonl
```

以 `--scale large` 或 `--theme-input /absolute/path/dawn-theme` 分别重复上述矩阵；首次适配可加 `--probe`，probe 不产生可汇总的性能数据。旧版 harness 以产品上传 intent/readback 证据为 remote 终点，和现在的独立接收端字节观察不同，旧结果不能直接并入新表。启动及停止时的产品回读/恢复验证仍须单独通过，不能用更快的观察端点代替它们。

```sh
python3 -B benchmarks/dev_modes.py /absolute/path/candidate \
  --revision <完整候选提交> --samples 3 --out /tmp/composer-dev-modes.jsonl
```

在 Unix 上，可用相同 fixture 的独立消费项目与 runtime 分别测量输入签名、runtime 观察及两者组合。每轮记录 wall 与进程及其已回收子进程的 CPU 时间。正式测试时，先编译，再在 fixture 的中性 Git 环境中运行 benchmark binary：

```sh
go test -c ./internal/devworkflow -o /tmp/composer-watch-bench
COMPOSER_BENCH_PROJECT=/absolute/path/fixture/project \
COMPOSER_BENCH_RUNTIME=/absolute/path/fixture/runtime \
  /tmp/composer-watch-bench -test.run='^$' -test.bench='^BenchmarkSessionObservation$' \
    -test.benchtime=20x -test.count=3
```
