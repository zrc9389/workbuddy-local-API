use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DeleteStage {
    Freeze,
    CancelJobs,
    ReleaseBindings,
    RemoveSecrets,
    RemoveCache,
    RemoveSchedules,
    RemoveHistory,
    RemoveCredits,
    RemoveSessions,
    RemoveStorage,
    WriteTombstone,
    BlacklistTombstone,
}
impl DeleteStage {
    pub const ALL: [Self; 12] = [
        Self::Freeze,
        Self::CancelJobs,
        Self::ReleaseBindings,
        Self::RemoveSecrets,
        Self::RemoveCache,
        Self::RemoveSchedules,
        Self::RemoveHistory,
        Self::RemoveCredits,
        Self::RemoveSessions,
        Self::RemoveStorage,
        Self::WriteTombstone,
        Self::BlacklistTombstone,
    ];
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeletionPlan {
    pub uid: String,
    pub completed: u16,
    pub tombstoned: bool,
}
impl DeletionPlan {
    pub fn new(uid: impl Into<String>) -> Self {
        Self {
            uid: uid.into(),
            completed: 0,
            tombstoned: false,
        }
    }
    pub fn next(&self) -> Option<DeleteStage> {
        DeleteStage::ALL
            .iter()
            .copied()
            .find(|s| self.completed & (1 << (*s as u8)) == 0)
    }
    pub fn complete(&mut self, stage: DeleteStage) {
        self.completed |= 1 << (stage as u8);
        if stage == DeleteStage::BlacklistTombstone {
            self.tombstoned = true;
        }
    }
    pub fn restore_deleted(&mut self, restore_deleted: bool) {
        if restore_deleted {
            self.completed = 0;
            self.tombstoned = false;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deletion_is_resumable_and_oauth_restore_clears_tombstone() {
        let mut p = DeletionPlan::new("u");
        let s = p.next().unwrap();
        p.complete(s);
        assert_eq!(p.next(), Some(DeleteStage::CancelJobs));
        for s in DeleteStage::ALL {
            p.complete(s);
        }
        assert!(p.tombstoned);
        p.restore_deleted(true);
        assert!(!p.tombstoned);
        assert_eq!(p.next(), Some(DeleteStage::Freeze));
    }
}
