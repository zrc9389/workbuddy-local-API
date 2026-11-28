package auth

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
)

// ImportCredentialsAndSave persists a replacement without mutating shared metadata.
// After success the caller must publish in using Pool.Add (the existing upsert).
// Old in-flight refreshes may finish, but cannot overwrite the replacement file.
// in must be an unpublished, parsed account owned by the caller.
func (a *Auth) ImportCredentialsAndSave(in *Auth, preserveProxy bool) error {
	if in == nil || in == a {
		return errors.New("invalid replacement account")
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.retired {
		return errors.New("account was already replaced")
	}
	if a.deleted {
		return errors.New("account was already deleted")
	}
	if a.UID != in.UID {
		return errors.New("account UID mismatch")
	}
	if preserveProxy {
		in.ProxyURL = a.ProxyURL
	}
	if in.realm == "" && a.realm != "" {
		in.realm = a.realm
	}
	if in.Domain == "" && a.Domain != "" {
		in.Domain = a.Domain
	}
	if in.Nickname == "" && a.Nickname != "" {
		in.Nickname = a.Nickname
	}
	if in.EnterpriseID == "" && a.EnterpriseID != "" {
		in.EnterpriseID = a.EnterpriseID
	}
	if in.DeviceToken == "" && a.DeviceToken != "" {
		in.DeviceToken = a.DeviceToken
	}
	if a.DeviceProfile != nil {
		cp := *a.DeviceProfile
		in.DeviceProfile = &cp
	}
	in.FilePath = a.FilePath
	in.ensureDistinctDeviceProfileLocked()
	if err := in.SaveAtomic(); err != nil {
		return errors.New("could not persist credentials")
	}
	a.retired = true
	return nil
}

// IsRetired 并发安全返回该 Auth 对象是否已被更新导入的替代对象退役。
func (a *Auth) IsRetired() bool {
	if a == nil {
		return false
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.retired
}

// MarkDeleted permanently invalidates this in-memory credential object. Any
// in-flight refresh that later calls SaveAtomic is refused instead of recreating
// a credential file for an account removed from the pool.
func (a *Auth) MarkDeleted() {
	if a == nil {
		return
	}
	a.mu.Lock()
	a.deleted = true
	a.mu.Unlock()
}

// IsDeleted reports whether this credential object was permanently invalidated.
func (a *Auth) IsDeleted() bool {
	if a == nil {
		return false
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.deleted
}

// ensureDistinctDeviceProfileLocked replaces a DeviceProfile that collides with
// another UID's persisted profile. It only treats different UIDs as conflicts:
// re-importing the same UID preserves its existing device identity.
func (a *Auth) ensureDistinctDeviceProfileLocked() bool {
	if a == nil || a.DeviceProfile == nil || strings.TrimSpace(a.FilePath) == "" {
		return false
	}
	files, err := filepath.Glob(filepath.Join(filepath.Dir(a.FilePath), "workbuddy*.json"))
	if err != nil {
		return false
	}
	seen := make([]DeviceProfile, 0, len(files))
	collides := false
	for _, path := range files {
		if sameCredentialPath(path, a.FilePath) {
			continue
		}
		raw, readErr := os.ReadFile(path)
		if readErr != nil {
			continue
		}
		other, parseErr := Parse(raw)
		if parseErr != nil || other.UID == a.UID || other.DeviceProfile == nil {
			continue
		}
		seen = append(seen, *other.DeviceProfile)
		if deviceProfilesCollide(a.DeviceProfile, other.DeviceProfile) {
			collides = true
		}
	}
	if !collides {
		return false
	}
	for attempt := 0; attempt < 16; attempt++ {
		candidate := NewRandomDeviceProfile()
		if !deviceProfileCollidesAny(&candidate, seen) {
			a.DeviceProfile = &candidate
			return true
		}
	}
	candidate := NewRandomDeviceProfile()
	a.DeviceProfile = &candidate
	return true
}

func sameCredentialPath(left, right string) bool {
	leftAbs, leftErr := filepath.Abs(left)
	rightAbs, rightErr := filepath.Abs(right)
	if leftErr != nil || rightErr != nil {
		return filepath.Clean(left) == filepath.Clean(right)
	}
	return leftAbs == rightAbs
}

func deviceProfilesCollide(left, right *DeviceProfile) bool {
	if left == nil || right == nil {
		return false
	}
	return (left.MachineID != "" && left.MachineID == right.MachineID) ||
		(left.SessionID != "" && left.SessionID == right.SessionID) ||
		(left.WebMachineID != "" && left.WebMachineID == right.WebMachineID)
}

func deviceProfileCollidesAny(candidate *DeviceProfile, existing []DeviceProfile) bool {
	for i := range existing {
		if deviceProfilesCollide(candidate, &existing[i]) {
			return true
		}
	}
	return false
}
