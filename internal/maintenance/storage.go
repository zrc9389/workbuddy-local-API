package maintenance

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"time"
)

const retention = 24 * time.Hour

// SetStorage restores only a completed, unexpired result. Running batches are
// never replayed after a crash. The caller owns periodic Prune scheduling.
func (s *Service) SetStorage(path string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.storagePath = path
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if len(data) > 8<<20 {
		return errors.New("maintenance snapshot too large")
	}
	var state Status
	if err = json.Unmarshal(data, &state); err != nil {
		return err
	}
	anchor := state.LastRunAt
	if anchor == "" {
		anchor = state.LastExecutedAt
	}
	if anchor == "" {
		anchor = state.LastAutoRunAt
	}
	started, err := time.Parse(time.RFC3339, anchor)
	if err != nil || !time.Now().Before(started.Add(retention)) {
		return os.Remove(path)
	}
	if state.Running || (len(state.Steps) != 4 && len(state.Steps) != len(stepOrder)) {
		return errors.New("invalid maintenance snapshot")
	}
	migrated := state.SchemaVersion < maintenanceSchemaVersion
	if migrated {
		migrateStatusToV2(&state, time.Now())
	} else {
		hydrateStepSnapshots(&state)
	}
	normalizeLastExecuted(&state)
	s.state = state
	if migrated {
		if err := s.saveLocked(); err != nil {
			return err
		}
	}
	return nil
}

// hydrateStepSnapshots 兼容旧版 status 文件：旧文件只有活动字段，没有
// LastAttempt/LastSubstantive。加载时补出快照，使升级后首次刷新仍遵循新缓存语义。
func hydrateStepSnapshots(state *Status) {
	if state == nil {
		return
	}
	for i := range state.Steps {
		st := &state.Steps[i]
		hasHistory := !st.FinishedAt.IsZero() || st.Total > 0 || st.Completed > 0 || st.Skipped > 0 || st.Failed > 0 || len(st.Accounts) > 0
		if !hasHistory {
			continue
		}
		if st.LastAttempt == nil {
			st.LastAttempt = snapshotFromStep(*st)
		}
		if st.LastSubstantive == nil && stepSubstantive(*st) {
			st.LastSubstantive = snapshotFromStep(*st)
		}
	}
}

func snapshotNewerThanStep(snap *StepSnapshot, st *Step) bool {
	if snap == nil || st == nil || snap.FinishedAt.IsZero() {
		return false
	}
	return st.FinishedAt.IsZero() || snap.FinishedAt.After(st.FinishedAt)
}

func applySnapshotAsCurrent(st *Step, snap *StepSnapshot) {
	if st == nil || snap == nil {
		return
	}
	st.State = snap.State
	st.PrevSummary = snap.PrevSummary
	st.StartedAt = snap.StartedAt
	st.FinishedAt = snap.FinishedAt
	st.DurationMS = snap.DurationMS
	st.Completed = snap.Completed
	st.Skipped = snap.Skipped
	st.Failed = snap.Failed
	st.Total = snap.Total
	st.CreditsGained = snap.CreditsGained
	st.Accounts = cloneAccountResults(snap.Accounts)
}

func expireStepForMigration(st *Step, now time.Time) {
	if st == nil {
		return
	}
	name := CanonicalStep(st.Name)
	inNight := InNightWindowCST(now)
	switch {
	case name == "blackcat":
		switch {
		case !inNight && st.Failed > 0:
			// A blocked/system-disabled failure is not a sleepy window miss.
		case !inNight:
			resetStepForPeriod(st, "dormant")
		case st.State == "dormant":
			resetStepForPeriod(st, "pending")
		case !st.FinishedAt.IsZero() && CSTNightSessionKey(st.FinishedAt) != CSTNightSessionKey(now):
			resetStepForPeriod(st, "pending")
		}
	case name == "token" && st.FinishedAt.IsZero():
		resetStepForPeriod(st, "pending")
	case !st.FinishedAt.IsZero() && CSTDate(st.FinishedAt) < CSTDate(now):
		resetStepForPeriod(st, "pending")
	}
}

