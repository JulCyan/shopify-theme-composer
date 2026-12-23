package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"os"
	"regexp"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/delivery"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type object map[string]any
type issue struct {
	exit                int
	code, message, next string
}

func (i issue) Error() string { return i.message }
func usage(msg string) issue {
	return issue{2, "usage", msg, "用 help 子命令查看用法。"}
}
func conflict(msg string) issue {
	return issue{3, "conflict", msg, "核对本店的输入与目标，重新生成并审阅计划。"}
}
func problem(err error, cmd string) issue {
	var i issue
	var mismatch *dev.BaselineMismatch
	var journal *backfill.PendingJournalError
	var retained *devsync.RetainedEdit
	switch {
	case errors.Is(err, context.Canceled):
		return issue{130, "interrupted", "已收到停止信号。", "运行 status 查看终止记录，再用 run show --run <ID> 核对结果。"}
	case errors.As(err, &i):
		return i
	case errors.As(err, &journal):
		return issue{3, "pending_backfill", fmt.Sprintf("店铺 %q 的回流事务尚未确认。", journal.Store), invocation{}.recoveryHint(journal.PendingJournal)}
	case errors.As(err, &retained):
		return issue{3, "retained_edit", fmt.Sprintf("检测到未确认的 Editor 写入，现场在 %q。", retained.Directory), retainedHint}
	case errors.Is(err, overlay.ErrSnapshotExists):
		return issue{3, "conflict", overlay.ErrSnapshotExists.Error(), "换用新的快照标识，原快照将保留。"}
	case errors.Is(err, theme.ErrArtifactDrift):
		return conflict(theme.ErrArtifactDrift.Error())
	case errors.Is(err, delivery.ErrPushGate):
		return issue{4, "git_push_gate", "Git 无法执行本地 pre-push 检查。", "在允许执行文件的工作区核验 Git hook，再针对同一接收端重试。"}
	case errors.Is(err, delivery.ErrConfiguredPrePush):
		return issue{4, "git_configured_pre_push", "Git 注册了配置式 pre-push 定义，包括停用的定义。", "使用团队批准的原生 Git 流程推送已准备的提交，再用 run resume 核对接收分支与主题。"}
	case errors.Is(err, delivery.ErrDependency):
		return issue{4, "git_dependency", "Connector 需要 Git 2.42 或更新版本。", "安装或在 PATH 中选择受支持的 Git，再运行 doctor。"}
	case errors.Is(err, delivery.ErrAuthorization):
		return usage("需要明确的 --execute。")
	case errors.Is(err, dev.ErrPolicyMaintenance):
		return issue{3, "policy_maintenance", err.Error(), "停止共用 composer.yaml 的所有 dev 会话，用原配置 run resume 独立观察列出的运行，待确认写入解决后再规划。"}
	case errors.Is(err, dev.ErrPolicyDrift):
		return issue{3, "policy_drift", err.Error(), "核对 dev policy show 的原配置和冻结输入，保留两侧改动后用原配置重新规划。"}
	case errors.Is(err, dev.ErrTargetChanged):
		return issue{3, "target_changed", "开发主题或其店铺、身份声明与冻结记录不一致。", "先核对原店铺、auth_alias、context 与主题 ID，再运行 target inspect。"}
	case errors.As(err, &mismatch):
		return issue{3, "baseline_review", "开发主题与本地基线内容不一致。", "核对差异文件和两份快照。若从构建产物导入，先检查原工程是否已重新构建。"}
	case errors.Is(err, dev.ErrReviewBaseline):
		return issue{3, "baseline_review", "无法确认开发主题的基线。", "核对原创建记录、目标和远端文件保护规则，再继续开发。"}
	case errors.Is(err, dev.ErrAmbiguousTarget):
		return issue{3, "ambiguous_target", "发现多个同名开发主题。", "用 target inspect 核对上下文，处理重名后再试。"}
	case errors.Is(err, shopify.ErrTargetRole):
		return issue{3, "target_role", "目标角色与命令要求不符。", "用 target inspect 核对 ID 和角色。"}
	case errors.Is(err, runstate.ErrLocked):
		return issue{3, "locked", "同一作用域正在使用。", "运行 status 和 run show 核对占用者，等待它停止后再试。"}
	case errors.Is(err, shopify.ErrPermission):
		return issue{5, "permission", "Shopify 拒绝此店铺或主题操作。", "核对所选 CLI 身份对该店铺的主题权限，再读回目标。"}
	case errors.Is(err, shopify.ErrAuthentication):
		return issue{5, "authentication", "Shopify CLI 身份认证失败。", "核对所选 auth_alias 和 CLI 登录身份。未登录时先在终端运行 shopify auth login，再执行 target inspect。"}
	case errors.Is(err, shopify.ErrNetwork):
		return issue{5, "network", "Shopify 连接中断。", "恢复连接后先执行 run resume 或 readback，核实此前操作。"}
	case errors.Is(err, shopify.ErrStorefrontPassword):
		return issue{5, "storefront_password", "Shopify CLI 尚未完成 storefront 访问密码设置。", "请在官方 Shopify CLI 的交互式提示中输入店铺访问密码；不要把密码写入 Composer 配置、命令参数或验收材料。"}
	case errors.Is(err, shopify.ErrStorefrontSession):
		return issue{5, "storefront_session", "Shopify 无法建立 storefront 开发会话。", "核对 storefront 可访问性及官方 CLI 的开发会话；保留当前主题 ID 和运行时后重试。"}
	case errors.Is(err, shopify.ErrInteractionRequired):
		return issue{5, "interactive_setup", "Shopify CLI 需要交互式设置。", "通过官方 Shopify CLI 完成必要设置；不要把凭据写入 Composer 配置或验收材料。"}
	case errors.Is(err, shopify.ErrExternal), errors.Is(err, shopify.ErrPushResponse), errors.Is(err, process.ErrExternal):
		return issue{5, "external_tool", "外部工具失败或返回无法确认的结果。", "核对工具版本和目标，先运行 run show、readback 检查已完成步骤。"}
	case errors.Is(err, backfill.ErrDrift), errors.Is(err, delivery.ErrConflict):
		return conflict("输入、接收端或主题已变化，需要审阅。")
	default:
		return issue{1, "operation_failed", fmt.Sprintf("%s 失败。%s", cmd, err), "核对项目路径、输入和运行记录，运行 status 或 doctor 排查。"}
	}
}

