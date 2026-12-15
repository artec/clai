//! Only the opaque request id leaves the Host. On recovery all still open
//! requests for a terminal run must close, even if the phone saw them first.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Action {
    pub id: String,
    pub at: i64,
    pub resolution: Option<ActionResolution>,
}

impl SchedulerService {
    pub(crate) fn publication_action(
        &self,
        project: &str,
        delivery: &str,
        request: &str,
        resolution: Option<ActionResolution>,
    ) -> Result<(), ScheduleError> {
        let doc = self.publication_snapshot()?;
        if !doc
            .publications
            .iter()
            .any(|i| i.delivery_id == delivery && i.state == PublicationState::Reserved)
        {
            return Ok(());
        }
        self.transaction(|doc| {
            if !doc
                .deliveries
                .iter()
                .any(|d| d.scope.project == project && d.id == delivery && d.unsettled())
            {
                return Ok(());
            }
            let Some(i) = doc
                .publications
                .iter_mut()
                .find(|i| i.delivery_id == delivery)
            else {
                return Ok(());
            };
            let id = format!("{delivery}:act:{request}");
            if let Some(a) = i.actions.iter_mut().find(|a| a.id == id) {
                if a.resolution.is_none() {
                    a.resolution = resolution
                }
            } else if resolution.is_none() {
                i.actions.push(Action {
                    id,
                    at: now_ms(),
                    resolution: None,
                });
            }
            Ok(())
        })
    }

    pub(crate) fn sync_actions(
        &self,
        ledger: &mut LocalLedger,
        b: &Binding,
        i: &Intent,
    ) -> Result<(), ScheduleError> {
        for a in &i.actions {
            if let Some(resolution) = a.resolution {
                let r = ResolveAction {
                    action_id: a.id.clone(),
                    resolution,
                };
                ledger
                    .enqueue_activity(&b.target, ActivityOperation::Resolve(&r))
                    .map_err(queue::unavailable)?;
            }
            let payload = ActivityPublishPayload {
                action_id: Some(a.id.clone()),
                body_markdown: None,
                body_truncated: false,
                kind: ActivityKind::NeedsYou,
                occurred_at_ms: a.at,
                origin_session_id: None,
                original_bytes: 0,
                project_alias: b.project_alias.clone(),
                project_id: b.project_id.clone(),
                publish_auth_epoch: b.publish_auth_epoch,
                publish_mode: b.publish_mode,
                schedule_id: b.schedule_id.clone(),
                source_event_id: a.id.clone(),
                stats_window_label: None,
                summary: b.project_alias.clone(),
                title: b.title.clone(),
            };
            ledger
                .enqueue_activity(&b.target, ActivityOperation::Publish(&payload))
                .map_err(queue::unavailable)?;
            if a.resolution.is_some() {
                self.transaction(|doc| {
                    if let Some(current) = doc
                        .publications
                        .iter_mut()
                        .find(|x| x.delivery_id == i.delivery_id && x.epoch == i.epoch)
                    {
                        current.actions.retain(|candidate| candidate != a);
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}
