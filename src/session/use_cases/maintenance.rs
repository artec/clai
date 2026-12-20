//! Current projected messages for core-owned maintenance decisions; no plugin or file access.
use super::*;
impl SessionService {
    pub(crate) fn measure_request(
        &self,
        config: &crate::ModelConfig,
        instructions: Option<&str>,
        items: &[ModelItem],
        tools: &[crate::ToolDefinition],
        tail_tokens: u64,
    ) -> crate::model::RequestMeasurement {
        let (session, calibration) = {
            let active = self.active.lock().expect("active");
            active.as_ref().map_or_else(
                || (None, None),
                |active| {
                    let projections = active.projections.lock().expect("projections");
                    (
                        Some(active.key.id.clone()),
                        projections.request_calibration(),
                    )
                },
            )
        };
        crate::model::measure_request(
            calibration.as_ref(),
            session.as_ref().map_or("", SessionId::as_str),
            config,
            instructions,
            items,
            tools,
            tail_tokens,
        )
    }

    pub(crate) fn compaction_nodes(&self) -> Result<Vec<(u64, ModelItem, bool)>, SessionError> {
        let checkpoints = self.compaction_checkpoints();
        Ok(self
            .surface_nodes()?
            .into_iter()
            .map(|(seq, item)| (seq, item, checkpoints.contains_key(&seq)))
            .collect())
    }
    /// Positions, rather than seq ordering: system replacements can be newer than adjacent history.
    pub(crate) fn compaction_boundaries(&self) -> Result<Vec<usize>, SessionError> {
        let nodes = self.surface_nodes()?;
        let mut counts = std::collections::HashMap::new();
        for (seq, _) in &nodes {
            *counts.entry(*seq).or_insert(0usize) += 1;
        }
        let mut offset = 0;
        let mut boundaries = Vec::new();
        for event in self.maintenance_events() {
            if matches!(
                event.event_type.as_str(),
                "system/message" | "developer/message"
            ) || (event.event_type == "user/message"
                && crate::session::adapter::is_foreign_context(&event.data))
            {
                boundaries.push(offset);
            }
            offset += counts.get(&event.seq).copied().unwrap_or(0);
        }
        Ok(boundaries)
    }
    pub(crate) fn compaction_checkpoints(&self) -> std::collections::BTreeMap<u64, String> {
        self.maintenance_events()
            .into_iter()
            .filter(crate::session::catalog::is_context_checkpoint)
            .filter_map(|event| {
                let content = event.data["content"].as_array()?;
                if content.len() != 1 || content[0]["type"] != "text" {
                    return None;
                }
                Some((event.seq, content[0]["text"].as_str()?.to_owned()))
            })
            .collect()
    }
    pub(crate) fn offloaded_images(&self) -> u64 {
        fn count(value: &Value) -> u64 {
            match value {
                Value::Object(object)
                    if object.get("type").and_then(Value::as_str) == Some("image") =>
                {
                    u64::from(object.get("offloaded") == Some(&Value::Bool(true)))
                }
                Value::Object(object) => object.values().map(count).sum(),
                Value::Array(values) => values.iter().map(count).sum(),
                _ => 0,
            }
        }
        self.maintenance_events()
            .iter()
            .map(|event| count(&event.data))
            .sum()
    }
    pub(crate) fn original_tool_result(&self, seq: u64) -> Option<(u64, crate::tool::ToolResult)> {
        let active = self.active.lock().expect("active");
        let projections = active.as_ref()?.projections.lock().expect("projections");
        projections.original_tool_result(seq)
    }

    /// 原子校验活动会话 ID 并读取当前 surface 仍可见的归档原始工具结果（消除跨锁 TOCTOU）。
    pub(crate) fn archived_tool_result_for_session(
        &self,
        expected_session_id: Option<&str>,
        seq: u64,
    ) -> Result<Option<(SessionId, u64, crate::tool::ToolResult)>, String> {
        let active = self.active.lock().expect("active");
        let Some(active) = active.as_ref() else {
            return Err("no active session is open".into());
        };
        if let Some(requested) = expected_session_id
            && requested != active.key.id.as_str()
        {
            return Err(
                "tool_output_search is limited to the active session of this project".into(),
            );
        }
        let projections = active.projections.lock().expect("projections");
        Ok(projections
            .archived_tool_result(seq)
            .map(|(orig_seq, result)| (active.key.id.clone(), orig_seq, result)))
    }

    pub(crate) fn maintenance_events(&self) -> Vec<SessionEvent> {
        let active = self.active.lock().expect("active");
        active
            .as_ref()
            .map(|active| {
                active
                    .projections
                    .lock()
                    .expect("projections")
                    .maintenance_events()
            })
            .unwrap_or_default()
    }
}