func migrateStatusToV2(state *Status, now time.Time) {
	if state == nil {
		return
	}
	hydrateStepSnapshots(state)
	for i := range state.Steps {
		st := &state.Steps[i]
		name := CanonicalStep(st.Name)
		if name == "blackcat" && st.State == "dormant" {
			// A dormant blackcat step has no current run. Old snapshots left behind
			// by a closed window are presentation ghosts and must not be promoted
			// back into today's result during the v1 -> v2 migration.
			st.LastAttempt = nil
			st.LastSubstantive = nil
		}
		if snapshotNewerThanStep(st.LastAttempt, st) {
			applySnapshotAsCurrent(st, st.LastAttempt)
		}
		if st.LastAttempt != nil {
			finalizeSnapshotTerminal(st.LastAttempt)
			if stepSnapshotExpired(name, st.LastAttempt.FinishedAt, now) {
				st.LastAttempt = nil
			}
		}
		if st.LastSubstantive != nil {
			finalizeSnapshotTerminal(st.LastSubstantive)
			if stepSnapshotExpired(name, st.LastSubstantive.FinishedAt, now) {
				st.LastSubstantive = nil
			}
		}
		expireStepForMigration(st, now)
		if st.State != "running" && st.State != "pending" && st.State != "dormant" && st.State != "cancelled" {
			finalizeStepTerminal(st)
		}
	}
	recomputeStatusSummary(state)
	state.SchemaVersion = maintenanceSchemaVersion
}

func (s *Service) saveLocked() error {
	if s.storagePath == "" || s.state.Running || (s.state.LastFinishedAt == "" && s.state.LastAutoRunAt == "") {
		return nil
	}
	s.state.SchemaVersion = maintenanceSchemaVersion
	data, err := json.Marshal(s.state)
	if err != nil {
		return err
	}
	if err = os.MkdirAll(filepath.Dir(s.storagePath), 0700); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(filepath.Dir(s.storagePath), ".maintenance-*")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	if err = tmp.Chmod(0600); err == nil {
		_, err = tmp.Write(data)
	}
	if err == nil {
		err = tmp.Sync()
	}
	if e := tmp.Close(); err == nil {
		err = e
	}
	if err != nil {
		return err
	}
	return os.Rename(tmp.Name(), s.storagePath)
}

// SeedStatusIfEmpty populates demo/initial snapshot data only when no run history exists yet.
func (s *Service) SeedStatusIfEmpty(st Status) error {
	if s == nil {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Running || s.state.LastExecutedAt != "" || s.state.LastFinishedAt != "" || s.state.LastAutoRunAt != "" {
		return nil
	}
	if len(st.Steps) != 4 && len(st.Steps) != len(stepOrder) {
		return errors.New("seed status requires 4 or 5 steps")
	}
	normalizeLastExecuted(&st)
	st.SchemaVersion = maintenanceSchemaVersion
	s.state = st
	return s.saveLocked()
}

// DeleteAccount removes account details from the current result and prevents
// an in-flight batch from reintroducing that account after deletion.
func (s *Service) DeleteAccount(uid string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.deleted == nil {
		s.deleted = make(map[string]bool)
	}
	s.deleted[uid] = true
	for i := range s.state.Steps {
		step := &s.state.Steps[i]
		kept := step.Accounts[:0]
		for _, a := range step.Accounts {
			if a.UID != uid {
				kept = append(kept, a)
				continue
			}
			if a.State == "done" && step.Completed > 0 {
				step.Completed--
			}
			if a.State == "skipped" && step.Skipped > 0 {
				step.Skipped--
			}
			if a.State == "failed" && step.Failed > 0 {
				step.Failed--
			}
			if a.CreditsDelta > 0 {
				step.CreditsGained -= a.CreditsDelta
				if step.CreditsGained < 0 {
					step.CreditsGained = 0
				}
			}
			if step.Total > 0 {
				step.Total--
			}
		}
		step.Accounts = kept
		removeAccountFromSnapshot(step.LastAttempt, uid)
		removeAccountFromSnapshot(step.LastSubstantive, uid)
		if step.LastSubstantive != nil && !snapshotSubstantive(step.LastSubstantive) {
			step.LastSubstantive = nil
		}
	}
	recomputeStatusSummary(&s.state)
	if s.state.Running && s.storagePath != "" {
		if err := os.Remove(s.storagePath); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		return nil
	}
	return s.saveLocked()
}

func (s *Service) Prune(now time.Time) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Running || s.state.LastFinishedAt == "" {
		return nil
	}
	started, err := time.Parse(time.RFC3339, s.state.LastRunAt)
	if err != nil {
		return err
	}
	if now.Before(started.Add(retention)) {
		return nil
	}
	if s.storagePath != "" {
		if err := os.Remove(s.storagePath); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
	}
	steps := make([]Step, 0, len(stepOrder))
	for _, name := range stepOrder {
		steps = append(steps, Step{Name: name, State: "pending", Accounts: []AccountResult{}})
	}
	s.state = Status{SchemaVersion: maintenanceSchemaVersion, Steps: steps}
	return nil
}
