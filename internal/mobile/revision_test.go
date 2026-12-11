package mobile

import (
	"net/http"
	"net/http/httptest"
	"testing"
	"time"
)

type revisionCountingBackend struct {
	countingBackend
	tasksRev uint64
	logsRev  uint64
}

func (b *revisionCountingBackend) TasksRevision() uint64 { return b.tasksRev }
func (b *revisionCountingBackend) LogsRevision() uint64  { return b.logsRev }

func TestPublishSnapshotsIdleSkipsUnchangedHeavyScans(t *testing.T) {
	server := newTestServer(t)
	backend := &revisionCountingBackend{}
	server.cfg.Backend = backend
	now := time.Unix(1_800_000_000, 0)

	_, _, cancel := server.hub.subscribe(0)
	defer cancel()

	server.publishSnapshotsAt(now, true)
	if backend.tasks != 1 || backend.logs != 1 {
		t.Fatalf("initial heavy publish = %+v", backend)
	}
	server.publishSnapshotsAt(now.Add(60*time.Second), false)
	if backend.tasks != 1 || backend.logs != 1 {
		t.Fatalf("idle heavy tick rescanned logs/tasks: %+v", backend)
	}

	backend.tasksRev++
	server.publishSnapshotsAt(now.Add(120*time.Second), false)
	if backend.tasks != 2 || backend.logs != 1 {
		t.Fatalf("task revision should refresh only tasks: %+v", backend)
	}

	backend.logsRev++
	server.publishSnapshotsAt(now.Add(180*time.Second), false)
	if backend.tasks != 2 || backend.logs != 2 {
		t.Fatalf("log revision should refresh only logs: %+v", backend)
	}
}

func TestProtectedV2RoutesRequireAuth(t *testing.T) {
	server := newTestServer(t)
	server.cfg.Backend = &countingBackend{}
	rec := httptest.NewRecorder()
	server.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/v2/logs", nil))
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("unauth logs status=%d body=%s", rec.Code, rec.Body.String())
	}
}
