package mobile

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"math/big"

	"golang.org/x/crypto/hkdf"
)

// The SPAKE2 implementation in this file follows SPAKE2-PROTOCOL.md and the
// Kotlin Spake2Math implementation byte-for-byte. Point arithmetic is explicit:
// crypto/ecdh exposes key agreement but not the point addition used by SPAKE2.

var (
	p256P  = mustBig("FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF")
	p256N  = mustBig("FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551")
	p256A  = new(big.Int).Sub(p256P, big.NewInt(3))
	p256B  = mustBig("5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B")
	p256Gx = mustBig("6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296")
	p256Gy = mustBig("4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5")
	p256G  = &ecPoint{x: p256Gx, y: p256Gy}
)

const (
	spake2DomainM      = "WorkBuddy-SPAKE2-M-v2"
	spake2DomainN      = "WorkBuddy-SPAKE2-N-v2"
	spake2PasswordInfo = "WorkBuddy-SPAKE2-v2-password"
	spake2ConfirmInfo  = "WorkBuddy-SPAKE2-v2-confirm"
)

type ecPoint struct {
	x *big.Int
	y *big.Int
}

func mustBig(s string) *big.Int {
	v, ok := new(big.Int).SetString(s, 16)
	if !ok {
		panic("invalid P-256 constant")
	}
	return v
}

func modP(v *big.Int) *big.Int {
	return new(big.Int).Mod(v, p256P)
}

func pointAdd(left, right *ecPoint) *ecPoint {
	if left == nil {
		return right
	}
	if right == nil {
		return left
	}
	if left.x.Cmp(right.x) == 0 {
		if left.y.Cmp(right.y) != 0 {
			return nil
		}
		if left.y.Sign() == 0 {
			return nil
		}
		// slope = (3*x^2 + a) / (2*y)
		num := new(big.Int).Mul(left.x, left.x)
		num.Mul(num, big.NewInt(3))
		num.Add(num, p256A)
		den := new(big.Int).Lsh(left.y, 1)
		den.ModInverse(den, p256P)
		if den == nil {
			return nil
		}
		slope := modP(num.Mul(num, den))
		x3 := new(big.Int).Mul(slope, slope)
		x3.Sub(x3, new(big.Int).Lsh(left.x, 1))
		x3 = modP(x3)
		y3 := new(big.Int).Sub(left.x, x3)
		y3.Mul(slope, y3)
		y3.Sub(y3, left.y)
		return &ecPoint{x: x3, y: modP(y3)}
	}
	dy := new(big.Int).Sub(right.y, left.y)
	dx := new(big.Int).Sub(right.x, left.x)
	inv := new(big.Int).ModInverse(dx, p256P)
	if inv == nil {
		return nil
	}
	slope := modP(dy.Mul(dy, inv))
	x3 := new(big.Int).Mul(slope, slope)
	x3.Sub(x3, left.x)
	x3.Sub(x3, right.x)
	x3 = modP(x3)
	y3 := new(big.Int).Sub(left.x, x3)
	y3.Mul(slope, y3)
	y3.Sub(y3, left.y)
	return &ecPoint{x: x3, y: modP(y3)}
}

func pointNegate(p *ecPoint) *ecPoint {
	if p == nil {
		return nil
	}
	y := new(big.Int).Sub(p256P, p.y)
	return &ecPoint{x: new(big.Int).Set(p.x), y: modP(y)}
}

func scalarMult(k *big.Int, p *ecPoint) *ecPoint {
	if p == nil {
		return nil
	}
	n := new(big.Int).Mod(k, p256N)
	if n.Sign() == 0 {
		return nil
	}
	var result *ecPoint
	addend := p
	for n.Sign() > 0 {
		if n.Bit(0) == 1 {
			result = pointAdd(result, addend)
		}
		addend = pointAdd(addend, addend)
		n.Rsh(n, 1)
	}
	return result
}

func encodePoint(p *ecPoint) []byte {
	out := make([]byte, 65)
	out[0] = 0x04
	writeFixed(p.x, out[1:33])
	writeFixed(p.y, out[33:65])
	return out
}

func writeFixed(v *big.Int, dst []byte) {
	raw := v.Bytes()
	if len(raw) > len(dst) {
		raw = raw[len(raw)-len(dst):]
	}
	copy(dst[len(dst)-len(raw):], raw)
}

