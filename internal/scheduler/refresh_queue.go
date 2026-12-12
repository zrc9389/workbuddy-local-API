package scheduler

import (
	"context"
	"errors"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

const (
	taskRefreshDelayMin = 20 * time.Second
	taskRefreshDelayMax = 40 * time.Second
)

// AccountRefreshResult is the structured result of one single-account balance refresh.
type AccountRefreshResult struct {
	OK           bool   `json:"ok"`
	Skipped      bool   `json:"skipped,omitempty"`
	SkipReason   string `json:"skip_reason,omitempty"`
	Credits      *int64 `json:"credits,omitempty"`
	CreditsTotal *int64 `json:"credits_total,omitempty"`
	Error        string `json:"error,omitempty"`
}

// CreditsValue returns the refreshed balance, or -1 when no balance was read.
func (r AccountRefreshResult) CreditsValue() int64 {
	if r.Credits == nil {
		return -1
	}
	return *r.Credits
}

// ScheduleAccountRefreshAfterTask schedules the standard 20-40 second task refresh.
// The delay is selected with crypto randomness and rounded to whole seconds.
func (s *Scheduler) ScheduleAccountRefreshAfterTask(uid string) {
	if s == nil {
		return
	}
	s.ScheduleAccountRefresh(uid, taskRefreshDelay())
}

func taskRefreshDelay() time.Duration {
	return dailyRandDurationSeconds(taskRefreshDelayMin, taskRefreshDelayMax)
}

// ScheduleAccountRefresh queues one refresh ticket for uid. A newer ticket only
// moves an existing ticket earlier; it never delays or duplicates the account.
func (s *Scheduler) ScheduleAccountRefresh(uid string, delay time.Duration) {
	if s == nil || strings.TrimSpace(uid) == "" {
		return
	}
	if delay < 0 {
		delay = 0
	}
	due := time.Now().Add(delay)
	s.refreshMu.Lock()
	if s.refreshTickets == nil {
		s.refreshTickets = make(map[string]time.Time)
	}
	if s.refreshWake == nil {
		s.refreshWake = make(chan struct{}, 1)
	}
	if current, ok := s.refreshTickets[uid]; !ok || due.Before(current) {
		s.refreshTickets[uid] = due
	}
	wake := s.refreshWake
	s.refreshMu.Unlock()
	select {
	case wake <- struct{}{}:
	default:
	}
}

// StartRefreshQueue starts the single refresh worker bound to ctx. Repeated calls
// are safe; the worker exits when ctx is cancelled.
func (s *Scheduler) StartRefreshQueue(ctx context.Context) {
	if s == nil {
		return
	}
	s.refreshStartOnce.Do(func() {
		done := make(chan struct{})
		s.refreshMu.Lock()
		if s.refreshTickets == nil {
			s.refreshTickets = make(map[string]time.Time)
		}
		if s.refreshWake == nil {
			s.refreshWake = make(chan struct{}, 1)
		}
		s.refreshQueueDone = done
		s.refreshMu.Unlock()
		go func() {
			defer close(done)
			s.runRefreshQueue(ctx)
		}()
	})
}

func (s *Scheduler) runRefreshQueue(ctx context.Context) {
	for {
		if ctx.Err() != nil {
			return
		}
		if uid, ok := s.takeDueRefreshTicket(time.Now()); ok {
			result := s.refreshAccount(ctx, uid)
			if !result.OK && !result.Skipped {
				log.Printf("refresh %s: %s", logfmt.UID8(uid), result.Error)
			}
			continue
		}
		next, ok := s.nextRefreshTicket()
		if !ok {
			select {
			case <-ctx.Done():
				return
			case <-s.refreshSignal():
			}
			continue
		}
		wait := time.Until(next)
		if wait < 0 {
			wait = 0
		}
		timer := time.NewTimer(wait)
		select {
		case <-ctx.Done():
			timer.Stop()
			return
		case <-s.refreshSignal():
			timer.Stop()
		case <-timer.C:
		}
	}
}

func (s *Scheduler) refreshSignal() <-chan struct{} {
	s.refreshMu.Lock()
	if s.refreshWake == nil {
		s.refreshWake = make(chan struct{}, 1)
	}
	wake := s.refreshWake
	s.refreshMu.Unlock()
	return wake
}

func (s *Scheduler) takeDueRefreshTicket(now time.Time) (string, bool) {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	due := make([]string, 0, len(s.refreshTickets))
	for uid, at := range s.refreshTickets {
		if !at.After(now) {
			due = append(due, uid)
		}
	}
	if len(due) == 0 {
		return "", false
	}
	uid := pickRefreshUID(due)
	delete(s.refreshTickets, uid)
	return uid, true
}

func pickRefreshUID(due []string) string {
	if len(due) == 0 {
		return ""
	}
	return due[int(dailyCryptoInt64n(int64(len(due))))]
}

func (s *Scheduler) nextRefreshTicket() (time.Time, bool) {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	var earliest time.Time
	for _, at := range s.refreshTickets {
		if earliest.IsZero() || at.Before(earliest) {
			earliest = at
		}
	}
	return earliest, !earliest.IsZero()
}

func (s *Scheduler) refreshTicketDue(uid string) (time.Time, bool) {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	at, ok := s.refreshTickets[uid]
	return at, ok
}

func (s *Scheduler) refreshQueueFinished() <-chan struct{} {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	return s.refreshQueueDone
}

// RefreshAccountNow performs one immediate single-account refresh without queueing.
func (s *Scheduler) RefreshAccountNow(uid string) AccountRefreshResult {
	return s.refreshAccount(context.Background(), uid)
}

func (s *Scheduler) refreshAccount(ctx context.Context, uid string) AccountRefreshResult {
	if s == nil || s.cfg.Pool == nil {
		return AccountRefreshResult{Error: "scheduler unavailable"}
	}
	uid = strings.TrimSpace(uid)
	if uid == "" {
		return AccountRefreshResult{Skipped: true, SkipReason: "account_not_found", OK: true}
	}
	st, ok := s.cfg.Pool.Status(uid)
	if !ok {
		return AccountRefreshResult{Skipped: true, SkipReason: "account_not_found", OK: true}
	}
	if st.DeletionPending {
		return AccountRefreshResult{Skipped: true, SkipReason: "deletion_pending", OK: true}
	}
	if st.ImportCooldown {
		return AccountRefreshResult{Skipped: true, SkipReason: maintenance.SkipReasonNodeUnbound, OK: true}
	}
	if st.ManualDisabled {
		return AccountRefreshResult{Skipped: true, SkipReason: "manual_disabled", OK: true}
	}
	if st.Blocked || st.Banned {
		return AccountRefreshResult{Skipped: true, SkipReason: "blocked", OK: true}
	}
	if s.cfg.Upstream == nil {
		return AccountRefreshResult{Error: "scheduler unavailable"}
	}
	a := s.cfg.Pool.AuthByUID(uid)
	if a == nil {
		return AccountRefreshResult{Skipped: true, SkipReason: "account_not_found", OK: true}
	}

	fail := func(err error) AccountRefreshResult {
		reason := "余额刷新失败"
		if err != nil && strings.TrimSpace(err.Error()) != "" {
			reason = err.Error()
		}
		return AccountRefreshResult{Error: reason}
	}
	recordSessionDead := func(err error) AccountRefreshResult {
		log.Printf("refresh %s: confirmed session dead: %v", logfmt.Label(uid, a.NicknameValue()), err)
		if s.cfg.Pool.NoteSessionDead(uid) {
			log.Printf("refresh %s: 连续 %d 次确认 session dead — 隔离", logfmt.Label(uid, a.NicknameValue()), pool.SessionDeadThreshold())
		}
		return fail(err)
	}

	expiringSoon := s.ExpiringSoonWindow()
	query := func() (int64, int64, int64, time.Time, int64, error) {
		return s.cfg.Upstream.UserResourceDetailedWithExpiry(a, expiringSoon)
	}

	atBefore := a.AccessTokenValue()
	remain, total, expiring, earliestAt, earliestRemaining, err := query()
	if err != nil && upstream.IsConfirmedSessionDead(err) {
		return recordSessionDead(err)
	}
	if err != nil && upstream.IsAuthFailure(err) {
		log.Printf("refresh %s: auth failure, refreshing before penalty: %v", logfmt.Label(uid, a.NicknameValue()), err)
		reusedRotatedAT := atBefore != "" && a.AccessTokenValue() != atBefore
		if !reusedRotatedAT {
			if refreshErr := s.cfg.Upstream.RefreshTokenContext(ctx, a); refreshErr != nil {
				if upstream.IsConfirmedSessionDead(refreshErr) {
					return recordSessionDead(refreshErr)
				}
				log.Printf("refresh %s: refresh after 401 failed (no permanent penalty): %v", logfmt.Label(uid, a.NicknameValue()), refreshErr)
				s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "auth refresh transient failure")
				return fail(refreshErr)
			}
			if saveErr := a.SaveAtomic(); saveErr != nil {
				log.Printf("refresh %s: refresh save failed: %v", logfmt.Label(uid, a.NicknameValue()), saveErr)
			}
		}
		remain, total, expiring, earliestAt, earliestRemaining, err = query()
		if err != nil {
			log.Printf("refresh %s: replay after auth refresh failed: %v", logfmt.Label(uid, a.NicknameValue()), err)
			if upstream.IsConfirmedSessionDead(err) {
				return recordSessionDead(err)
			}
			if upstream.IsAuthFailure(err) {
				if s.cfg.Pool.NoteAuthFailure(uid, "UNAUTHORIZED: repeated post-refresh HTTP 401") {
					log.Printf("refresh %s: 连续 %d 次 post-refresh 401 — 隔离", logfmt.Label(uid, a.NicknameValue()), pool.SessionDeadThreshold())
					return fail(err)
				}
				s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "post-refresh HTTP 401")
				return fail(err)
			}
			var ue *upstream.Error
			if errors.As(err, &ue) && ue.Kind == upstream.ErrServer {
				s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "balance replay upstream error")
			}
			return fail(err)
		}
	}
	if err != nil {
		log.Printf("refresh %s: %v", logfmt.Label(uid, a.NicknameValue()), err)
		var ue *upstream.Error
		if errors.As(err, &ue) && ue.Kind == upstream.ErrServer {
			s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "balance upstream error")
		}
		return fail(err)
	}
	s.cfg.Pool.ClearSessionDead(uid)
	s.cfg.Pool.ReenableIfCredits(uid, remain, total)
	s.cfg.Pool.SetCreditsDetailed(uid, remain, total, expiring, earliestAt, earliestRemaining)
	return AccountRefreshResult{OK: true, Credits: &remain, CreditsTotal: &total}
}
