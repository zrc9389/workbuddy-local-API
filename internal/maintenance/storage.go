package maintenance

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

const retention = 24 * time.Hour

// prevExecutionRetention keeps the prior run available for a full 48 hours so
// yesterday morning/night results remain inspectable throughout today.
const prevExecutionRetention = 48 * time.Hour

// SetStorage restores only a completed, unexpired result. Running batches are
// never replayed after a crash. The caller owns periodic Prune scheduling.
func (s *Service) SetStorage(path string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	now := time.Now()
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
	if anchor != "" && !state.Paused {
		started, err := time.Parse(time.RFC3339, anchor)
		if err != nil || !now.Before(started.Add(prevExecutionRetention)) {
			return os.Remove(path)
		}
	} else if anchor == "" && !state.Paused {
		return os.Remove(path)
	}
	layoutChanged, valid := normalizeLoadedSteps(&state)
	if !valid {
		return errors.New("invalid maintenance snapshot")
	}
	migrated := state.SchemaVersion < maintenanceSchemaVersion || layoutChanged
	recovered := state.Running
	if migrated {
		migrateStatusToV2(&state, now)
	} else {
		hydrateStepSnapshots(&state)
	}
	if recovered {
		recoverInterruptedRunningSnapshot(&state, now)
	}
	normalizeLastExecuted(&state)
	s.state = state
	s.deleted = make(map[string]bool, len(state.DeletedUIDs))
	for _, uid := range state.DeletedUIDs {
		if uid = strings.TrimSpace(uid); uid != "" {
			s.deleted[uid] = true
		}
	}
	changed := migrated || recovered
	for i := range s.state.Steps {
		if s.reconcileStepTotal(&s.state.Steps[i]) {
			changed = true
		}
	}
	if changed {
		if err := s.saveLocked(); err != nil {
			return err
		}
	}
	return nil
}

// normalizeLoadedSteps upgrades legacy 4/5-step snapshots to the canonical
// six-step order. It accepts only known step names and never invents accounts.
func normalizeLoadedSteps(state *Status) (changed bool, valid bool) {
	if state == nil || len(state.Steps) < 4 || len(state.Steps) > len(stepOrder) {
		return false, false
	}
	existing := make(map[string]Step, len(state.Steps))
	for _, st := range state.Steps {
		name := CanonicalStep(st.Name)
		if name == "" {
			return false, false
		}
		if _, known := existing[name]; known {
			return false, false
		}
		known := false
		for _, orderName := range stepOrder {
			if orderName == name {
				known = true
				break
			}
		}
		if !known {
			return false, false
		}
		existing[name] = st
	}
	next := make([]Step, 0, len(stepOrder))
	for _, name := range stepOrder {
		if st, ok := existing[name]; ok {
			st.Name = name
			next = append(next, st)
			continue
		}
		initialState := "pending"
		if name == "token" {
			initialState = "no_permission"
		}
		next = append(next, Step{Name: name, State: initialState, Accounts: []AccountResult{}})
		changed = true
	}
	if len(state.Steps) != len(next) {
		changed = true
	} else {
		for i := range next {
			if CanonicalStep(state.Steps[i].Name) != next[i].Name {
				changed = true
				break
			}
		}
	}
	state.Steps = next
	return changed, true
}

func recoverInterruptedRunningSnapshot(state *Status, now time.Time) {
	if state == nil {
		return
	}
	state.Running = false
	state.Paused = false
	if state.LastFinishedAt == "" {
		state.LastFinishedAt = now.Format(time.RFC3339)
	}
	for i := range state.Steps {
		step := &state.Steps[i]
		if step.State != "running" {
			continue
		}
		if step.FinishedAt.IsZero() {
			step.FinishedAt = now
		}
		step.State = "cancelled"
		if ms, ok := stepDurationMS(step.StartedAt, step.FinishedAt); ok {
			step.DurationMS = ms
		}
		for j := range step.Accounts {
			if step.Accounts[j].State == "running" {
				step.Accounts[j].State = "cancelled"
			}
		}
		step.LastAttempt = snapshotFromStep(*step)
	}
	recomputeStatusSummary(state)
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
			if st.FinishedAt.IsZero() || !now.Before(st.FinishedAt.Add(retention)) {
				if stepHasHistory(st) {
					archiveStepToPrev(st)
				}
				resetStepForPeriod(st, "dormant")
			} else {
				st.State = "dormant"
			}
		case st.State == "dormant":
			if st.FinishedAt.IsZero() || !now.Before(st.FinishedAt.Add(retention)) {
				if stepHasHistory(st) {
					archiveStepToPrev(st)
				}
				resetStepForPeriod(st, "pending")
			} else {
				st.State = "pending"
			}
		}
	case name == "token" && st.FinishedAt.IsZero():
		if len(st.Accounts) == 0 && st.Total == 0 {
			if stepHasHistory(st) {
				archiveStepToPrev(st)
			}
			resetStepForPeriod(st, "pending")
		}
	case !st.FinishedAt.IsZero() && !now.Before(st.FinishedAt.Add(retention)):
		if stepHasHistory(st) {
			archiveStepToPrev(st)
		}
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
	s.rev.Add(1)
	s.syncDeletedUIDListLocked()
	if s.storagePath == "" {
		return nil
	}
	if s.state.LastFinishedAt == "" && s.state.LastAutoRunAt == "" && !s.state.Running && !s.state.Paused {
		if err := os.Remove(s.storagePath); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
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

func (s *Service) syncDeletedUIDListLocked() {
	if len(s.deleted) == 0 {
		s.state.DeletedUIDs = nil
		return
	}
	uids := make([]string, 0, len(s.deleted))
	for uid := range s.deleted {
		if strings.TrimSpace(uid) != "" {
			uids = append(uids, uid)
		}
	}
	sort.Strings(uids)
	s.state.DeletedUIDs = uids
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
	if _, valid := normalizeLoadedSteps(&st); !valid {
		return errors.New("seed status requires 4 to 6 known steps")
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
	if s.deleted == nil {
		s.deleted = make(map[string]bool)
	}
	s.deleted[uid] = true
	for i := range s.state.Steps {
		removeAccountFromStep(&s.state.Steps[i], uid)
	}
	recomputeStatusSummary(&s.state)
	saveErr := s.saveLocked()
	coord := s.coordinator
	gates := s.activeCheckinGates
	cancel := s.activeAccountCancels[uid]
	s.mu.Unlock()

	if coord == nil {
		coord = s.coordinatorSnapshot()
	}
	if coord != nil {
		_ = coord.CancelAccount(uid)
		if cancel != nil {
			cancel()
		}
		if gates != nil {
			gates.close(uid)
		}
		coord.Forget(uid)
	} else {
		if cancel != nil {
			cancel()
		}
		if gates != nil {
			gates.close(uid)
		}
	}
	s.NotifyAccountsChanged()
	return saveErr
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
	if now.Before(started.Add(prevExecutionRetention)) {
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
