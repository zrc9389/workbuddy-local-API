package upstream

import (
	"net/http"
	"testing"
)

func TestIsExplicitBanDistinguishesBansFromRecoverableAuthFailures(t *testing.T) {
	banned := []string{
		"account banned",
		"Account is banned by upstream",
		"user banned",
		"banned",
		"account suspended",
		"suspended",
		"account frozen",
		"frozen",
		"permanently disabled",
		"disabled by admin",
		"unusual activity",
		"账号存在异常行为",
		"账号已被封",
		"账号被封",
		"封号",
		"封禁",
	}
	for _, body := range banned {
		if !IsExplicitBan(body) {
			t.Errorf("IsExplicitBan(%q)=false, want true", body)
		}
	}
	notBanned := []string{
		`{"code":11140,"msg":"request illegal"}`,
		"12153 session dead",
		"HTTP 401 unauthorized",
		`{"code":14017,"msg":"trial not activated"}`,
		"429 rate limit",
		"token expired",
	}
	for _, body := range notBanned {
		if IsExplicitBan(body) {
			t.Errorf("IsExplicitBan(%q)=true, want false", body)
		}
	}
}

func TestClassifyExplicitBanAsAccountFault(t *testing.T) {
	if got := Classify(http.StatusForbidden, "account banned"); got != ErrAccountFault {
		t.Fatalf("explicit ban classified as %s, want account fault", got)
	}
	if got := Classify(http.StatusForbidden, `{"code":11140,"msg":"request illegal"}`); got != ErrAccountFault {
		t.Fatalf("11140 classified as %s, want account fault", got)
	}
}
