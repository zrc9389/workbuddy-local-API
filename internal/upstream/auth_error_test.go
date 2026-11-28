package upstream

import (
	"errors"
	"testing"
)

func TestAuthFailureClassification(t *testing.T) {
	tests := []struct {
		name          string
		err           error
		authFailure   bool
		sessionDead   bool
		transientAuth bool
	}{
		{
			name:          "openresty_html_401_is_transient",
			err:           errors.New("HTTP 401 Authorization Required"),
			authFailure:   true,
			sessionDead:   false,
			transientAuth: true,
		},
		{
			name:          "structured_generic_401_is_transient",
			err:           &Error{Kind: ErrClient, Status: 401, Msg: "<html><title>401 Authorization Required</title></html>"},
			authFailure:   true,
			sessionDead:   false,
			transientAuth: true,
		},
		{
			name:        "12153_is_confirmed",
			err:         &Error{Kind: ErrClient, Status: 401, Msg: `{"code":12153,"msg":"Offline user session not found"}`},
			authFailure: true,
			sessionDead: true,
		},
		{
			name:        "err_session_dead_is_confirmed",
			err:         &Error{Kind: ErrSessionDead, Status: 401, Msg: "offline"},
			authFailure: true,
			sessionDead: true,
		},
		{
			name:        "invalid_refresh_token_is_confirmed",
			err:         errors.New("refresh_failed: invalid refresh token"),
			authFailure: true,
			sessionDead: true,
		},
		{
			name:        "missing_access_token_is_confirmed",
			err:         errors.New("refresh_failed: no accessToken in response — re-login required"),
			authFailure: true,
			sessionDead: true,
		},
		{
			name:        "server_error_is_not_auth",
			err:         &Error{Kind: ErrServer, Status: 500, Msg: "boom"},
			authFailure: false,
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if got := IsAuthFailure(tt.err); got != tt.authFailure {
				t.Fatalf("IsAuthFailure=%v want %v", got, tt.authFailure)
			}
			if got := IsConfirmedSessionDead(tt.err); got != tt.sessionDead {
				t.Fatalf("IsConfirmedSessionDead=%v want %v", got, tt.sessionDead)
			}
			if got := IsTransientAuthFailure(tt.err); got != tt.transientAuth {
				t.Fatalf("IsTransientAuthFailure=%v want %v", got, tt.transientAuth)
			}
		})
	}
}