func decodePoint(raw []byte) (*ecPoint, error) {
	if len(raw) != 65 || raw[0] != 0x04 {
		return nil, errors.New("share is not an uncompressed P-256 point")
	}
	x := new(big.Int).SetBytes(raw[1:33])
	y := new(big.Int).SetBytes(raw[33:65])
	if x.Cmp(p256P) >= 0 || y.Cmp(p256P) >= 0 {
		return nil, errors.New("point coordinate out of range")
	}
	lhs := modP(new(big.Int).Mul(y, y))
	rhs := new(big.Int).Mul(x, x)
	rhs.Mul(rhs, x)
	rhs.Add(rhs, new(big.Int).Mul(p256A, x))
	rhs.Add(rhs, p256B)
	if lhs.Cmp(modP(rhs)) != 0 {
		return nil, errors.New("point is not on P-256")
	}
	if x.Sign() == 0 && y.Sign() == 0 {
		return nil, errors.New("point is the identity")
	}
	return &ecPoint{x: x, y: y}, nil
}

func hashToCurve(label string) *ecPoint {
	domain := []byte(label)
	for counter := 0; counter <= 255; counter++ {
		h := sha256.New()
		_, _ = h.Write(domain)
		_, _ = h.Write([]byte{0, byte(counter)})
		x := new(big.Int).SetBytes(h.Sum(nil))
		x.Mod(x, p256P)
		rhs := new(big.Int).Mul(x, x)
		rhs.Mul(rhs, x)
		rhs.Add(rhs, new(big.Int).Mul(p256A, x))
		rhs.Add(rhs, p256B)
		rhs = modP(rhs)
		// p == 3 mod 4, so sqrt(candidate) = candidate^((p+1)/4) when a root exists.
		exp := new(big.Int).Add(p256P, big.NewInt(1))
		exp.Rsh(exp, 2)
		y := new(big.Int).Exp(rhs, exp, p256P)
		yy := new(big.Int).Mul(y, y)
		if modP(yy).Cmp(rhs) != 0 {
			continue
		}
		if y.Bit(0) == 1 {
			y.Sub(p256P, y)
		}
		return &ecPoint{x: x, y: y}
	}
	panic("SPAKE2 hash-to-curve exhausted counter space")
}

var (
	spake2M = hashToCurve(spake2DomainM)
	spake2N = hashToCurve(spake2DomainN)
)

func hkdfBytes(ikm, salt []byte, info string, length int) ([]byte, error) {
	r := hkdf.New(sha256.New, ikm, salt, []byte(info))
	out := make([]byte, length)
	if _, err := io.ReadFull(r, out); err != nil {
		return nil, err
	}
	return out, nil
}

func hmacSHA256(key, data []byte) []byte {
	m := hmac.New(sha256.New, key)
	_, _ = m.Write(data)
	return m.Sum(nil)
}

// PasswordScalar implements the transcript-independent password scalar derivation.
func PasswordScalar(code, pairingID string) (*big.Int, error) {
	if !validPairingCode(code) {
		return nil, errors.New("pairing code must be exactly six digits")
	}
	if pairingID == "" {
		return nil, errors.New("pairing id must not be empty")
	}
	okm, err := hkdfBytes([]byte(code), []byte(pairingID), spake2PasswordInfo, 48)
	if err != nil {
		return nil, err
	}
	w := new(big.Int).SetBytes(okm)
	w.Mod(w, new(big.Int).Sub(p256N, big.NewInt(1)))
	w.Add(w, big.NewInt(1))
	return w, nil
}

// ClientShare computes X = x*G + w*M.
func ClientShare(code, pairingID string, ephemeral *big.Int) ([]byte, error) {
	return blindedShare(code, pairingID, ephemeral, spake2M)
}

// ServerShare computes Y = y*G + w*N.
func ServerShare(code, pairingID string, ephemeral *big.Int) ([]byte, error) {
	return blindedShare(code, pairingID, ephemeral, spake2N)
}

func blindedShare(code, pairingID string, ephemeral *big.Int, blind *ecPoint) ([]byte, error) {
	if ephemeral == nil || ephemeral.Sign() <= 0 || ephemeral.Cmp(p256N) >= 0 {
		return nil, errors.New("invalid ephemeral scalar")
	}
	w, err := PasswordScalar(code, pairingID)
	if err != nil {
		return nil, err
	}
	p := pointAdd(scalarMult(ephemeral, p256G), scalarMult(w, blind))
	if p == nil {
		return nil, errors.New("degenerate share")
	}
	return encodePoint(p), nil
}

type ConfirmKeys struct {
	ClientKey  []byte
	ServerKey  []byte
	Transcript []byte
}

func transcript(pairingID string, clientShare, serverShare, channelBinding []byte) ([]byte, error) {
	out := make([]byte, 0, 4+2+len(pairingID)+2+len(clientShare)+2+len(serverShare)+2+32)
	out = append(out, []byte("WBS2")...)
	for _, field := range [][]byte{[]byte(pairingID), clientShare, serverShare, channelBinding} {
		if len(field) > 0xffff {
			return nil, errors.New("transcript field too large")
		}
		out = append(out, byte(len(field)>>8), byte(len(field)))
		out = append(out, field...)
	}
	return out, nil
}

