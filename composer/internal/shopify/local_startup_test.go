package shopify

import (
	"net"
	"testing"
)

func TestReadinessRequiresExactLocalPort(t *testing.T) {
	l, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	defer l.Close()
	called := false
	address := l.Addr().String()
	s := newStartup(t.Context(), address, Theme{ID: "42", Domain: domain}, func(Links) { called = true })
	s.Write([]byte("http://" + address + "1\nhttps://" + domain + "/?preview_theme_id=42\n"))
	if called {
		t.Fatal("较长端口误报 ready")
	}
	s.Write([]byte("http://" + address + "/\n"))
	if !called {
		t.Fatal("实际端口未报告 ready")
	}
}
