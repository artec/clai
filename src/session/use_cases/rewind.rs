use super::*;

impl SessionService {
    pub(crate) fn rewind_revision(
        &self,
        key: &SessionKey,
        seq: u64,
    ) -> Result<Option<(String, u64)>, SessionError> {
        // 只读会话（含 V4 isSeeded/side/rewind、agentPreset 与 developer/message）绝不允许就地改写。
        if self.active_id().as_ref() == Some(&key.id) && self.is_read_only() {
            return Ok(None);
        }
        self.backend.rewindable_tail(key, seq)
    }

    pub(crate) fn rewind_tail(
        &self,
        key: &SessionKey,
        seq: u64,
        revision: &str,
    ) -> Result<SessionView, SessionError> {
        if self.active_id().as_ref() != Some(&key.id) {
            return Err(SessionError::Io("session tail changed".into()));
        }
        if self.is_read_only() {
            return Err(SessionError::UnsupportedFormat(
                "read-only sessions cannot be rewound".into(),
            ));
        }
        if self
            .rewind_revision(key, seq)?
            .is_none_or(|(current, _)| current != revision)
        {
            return Err(SessionError::Io("session tail changed".into()));
        }
        self.quiesce_active()?;
        self.checkpoints.drop(key);
        let replacement = self.backend.rewind_tail(key, seq, revision);
        // Re-arm from disk even if directory sync reported an uncertain commit.
        let view = self
            .stage_resume(key)
            .and_then(|staged| self.arm_session_windowed(staged))
            .map(|armed| self.install_armed_with_seed(armed, false));
        replacement?;
        let view = view?;
        // 重装后立即刷新 clat-checkpoint.json，避免新 run 开始前会话列表缓存退化为空预览。
        if let Some(active) = self.active.lock().expect("active session").as_ref() {
            let _ = active::checkpoint_active(active, &self.checkpoints);
        }
        Ok(view)
    }
}
