package upgrade

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
)

func baseline(ctx context.Context, p project.Project, base string) (theme.Tree, error) {
	if info, err := os.Lstat(base); err == nil && info.IsDir() {
		return theme.ReadStrict(ctx, base)
	}
	git := func(args ...string) ([]byte, error) {
		return themeenv.GitCommandContext(ctx, append([]string{"-C", p.Root}, args...)...).Output()
	}
	rev, err := git("rev-parse", "--verify", "--end-of-options", base+"^{commit}")
	if err != nil {
		return nil, fmt.Errorf("未找到旧原版目录或本地 Git 提交 %q", base)
	}
	prefix := p.Config.Source + "/"
	list, err := git("ls-tree", "-rz", strings.TrimSpace(string(rev)), "--", prefix)
	if err != nil {
		return nil, err
	}
	t := theme.Tree{}
	for _, row := range bytes.Split(list, []byte{0}) {
		if len(row) == 0 {
			continue
		}
		meta, name, ok := strings.Cut(string(row), "\t")
		fields := strings.Fields(meta)
		if !ok || len(fields) != 3 || fields[1] != "blob" || !strings.HasPrefix(name, prefix) || !theme.IsThemePath(name[len(prefix):]) {
			return nil, fmt.Errorf("invalid baseline entry %q", name)
		}
		f := theme.File{Mode: 0644}
		switch fields[0] {
		case "100755":
			f.Mode = 0755
		case "100644":
		default:
			return nil, fmt.Errorf("unsupported baseline mode %q", name)
		}
		f.Bytes, err = git("cat-file", "blob", fields[2])
		if err != nil {
			return nil, err
		}
		t[name[len(prefix):]] = f
	}
	if len(t) == 0 {
		return nil, fmt.Errorf("基线 %s 缺少 %s，请提供旧原版目录", base, prefix)
	}
	return t, theme.ValidateTree(t)
}
