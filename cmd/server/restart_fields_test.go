package main

import (
	"slices"
	"testing"
)

func TestRestartRequiredFieldsCoversStartupOnlySettings(t *testing.T) {
	fields := restartRequiredFields(Default())
	required := []string{
		"upstream.user_agent",
		"upstream.client_version",
		"upstream.cli_version",
		"upstream.client_name",
		"upstream.device_token",
		"upstream.device_token_file",
		"upstream.passthrough_ip",
		"upstream.tls_profile",
		"global.enabled",
		"global.chat_base",
		"global.billing_base",
		"prompt.mode",
		"prompt.file",
		"session_sticky.enabled",
	}
	for _, want := range required {
		if !slices.Contains(fields, want) {
			t.Errorf("restartRequiredFields() missing startup-only field %q", want)
		}
	}
}
