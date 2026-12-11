package mobile

import (
	"encoding/hex"
	"math/big"
	"testing"
)

func mustHex(t *testing.T, text string) []byte {
	t.Helper()
	raw, err := hex.DecodeString(text)
	if err != nil {
		t.Fatalf("hex: %v", err)
	}
	return raw
}

func TestSpake2PublishedInteropVector(t *testing.T) {
	pairingID := "wb-vector-001"
	code := "246810"
	cb := make([]byte, 32)
	for i := range cb {
		cb[i] = byte(i)
	}
	wantX := mustHex(t, "04661314135dc62c741bdb8489634c961c05a1ebec565ec2df00a8844aca9d24283db11ef830a780d7329a6747b850537275b2dc9f684c7aff4f9a9efde7c5b58c")
	wantY := mustHex(t, "0499d4e9d82e66c819d05c6ec1e163989b6b453197df73be50fd48c1537242d9b2e9af351549f58b8c93e33e1de97401b1645c1e871ab603f863531d57f177e073")
	wantW := mustHex(t, "3d01b39ff015238b2829accb0aefc0fd127b861b33193edeadcf7baf39fdd178")
	wantCC := mustHex(t, "5cdef4edcf7b069262223a0bde49bfd659c1eae9d4155457915256a9bfc245aa")
	wantSC := mustHex(t, "214b0da315d44d746c470eb91109267e4f14453cf59cb6b9b18d5cbe323393ca")
	wantTH := mustHex(t, "126735e4f4a6a48db8ccc3f007322685ae0d08985b402ab72b5361e2bf3089e4")

	w, err := PasswordScalar(code, pairingID)
	if err != nil {
		t.Fatal(err)
	}
	if got := w.FillBytes(make([]byte, 32)); !constantTimeEqual(got, wantW) {
		t.Fatalf("password scalar mismatch\ngot  %x\nwant %x", got, wantW)
	}
	x := ClientShareMust(t, code, pairingID, big.NewInt(1))
	if !constantTimeEqual(x, wantX) {
		t.Fatalf("client share mismatch\ngot  %x\nwant %x", x, wantX)
	}
	y := ServerShareMust(t, code, pairingID, big.NewInt(2))
	if !constantTimeEqual(y, wantY) {
		t.Fatalf("server share mismatch\ngot  %x\nwant %x", y, wantY)
	}
	serverShare, serverConfirm, expectedClientConfirm, transcriptHash, err := ServerStart(code, pairingID, x, cb, big.NewInt(2))
	if err != nil {
		t.Fatal(err)
	}
	if !constantTimeEqual(serverShare, wantY) || !constantTimeEqual(serverConfirm, wantSC) || !constantTimeEqual(expectedClientConfirm, wantCC) || !constantTimeEqual(transcriptHash, wantTH) {
		t.Fatalf("server finish mismatch\nY=%x\nSC=%x\nCC=%x\nTH=%x", serverShare, serverConfirm, expectedClientConfirm, transcriptHash)
	}
	clientConfirm, expectedServerConfirm, err := ClientFinish(code, pairingID, x, serverShare, cb, big.NewInt(1))
	if err != nil {
		t.Fatal(err)
	}
	if !constantTimeEqual(clientConfirm, wantCC) || !constantTimeEqual(expectedServerConfirm, wantSC) {
		t.Fatalf("client finish mismatch\nCC=%x\nSC=%x", clientConfirm, expectedServerConfirm)
	}
}

func ClientShareMust(t *testing.T, code, pairingID string, e *big.Int) []byte {
	t.Helper()
	out, err := ClientShare(code, pairingID, e)
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func ServerShareMust(t *testing.T, code, pairingID string, e *big.Int) []byte {
	t.Helper()
	out, err := ServerShare(code, pairingID, e)
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func TestSpake2RejectsMalformedShare(t *testing.T) {
	if _, err := decodePoint(make([]byte, 65)); err == nil {
		t.Fatal("zeroed point must be rejected")
	}
	if validPairingCode("12345") || validPairingCode("12345a") || !validPairingCode("012345") {
		t.Fatal("pairing code validation must require exactly six ASCII digits")
	}
}