func deriveConfirmKeys(shared *ecPoint, pairingID string, clientShare, serverShare, channelBinding []byte) (ConfirmKeys, error) {
	if shared == nil {
		return ConfirmKeys{}, errors.New("degenerate shared point")
	}
	tr, err := transcript(pairingID, clientShare, serverShare, channelBinding)
	if err != nil {
		return ConfirmKeys{}, err
	}
	th := sha256.Sum256(tr)
	okm, err := hkdfBytes(encodePoint(shared), th[:], spake2ConfirmInfo, 64)
	if err != nil {
		return ConfirmKeys{}, err
	}
	return ConfirmKeys{ClientKey: okm[:32], ServerKey: okm[32:], Transcript: th[:]}, nil
}

// ServerStart returns the server share and both confirmation values for a
// client share. The caller persists ExpectedClientConfirm and TranscriptHash.
func ServerStart(code, pairingID string, clientShare, channelBinding []byte, ephemeral *big.Int) (serverShare, serverConfirm, expectedClientConfirm, transcriptHash []byte, err error) {
	clientPoint, err := decodePoint(clientShare)
	if err != nil {
		return nil, nil, nil, nil, err
	}
	w, err := PasswordScalar(code, pairingID)
	if err != nil {
		return nil, nil, nil, nil, err
	}
	y := ephemeral
	if y == nil {
		y, err = randomScalar()
		if err != nil {
			return nil, nil, nil, nil, err
		}
	}
	serverPoint := pointAdd(scalarMult(y, p256G), scalarMult(w, spake2N))
	if serverPoint == nil {
		return nil, nil, nil, nil, errors.New("degenerate server share")
	}
	serverShare = encodePoint(serverPoint)
	unblinded := pointAdd(clientPoint, pointNegate(scalarMult(w, spake2M)))
	shared := scalarMult(y, unblinded)
	if shared == nil {
		return nil, nil, nil, nil, errors.New("degenerate shared point")
	}
	keys, err := deriveConfirmKeys(shared, pairingID, clientShare, serverShare, channelBinding)
	if err != nil {
		return nil, nil, nil, nil, err
	}
	serverConfirm = hmacSHA256(keys.ServerKey, append(keys.Transcript, []byte("server")...))
	expectedClientConfirm = hmacSHA256(keys.ClientKey, append(keys.Transcript, []byte("client")...))
	return serverShare, serverConfirm, expectedClientConfirm, keys.Transcript, nil
}

// ClientStart/ClientFinish are exported for interoperability tests and for
// cross-implementation validation; production only uses the server side.
func ClientStart(code, pairingID string, ephemeral *big.Int) (share []byte, err error) {
	if ephemeral == nil {
		ephemeral, err = randomScalar()
		if err != nil {
			return nil, err
		}
	}
	return ClientShare(code, pairingID, ephemeral)
}

func ClientFinish(code, pairingID string, clientShare, serverShare, channelBinding []byte, ephemeral *big.Int) (clientConfirm, expectedServerConfirm []byte, err error) {
	p, err := decodePoint(serverShare)
	if err != nil {
		return nil, nil, err
	}
	w, err := PasswordScalar(code, pairingID)
	if err != nil {
		return nil, nil, err
	}
	unblinded := pointAdd(p, pointNegate(scalarMult(w, spake2N)))
	shared := scalarMult(ephemeral, unblinded)
	keys, err := deriveConfirmKeys(shared, pairingID, clientShare, serverShare, channelBinding)
	if err != nil {
		return nil, nil, err
	}
	clientConfirm = hmacSHA256(keys.ClientKey, append(keys.Transcript, []byte("client")...))
	expectedServerConfirm = hmacSHA256(keys.ServerKey, append(keys.Transcript, []byte("server")...))
	return clientConfirm, expectedServerConfirm, nil
}

func base64URL(raw []byte) string {
	return base64.RawURLEncoding.EncodeToString(raw)
}

func decodeBase64URL(text string, expected int) ([]byte, error) {
	raw, err := base64.RawURLEncoding.DecodeString(text)
	if err != nil {
		return nil, fmt.Errorf("invalid base64url: %w", err)
	}
	if expected > 0 && len(raw) != expected {
		return nil, fmt.Errorf("expected %d bytes, got %d", expected, len(raw))
	}
	return raw, nil
}

func constantTimeEqual(a, b []byte) bool {
	return hmac.Equal(a, b)
}
