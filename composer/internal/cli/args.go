// Package cli presents Composer's project-scoped command line.
package cli

import (
	"context"
	"errors"
	"fmt"
	"os"
	"sort"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
)

type command struct {
	run                          func(*app, context.Context) (object, error)
	flags, required, description string
}

// Parsing, validation, help and dispatch share this table. Help and version
// finish in Run before loading a project.
var commands = map[string]command{
	"theme-check":      {(*app).themeCheck, "", "", "用 Shopify CLI 检查本店冻结文件，通过后更新 dist"},
	"patch prepare":    {(*app).preparePatch, "file", "file", "只读生成已提交的原版与定制替换锚点，不代替审批"},
	"adopt":            {(*app).changeTheme, "from execute plan out", "from", "比较初次接入，执行只生成独立候选输入"},
	"upgrade":          {(*app).changeTheme, "base from execute plan out", "base from", "对比旧原版、本地修改和新原版，执行只生成独立候选输入"},
	"demo":             {(*app).demo, "", "", "构建双店样例并显示首页差异"},
	"source":           {(*app).inspectSource, "", "", "列出待确认的原版共享 JSON 和摘要"},
	"explain":          {(*app).explain, "file", "file", "解释当前店铺某个主题路径的实际来源与回流权限"},
	"dev preflight":    {(*app).preflight, "context", "", "仅检查本地依赖、身份声明和写回范围"},
	"help":             {nil, "", "", "显示命令说明，也可用 help <命令>"},
	"version":          {nil, "", "", "显示当前二进制及 Go 版本"},
	"init":             {(*app).initialize, "from project domain", "", "离线创建 Folio 示例工程，或通过 --from 导入已有主题；保留原有文件"},
	"store init":       {(*app).storeInit, "execute", "store", "预览为已配置的 --store 补齐本地店铺数据，--execute 仅创建缺少的文件"},
	"check":            {(*app).build, "", "", "检查项目配置、归属与构建输入"},
	"build":            {(*app).build, "out review-intent", "", "生成本店主题目录，或在隔离目录审阅待确认的 patch"},
	"patch list":       {(*app).patches, "", "", "列出 patch 声明、范围、选择与实际状态"},
	"patch show":       {(*app).patches, "id", "id", "读取一个 patch 的 anchors、review 与归属检查"},
	"patch check":      {(*app).patches, "", "", "检查本店 patch 治理，阻断时仍输出完整诊断"},
	"status":           {(*app).inspectRun, "", "", "列出当前项目与店铺的运行记录"},
	"doctor":           {(*app).inspectRun, "", "", "检查本机 Shopify CLI、Connector Git 版本和运行状态"},
	"run show":         {(*app).inspectRun, "run", "run", "读取指定运行的事实和恢复建议"},
	"run resume":       {(*app).inspectRun, "run", "run", "重新观察指定运行的输入与结果"},
	"evidence export":  {(*app).inspectRun, "run out", "run out", "向新目录导出终止运行的证据"},
	"dev":              {(*app).remote, "execute context preview port backflow", "execute", "启动唯一 development 目标，默认只规划回流"},
	"dev policy plan":  {(*app).policy, "context add", "context add", "冻结选定开发上下文的新增远端保护规则"},
	"dev policy show":  {(*app).policy, "plan", "plan", "查看冻结规则与配置要求"},
	"dev policy apply": {(*app).policy, "plan execute", "plan execute", "验证配置与独立回读，迁移已停止上下文的归属规则"},
	"target inspect":   {(*app).remote, "theme context mode", "", "读取指定主题；--context 可发现隔离开发主题"},
	"target create":    {(*app).remote, "execute context name role theme-check-config", "execute role name", "创建指定名称的 unpublished 主题并回读"},
	"readback":         {(*app).remote, "plan mode theme context", "", "比较当前主题与计划或本地构建"},
	"backfill show":    {(*app).showBackfill, "plan", "plan", "只读审计当前或旧版冻结回流计划"},
	"backfill plan":    {(*app).backfill, "origin base candidate context", "origin", "从 dev、snapshot 或 connector 生成回流计划"},
	"backfill recover": {(*app).recoverBackfill, "plan execute", "plan execute", "依据原计划和本地事务见证恢复回流"},
	"backfill apply":   {(*app).backfill, "plan base candidate context", "plan", "重新采集来源并写回已审阅的目标 owner"},
	"deploy show":      {(*app).showDeployment, "plan", "plan", "只读审计当前或旧版冻结部署计划"},
	"deploy plan":      {(*app).remote, "mode theme context take-local theme-check-config", "mode", "以 direct 或 connector 模式冻结目标和差异"},
	"deploy apply":     {(*app).remote, "plan execute push", "execute plan", "执行 direct 计划或准备 Connector 分支，--push 单独授权推送"},
}
var flagHelp = map[string]string{
	"file":               "主题相对路径，例如 templates/index.json",
	"review-intent":      "本地审阅理由，不能搭配 --out，不生成可交付产物",
	"id":                 "patch 标识",
	"add":                "新增一条本店远端保护规则，可重复",
	"theme-check-config": "项目内独立的原生 Theme Check 配置文件",
	"root":               "项目根目录（默认当前目录）", "store": "店铺别名（单店可省略）", "json": "输出单个 JSON 对象", "help": "显示帮助",
	"from": "本地主题目录（仅 init 省略时使用内置 Folio）", "project": "项目标识（默认目录名）", "domain": "myshopify.com 店铺域名（未指定店铺时使用本地占位值）", "out": "输出路径",
	"run": "运行 ID", "plan": "本店计划摘要或项目内计划文件", "execute": "明确执行本次操作", "push": "同时授权 Connector 普通 Git push",
	"context": "隔离上下文", "preview": "remote（默认，远端预览需刷新）或 local（localhost renderer 与 HMR）", "port": "local 模式的 loopback 开发端口；remote 自动分配内部端口", "backflow": "plan（默认，仅预演）或 apply（自动写回允许的源码）", "theme": "明确的主题 ID", "mode": "direct 或 connector",
	"name": "新主题的唯一名称", "role": "新主题角色（unpublished）", "base": "本地基线目录或 Connector 完整提交 ID", "candidate": "本地候选目录或 Connector 分支头完整提交 ID", "origin": "dev、snapshot 或 connector", "take-local": "接受一条明确主题路径的本地版本，可重复",
}

