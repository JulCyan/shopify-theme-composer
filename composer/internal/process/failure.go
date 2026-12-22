package process

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
)

// Failure retains process facts without executable names, arguments or output.
// A missing exit code means that a normal exit status was not observed.
type Failure struct {
	phase    string
	exitCode *int
	signal   string
}

func (f *Failure) Phase() string  { return f.phase }
func (f *Failure) Signal() string { return f.signal }
func (f *Failure) ExitCode() (int, bool) {
	if f.exitCode == nil {
		return 0, false
	}
	return *f.exitCode, true
}
func (f *Failure) Error() string {
	if f.phase == "exit" && f.exitCode != nil {
		return fmt.Sprintf("%s: exited with status %d", ErrExternal, *f.exitCode)
	}
	return ErrExternal.Error() + ": " + f.phase
}
func (f *Failure) Unwrap() error { return ErrExternal }
func (f *Failure) Is(target error) bool {
	return f.phase == "wait_delay" && target == exec.ErrWaitDelay
}

func processFailure(err error, state *os.ProcessState) *Failure {
	f := &Failure{phase: "start"}
	if state != nil {
		f.phase = "collect"
		if code := state.ExitCode(); code >= 0 {
			f.exitCode = &code
		}
		f.signal = exitSignal(state)
	}
	var exited *exec.ExitError
	switch {
	case errors.As(err, &exited):
		f.phase = "exit"
	case errors.Is(err, exec.ErrWaitDelay):
		f.phase = "wait_delay"
	}
	return f
}
