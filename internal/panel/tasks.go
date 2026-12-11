package panel

import (
	"net/http"
	"time"
)

func (p *Panel) accountTasks(w http.ResponseWriter, r *http.Request) { p.cfg.Tasks.AccountTasks(w, r) }
func (p *Panel) accountTaskAccept(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.AccountTaskAccept(w, r)
}
func (p *Panel) taskAcceptAll(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.TaskAcceptAll(w, r)
}
func (p *Panel) accountTaskClaim(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.AccountTaskClaim(w, r)
	if p.cfg.Scheduler != nil {
		time.AfterFunc(500*time.Millisecond, func() { p.cfg.Scheduler.RunBalanceRefreshNow() })
	}
}

func (p *Panel) accountTaskAuto(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.AccountTaskAuto(w, r)
}
func (p *Panel) accountTaskAutoAll(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.AccountTaskAutoAll(w, r)
}
func (p *Panel) tryLockAccount(uid string) bool { return p.cfg.Tasks.TryLockAccount(uid) }
func (p *Panel) unlockAccount(uid string)       { p.cfg.Tasks.UnlockAccount(uid) }

func (p *Panel) tasksScanAll(w http.ResponseWriter, r *http.Request) { p.cfg.Tasks.TasksScanAll(w, r) }
func (p *Panel) tasksRunQueue(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.TasksRunQueue(w, r)
}
func (p *Panel) tasksQueueStatus(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.TasksQueueStatus(w, r)
}
func (p *Panel) schoolVouchers(w http.ResponseWriter, r *http.Request) {
	p.cfg.Tasks.SchoolVouchers(w, r)
}