type options struct {
	name       string
	values     map[string]string
	seen       map[string]bool
	take       []string
	add        []string
	json, help bool
}

func (o options) v(key string) string  { return o.values[key] }
func (o options) bool(key string) bool { return o.v(key) == "true" }
func isBool(k string) bool             { return k == "json" || k == "help" || k == "execute" || k == "push" }
func parse(argv []string) (options, error) {
	o := options{values: map[string]string{"root": ".", "port": "9292", "preview": "remote", "backflow": "plan"}, seen: map[string]bool{}}
	var words []string
	var first error
	for i := 0; i < len(argv); i++ {
		arg := argv[i]
		if arg == "-h" {
			arg = "--help"
		}
		if arg == "--version" {
			words = append(words, "version")
			continue
		}
		if !strings.HasPrefix(arg, "-") {
			words = append(words, arg)
			continue
		}
		k, val, has := strings.Cut(strings.TrimPrefix(arg, "--"), "=")
		if flagHelp[k] == "" || !strings.HasPrefix(arg, "--") {
			first = errors.New("未知参数，请检查命令帮助")
			continue
		}
		if o.seen[k] && k != "take-local" && k != "add" {
			first = fmt.Errorf("参数 --%s 重复", k)
		}
		o.seen[k] = true
		if isBool(k) {
			if !has {
				val = "true"
			}
			if val != "true" && val != "false" {
				first = fmt.Errorf("--%s 需要 true 或 false", k)
			}
		} else if !has {
			if i+1 >= len(argv) || strings.HasPrefix(argv[i+1], "-") {
				first = fmt.Errorf("--%s 缺少值", k)
				continue
			}
			i++
			val = argv[i]
		}
		if val == "" {
			first = fmt.Errorf("--%s 缺少值", k)
		}
		o.values[k] = val
		if k == "add" {
			o.add = append(o.add, val)
		}
		if k == "take-local" {
			o.take = append(o.take, val)
		}
	}
	o.json = o.bool("json")
	o.help = o.bool("help")
	if len(words) > 0 && words[0] == "help" {
		o.help = true
		words = words[1:]
	}
	o.name = strings.Join(words, " ")
	if o.name == "" {
		o.name = "help"
		o.help = true
	}
	c, ok := commands[o.name]
	if !ok {
		return o, errors.New("未知命令，请运行 help")
	}
	for k := range o.seen {
		if !strings.Contains(" root store json help "+c.flags+" ", " "+k+" ") {
			return o, fmt.Errorf("%s 不接受 --%s", o.name, k)
		}
	}
	return o, first
}

