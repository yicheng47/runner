use super::*;

impl PendingCommit {
    fn lost(self, error: runner_core::attachments::RemoteUploadError) {
        if self.commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED {
            let _ = self.reply.send(CommitReply::PostDispatchLost);
        } else {
            let _ = self.commit_state.compare_exchange(
                COMMIT_PENDING,
                COMMIT_ABORTED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            let _ = self.reply.send(CommitReply::PreDispatch(error));
        }
    }
}

impl Session {
    fn take_overview(&mut self, id: u64) -> Option<FollowerOverview> {
        let entry = self.overviews.remove(&id)?;
        if self.shareable_overview.as_ref().is_some_and(|s| s.id == id) {
            self.shareable_overview = None;
        }
        Some(entry)
    }

    pub(super) fn overview(&mut self, id: u64, share_owners: HashSet<u64>) -> Result<()> {
        let can_share = !share_owners.is_empty() && !self.has_pending_write();
        self.queue(c::ClientMessage::Overview(c::OverviewRequest { id }))?;
        self.overviews.insert(
            id,
            FollowerOverview {
                deadline: Instant::now() + Duration::from_secs(30),
                reply: None,
            },
        );
        if can_share {
            self.shareable_overview = Some(ShareableOverview {
                id,
                owners: share_owners,
            });
        }
        Ok(())
    }
    pub(super) fn explicit_overview(
        &mut self,
        owner: Option<u64>,
        id: u64,
        reply: oneshot::Sender<runner_core::protocol::ClientResult<serde_json::Value>>,
    ) -> bool {
        let now = Instant::now();
        if let Some(owner) = owner {
            if let Some(shareable) = self.shareable_overview.as_ref() {
                if shareable.owners.contains(&owner) {
                    let shared_id = shareable.id;
                    if let Some(entry) = self.overviews.get_mut(&shared_id) {
                        if entry.reply.is_none() && entry.deadline > now {
                            entry.reply = Some(reply);
                            self.shareable_overview = None;
                            return true;
                        }
                    }
                }
            }
        }
        self.request(c::ClientMessage::Overview(c::OverviewRequest { id }), reply);
        false
    }
    pub(super) fn revoke_shareable_owner(&mut self, owner: u64) {
        if let Some(shareable) = &mut self.shareable_overview {
            shareable.owners.remove(&owner);
            if shareable.owners.is_empty() {
                self.shareable_overview = None;
            }
        }
    }
    pub(super) fn has_pending_replies(&self) -> bool {
        !self.pending.is_empty()
            || !self.pending_commits.is_empty()
            || self.active_writes.load(Ordering::Acquire) > 0
            || self.overviews.values().any(|entry| entry.reply.is_some())
    }
    pub(super) fn fail_pending(
        &mut self,
        error: impl Into<runner_core::protocol::ClientError> + Clone,
    ) {
        self.session_closed.cancel();
        for (_, pending) in self.pending.drain() {
            let _ = pending.reply.send(Err(error.clone().into()));
        }
        for (_, commit) in self.pending_commits.drain() {
            commit.lost(runner_core::attachments::RemoteUploadError::Disconnected);
        }
        for (_, overview) in self.overviews.drain() {
            if let Some(reply) = overview.reply {
                let _ = reply.send(Err(error.clone().into()));
            }
        }
        self.shareable_overview = None;
    }
    pub(super) fn deadline(&self) -> Instant {
        self.pending
            .values()
            .map(|p| p.deadline)
            .chain(self.pending_commits.values().map(|c| c.deadline))
            .chain(self.attachments.values().copied())
            .chain(self.overviews.values().map(|o| o.deadline))
            .min()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(60))
    }
    pub(super) fn expire(
        &mut self,
        terminals: &mut terminal::Terminals,
        handle: &Handle,
        now: Instant,
    ) {
        self.purge_cancelled_outgoing();
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(pos) = self.outgoing.iter().position(|o| match &o.guard {
                Some(OutgoingGuard::Request(request_id, _)) => *request_id == id,
                Some(OutgoingGuard::UploadRequest(guard)) => guard.request_id == id,
                _ => false,
            }) {
                let removed = self.outgoing.remove(pos).unwrap();
                self.queued -= removed.bytes.len();
                self.publish_outgoing_bytes();
            }
            if let Some(pending) = self.pending.remove(&id) {
                let _ = pending.reply.send(Err("Remote request timed out".into()));
            }
        }
        let expired_commits: Vec<_> = self
            .pending_commits
            .iter()
            .filter(|(_, c)| c.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_commits {
            if let Some(pos) = self.outgoing.iter().position(|o| {
                matches!(
                    &o.guard,
                    Some(OutgoingGuard::Commit(guard)) if guard.request_id == id
                )
            }) {
                let removed = self.outgoing.remove(pos).unwrap();
                self.queued -= removed.bytes.len();
                self.publish_outgoing_bytes();
            }
            if let Some(commit) = self.pending_commits.remove(&id) {
                commit.lost(runner_core::attachments::RemoteUploadError::TimedOut);
            }
        }
        let expired: Vec<_> = self
            .attachments
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.attachments.remove(&id);
            if let Some(pending) = self.pending.remove(&id) {
                let _ = pending.reply.send(Err("Remote request timed out".into()));
            }
            terminals.refused(id, "Remote request timed out", false, handle);
        }
        let expired: Vec<_> = self
            .overviews
            .iter()
            .filter(|(_, entry)| entry.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(entry) = self.take_overview(id) {
                if let Some(reply) = entry.reply {
                    let _ = reply.send(Err("Remote request timed out".into()));
                }
            }
        }
    }
    pub(super) fn result(
        &mut self,
        result: c::ResultMessage,
        feeds: &mut HashSet<String>,
    ) -> Option<c::Overview> {
        self.attachments.remove(&result.id);
        if let Some(commit) = self.pending_commits.remove(&result.id) {
            let _ = commit
                .reply
                .send(CommitReply::HostResult(Ok(result.result)));
            return None;
        }
        match self.pending.remove(&result.id) {
            Some(pending) => {
                if let Some((mission, follow)) = pending.subscription {
                    if follow {
                        feeds.insert(mission);
                    } else {
                        feeds.remove(&mission);
                    }
                }
                let _ = pending.reply.send(Ok(result.result));
            }
            _ => {
                if let Some(entry) = self.take_overview(result.id) {
                    if let Some(reply) = entry.reply {
                        let _ = reply.send(Ok(result.result.clone()));
                    }
                    return serde_json::from_value(result.result).ok();
                }
            }
        }
        None
    }

    pub(super) fn awaiting_reply(&self, id: u64) -> bool {
        self.has_pending(id)
            || self
                .overviews
                .get(&id)
                .is_some_and(|entry| entry.reply.is_some())
    }

    pub(super) fn refused(&mut self, id: u64, error: &c::ErrorMessage) {
        let client_error = || {
            let message = if let Some(gate) = error.version_gate.as_ref() {
                gate.to_string()
            } else if let Some(wt_err) = error.worktree_error.as_ref() {
                wt_err.safe_message()
            } else {
                request_error(error).into()
            };
            runner_core::protocol::ClientError {
                message,
                version_gate: error.version_gate.clone(),
                worktree_error: error.worktree_error.clone().map(Box::new),
                upload_error: None,
                wsl_settings_hint: false,
            }
        };
        if let Some(commit) = self.pending_commits.remove(&id) {
            let _ = commit.reply.send(CommitReply::HostError {
                code: error.code.clone(),
                message: request_error(error).into(),
            });
        }
        if let Some(pending) = self.pending.remove(&id) {
            let _ = pending.reply.send(Err(client_error()));
        }
        self.attachments.remove(&id);
        if let Some(entry) = self.take_overview(id) {
            if let Some(reply) = entry.reply {
                let _ = reply.send(Err(client_error()));
            }
        }
    }
}
