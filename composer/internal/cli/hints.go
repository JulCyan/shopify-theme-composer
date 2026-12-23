package cli

import (
	"os"
	"regexp"
	"strconv"
	"strings"
	"unicode/utf8"
)

// Hints are for the same working directory and shell that launched Composer.
// A zero invocation keeps stored recovery advice independent of local paths.
type invocation struct {
	binary string
	root   string
}

func (a *app) invocation() invocation {
	inv := invocation{binary: os.Args[0]}
	if a.o.seen["root"] {
		inv.root = a.p.ConfigRoot
	}
	return inv
}

var plainWord = regexp.MustCompile(`^[a-zA-Z0-9_./-]+$`)

// Format arguments for copying into a POSIX shell. Never execute this string.
func (inv invocation) command(args ...string) string {
	words := make([]string, 0, len(args)+3)
	if inv.binary != "" {
		words = append(words, inv.binary)
	}
	words = append(words, args...)
	if inv.root != "" {
		words = append(words, "--root", inv.root)
	}
	for i, word := range words {
		isRoot := inv.root != "" && i == len(words)-1
		if !isRoot && plainWord.MatchString(word) {
			continue
		}
		if !utf8.ValidString(word) || strings.IndexFunc(word, func(r rune) bool { return !strconv.IsPrint(r) }) >= 0 {
			return "（路径或参数含不可显示字符，已省略命令。）"
		}
		words[i] = "'" + strings.ReplaceAll(word, "'", "'\\''") + "'"
	}
	return strings.Join(words, " ")
}