type app struct {
	o     options
	p     project.Project
	alias string
	store project.Store
	tools runstate.ToolVersions
	log   io.Writer
}

func (a *app) svc() delivery.Service {
	return delivery.Service{Project: a.p, Tools: a.tools, OnStage: func(stage string) { fmt.Fprintf(a.log, "阶段 · %s\n", stage) }}
}
func Run(ctx context.Context, argv []string, stdout, stderr io.Writer) int {
	o, err := parse(argv)
	a := app{o: o, log: stderr, tools: runstate.LocalVersions()}
	var res object
	switch {
	case err != nil:
		err = usage(err.Error())
	case o.help:
		res = object{"help": help(o.name)}
	case o.name == "version":
		res = object{"tools": a.tools}
	default:
		if err = o.validate(); err != nil {
			err = usage(err.Error())
		} else {
			res, err = a.execute(ctx)
		}
	}
	if res == nil {
		res = object{}
	}
	res["version"] = 1
	inv := a.invocation()
	code := 0
	if err != nil {
		i := problem(err, o.name)
		var journal *backfill.PendingJournalError
		switch {
		case i.code == "usage":
			args := []string{"help"}
			if _, known := commands[o.name]; known && o.name != "help" {
				args = append(args, strings.Fields(o.name)...)
			}
			i.next = "查看用法请运行  " + inv.command(args...)
		case i.code == "pending_backfill" && errors.As(err, &journal):
			i.next = inv.recoveryHint(journal.PendingJournal)
		case o.name == "backfill apply" && (res["transaction_outcome"] == backfill.Unconfirmed || res["transaction_outcome"] == backfill.CommittedCleanupPending):
			i.next += " 查看本店状态请运行  " + inv.command("status", "--store", a.alias)
		}
		code = i.exit
		res["code"] = i.code
		res["message"] = i.message
		res["next_action"] = i.next
		var mismatch *dev.BaselineMismatch
		if i.code == "baseline_review" && errors.As(err, &mismatch) {
			res["baseline_review"] = mismatch
		}
		if o.json || !cleanDevStop(o.name, res, err) {
			fmt.Fprintf(stderr, "%s\n%s\n", i.message, i.next)
		}
	}
	if o.json {
		if json.NewEncoder(stdout).Encode(res) != nil {
			return 1
		}
	} else if h, ok := res["help"]; ok {
		fmt.Fprintln(stdout, h)
	} else if writeSummary(stdout, o.name, res, err, inv) {
		return code
	} else if b, ok := res["build"].(theme.Build); ok && err == nil && (o.name == "check" || o.name == "build") && (len(b.Evaluation.Findings) == 0 || b.Evaluation.ReviewIntent != nil) {
		identity := b.Evaluation.ThemeIdentity
		fmt.Fprintf(stdout, "%s 已完成。店铺 %s，主题 %q %q，%d 个文件。\n", o.name, b.Store, identity.Name, identity.Version, len(b.Tree))
		if b.Evaluation.ReviewIntent != nil {
			fmt.Fprintln(stdout, "仅供本地审阅，不可交付。正式产物保持不变。")
		}
		if out, ok := res["out"].(string); ok {
			fmt.Fprintf(stdout, "产物目录  %q\n", out)
		}
		fmt.Fprintf(stdout, "run_id  %s  （加 --json 查看完整报告）\n", res["run_id"])
	} else {
		if err == nil {
			fmt.Fprintf(stdout, "%s 已完成。\n", o.name)
		}
		for _, k := range slices.Sorted(maps.Keys(res)) {
			if k == "version" || k == "message" || k == "next_action" && err != nil {
				continue
			}
			if k == "next_action" {
				fmt.Fprintf(stdout, "%s  %s\n", k, res[k])
				continue
			}
			b, _ := json.MarshalIndent(res[k], "", "  ")
			fmt.Fprintf(stdout, "%s  %s\n", k, b)
		}
	}
	return code
}
func (a *app) execute(ctx context.Context) (object, error) {
	o := a.o
	run := commands[o.name].run
	if o.name == "init" {
		return run(a, ctx)
	}
	var e error
	a.p, e = project.Load(o.v("root"))
	if e != nil {
		return nil, e
	}
	if projectWide(o.name) {
		if o.seen["store"] {
			return nil, usage("此操作面向整个工程，不接受 --store")
		}
		return run(a, ctx)
	}
	a.alias, a.store, e = a.p.SelectStore(o.v("store"))
	if e != nil {
		return nil, usage("请用 --store 指定 composer.yaml 中的唯一店铺别名。")
	}
	if a.store.Domain == project.ExampleDomain {
		switch o.name {
		case "dev", "target inspect", "target create", "deploy plan", "deploy apply", "readback", "dev policy plan", "dev policy apply":
			return nil, usage("样例域名不能连接店铺，请先替换 composer.yaml 中的 domain。")
		}
	}
	fmt.Fprintf(a.log, "%s · 项目 %s · 店铺 %s (%s)\n", o.name, a.p.Config.Project, a.alias, a.store.Domain)
	return run(a, ctx)
}

