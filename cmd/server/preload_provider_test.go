package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/localauth"
)

func TestInstallPreloadProviderReadOnly(t *testing.T) {
	auth, err := localauth.New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	installPreloadProvider(auth.Preload())
	bundle, err := auth.Preload().GetOrCreateBundle()
	if err != nil {
		t.Fatal(err)
	}
	if bundle == nil || bundle.Ciphertext == "" || bundle.IV == "" {
		t.Fatalf("preload bundle missing: %+v", bundle)
	}
}

func TestInstallPreloadProviderSourceHasNoLogWarmup(t *testing.T) {
	raw, err := os.ReadFile("main.go")
	if err != nil {
		t.Fatal(err)
	}
	src := string(raw)
	start := strings.Index(src, "func installPreloadProvider(")
	if start < 0 {
		t.Fatal("installPreloadProvider missing")
	}
	end := strings.Index(src[start:], "\n}\n")
	if end < 0 {
		t.Fatal("installPreloadProvider body end missing")
	}
	body := src[start : start+end+3]
	for _, forbidden := range []string{"Rollup", "Snapshot"} {
		if strings.Contains(body, forbidden) {
			t.Fatalf("unauthenticated preload provider must not call %s: %s", forbidden, body)
		}
	}
}