const themePlanHint = "只接受本次预演的 plan.digest（64 位小写十六进制摘要），不接受文件路径"

func (o options) validate() error {
	for _, k := range strings.Fields(commands[o.name].required) {
		if o.v(k) == "" || isBool(k) && !o.bool(k) {
			return fmt.Errorf("%s 需要 --%s", o.name, k)
		}
	}
	if (o.name == "adopt" || o.name == "upgrade") && o.seen["plan"] && !fsutil.SHA256(o.v("plan")) {
		return errors.New("--plan " + themePlanHint)
	}
	if o.seen["review-intent"] && (o.seen["out"] || strings.TrimSpace(o.v("review-intent")) == "") {
		return errors.New("--review-intent 需要填写审阅理由，且不能与 --out 同用")
	}
	if v := o.v("mode"); v != "" && v != "direct" && v != "connector" {
		return errors.New("--mode 需要 direct 或 connector")
	}
	if v := o.v("role"); v != "" && v != "unpublished" {
		return errors.New("--role 只接受 unpublished")
	}
	if o.name == "dev" {
		if v := o.v("preview"); v != "remote" && v != "local" {
			return errors.New("--preview 需要 remote 或 local")
		}
		if o.seen["port"] && o.v("preview") != "local" {
			return errors.New("--port 仅适用于 --preview local")
		}
		p, e := strconv.Atoi(o.v("port"))
		if e != nil || p < 1 || p > 65535 {
			return errors.New("--port 超出有效范围")
		}
		if v := o.v("backflow"); v != "plan" && v != "apply" {
			return errors.New("--backflow 需要 plan 或 apply")
		}
	}
	if o.name != "upgrade" && o.seen["base"] != o.seen["candidate"] {
		return errors.New("--base 与 --candidate 必须成对提供")
	}
	return nil
}
func projectWide(name string) bool {
	return name == "demo" || name == "source" || name == "adopt" || name == "upgrade"
}

func help(name string) string {
	var b strings.Builder
	fmt.Fprintln(&b, invocation{binary: os.Args[0]}.command(strings.Fields(name)...))
	if name == "help" {
		var names []string
		for k := range commands {
			names = append(names, k)
		}
		sort.Strings(names)
		for _, k := range names {
			fmt.Fprintf(&b, "  %-18s %s\n", k, commands[k].description)
		}
	} else {
		fmt.Fprintln(&b, commands[name].description)
	}
	for _, k := range strings.Fields("root store json help " + commands[name].flags) {
		hint := flagHelp[k]
		if k == "store" {
			switch {
			case projectWide(name):
				continue
			case name == "store init":
				hint = "必填，选择已声明的店铺别名"
			case name == "init":
				hint = "新店别名，指定时也须传 --domain"
			}
		}
		if (name == "adopt" || name == "upgrade") && k == "plan" {
			hint = themePlanHint
		}
		if name == "upgrade" && k == "base" {
			hint = "旧原版目录或含当前 source 目录的本地 Git 提交"
		}
		if name == "build" && k == "out" {
			hint = "dist/<店铺> 或全新 snapshots/<店铺>/<标识>/theme"
		}
		if (name == "backfill plan" || name == "backfill apply") && (k == "base" || k == "candidate") {
			hint = "本地 snapshots/<店铺>/<标识>/theme 或 Connector 完整提交 ID"
		}
		fmt.Fprintf(&b, "  --%-14s %s\n", k, hint)
	}
	return strings.TrimSpace(b.String())
}
