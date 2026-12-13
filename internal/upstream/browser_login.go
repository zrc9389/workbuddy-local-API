package upstream

import (
	"errors"
	"fmt"
	"strings"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

// BrowserLoginAuth returns an isolated auth copy whose only egress is the
// caller-supplied browser-login default proxy. It is the sole explicit opt-in
// for using the default egress on account-shaped upstream calls.
//
// Callers must use the returned copy only for the in-progress browser OAuth
// flow (registration activation, trial claim, and the optional login check-in).
// The copy has no FilePath and must never be added to the account pool or
// persisted; the original account keeps its own bound ProxyURL unchanged.
func (c *Client) BrowserLoginAuth(a *auth.Auth, defaultProxy string) (*auth.Auth, error) {
	if c == nil || a == nil {
		return nil, errors.New("browser login auth unavailable")
	}
	raw := strings.TrimSpace(defaultProxy)
	if raw == "" {
		return nil, errors.New("browser login default egress is not configured")
	}
	if err := auth.ValidateProxyURL(raw); err != nil {
		return nil, fmt.Errorf("browser login default egress invalid: %w", err)
	}
	profile := a.DeviceProfileValue()
	flow := &auth.Auth{
		AccessToken:   a.AccessTokenValue(),
		RefreshToken:  a.RefreshTokenValue(),
		Domain:        a.DomainValue(),
		UID:           a.UID,
		EnterpriseID:  a.EnterpriseID,
		TokenSource:   a.TokenSourceValue(),
		IdSource:      a.IdSourceValue(),
		Nickname:      a.NicknameValue(),
		DeviceToken:   a.DeviceToken,
		DeviceProfile: &profile,
		ProxyURL:      raw,
	}
	if _, err := auth.BackfillRealmFor(flow, a.Realm()); err != nil {
		return nil, fmt.Errorf("browser login realm: %w", err)
	}
	return flow, nil
}
