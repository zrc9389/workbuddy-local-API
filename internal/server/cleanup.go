package server

import (
	"log"
	"os"
	"path/filepath"
	"strings"
)

// CleanOrphanTempFiles 清理指定实例目录下历史崩溃或异常退出的遗留临时文件。
// 未传目录时保留旧行为，仅用于测试/独立调用；生产必须传实例专属目录，避免
// 多实例共享系统临时目录时互相误删。
func CleanOrphanTempFiles(dirs ...string) int {
	dir := os.TempDir()
	if len(dirs) > 0 && strings.TrimSpace(dirs[0]) != "" {
		dir = dirs[0]
	}
	pattern := filepath.Join(dir, "wb_*.tmp")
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
