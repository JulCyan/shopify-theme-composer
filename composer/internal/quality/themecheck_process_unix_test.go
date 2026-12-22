//go:build darwin || linux

package quality

import (
	"context"
	"os/exec"
	"testing"
	"time"
)

func TestThemeCheckCancellationReapsPTYChildren(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 150*time.Millisecond)
	defer cancel()
	command := exec.CommandContext(ctx, "sh", "-c", "sleep 30 & wait")
	began := time.Now()
	_, err := runThemeCheckTextCommand(command)
	if err == nil || ctx.Err() == nil {
		t.Fatalf("cancellation not observed: %v", err)
	}
	if elapsed := time.Since(began); elapsed > 3*time.Second {
		t.Fatalf("PTY child retained output pipe for %s", elapsed)
	}
}
