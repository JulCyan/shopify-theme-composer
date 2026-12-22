package e2e

import (
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestNativeSIGINTSettlesReturnToBaseline(t *testing.T) {
	fake, err := fakePath(t)
	if err != nil {
		t.Fatal(err)
	}
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), "alpha"}
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	const name = "layout/theme.liquid"
	value := func(marker string) string { return marker + " {{ content_for_layout }}" }
	source := filepath.Join(f.root, "theme", name)
	put(t, source, value("A"))
	stop := startRemoteDev(t, f, "alpha")
	for _, marker := range []string{"B", "C", "A", "D", "A"} {
		put(t, source, value(marker))
		for deadline := time.Now().Add(10 * time.Second); ; {
			body, err := os.ReadFile(filepath.Join(state, "202/tree", name))
			if err == nil && string(body) == value(marker) {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("native upload did not observe %s: %s %v", marker, body, err)
			}
			time.Sleep(10 * time.Millisecond)
		}
	}
	// This sends a real SIGINT to the installed command and checks both its
	// final JSON and durable run: pending=0, succeeded, no external failure.
	stop()
}
