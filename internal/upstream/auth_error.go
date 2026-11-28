package upstream

import (
	"errors"
	"strings"
)

// confirmedSessionDeadMarkers are account-level terminal auth signals. Keep this
// list narrow: a bare HTTP 401 (for example an OpenResty "401 Authorization
// Required" page) is not proof that the refresh session is dead.
var confirmedSessionDeadMarkers = []string{
	"offline user session not found",
	"12153",
	"invalid refresh token",
	"invalid_refresh_token",
	"refresh token invalid",
	"refresh token expired",
	"refresh token has expired",
	"refresh token is invalid",
	"invalid_grant",
	"no accesstoken in response",
}

// IsConfirmedSessionDead reports whether err is a confirmed terminal auth
// failure that requires re-login. Generic/transient HTTP 401 responses must not
// match this helper.
func IsConfirmedSessionDead(err error) bool {
	if err == nil {
		return false
	}
	var ue *Error
	if errors.As(err, &ue) {
		if ue.Kind == ErrSessionDead {
			return true
		}
		return hasConfirmedSessionDeadMarker(ue.Msg)
	}
	return hasConfirmedSessionDeadMarker(err.Error())
}

// IsHTTP401 reports whether err carries an HTTP 401 auth failure. It accepts
// both structured upstream errors and the common textual forms returned by
// mocks/proxies.
func IsHTTP401(err error) bool {
	if err == nil {
		return false
	}
	var ue *Error
	if errors.As(err, &ue) {
		return ue.Status == 401
	}
	msg := strings.ToLower(err.Error())
	return strings.Contains(msg, "http 401") ||
		strings.Contains(msg, "status 401") ||
		strings.Contains(msg, "401 authorization required") ||
		strings.Contains(msg, "401 unauthorized")
}

// IsAuthFailure reports any auth failure that deserves the refresh/replay path
// before account penalty. Confirmed dead sessions are included so callers can
// branch on IsConfirmedSessionDead first.
func IsAuthFailure(err error) bool {
	return IsConfirmedSessionDead(err) || IsHTTP401(err)
}

// IsTransientAuthFailure is true only for unconfirmed 401-class failures, which
// are candidates for one refresh/replay attempt instead of permanent isolation.
func IsTransientAuthFailure(err error) bool {
	return IsHTTP401(err) && !IsConfirmedSessionDead(err)
}

func hasConfirmedSessionDeadMarker(msg string) bool {
	if strings.TrimSpace(msg) == "" {
		return false
	}
	lower := strings.ToLower(msg)
	for _, marker := range confirmedSessionDeadMarkers {
		if strings.Contains(lower, marker) {
			return true
		}
	}
	return false
}
