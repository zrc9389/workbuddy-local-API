package mobile

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/base64"
	"encoding/pem"
	"fmt"
	"math/big"
	"net"
	"os"
	"path/filepath"
	"sync"
	"time"
)

const tlsDirName = "mobile-tls"

type tlsIdentity struct {
	cert       tls.Certificate
	leaf       *x509.Certificate
	spki       []byte
	spkiB64URL string
}

type identityState struct {
	identity *tlsIdentity
	binding  []byte
}

func newIdentityState(identity *tlsIdentity) *identityState {
	if identity == nil {
		return nil
	}
	sum := sha256.Sum256(identity.spki)
	return &identityState{
		identity: identity,
		binding:  append([]byte(nil), sum[:]...),
	}
}

var identityRotateMu sync.Mutex

func loadOrCreateIdentity(stateDir string) (*tlsIdentity, error) {
	if stateDir == "" {
		return nil, fmt.Errorf("mobile state directory is empty")
	}
	dir := filepath.Join(stateDir, tlsDirName)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, fmt.Errorf("create mobile tls directory: %w", err)
	}
	certPath := filepath.Join(dir, "cert.pem")
	keyPath := filepath.Join(dir, "key.pem")
	certPEM, certErr := os.ReadFile(certPath)
	keyPEM, keyErr := os.ReadFile(keyPath)
	if certErr == nil && keyErr == nil {
		identity, err := parseIdentity(certPEM, keyPEM)
		if err == nil {
			_ = os.Chmod(certPath, 0o600)
			_ = os.Chmod(keyPath, 0o600)
			return identity, nil
		}
		// Corrupt or mismatched material must be replaced rather than failing the
		// gateway forever. The old files remain until the atomic rename below.
	}
	return generateIdentity(certPath, keyPath)
}

func parseIdentity(certPEM, keyPEM []byte) (*tlsIdentity, error) {
	cert, err := tls.X509KeyPair(certPEM, keyPEM)
	if err != nil {
		return nil, err
	}
	if len(cert.Certificate) == 0 {
		return nil, fmt.Errorf("empty certificate chain")
	}
	leaf, err := x509.ParseCertificate(cert.Certificate[0])
	if err != nil {
		return nil, err
	}
	key, ok := cert.PrivateKey.(*ecdsa.PrivateKey)
	if !ok || key.Curve != elliptic.P256() {
		return nil, fmt.Errorf("mobile TLS key is not ECDSA P-256")
	}
	if leaf.PublicKeyAlgorithm != x509.ECDSA {
		return nil, fmt.Errorf("mobile TLS certificate is not ECDSA")
	}
	spki := leaf.RawSubjectPublicKeyInfo
	if len(spki) == 0 {
		spki, err = x509.MarshalPKIXPublicKey(leaf.PublicKey)
		if err != nil {
			return nil, err
		}
	}
	sum := sha256.Sum256(spki)
	cert.Leaf = leaf
	return &tlsIdentity{cert: cert, leaf: leaf, spki: spki, spkiB64URL: base64.RawURLEncoding.EncodeToString(sum[:])}, nil
}

func generateIdentity(certPath, keyPath string) (*tlsIdentity, error) {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return nil, fmt.Errorf("generate mobile TLS key: %w", err)
	}
	serialLimit := new(big.Int).Lsh(big.NewInt(1), 128)
	serial, err := rand.Int(rand.Reader, serialLimit)
	if err != nil {
		return nil, err
	}
	now := time.Now().UTC()
	template := &x509.Certificate{
		SerialNumber:          serial,
		Subject:               pkix.Name{CommonName: "workbuddy-mobile", Organization: []string{"WorkBuddy Local"}},
		NotBefore:             now.Add(-time.Hour),
		NotAfter:              now.AddDate(10, 0, 0),
		KeyUsage:              x509.KeyUsageDigitalSignature | x509.KeyUsageKeyEncipherment,
		ExtKeyUsage:           []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
		BasicConstraintsValid: true,
		DNSNames:              []string{"localhost"},
		IPAddresses:           []net.IP{net.IPv4(127, 0, 0, 1), net.IPv6loopback, net.IPv4zero},
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		return nil, fmt.Errorf("create mobile TLS certificate: %w", err)
	}
	keyDER, err := x509.MarshalPKCS8PrivateKey(key)
	if err != nil {
		return nil, err
	}
	certPEM := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der})
	keyPEM := pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: keyDER})
	if err := writeFileAtomic(certPath, certPEM, 0o600); err != nil {
		return nil, err
	}
	if err := writeFileAtomic(keyPath, keyPEM, 0o600); err != nil {
		return nil, err
	}
	return parseIdentity(certPEM, keyPEM)
}

func writeFileAtomic(path string, data []byte, mode os.FileMode) error {
	dir := filepath.Dir(path)
	tmp, err := os.CreateTemp(dir, ".tmp-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	defer func() { _ = os.Remove(tmpName) }()
	if err := tmp.Chmod(mode); err != nil {
		_ = tmp.Close()
		return err
	}
	if _, err := tmp.Write(data); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Sync(); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	return os.Rename(tmpName, path)
}

// RotateIdentity regenerates cert.pem/key.pem and swaps the in-memory identity
// atomically. Existing TLS listeners keep serving because GetCertificate reads
// the active identity per handshake.
func (s *Server) RotateIdentity() (string, error) {
	if s == nil {
		return "", fmt.Errorf("mobile server is nil")
	}
	identityRotateMu.Lock()
	defer identityRotateMu.Unlock()
	if s.cfg.StateDir == "" {
		return "", fmt.Errorf("mobile state directory is empty")
	}
	dir := filepath.Join(s.cfg.StateDir, tlsDirName)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return "", fmt.Errorf("create mobile tls directory: %w", err)
	}
	identity, err := generateIdentity(filepath.Join(dir, "cert.pem"), filepath.Join(dir, "key.pem"))
	if err != nil {
		return "", fmt.Errorf("rotate mobile TLS identity: %w", err)
	}
	s.activeIdentity.Store(newIdentityState(identity))
	return identity.spkiB64URL, nil
}
