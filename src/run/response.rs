//! Model exchange and response settlement, independent of tool execution.
use super::request::RequestInputs;
use super::*;
impl Run<'_> {
    pub(super) fn model_step(
        &mut self,
        input: RequestInputs,
        state: &mut StepState,
        events: &mut dyn EventSink,
    ) -> Result<ModelResponse, RunError> {
        let mut response = self.stream_with_recovery(input, state, events)?;
        // INV-DSF3：安全拒答绝不触发 ModelResponded（防止 recorder 落盘 assistant/message），
        // 也不把拒绝内容或 provider_state 写入模型历史，交由 finish_response 统一按 ContentRefused 结算。
        if matches!(response.finish_reason, FinishReason::Refusal) {
            return Ok(response);
        }
        events.emit(RunEvent::ModelResponded {
            turn: state.turn,
            outcome: ModelOutcome {
                has_text: !response.text.is_empty(),
                tool_calls: response.tool_calls.len(),
            },
            finish_reason: response.finish_reason.clone(),
            provider_replay: provider_replay(&response, self.active_provider()),
        });
        for item in std::mem::take(&mut response.provider_state) {
            state.items.push(ModelItem::ProviderState(item));
        }
        // Preserve the original response; each provider owns replay policy.
        // 无正文无思考的工具调用步同样落一条 Assistant 边界项，与 session::adapter 回放严格同构，
        // 确保 Chat Completions 连续多步工具调用按步切分、绝不合并重写前序 assistant.tool_calls
        // 而导致每步前缀缓存全量失效（INV-CACHE4）。
        if !response.text.is_empty()
            || response.reasoning.is_some()
            || !response.tool_calls.is_empty()
        {
            state.items.push(ModelItem::assistant_with_reasoning(
                response.text.clone(),
                response.reasoning.clone(),
            ));
        }
        Ok(response)
    }
    pub(super) fn finish_response(
        &self,
        response: &ModelResponse,
        state: &mut StepState,
        events: &mut dyn EventSink,
    ) -> Result<Option<RunOutput>, RunError> {
        // 先判 Refusal 再判 tool_calls，防止带残缺工具调用的拒答响应误执行工具。
        if matches!(response.finish_reason, FinishReason::Refusal) {
            let message = if response.text.trim().is_empty() {
                "model refused to answer".to_owned()
            } else {
                format!("model refused to answer: {}", response.text)
            };
            let mut failure = state.fail(events, &self.steering, message);
            failure.model_kind = Some(crate::model::ModelErrorKind::ContentRefused);
            failure.model_hint = Some(crate::model::ModelErrorHint::ContentRefused);
            return Err(failure);
        }
        if !response.tool_calls.is_empty() {
            return Ok(None);
        }
        match &response.finish_reason {
            FinishReason::Completed => {
                // Seal and empty-check remain atomic with concurrent steering pushes.
                if !self.steering.seal_if_empty() {
                    return Ok(None);
                }
                if response.text.is_empty() {
                    let mut failure = state.fail(
                        events,
                        &self.steering,
                        "model completed without text or tool calls",
                    );
                    failure.model_kind = Some(crate::model::ModelErrorKind::EmptyResponse);
                    failure.model_hint = Some(crate::model::ModelErrorHint::EmptyResponse);
                    return Err(failure);
                }
                Ok(Some(state.complete(events, response.text.clone())))
            }
            FinishReason::Cancelled => Ok(Some(state.cancel(
                events,
                &self.steering,
                response.text.clone(),
            ))),
            reason => Err(state.fail(
                events,
                &self.steering,
                format!("model stopped before completion: {reason:?}"),
            )),
        }
    }
}
