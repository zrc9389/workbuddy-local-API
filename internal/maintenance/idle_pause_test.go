package maintenance

import (
	"path/filepath"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestIdlePausePersistsBlocksStartAndNotifies(t *testing.T) {
	p := pool.New("")
	s := New(p, nil)
	defer s.Close()
	var changes []bool
	s.SetOnPauseChange(func(paused bool) { changes = append(changes, paused) })

	if !s.SetPaused(true) {
		t.Fatal("idle pause was rejected")
	}
	if !s.Status().Paused {
		t.Fatal("idle pause did not persist in status")
	}
	if s.Start() {
		t.Fatal("Start must be refused while idle-paused")
	}
	if s.StartFrom("manual") {
		t.Fatal("StartFrom must be refused while idle-paused")
	}
	if s.StartStepsFrom("manual", []string{"checkin"}) {
		t.Fatal("StartStepsFrom must be refused while idle-paused")
	}
	if !s.SetPaused(false) {
		t.Fatal("idle resume was rejected")
	}
	if s.Status().Paused {
		t.Fatal("idle resume did not clear status")
	}
	if len(changes) != 2 || !changes[0] || changes[1] {
		t.Fatalf("pause callbacks=%v, want [true false]", changes)
	}
}

func TestIdlePauseSurvivesStorageReload(t *testing.T) {
	path := filepath.Join(t.TempDir(), "maintenance.json")
	first := New(pool.New(""), nil)
	if err := first.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	if !first.SetPaused(true) {
		t.Fatal("pause failed")
	}
	first.Close()

	second := New(pool.New(""), nil)
	defer second.Close()
	if err := second.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	st := second.Status()
	if !st.Paused || st.Running {
		t.Fatalf("reloaded idle pause=%+v, want paused idle snapshot", st)
	}
	if second.Start() {
		t.Fatal("restored idle pause must block Start")
	}
}

func TestIdleResumeClearsPersistedPause(t *testing.T) {
	path := filepath.Join(t.TempDir(), "maintenance.json")
	first := New(pool.New(""), nil)
	if err := first.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	if !first.SetPaused(true) || !first.SetPaused(false) {
		t.Fatal("idle pause/resume failed")
	}
	first.Close()

	second := New(pool.New(""), nil)
	defer second.Close()
	if err := second.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	if st := second.Status(); st.Paused || st.Running {
		t.Fatalf("resumed idle state was not persisted: %+v", st)
	}
}
