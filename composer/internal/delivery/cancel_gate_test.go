package delivery

import (
	"context"
	"errors"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"testing"
)

func TestCanceledRegistryCheckPreservesReason(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	s := scope{p: project.Project{Root: t.TempDir()}, git: process.Runner{Executable: "git"}}
	e := s.checkHookRegistry(ctx, "")
	if !errors.Is(e, context.Canceled) || errors.Is(e, ErrPushGate) {
		t.Fatalf("取消后错误地建议更换文件系统: %v", e)
	}
}
