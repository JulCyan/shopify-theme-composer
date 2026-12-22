package shopifyjson

import "testing"

func TestEverySourceConversionRejectsDuplicateObjectKeys(t *testing.T) {
	input := []byte(`{"a":1,"a":2}`)
	for _, test := range []struct {
		name    string
		convert func([]byte) ([]byte, error)
	}{{"normalize", Normalize}, {"source", SourceBytes}} {
		t.Run(test.name, func(t *testing.T) {
			if _, err := test.convert(input); err == nil {
				t.Fatal("accepted duplicate keys")
			}
		})
	}
}

func TestSourceConversionRejectsGeneratedHeaderWithAdditionalNotice(t *testing.T) {
	for _, line := range []string{"SPDX-License-Identifier: MIT", "Copyright 2026 Example", "Keep this author note"} {
		input := []byte("/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * " + line + "\n * ------------------------------------------------------------\n */\n{\"value\":1}\n")
		for _, test := range []struct {
			name    string
			convert func([]byte) ([]byte, error)
		}{{"source", SourceBytes}, {"normalize", Normalize}} {
			t.Run(test.name+"/"+line, func(t *testing.T) {
				if _, err := test.convert(input); err == nil {
					t.Fatal("discarded additional notice with generated header")
				}
			})
		}
	}
}

func TestSourceConversionAcceptsExplicitEditorHeaderVariants(t *testing.T) {
	for _, editor := range []string{"theme editor", "language editor"} {
		input := []byte("/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n *\n * This file may be updated by the Shopify admin " + editor + "\n * or related systems. Please exercise caution as any changes\n * made to this file may be overwritten.\n * ------------------------------------------------------------\n */\n{\"second\":2,\"first\":1}\n")
		body, err := SourceBytes(input)
		if err != nil || string(body) != "{\"second\":2,\"first\":1}\n" {
			t.Fatalf("%s: %q,%v", editor, body, err)
		}
	}
}

func TestAppPlacementInOrderArrays(t *testing.T) {
	before := []byte(`{"sections":{"s":{"blocks":{"app":{"type":"@app"},"copy":{"type":"text"}},"block_order":["copy","app"]},"hero":{}},"order":["s","hero"]}`)
	for _, after := range []string{
		`{"sections":{"s":{"blocks":{"app":{"type":"@app"},"copy":{"type":"text"}},"block_order":["app","copy"]},"hero":{}},"order":["s","hero"]}`,
		`{"sections":{"s":{"blocks":{"app":{"type":"@app"},"copy":{"type":"text"}},"block_order":["copy","app"]},"hero":{}},"order":["hero","s"]}`,
	} {
		if UnchangedApps(before, []byte(after)) {
			t.Errorf("accepted moved app in %s", after)
		}
	}
	if !UnchangedApps(before, []byte(`{"sections":{"s":{"blocks":{"app":{"type":"@app"},"copy":{"type":"text","settings":{"label":"ok"}}},"block_order":["copy","app"]},"hero":{}},"order":["s","hero"]}`)) {
		t.Fatal("ordinary text change blocked")
	}
}
