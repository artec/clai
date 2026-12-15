//! 远程记忆中心在共享 `memory.json` 存储锁内的原子校验与提交辅助。

use super::*;

/// 远程项目级记忆原子变更的分类错误（复用同一共享 `Store` 锁与落盘路径）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RemoteMemoryWriteError {
    Denied,
    Invalid,
    ScopeDenied,
    NotFound,
    StaleRevision,
    RedactedReadOnly,
    Capacity,
    Storage,
}

impl MemoryService {
    /// 远程新增项目级记忆：在共享写锁内复验授权与容量上限，固定 `MemoryScope::Project` 与安全来源。
    pub(crate) fn add_project_checked(
        &self,
        content: &str,
        live: impl FnOnce() -> bool,
    ) -> Result<MemoryRecord, RemoteMemoryWriteError> {
        let content = validate_content(content).map_err(|_| RemoteMemoryWriteError::Invalid)?;
        let now = crate::control_storage::timestamp::now_iso8601();
        let id = uuid::Uuid::new_v4().to_string();
        let record = MemoryRecord {
            id: id.clone(),
            scope: MemoryScope::Project,
            project_key: Some(self.project_key.clone()),
            digest: digest(&content),
            content,
            source: "remote-memory".into(),
            source_digest: None,
            created_at: now.clone(),
            updated_at: now,
            revision: 1,
        };
        self.commit_checked(|file| {
            if !live() {
                return Err(RemoteMemoryWriteError::Denied);
            }
            if file.records.len() >= MAX_RECORDS {
                return Err(RemoteMemoryWriteError::Capacity);
            }
            file.records.insert(id, record.clone());
            Ok(record)
        })
    }

    /// 远程修改项目级记忆：在共享写锁内原子核验授权、作用域、所属项目、脱敏/截断防覆盖与原版本号。
    pub(crate) fn update_project_checked(
        &self,
        id: &str,
        expected_revision: u64,
        content: &str,
        live: impl FnOnce() -> bool,
        is_readonly_preview: impl FnOnce(&str, &str) -> bool,
    ) -> Result<MemoryRecord, RemoteMemoryWriteError> {
        let content = validate_content(content).map_err(|_| RemoteMemoryWriteError::Invalid)?;
        self.commit_checked(|file| {
            if !live() {
                return Err(RemoteMemoryWriteError::Denied);
            }
            let existing = self.require_project_record(file, id)?;
            if is_readonly_preview(&existing.content, &content) {
                return Err(RemoteMemoryWriteError::RedactedReadOnly);
            }
            if existing.revision != expected_revision {
                return Err(RemoteMemoryWriteError::StaleRevision);
            }
            let mut next = existing;
            next.content = content;
            next.digest = digest(&next.content);
            next.updated_at = crate::control_storage::timestamp::now_iso8601();
            next.revision = next
                .revision
                .checked_add(1)
                .ok_or(RemoteMemoryWriteError::Storage)?;
            file.records.insert(id.to_owned(), next.clone());
            Ok(next)
        })
    }

    /// 远程删除项目级记忆：在共享写锁内原子核验授权、作用域、所属项目与原版本号。
    pub(crate) fn delete_project_checked(
        &self,
        id: &str,
        expected_revision: u64,
        live: impl FnOnce() -> bool,
    ) -> Result<MemoryRecord, RemoteMemoryWriteError> {
        self.commit_checked(|file| {
            if !live() {
                return Err(RemoteMemoryWriteError::Denied);
            }
            let existing = self.require_project_record(file, id)?;
            if existing.revision != expected_revision {
                return Err(RemoteMemoryWriteError::StaleRevision);
            }
            file.records.remove(id);
            Ok(existing)
        })
    }

    fn require_project_record(
        &self,
        file: &MemoryFile,
        id: &str,
    ) -> Result<MemoryRecord, RemoteMemoryWriteError> {
        let Some(existing) = file.records.get(id) else {
            return Err(RemoteMemoryWriteError::NotFound);
        };
        match existing.scope {
            MemoryScope::User => Err(RemoteMemoryWriteError::ScopeDenied),
            MemoryScope::Project
                if existing.project_key.as_deref() == Some(self.project_key.as_str()) =>
            {
                Ok(existing.clone())
            }
            MemoryScope::Project => Err(RemoteMemoryWriteError::NotFound),
        }
    }

    fn commit_checked<T>(
        &self,
        mutate: impl FnOnce(&mut MemoryFile) -> Result<T, RemoteMemoryWriteError>,
    ) -> Result<T, RemoteMemoryWriteError> {
        let mut state = self
            .store()
            .state
            .lock()
            .map_err(|_| RemoteMemoryWriteError::Storage)?;
        let mut candidate = state.clone();
        let result = mutate(&mut candidate)?;
        validate_memory_file(&candidate).map_err(|_| RemoteMemoryWriteError::Storage)?;
        json_file::write(&self.dir, &self.root, FILE_NAME, &candidate)
            .map_err(|_| RemoteMemoryWriteError::Storage)?;
        *state = candidate;
        Ok(result)
    }
}
