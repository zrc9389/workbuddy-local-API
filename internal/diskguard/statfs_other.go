//go:build !linux && !windows

package diskguard

func getAvailableBytes(path string) (uint64, error) {
	return 100 * (1 << 30), nil
}
