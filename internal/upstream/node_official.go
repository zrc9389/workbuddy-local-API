package upstream

import (
	butls "github.com/bogdanfinn/utls"
)

// nodeOfficialNodeVersion / nodeOfficialElectronVersion 固定本次指纹对齐的官方运行时。
const (
	nodeOfficialNodeVersion     = "v22.21.1"
	nodeOfficialElectronVersion = "37.10.3"
	nodeOfficialALPN            = "http/1.1"
	nodeOfficialDefaultCliVer   = "2.181.0"
)

// newNodeOfficialClientHelloSpec 返回 Electron 37.10.3 / Node v22.21.1 BoringSSL
// ClientHello 的逐字段复刻。每次拨号都必须重新调用本函数：ApplyPreset 会改写
// 扩展内部切片（SNI/key_share/padding），跨连接共享同一 spec 会造成状态串线。
func newNodeOfficialClientHelloSpec() *butls.ClientHelloSpec {
	return &butls.ClientHelloSpec{
		TLSVersMin: butls.VersionTLS12,
		TLSVersMax: butls.VersionTLS13,
		CipherSuites: []uint16{
			0x1301, 0x1302, 0x1303,
			0xc02f, 0xc02b, 0xc030, 0xc02c, 0xc027,
			0xcca9, 0xcca8,
			0xc009, 0xc013, 0xc00a, 0xc014,
			0x009c, 0x009d, 0x002f, 0x0035,
		},
		CompressionMethods: []uint8{0},
		Extensions: []butls.TLSExtension{
			&butls.SNIExtension{},
			&butls.ExtendedMasterSecretExtension{},
			&butls.RenegotiationInfoExtension{Renegotiation: butls.RenegotiateOnceAsClient},
			&butls.SupportedCurvesExtension{Curves: []butls.CurveID{
				butls.X25519, butls.CurveP256, butls.CurveP384,
			}},
			&butls.SupportedPointsExtension{SupportedPoints: []byte{butls.PointFormatUncompressed}},
			&butls.SessionTicketExtension{},
			&butls.ALPNExtension{AlpnProtocols: []string{nodeOfficialALPN}},
			&butls.SignatureAlgorithmsExtension{SupportedSignatureAlgorithms: []butls.SignatureScheme{
				butls.ECDSAWithP256AndSHA256,
				butls.PSSWithSHA256,
				butls.PKCS1WithSHA256,
				butls.ECDSAWithP384AndSHA384,
				butls.PSSWithSHA384,
				butls.PKCS1WithSHA384,
				butls.PSSWithSHA512,
				butls.PKCS1WithSHA512,
				butls.PKCS1WithSHA1,
			}},
			&butls.KeyShareExtension{KeyShares: []butls.KeyShare{{Group: butls.X25519}}},
			&butls.PSKKeyExchangeModesExtension{Modes: []uint8{butls.PskModeDHE}},
			&butls.SupportedVersionsExtension{Versions: []uint16{butls.VersionTLS13, butls.VersionTLS12}},
			&butls.UtlsPaddingExtension{GetPaddingLen: butls.BoringPaddingStyle},
		},
	}
}
