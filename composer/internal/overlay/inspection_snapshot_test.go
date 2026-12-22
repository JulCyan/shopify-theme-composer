package overlay

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"testing"
)

func TestInspectionFrozenFilesReturnsDeepClone(t *testing.T) {
	fixture := newMaterializerFixture(t)
	executablePath := filepath.Join(fixture.root, "theme", "assets", "mode-probe.js")
	if err := os.MkdirAll(filepath.Dir(executablePath), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(executablePath, []byte("probe\n"), 0o755); err != nil {
		t.Fatal(err)
	}

	inspection, err := Inspect(context.Background(), fixture.options(PurposeRawUpgrade, ""))
	if err != nil {
		t.Fatalf("Inspect() error = %v", err)
	}

	first := inspection.FrozenFiles()
	second := inspection.FrozenFiles()
	if len(first) == 0 || len(second) != len(first) {
		t.Fatalf("frozen files = %d/%d, want matching non-empty snapshots", len(first), len(second))
	}
	want := append([]byte(nil), second[0].Bytes...)
	first[0].Path = "layout/mutated.liquid"
	first[0].Bytes[0] ^= 0xff

	third := inspection.FrozenFiles()
	if third[0].Path != second[0].Path || !bytes.Equal(third[0].Bytes, want) {
		t.Fatalf("FrozenFiles() leaked caller mutation: first=%+v third=%+v", first[0], third[0])
	}
	for _, file := range third {
		if file.Path == "assets/mode-probe.js" && file.Mode != GitFileModeExecutable {
			t.Fatalf("executable frozen mode = %q, want %s", file.Mode, GitFileModeExecutable)
		}
	}
}
