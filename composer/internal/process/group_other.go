//go:build !darwin && !linux

package process

import (
	"errors"
	"os/exec"
)

func prepare(*exec.Cmd) error { return errors.New("managed processes require macOS or Linux") }
func cleanup(*exec.Cmd)       {}