var shopVersion = regexp.MustCompile(`^(?:@shopify/cli/)?([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?)(?:[[:space:]]|$)`)
var gitVersion = regexp.MustCompile(`^[0-9]+\.[0-9]+(?:\.[0-9A-Za-z-]+)*$`)

func (a *app) dependencies(ctx context.Context, git bool) error {
	if !git {
		return a.probeShopify(ctx)
	}
	return errors.Join(a.probeShopify(ctx), a.probeGit(ctx))
}
func (a *app) probeShopify(ctx context.Context) error {
	// An isolated cwd prevents the version probe from reading project CLI config.
	dir, e := os.MkdirTemp("", "composer-version-")
	if e != nil {
		return e
	}
	defer os.Remove(dir)
	b, e := (process.Runner{Executable: "shopify"}).Run(ctx, process.Command{Dir: dir, Args: []string{"version"}})
	if ctx.Err() != nil {
		return ctx.Err()
	}
	m := shopVersion.FindStringSubmatch(strings.TrimSpace(string(b)))
	if e != nil || len(m) == 0 {
		return issue{4, "shopify_dependency", "无法取得 Shopify CLI 的版本。", "安装或选择官方 Shopify CLI，确认 shopify version 可执行后运行 doctor。"}
	}
	a.tools.Shopify = m[1]
	return nil
}
func (a *app) probeGit(ctx context.Context) error {
	v, e := delivery.ConnectorGitVersion(ctx, process.Runner{}, a.p.Root)
	if e != nil {
		return e
	}
	if !gitVersion.MatchString(v) {
		return delivery.ErrDependency
	}
	a.tools.Git = v
	return nil
}
