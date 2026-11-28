package server

import (
	"log"
	"os"
	"path/filepath"
)

// CleanOrphanTempFiles 清理 /tmp 下历史崩溃或异常退出的遗留临时文件
func CleanOrphanTempFiles() int {
	pattern := filepath.Join(os.TempDir(), "wb_*.tmp")
	matches, err := filepath.Glob(pattern)
	if err != nil {
		log.Printf("[startup] scan orphan temp files: %v", err)
		return 0
	}
	count := 0
	for _, f := range matches {
		if err := os.Remove(f); err == nil {
			count++
		}
	}
	if count > 0 {
		log.Printf("[startup] clean orphan temp files: 清理了 %d 个历史遗留临时文件", count)
	}
	return count
}
