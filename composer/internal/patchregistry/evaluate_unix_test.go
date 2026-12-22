//go:build darwin || linux || freebsd || openbsd || netbsd

package patchregistry

import (
	"os"
	"reflect"
	"syscall"
	"testing"
)

func TestEvaluatorRejectsActivePayloadFIFO(t *testing.T) {
	fixture := newEvaluationFixture(t)
	if err := os.Remove(fixture.payloadFile); err != nil {
		t.Fatal(err)
	}
	if err := syscall.Mkfifo(fixture.payloadFile, 0o600); err != nil {
		t.Skipf("mkfifo unavailable: %v", err)
	}
	assessment := singleAssessment(t, fixture.evaluate(t))
	if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
		t.Fatalf("state = %q, want invalid", got)
	}
	if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, []string{FindingActivePayloadUnsafe}) {
		t.Fatalf("finding codes = %v", got)
	}
}
