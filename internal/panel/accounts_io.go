package panel

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"log"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
)

const maxCredentialImportBytes = 8 << 20
const maxCredentialImportAccounts = 1000
const maxCredentialExportBytes = 8 << 20

func safeCredentialPath(dir, path string) error {
	root, err := filepath.Abs(dir)
	if err != nil || strings.TrimSpace(dir) == "" {
		return errors.New("invalid auth directory")
	}
	full, err := filepath.Abs(path)
	if err != nil {
		return errors.New("invalid credential path")
	}
	rel, err := filepath.Rel(root, full)
	if err != nil || rel == "." || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) || filepath.IsAbs(rel) {
		return errors.New("credential path outside auth directory")
	}
	// Imported credentials must be direct children, not attacker-controlled nested paths.
	if filepath.Dir(full) != root {
		return errors.New("invalid credential path")
	}
	for _, p := range []string{full, full + ".tmp"} {
		st, err := os.Lstat(p)
		if err != nil && !os.IsNotExist(err) {
			return errors.New("cannot inspect credential path")
		}
		if err == nil && (!st.Mode().IsRegular() || st.Mode()&os.ModeSymlink != 0) {
			return errors.New("unsafe credential path")
		}
	}
	return nil
}

// AccountsExport explicitly returns secrets, only under the parent's authenticated route.
// Do not log this payload or include it in normal account listings.
func (p *Panel) AccountsExport(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("Pragma", "no-cache")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	if p.cfg.Pool == nil {
		writeErr(w, 503, "account pool unavailable")
		return
	}
	states := p.cfg.Pool.List()
	if len(states) > 1000 {
		writeErr(w, 413, "too many accounts to export")
		return
	}
	docs := make([]json.RawMessage, 0, len(states))
	size := 2
	for _, st := range states {
		if r.Context().Err() != nil {
			writeErr(w, 408, "request cancelled")
			return
		}
		if st.DeletionPending || (p.deletedAccounts != nil && p.deletedAccounts.Contains(st.UID)) {
			continue
		}
		a := p.cfg.Pool.AuthByUID(st.UID)
		if a == nil {
			continue
		}
		raw, err := a.ExportJSON()
		if err != nil {
			writeErr(w, 500, "could not export account")
			return
		}
		if url, node, bound := p.cfg.Meta.ExportAccountBinding(st.UID); bound {
			var doc map[string]any
			if json.Unmarshal(raw, &doc) != nil {
				writeErr(w, 500, "could not export account")
				return
			}
			doc["binding"] = map[string]string{"subscription_url": url, "node": node}
			raw, err = json.Marshal(doc)
			if err != nil {
				writeErr(w, 500, "could not export account")
				return
			}
		}
		size += len(raw) + 1
		if size > maxCredentialExportBytes {
			writeErr(w, 413, "credential export exceeds size limit")
			return
		}
		docs = append(docs, raw)
	}
	encoded, err := json.Marshal(docs)
	if err != nil || len(encoded)+1 > maxCredentialExportBytes {
		writeErr(w, 413, "credential export exceeds size limit")
		return
	}
	w.Header().Set("Content-Disposition", `attachment; filename="workbuddy-accounts.json"`)
	writeJSON(w, 200, docs)
}

