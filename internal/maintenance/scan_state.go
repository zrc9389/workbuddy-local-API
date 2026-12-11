package maintenance

import (
	"strings"
	"time"
)

const (
	ScanWindowCSTDate  = "cst_date"
	ScanWindowCSTNight = "cst_night"
)

// ScanRecord is the durable result of one scheduled single-scan window.
// WindowKey is a CST date for daily scans or a CST night-session key for
// nightly scans, which keeps previous-day results distinguishable from today's.
type ScanRecord struct {
	Step           string                 `json:"step"`
	WindowKind     string                 `json:"window_kind"`
	WindowKey      string                 `json:"window_key"`
	CSTDate        string                 `json:"cst_date,omitempty"`
	NightSession   string                 `json:"night_session_key,omitempty"`
	StartedAt      time.Time              `json:"started_at"`
	FinishedAt     time.Time              `json:"finished_at,omitempty"`
	State          string                 `json:"state"`
	Completed      int                    `json:"completed"`
	Skipped        int                    `json:"skipped,omitempty"`
	Failed         int                    `json:"failed"`
	AccountReturns []AccountReturnSummary `json:"account_returns,omitempty"`
}

func cloneScanRecord(in ScanRecord) ScanRecord {
	out := in
	out.AccountReturns = cloneAccountReturns(in.AccountReturns)
	return out
}

func cloneAccountReturns(in []AccountReturnSummary) []AccountReturnSummary {
	if len(in) == 0 {
		return nil
	}
	return append([]AccountReturnSummary(nil), in...)
}

func scanStateForSummary(completed, failed, skipped int) string {
	switch {
	case failed > 0:
		return "failed"
	case completed == 0 && failed == 0 && skipped > 0:
		return "skipped"
	default:
		return "done"
	}
}

func scanRecordRetained(record ScanRecord, now time.Time) bool {
	ref := record.FinishedAt
	if ref.IsZero() {
		ref = record.StartedAt
	}
	return ref.IsZero() || now.Sub(ref) <= cooldownEntryRetention
}

// BeginScan atomically claims a scan window before any upstream work. A
// persisted claim prevents a restart or Reconfigure from repeating the same
// CST day/night window.
func (s *CooldownStore) BeginScan(step, windowKind, windowKey string, now time.Time) (ScanRecord, bool) {
	if s == nil {
		return ScanRecord{}, true
	}
	step = CanonicalStep(step)
	windowKind = strings.TrimSpace(windowKind)
	windowKey = strings.TrimSpace(windowKey)
	if step == "" || windowKind == "" || windowKey == "" {
		return ScanRecord{}, false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if now.IsZero() {
		now = s.nowFn()
	}
	if prev, ok := s.scans[step]; ok && prev.WindowKind == windowKind && prev.WindowKey == windowKey {
		return cloneScanRecord(prev), false
	}
	record := ScanRecord{
		Step:       step,
		WindowKind: windowKind,
		WindowKey:  windowKey,
		StartedAt:  now.UTC(),
		State:      "running",
	}
	switch windowKind {
	case ScanWindowCSTDate:
		record.CSTDate = windowKey
	case ScanWindowCSTNight:
		record.NightSession = windowKey
	}
	s.scans[step] = record
	_ = s.persistLocked(now)
	return cloneScanRecord(record), true
}

func (s *CooldownStore) BeginDailyScan(step string, now time.Time) (ScanRecord, bool) {
	if now.IsZero() && s != nil {
		now = s.nowFn()
	}
	return s.BeginScan(step, ScanWindowCSTDate, CSTDate(now), now)
}

func (s *CooldownStore) BeginNightSessionScan(step string, now time.Time) (ScanRecord, bool) {
	if now.IsZero() && s != nil {
		now = s.nowFn()
	}
	return s.BeginScan(step, ScanWindowCSTNight, CSTNightSessionKey(now), now)
}

// CompleteScan stores the entire result, including skip-only rounds and the
// per-account skip reasons, so skipped accounts survive restarts.
func (s *CooldownStore) CompleteScan(step, windowKind, windowKey string, sum RoundSummary, now time.Time) bool {
	if s == nil {
		return false
	}
	step = CanonicalStep(step)
	windowKind = strings.TrimSpace(windowKind)
	windowKey = strings.TrimSpace(windowKey)
	if step == "" || windowKind == "" || windowKey == "" {
		return false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	record, ok := s.scans[step]
	if !ok || record.WindowKind != windowKind || record.WindowKey != windowKey {
		return false
	}
	if now.IsZero() {
		now = s.nowFn()
	}
	finished := sum.FinishedAt
	if finished.IsZero() {
		finished = now
	}
	record.StartedAt = sum.StartedAt
	if record.StartedAt.IsZero() {
		record.StartedAt = now.UTC()
	}
	record.FinishedAt = finished.UTC()
	record.Completed = sum.Succeeded
	record.Skipped = sum.Skipped
	record.Failed = sum.Failed
	record.AccountReturns = cloneAccountReturns(sum.AccountReturns)
	record.State = scanStateForSummary(record.Completed, record.Failed, record.Skipped)
	s.scans[step] = record
	_ = s.persistLocked(now)
	return true
}

func (s *CooldownStore) ScanFor(step string) (ScanRecord, bool) {
	if s == nil {
		return ScanRecord{}, false
	}
	step = CanonicalStep(step)
	s.mu.Lock()
	defer s.mu.Unlock()
	record, ok := s.scans[step]
	if !ok {
		return ScanRecord{}, false
	}
	return cloneScanRecord(record), true
}
