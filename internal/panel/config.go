// config.go 面板配置页接口：读取当前配置、校验并保存（热生效 + 重启项标注）。
//
// 分工：cmd/server 持有 Config 类型与校验逻辑（Load/normalize），此处只做
// HTTP 编排——GET 回显、POST 透传给注入的 SaveConfig 闭包（由 main 完成
// "校验 → 落盘 → 热应用 → 返回需重启字段列表"）。
package panel

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net/http"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
)

// maxConfigBodyBytes 限制配置保存请求体；超限必须显式拒绝，不能截断后再解析。
const maxConfigBodyBytes = 1 << 20

// getConfig 返回当前配置文件内容与路径（前端按 schema 渲染表单）。
func (p *Panel) getConfig(w http.ResponseWriter, r *http.Request) {
	if p.cfg.LoadConfig == nil {
		writeErr(w, http.StatusNotImplemented, "config api not available")
		return
	}
	cfg, err := p.cfg.LoadConfig()
	if err != nil {
		writeErr(w, http.StatusInternalServerError, "load config: "+err.Error())
		return
	}
	revision := p.currentConfigRevision()
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":       true,
		"data":     map[string]any{"path": p.cfg.ConfigPath, "config": cfg, "revision": revision},
		"path":     p.cfg.ConfigPath,
		"config":   cfg,
		"revision": revision,
	})
}

// saveConfig 保存配置：body 直接是配置 JSON（前端按 schema 组装完整对象）。
// SaveConfig 闭包内部完成校验+落盘+热应用；校验失败返回 400 且不写盘。
func (p *Panel) saveConfig(w http.ResponseWriter, r *http.Request) {
	if p.cfg.SaveConfig == nil {
		writeErr(w, http.StatusNotImplemented, "config api not available")
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, maxConfigBodyBytes)
	raw, err := io.ReadAll(r.Body)
	if err != nil {
		var tooLarge *http.MaxBytesError
		if errors.As(err, &tooLarge) {
			writeErr(w, http.StatusRequestEntityTooLarge, "config body exceeds 1 MiB limit")
			return
		}
		writeErr(w, http.StatusBadRequest, "read body: "+err.Error())
		return
	}

	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 {
		writeErr(w, http.StatusBadRequest, "empty request body")
		return
	}
	if !json.Valid(trimmed) {
		writeErr(w, http.StatusBadRequest, "malformed JSON: invalid json syntax")
		return
	}
	var bodyRevision int64
	var object map[string]json.RawMessage
	if json.Unmarshal(trimmed, &object) == nil && object != nil {
		if raw, exists := object["expected_revision"]; exists {
			_ = json.Unmarshal(raw, &bodyRevision)
			delete(object, "expected_revision")
			trimmed, _ = json.Marshal(object)
		}
	}
	expected := requestRevision(r, bodyRevision)

	p.configMu.Lock()
	if p.configRevision < 1 {
		p.configRevision = 1
	}
	currentRevision := p.configRevision
	if expected > 0 && expected != currentRevision {
		p.configMu.Unlock()
		latest := map[string]any{"revision": currentRevision}
		if p.cfg.LoadConfig != nil {
			if cfg, loadErr := p.cfg.LoadConfig(); loadErr == nil {
				latest["config"] = cfg
			}
		}
		writeRevisionConflict(w, currentRevision, latest)
		return
	}
	restartRequired, err := p.cfg.SaveConfig(trimmed)
	if err != nil {
		p.configMu.Unlock()
		p.recordOps(opslog.Event{
			Time:    time.Now(),
			Kind:    opslog.KindSystemError,
			Status:  opslog.StatusError,
			Source:  "manual",
			Summary: "配置保存校验失败",
			Detail:  err.Error(),
		})
		writeErr(w, http.StatusBadRequest, err.Error())
		return
	}
	p.configRevision = currentRevision + 1
	nextRevision := p.configRevision
	p.configMu.Unlock()
	if restartRequired == nil {
		restartRequired = []string{}
	}
	p.recordOps(opslog.Event{
		Time:    time.Now(),
		Kind:    opslog.KindConfigChange,
		Status:  opslog.StatusOK,
		Source:  "manual",
		Summary: "系统配置已保存",
		Detail:  fmt.Sprintf("热生效完成；需重启字段 %d 个", len(restartRequired)),
	})
	log.Printf("panel: 配置已保存（热生效完成；需重启字段 %d 个）", len(restartRequired))
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true,
		"data": map[string]any{
			"restart_required": restartRequired,
			"revision":         nextRevision,
		},
		"restart_required": restartRequired,
		"revision":         nextRevision,
	})
}
