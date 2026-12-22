//go:build !darwin && !linux

package process

import "os"

func exitSignal(*os.ProcessState) string { return "" }
