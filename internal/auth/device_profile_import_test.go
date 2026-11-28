package auth

import (
	"path/filepath"
	"testing"
)

func TestDistinctUIDDeviceProfileCollisionRegeneratedOnCreate(t *testing.T) {
	dir := t.TempDir()
	ownerProfile := NewRandomDeviceProfile()
	owner := &Auth{
		UID:           "owner",
		AccessToken:   "at-owner",
		DeviceProfile: &ownerProfile,
		FilePath:      filepath.Join(dir, "workbuddy-owner.json"),
	}
	if err := owner.SaveAtomic(); err != nil {
		t.Fatalf("save owner: %v", err)
	}

	collision := ownerProfile
	incoming := &Auth{
		UID:           "new-uid",
		AccessToken:   "at-new",
		DeviceProfile: &collision,
		FilePath:      filepath.Join(dir, "workbuddy-new-uid.json"),
	}
	if err := incoming.SaveAtomic(); err != nil {
		t.Fatalf("save incoming: %v", err)
	}
	got := incoming.EnsureDeviceProfile()
	if got.MachineID == ownerProfile.MachineID || got.SessionID == ownerProfile.SessionID {
		t.Fatalf("distinct UID import kept colliding profile: owner=%+v incoming=%+v", ownerProfile, got)
	}
}

func TestDistinctUIDDeviceProfileCollisionRegeneratedOnReimport(t *testing.T) {
	dir := t.TempDir()
	ownerProfile := NewRandomDeviceProfile()
	owner := &Auth{
		UID:           "owner",
		AccessToken:   "at-owner",
		DeviceProfile: &ownerProfile,
		FilePath:      filepath.Join(dir, "workbuddy-owner.json"),
	}
	if err := owner.SaveAtomic(); err != nil {
		t.Fatalf("save owner: %v", err)
	}

	existingProfile := NewRandomDeviceProfile()
	existing := &Auth{
		UID:           "same-uid",
		AccessToken:   "at-old",
		DeviceProfile: &existingProfile,
		FilePath:      filepath.Join(dir, "workbuddy-same-uid.json"),
	}
	if err := existing.SaveAtomic(); err != nil {
		t.Fatalf("save existing: %v", err)
	}

	collision := ownerProfile
	incoming := &Auth{
		UID:           "same-uid",
		AccessToken:   "at-new",
		DeviceProfile: &collision,
	}
	if err := existing.ImportCredentialsAndSave(incoming, true); err != nil {
		t.Fatalf("ImportCredentialsAndSave: %v", err)
	}
	got := incoming.EnsureDeviceProfile()
	if got.MachineID == ownerProfile.MachineID || got.SessionID == ownerProfile.SessionID {
		t.Fatalf("reimport kept another UID's colliding profile: owner=%+v incoming=%+v", ownerProfile, got)
	}
}

func TestSameUIDReimportPreservesExistingDeviceProfile(t *testing.T) {
	dir := t.TempDir()
	existingProfile := NewRandomDeviceProfile()
	existing := &Auth{
		UID:           "same-uid",
		AccessToken:   "at-old",
		DeviceProfile: &existingProfile,
		FilePath:      filepath.Join(dir, "workbuddy-same-uid.json"),
	}
	if err := existing.SaveAtomic(); err != nil {
		t.Fatalf("save existing: %v", err)
	}

	importedProfile := NewRandomDeviceProfile()
	incoming := &Auth{
		UID:           "same-uid",
		AccessToken:   "at-new",
		DeviceProfile: &importedProfile,
	}
	if err := existing.ImportCredentialsAndSave(incoming, true); err != nil {
		t.Fatalf("ImportCredentialsAndSave: %v", err)
	}
	got := incoming.EnsureDeviceProfile()
	if got != existingProfile {
		t.Fatalf("same-UID reimport changed profile: got=%+v want=%+v", got, existingProfile)
	}
}
