//go:build !darwin && !linux

package quality

import "os/exec"

func prepareThemeCheckProcess(cmd *exec.Cmd, terminal bool) {}
func cleanupThemeCheckProcess(cmd *exec.Cmd)                {}
