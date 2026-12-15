use super::*;

impl Document {
    fn reserve_origin(
        &mut self,
        remote: &Remote<'_>,
        p: &CreateScheduleDraft,
        now: i64,
        spec: impl FnOnce() -> Result<WorkSpec>,
    ) -> Result<(usize, bool)> {
        remote.check()?;
        if !p.valid()
            || p.project_id != remote.project_id
            || !(now.saturating_sub(900_000)..=now.saturating_add(120_000))
                .contains(&p.requested_at_ms)
        {
            return Err(ScheduleError::new("invalid_rule"));
        }
        self.remote_drafts.retain(|o| {
            o.deleted_at
                .is_none_or(|t| t.saturating_add(48 * 3_600_000) > now)
        });
        let hash = digest(p);
        if let Some((idx, o)) =
            self.remote_drafts.iter().enumerate().find(|(_, o)| {
                o.owner == remote.owner && o.client_request_id == p.client_request_id
            })
        {
            if !remote.owns(o) || o.request_digest != hash || o.deleted_at.is_some() {
                return Err(conflict());
            }
            return Ok((idx, false));
        }
        let active = || self.remote_drafts.iter().filter(|o| o.deleted_at.is_none());
        if self.occupied() >= 64
            || active().count() >= 16
            || active().filter(|o| o.owner == remote.owner).count() >= 16
            || active()
                .filter(|o| o.scope.project == remote.project)
                .count()
                >= 5
            || self
                .remote_drafts
                .iter()
                .filter(|o| o.created_at > now.saturating_sub(3_600_000))
                .count()
                >= 20
        {
            return Err(ScheduleError::new("capacity"));
        }
        let scope = WorkScope {
            project: remote.project.into(),
            session: format!("schedule-{}", uuid::Uuid::new_v4()),
        };
        let rule = store::draft_rule(uuid::Uuid::new_v4().to_string(), scope.clone(), spec()?);
        rule.validate()?;
        let idx = self.remote_drafts.len();
        self.remote_drafts.push(Origin {
            owner: remote.owner.clone(),
            project_id: p.project_id.clone(),
            client_request_id: p.client_request_id.clone(),
            pending_digest: Some(digest(&(
                &remote.owner,
                &p.project_id,
                &p.client_request_id,
                &hash,
                &rule,
            ))),
            request_digest: hash,
            rule_id: rule.id.clone(),
            scope,
            dedicated_schedule: true,
            ever_confirmed_locally: false,
            created_at: now,
            deleted_at: None,
            pending: Some(rule),
        });
        Ok((idx, true))
    }
}

impl SchedulerService {
    pub(crate) fn create_remote_schedule_draft(
        &self,
        remote: &Remote<'_>,
        p: &CreateScheduleDraft,
        spec: impl FnOnce() -> Result<WorkSpec>,
        inspect: impl Fn(&str) -> Result<bool>,
        create: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Rule> {
        self.staged(|doc, persist| {
            if !self
                .control
                .is_project_trusted(std::path::Path::new(remote.project))
            {
                return Err(denied());
            }
            let (idx, fresh) = doc.reserve_origin(remote, p, now_ms(), spec)?;
            if fresh {
                remote.check()?;
                persist(doc)?;
            }
            finish_origin(doc, persist, idx, remote, inspect, create)
        })
    }

    /// Resume an admitted intent. This never accepts a new request or reallocates IDs.
    pub(crate) fn recover_remote_draft(
        &self,
        remote: &Remote<'_>,
        origin: &Origin,
        inspect: impl Fn(&str) -> Result<bool>,
        create: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        self.staged(|doc, persist| {
            remote.check()?;
            let idx = doc
                .remote_drafts
                .iter()
                .position(|o| o.rule_id == origin.rule_id)
                .ok_or_else(conflict)?;
            let o = &doc.remote_drafts[idx];
            if o.pending.is_none() {
                return Ok(());
            }
            if !remote.owns(o) || o.pending_digest != origin.pending_digest {
                return Err(conflict());
            }
            finish_origin(doc, persist, idx, remote, inspect, create).map(|_| ())
        })
    }
}

fn finish_origin(
    doc: &mut Document,
    persist: &mut dyn FnMut(&mut Document) -> Result<()>,
    idx: usize,
    remote: &Remote<'_>,
    inspect: impl Fn(&str) -> Result<bool>,
    create: impl FnOnce(&str) -> Result<()>,
) -> Result<Rule> {
    let o = &doc.remote_drafts[idx];
    let existing = doc.rules.iter().find(|r| r.id == o.rule_id);
    let Some(expected) = o.pending.clone() else {
        return existing
            .filter(|r| remote.draft(doc, r))
            .cloned()
            .ok_or_else(conflict);
    };
    let frozen = digest(&(
        &o.owner,
        &o.project_id,
        &o.client_request_id,
        &o.request_digest,
        &expected,
    ));
    if o.pending_digest.as_ref() != Some(&frozen) || o.ever_confirmed_locally {
        return Err(conflict());
    }
    let sid = &o.scope.session;
    let exists = inspect(sid)?;
    if existing.is_some_and(|r| !exists || r != &expected)
        || doc
            .rules
            .iter()
            .any(|r| r.scope == o.scope && r.id != o.rule_id)
        || doc
            .deliveries
            .iter()
            .any(|d| d.scope == o.scope || d.rule_id == o.rule_id)
    {
        return Err(conflict());
    }
    if existing.is_none() {
        if !exists {
            remote.check()?;
            create(sid)?;
        }
        if !inspect(sid)? {
            return Err(conflict());
        }
        remote.check()?;
        doc.rules.push(expected.clone());
        persist(doc)?;
    }
    if !inspect(&expected.scope.session)? {
        return Err(conflict());
    }
    remote.check()?;
    doc.remote_drafts[idx].pending = None;
    doc.remote_drafts[idx].pending_digest = None;
    persist(doc)?;
    Ok(expected)
}
