// Package spool stores pressure-queued request bytes durably before dispatch.
// Recovery never replays uncertain upstream calls. It is not an exactly-once queue.
package spool

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

type Options struct {
	Dir      string
	MaxBytes int64
	MaxJobs  int
}
type Stats struct {
	Bytes    int64 `json:"bytes"`
	Jobs     int   `json:"jobs"`
	Unknown  int   `json:"unknown"`
	Queued   int   `json:"queued"`
	MaxBytes int64 `json:"max_bytes"`
	MaxJobs  int   `json:"max_jobs"`
}
type receipt struct {
	ID      string    `json:"id"`
	State   string    `json:"state"`
	Size    int64     `json:"size"`
	SHA256  string    `json:"sha256"`
	Created time.Time `json:"created"`
}
type Store struct {
	mu    sync.Mutex
	opts  Options
	bytes int64
	jobs  map[string]*Job
}
type Job struct {
	s        *Store
	r        receipt
	reserved int64
	verified bool // 进程内首次 SHA256 校验通过后置为 true，避免跨账号轮转等场景重复扫盘
}

func Open(o Options) (*Store, error) {
	if o.MaxBytes <= 0 {
		o.MaxBytes = 1 << 30
	}
	if o.MaxJobs <= 0 {
		o.MaxJobs = 32
	}
	if o.Dir == "" {
		return nil, errors.New("spool directory required")
	}
	root, e := filepath.Abs(o.Dir)
	if e != nil {
		return nil, e
	}
	o.Dir = root
	if e = os.MkdirAll(root, 0700); e != nil {
		return nil, e
	}
	s := &Store{opts: o, jobs: map[string]*Job{}}
	rows, e := os.ReadDir(root)
	if e != nil {
		return nil, e
	}

	// A receipt .tmp is never authoritative. At startup no writer from this
	// process can own one, so all such files are crash leftovers.
	for _, f := range rows {
		if !f.IsDir() && strings.HasSuffix(f.Name(), ".json.tmp") {
			_ = os.Remove(filepath.Join(root, f.Name()))
		}
	}

	kept := map[string]bool{}
	for _, f := range rows {
		if f.IsDir() || !strings.HasSuffix(f.Name(), ".json") {
			continue
		}
		raw, e := os.ReadFile(filepath.Join(root, f.Name()))
		if e != nil {
			return nil, e
		}
		var r receipt
		if json.Unmarshal(raw, &r) != nil || len(r.ID) != 32 || strings.Trim(r.ID, "0123456789abcdef") != "" {
			return nil, errors.New("invalid spool receipt")
		}

		// Receipts left before upstream dispatch are safe to discard: replaying
		// them could duplicate a request, and keeping them only leaks disk and
		// permanently consumes the queue quota.
		if r.State != "dispatch_intent" && r.State != "unknown" {
			removeSpoolArtifacts(root, r.ID)
			continue
		}

		bodyPath := filepath.Join(root, r.ID+".body")
		st, e := os.Stat(bodyPath)
		if e != nil {
			removeSpoolArtifacts(root, r.ID)
			continue
		}
		r.State = "unknown"
		j := &Job{s: s, r: r, reserved: st.Size()}
		s.jobs[r.ID] = j
		kept[r.ID] = true
		s.bytes += st.Size()
	}

	// Remove orphan bodies without a preserved receipt. This also covers a
	// crash between receipt write and body creation in older versions.
	for _, f := range rows {
		name := f.Name()
		if f.IsDir() || !strings.HasSuffix(name, ".body") {
			continue
		}
		id := strings.TrimSuffix(name, ".body")
		if !kept[id] {
			_ = os.Remove(filepath.Join(root, name))
		}
	}

	if len(s.jobs) > o.MaxJobs || s.bytes > o.MaxBytes {
		log.Printf("[spool] recovered backlog exceeds configured capacity (jobs=%d/%d bytes=%d/%d); Open continues in read/cleanup-only state", len(s.jobs), o.MaxJobs, s.bytes, o.MaxBytes)
	}
	return s, nil
}

