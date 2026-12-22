//go:build unix

package devworkflow

import (
	"os"
	"testing"

	"golang.org/x/sys/unix"
)

// Use a prepared, neutral benchmark consumer and its isolated runtime.
// CPU includes the config and Git subprocesses used by inputSignature.
func BenchmarkSessionObservation(b *testing.B) {
	root, runtime := os.Getenv("COMPOSER_BENCH_PROJECT"), os.Getenv("COMPOSER_BENCH_RUNTIME")
	if root == "" || runtime == "" {
		b.Skip("requires benchmark consumer and runtime")
	}
	cpu := func() int64 {
		b.Helper()
		var ns int64
		for _, who := range []int{unix.RUSAGE_SELF, unix.RUSAGE_CHILDREN} {
			var usage unix.Rusage
			if err := unix.Getrusage(who, &usage); err != nil {
				b.Fatal(err)
			}
			ns += usage.Utime.Nano() + usage.Stime.Nano()
		}
		return ns
	}
	input := func() error {
		_, err := inputSignature(Options{Root: root, Store: "alpha"})
		return err
	}
	capture := func() error {
		_, err := captureSessionJSON(b.Context(), runtime)
		return err
	}
	for _, tc := range []struct {
		name  string
		scans []func() error
	}{
		{"input", []func() error{input}},
		{"capture", []func() error{capture}},
		{"combined", []func() error{capture, input}},
	} {
		b.Run(tc.name, func(b *testing.B) {
			startCPU := cpu()
			for b.Loop() {
				for _, scan := range tc.scans {
					if err := scan(); err != nil {
						b.Fatal(err)
					}
				}
			}
			b.ReportMetric(float64(cpu()-startCPU)/float64(b.N), "cpu-ns/op")
		})
	}
}