// AccountsImport accepts the existing nested or flat auth format as one object or an array.
// All entries are validated before writes. Disk failures may yield a documented partial result;
// successful writes are never silently rolled back, and this operation performs no upstream I/O.
func (p *Panel) AccountsImport(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	if p.cfg.Pool == nil || p.cfg.AuthDir == "" {
		writeErr(w, 503, "credential storage unavailable")
		return
	}
	var raw json.RawMessage
	if decodeSingleJSON(w, r, maxCredentialImportBytes, &raw) != nil {
		p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindAccountImport, Status: opslog.StatusError, Source: "manual", Summary: "导入账号 JSON 解析或大小超限"})
		writeErr(w, 400, "invalid or oversized credential JSON")
		return
	}
	raw = json.RawMessage(strings.TrimSpace(string(raw)))
	var docs []json.RawMessage
	if len(raw) > 0 && raw[0] == '{' {
		docs = []json.RawMessage{raw}
	} else if len(raw) > 0 && raw[0] == '[' {
		if json.Unmarshal(raw, &docs) != nil {
			p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindAccountImport, Status: opslog.StatusError, Source: "manual", Summary: "导入账号 JSON 格式无效"})
			writeErr(w, 400, "invalid credential array")
			return
		}
	} else {
		p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindAccountImport, Status: opslog.StatusError, Source: "manual", Summary: "导入账号 JSON 结构无效"})
		writeErr(w, 400, "expected credential object or array")
		return
	}
	if len(docs) == 0 || len(docs) > maxCredentialImportAccounts {
		p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindAccountImport, Status: opslog.StatusError, Source: "manual", Summary: "导入账号数量超出 1–1000 限制"})
		writeErr(w, 400, "import requires 1 to 1000 accounts")
		return
	}
	type item struct {
		a       *auth.Auth
		binding *struct {
			URL  string `json:"subscription_url"`
			Node string `json:"node"`
		}
	}
	items := make([]item, 0, len(docs))
	seen := make(map[string]bool)
	skippedDeleted := []string{}
	restoreDeleted := restoreDeletedRequested(r)
	for _, doc := range docs {
		a, err := auth.Parse(doc)
		if err != nil || auth.ValidateUID(aUID(a)) != nil {
			p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindAccountImport, Status: opslog.StatusError, Source: "manual", Summary: "导入 JSON 凭据或 UID 校验失败"})
			writeErr(w, 400, "invalid account credentials, UID or proxy")
			return
		}
		if seen[a.UID] {
			continue
		}
		seen[a.UID] = true
		if p.importBlockedByDeletion(a.UID, restoreDeleted) {
			skippedDeleted = append(skippedDeleted, a.UID)
			continue
		}
		a.FilePath = filepath.Join(p.cfg.AuthDir, "workbuddy-"+a.UID+".json")
		if old := p.cfg.Pool.AuthByUID(a.UID); old != nil {
			a.FilePath = old.FilePath
		}
		if safeCredentialPath(p.cfg.AuthDir, a.FilePath) != nil {
			writeErr(w, 400, "unsafe credential storage path")
			return
		}
		var fields map[string]json.RawMessage
		_ = json.Unmarshal(doc, &fields)
		var binding *struct {
			URL  string `json:"subscription_url"`
			Node string `json:"node"`
		}
		if value, ok := fields["binding"]; ok {
			if string(value) == "null" || json.Unmarshal(value, &binding) != nil || binding == nil || strings.TrimSpace(binding.URL) == "" || strings.TrimSpace(binding.Node) == "" {
				writeErr(w, 400, "invalid Meta binding")
				return
			}
		}
		items = append(items, item{a, binding})
	}
	select {
	case accountMutationSlots <- struct{}{}:
		defer func() { <-accountMutationSlots }()
	default:
		writeErr(w, 409, "another account mutation is running")
		return
	}
	if r.Context().Err() != nil {
		writeErr(w, 408, "request cancelled")
		return
	}
	if err := os.MkdirAll(p.cfg.AuthDir, 0700); err != nil {
		writeErr(w, 500, "credential directory unavailable")
		return
	}
	imported := []string{}
	retained := []string{}
	failed := []string{}
	rollbackFailed := []string{}
	ctx, cancel := context.WithTimeout(r.Context(), 55*time.Second)
	defer cancel()
	for _, it := range items {
		if ctx.Err() != nil {
			failed = append(failed, it.a.UID)
			continue
		}
		a := it.a
		var unlock func()
		if dc, err := p.ensureDeletionCoordinator(); err == nil && dc != nil {
			unlock = dc.lockFor(a.UID)
			if _, pending := dc.journal.get(a.UID); pending {
				unlock()
				failed = append(failed, a.UID)
				continue
			}
			if p.importBlockedByDeletion(a.UID, restoreDeleted) {
				unlock()
				skippedDeleted = append(skippedDeleted, a.UID)
				continue
			}
		}
		if existing := p.cfg.Pool.AuthByUID(a.UID); existing != nil {
			existingStatus, _ := p.cfg.Pool.Status(a.UID)
			revived := existingStatus.Disabled || existingStatus.Banned || existingStatus.Blocked || existingStatus.DeletionPending
			// 修复同 UID 重新导入：只要新对象持有效凭证即持久化落盘并发布新对象 a，
			// 避免将已 retired 的旧对象 existing 回填进号池导致后续 SaveAtomic 失败。
			active := existing
			if a.AccessTokenValue() != "" || a.RefreshTokenValue() != "" {
				if err := existing.ImportCredentialsAndSave(a, true); err != nil {
					if unlock != nil {
						unlock()
					}
					failed = append(failed, a.UID)
					continue
				}
				active = a
				p.cfg.Pool.Add(a)
				if revived {
					p.cfg.Pool.SetImportCooldown(a.UID, pool.DefaultImportCooldown)
				}
				p.notifyPoolMembershipChanged("")
				p.cfg.Pool.ReviveDisabled(a.UID)
				if p.cfg.Upstream != nil {
					p.cfg.Upstream.ForgetTransport(a.UID)
				}
				accountEgressService.Forget(existing)
			}
			if it.binding != nil && p.cfg.Meta != nil {
				if err := p.cfg.Meta.RestoreAccountBinding(ctx, a.UID, it.binding.URL, it.binding.Node, active.SetProxyAndSave); err != nil {
					log.Printf("WARN: [accounts-import] restore binding failed uid=%s node=%s: %v", a.UID, it.binding.Node, err)
				}
			}
			if unlock != nil {
				unlock()
			}
			retained = append(retained, a.UID)
			continue
		}
		// A credential file on disk but not in pool should be loaded into pool and activated
		if _, statErr := os.Lstat(a.FilePath); statErr == nil {
			var err error
			if it.binding != nil {
				if p.cfg.Meta == nil {
					err = errors.New("Meta unavailable")
				} else {
					err = p.cfg.Meta.RestoreAccountBinding(ctx, a.UID, it.binding.URL, it.binding.Node, a.SetProxyAndSave)
				}
			} else {
				err = a.SaveAtomic()
			}
			if err != nil {
				if unlock != nil {
					unlock()
				}
				failed = append(failed, it.a.UID)
				continue
			}
			p.cfg.Pool.Add(a)
			p.cfg.Pool.SetImportCooldown(a.UID, pool.DefaultImportCooldown)
			p.notifyPoolMembershipChanged("")
			p.cfg.Pool.ReviveDisabled(a.UID)
			if unlock != nil {
				unlock()
			}
			imported = append(imported, a.UID)
			continue
		} else if !os.IsNotExist(statErr) {
			if unlock != nil {
				unlock()
			}
			failed = append(failed, a.UID)
			continue
		}
		var err error
		if it.binding != nil {
			if p.cfg.Meta == nil {
				err = errors.New("Meta unavailable")
			} else {
				err = p.cfg.Meta.RestoreAccountBinding(ctx, a.UID, it.binding.URL, it.binding.Node, a.SetProxyAndSave)
			}
		} else {
			err = a.SaveAtomic()
		}
		if err != nil {
			if errors.Is(err, metacore.ErrRollback) {
				rollbackFailed = append(rollbackFailed, a.UID)
			}
			if unlock != nil {
				unlock()
			}
			failed = append(failed, it.a.UID)
			continue
		}
		// 通过 Pool.Add 以 upsert 语义写入账号对象，同时保留池内既有的健康度与统计状态。
		p.cfg.Pool.Add(a)
		p.cfg.Pool.SetImportCooldown(a.UID, pool.DefaultImportCooldown)
		p.notifyPoolMembershipChanged("")
		if p.cfg.Upstream != nil {
			p.cfg.Upstream.ForgetTransport(a.UID)
		}
		accountEgressService.Forget(a)
		if unlock != nil {
			unlock()
		}
		imported = append(imported, a.UID)
	}
	status := 200
	if len(failed) > 0 {
		status = 500
	}
	if p.cfg.OpsLog != nil {
		names := make([]string, 0, len(imported)+len(retained))
		for _, id := range imported {
			names = append(names, logfmt.UID8(id))
		}
		for _, id := range retained {
			names = append(names, logfmt.UID8(id))
		}
		failedList := make([]opslog.FailedAccountItem, 0, len(failed))
		for _, id := range failed {
			failedList = append(failedList, opslog.FailedAccountItem{UID8: logfmt.UID8(id), Name: logfmt.UID8(id), Reason: "写入或路由绑定失败"})
		}
		evStatus := opslog.StatusOK
		if len(failed) > 0 && (len(imported)+len(retained)) > 0 {
			evStatus = opslog.StatusWarn
		} else if len(failed) > 0 {
			evStatus = opslog.StatusError
		}
		p.recordOps(opslog.Event{
			Time:           time.Now(),
			Kind:           opslog.KindAccountImport,
			Status:         evStatus,
			Source:         "manual",
			Summary:        fmt.Sprintf("导入账号 JSON · 新增 %d / 更新 %d / 失败 %d", len(imported), len(retained), len(failed)),
			ImportedCount:  len(imported),
			RetainedCount:  len(retained),
			Succeeded:      len(imported) + len(retained),
			Skipped:        len(skippedDeleted),
			Failed:         len(failed),
			AccountNames:   names,
			FailedAccounts: failedList,
		})
	}
	writeJSON(w, status, map[string]any{"ok": len(failed) == 0, "imported": len(imported), "uids": imported, "retained": retained, "skipped_deleted": len(skippedDeleted), "skipped_deleted_uids": skippedDeleted, "failed": failed, "rollback_failed": rollbackFailed})
}

func (p *Panel) importBlockedByDeletion(uid string, restoreDeleted bool) bool {
	return !restoreDeleted && p != nil && p.deletedAccounts != nil && p.deletedAccounts.Contains(uid)
}

func aUID(a *auth.Auth) string {
	if a == nil {
		return ""
	}
	return a.UID
}