func removeSpoolArtifacts(dir, id string) {
	_ = os.Remove(filepath.Join(dir, id+".body"))
	_ = os.Remove(filepath.Join(dir, id+".json"))
	_ = os.Remove(filepath.Join(dir, id+".json.tmp"))
}
func (s *Store) Stage(ctx context.Context, src io.Reader, max int64) (*Job, error) {
	if max < 1 {
		return nil, errors.New("invalid request limit")
	}
	s.mu.Lock()
	if len(s.jobs) >= s.opts.MaxJobs || s.bytes+max > s.opts.MaxBytes {
		s.mu.Unlock()
		return nil, errors.New("disk queue capacity reached")
	}
	idBytes := make([]byte, 16)
	if _, e := rand.Read(idBytes); e != nil {
		s.mu.Unlock()
		return nil, e
	}
	j := &Job{s: s, r: receipt{ID: hex.EncodeToString(idBytes), State: "receiving", Created: time.Now()}, reserved: max}
	s.jobs[j.r.ID] = j
	s.bytes += max
	s.mu.Unlock()
	if e := j.Mark("receiving"); e != nil {
		j.Discard()
		return nil, e
	}
	f, e := os.OpenFile(j.path(), os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if e != nil {
		j.Discard()
		return nil, e
	}
	h := sha256.New()
	buf := make([]byte, 64<<10)
	var n int64
	for {
		if e = ctx.Err(); e != nil {
			break
		}
		var got int
		got, e = src.Read(buf)
		if got > 0 {
			n += int64(got)
			if n > max {
				e = errors.New("request exceeds spill limit")
				break
			}
			if _, we := f.Write(buf[:got]); we != nil {
				e = we
				break
			}
			h.Write(buf[:got])
		}
		if e == io.EOF {
			e = nil
			break
		}
		if e != nil {
			break
		}
	}
	if e == nil {
		e = f.Sync()
	}
	ce := f.Close()
	if e == nil {
		e = ce
	}
	if e != nil {
		j.Discard()
		return nil, e
	}
	s.mu.Lock()
	s.bytes -= j.reserved - n
	j.reserved = n
	j.r.Size = n
	j.r.SHA256 = hex.EncodeToString(h.Sum(nil))
	s.mu.Unlock()
	if e = j.Mark("queued"); e != nil {
		j.Discard()
		return nil, e
	}
	return j, nil
}

// CapacityRemaining returns the currently unreserved disk queue capacity. It
// is used when the caller has no request-size limit, while the spool itself
// remains bounded by its configured disk quota.
func (s *Store) CapacityRemaining() int64 {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.opts.MaxBytes - s.bytes
}
func (j *Job) path() string { return filepath.Join(j.s.opts.Dir, j.r.ID+".body") }
func (j *Job) abort() {
	j.s.mu.Lock()
	defer j.s.mu.Unlock()
	if _, ok := j.s.jobs[j.r.ID]; !ok {
		return
	}
	delete(j.s.jobs, j.r.ID)
	j.s.bytes -= j.reserved
}

// Discard removes a staged job without writing another receipt. It is used
// when the dispatch-intent receipt itself cannot be persisted.
func (j *Job) Discard() {
	if j == nil {
		return
	}
	removeSpoolArtifacts(j.s.opts.Dir, j.r.ID)
	j.abort()
}
func (j *Job) Open() (io.ReadCloser, error) {
	f, e := os.Open(j.path())
	if e != nil {
		return nil, e
	}
	j.s.mu.Lock()
	verified := j.verified
	j.s.mu.Unlock()

	if !verified {
		h := sha256.New()
		n, e := io.Copy(h, f)
		if e != nil || n != j.r.Size || hex.EncodeToString(h.Sum(nil)) != j.r.SHA256 {
			f.Close()
			return nil, errors.New("spool integrity failure")
		}
		j.s.mu.Lock()
		j.verified = true
		j.s.mu.Unlock()
	}
	_, e = f.Seek(0, io.SeekStart)
	if e != nil {
		f.Close()
		return nil, e
	}
	return f, nil
}
func (j *Job) Mark(state string) error {
	j.s.mu.Lock()
	defer j.s.mu.Unlock()
	old := j.r.State
	j.r.State = state
	b, _ := json.Marshal(j.r)
	path := filepath.Join(j.s.opts.Dir, j.r.ID+".json")
	f, e := os.OpenFile(path+".tmp", os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0600)
	if e != nil {
		j.r.State = old
		return e
	}
	_, e = f.Write(b)
	if e == nil {
		e = f.Sync()
	}
	ce := f.Close()
	if e == nil {
		e = ce
	}
	if e == nil {
		e = os.Rename(path+".tmp", path)
	}
	if e != nil {
		j.r.State = old
	}
	return e
}
func (j *Job) Complete(state string) error {
	j.s.mu.Lock()
	_, active := j.s.jobs[j.r.ID]
	terminal := j.r.State == "committed" || j.r.State == "cancelled"
	j.s.mu.Unlock()
	if !active || (terminal && state == "unknown") {
		return nil
	}
	if state != "committed" && state != "cancelled" && state != "unknown" {
		return fmt.Errorf("invalid terminal state")
	}
	if e := j.Mark(state); e != nil {
		// A failed terminal receipt must not strand the body or its quota.
		removeSpoolArtifacts(j.s.opts.Dir, j.r.ID)
		j.abort()
		return e
	}
	// 严格终态资源回收：无论最终状态为 committed、cancelled 还是 unknown，
	// 在请求终态均必须清理私有临时文件并调用 abort() 归还 s.jobs 槽位与 s.bytes 配额，
	// 彻底杜绝异常失败请求残留导致累计 32 次后锁死整个排队队列的重大缺陷。
	removeSpoolArtifacts(j.s.opts.Dir, j.r.ID)
	j.abort()
	return nil
}

// Size returns the verified staged body size after Stage has completed.
func (j *Job) Size() int64 {
	j.s.mu.Lock()
	defer j.s.mu.Unlock()
	return j.r.Size
}

func (j *Job) ID() string { return j.r.ID }
func (s *Store) Stats() Stats {
	s.mu.Lock()
	defer s.mu.Unlock()
	r := Stats{Bytes: s.bytes, Jobs: len(s.jobs), MaxBytes: s.opts.MaxBytes, MaxJobs: s.opts.MaxJobs}
	for _, j := range s.jobs {
		if j.r.State == "unknown" {
			r.Unknown++
		}
		if j.r.State == "queued" {
			r.Queued++
		}
	}
	return r
}
