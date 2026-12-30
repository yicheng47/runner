use super::*;
use runner_core::attachments::RemoteUploadError;

pub(super) const PREMATURE_REPLY: &str = "Unexpected remote reply before dispatch";

impl PendingCommit {
    fn lost(self, error: RemoteUploadError) {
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
    fn remove_outgoing(&mut self, id: u64) -> bool {
        let Some(pos) = self.outgoing.iter().position(|frame| match &frame.guard {
            Some(
                OutgoingGuard::Request(key, _)
                | OutgoingGuard::Overview(key)
                | OutgoingGuard::InstallationProof(key),
            ) => *key == id,
            Some(OutgoingGuard::UploadRequest(guard)) => guard.request_id == id,
            Some(OutgoingGuard::Commit(guard)) => guard.request_id == id,
            Some(OutgoingGuard::StreamPriority(_)) | None => false,
        }) else {
            return false;
        };
        let removed = self.outgoing.remove(pos).unwrap();
        if let Some(OutgoingGuard::Request(_, dispatch)) = removed.guard {
            let _ = dispatch.set(Dispatch::Unsent);
        }
        self.queued -= removed.bytes.len();
        self.publish_outgoing_bytes();
        true
    }

    fn reply_error(&mut self, id: u64, deadline: Instant, now: Instant) -> Option<&'static str> {
        let unsent = self.remove_outgoing(id);
        if now >= deadline {
            Some("Remote request timed out")
        } else if unsent {
            Some(PREMATURE_REPLY)
        } else {
            None
        }
    }

    fn take_overview(&mut self, id: u64, now: Instant) -> Option<FollowerOverview> {
        let entry = self.overviews.remove(&id)?;
        if self.shareable_overview.as_ref().is_some_and(|s| s.id == id) {
            self.shareable_overview = None;
        }
        if let Some(error) = self.reply_error(id, entry.deadline, now) {
            if let Some(reply) = entry.reply {
                let _ = reply.send(Err(error.into()));
            }
            return None;
        }
        Some(entry)
    }

    pub(super) fn overview(&mut self, id: u64, share_owners: HashSet<u64>) -> Result<()> {
        let can_share = !share_owners.is_empty() && !self.has_pending_write();
        self.queue_guarded(
            c::ClientMessage::Overview(c::OverviewRequest { id }),
            Some(OutgoingGuard::Overview(id)),
        )?;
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
            commit.lost(RemoteUploadError::Disconnected);
        }
        for (_, overview) in self.overviews.drain() {
            if let Some(reply) = overview.reply {
                let _ = reply.send(Err(error.clone().into()));
            }
        }
        self.pending_proof = None;
        self.shareable_overview = None;
    }
    pub(super) fn queue_installation_proof(
        &mut self,
        id: u64,
        message: c::ClientMessage,
        initiator: channel::InstallationProofInitiator,
        identity_generation: u64,
        deadline: Instant,
    ) -> bool {
        if self
            .queue_guarded(message, Some(OutgoingGuard::InstallationProof(id)))
            .is_err()
        {
            return false;
        }
        self.pending_proof = Some(PendingInstallationProof {
            id,
            initiator,
            identity_generation,
            deadline,
        });
        true
    }
    pub(super) fn take_proof_result(
        &mut self,
        id: u64,
        value: &serde_json::Value,
    ) -> Option<std::result::Result<(), String>> {
        if self
            .pending_proof
            .as_ref()
            .is_none_or(|proof| proof.id != id)
        {
            return None;
        }
        let pending = self.pending_proof.take().unwrap();
        if let Some(err) = self.reply_error(id, pending.deadline, Instant::now()) {
            return Some(Err(err.into()));
        }
        let reply = match c::InstallationProofResult::decode_value(value) {
            Ok(reply) => reply,
            Err(_) => return Some(Err("invalid installation proof reply".into())),
        };
        match pending.initiator.finish(&reply.reply.0) {
            Ok(()) => Some(Ok(())),
            Err(err) => Some(Err(format!("{err:?}"))),
        }
    }
    pub(super) fn take_proof_error(&mut self, id: u64) -> bool {
        if self
            .pending_proof
            .as_ref()
            .is_some_and(|proof| proof.id == id)
        {
            self.pending_proof = None;
            self.remove_outgoing(id);
            true
        } else {
            false
        }
    }
    pub(super) fn deadline(&self) -> Instant {
        self.pending
            .values()
            .map(|p| p.deadline)
            .chain(self.pending_commits.values().map(|c| c.deadline))
            .chain(self.attachments.values().copied())
            .chain(self.overviews.values().map(|o| o.deadline))
            .chain(self.pending_proof.as_ref().map(|p| p.deadline))
            .min()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(60))
    }
    pub(super) fn expire(
        &mut self,
        terminals: &mut terminal::Terminals,
        handle: &Handle,
        now: Instant,
    ) -> bool {
        self.purge_cancelled_outgoing();
        let mut proof_expired = false;
        if self
            .pending_proof
            .as_ref()
            .is_some_and(|proof| proof.deadline <= now)
        {
            let proof = self.pending_proof.take().unwrap();
            self.remove_outgoing(proof.id);
            proof_expired = true;
        }
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.take_reply(id, now);
        }
        let expired_commits: Vec<_> = self
            .pending_commits
            .iter()
            .filter(|(_, c)| c.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_commits {
            self.take_commit(id, now);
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
            self.take_overview(id, now);
        }
        proof_expired
    }

    fn take_reply(&mut self, id: u64, now: Instant) -> Option<Pending> {
        let pending = self.pending.remove(&id)?;
        if let Some(error) = self.reply_error(id, pending.deadline, now) {
            let _ = pending.reply.send(Err(error.into()));
            return None;
        }
        Some(pending)
    }

    fn take_commit(&mut self, id: u64, now: Instant) -> Option<PendingCommit> {
        let commit = self.pending_commits.remove(&id)?;
        if now < commit.deadline && commit.commit_state.load(Ordering::Acquire) == COMMIT_DISPATCHED
        {
            return Some(commit);
        }
        self.remove_outgoing(id);
        let error = if now >= commit.deadline {
            RemoteUploadError::TimedOut
        } else {
            RemoteUploadError::Failed {
                detail: PREMATURE_REPLY.into(),
            }
        };
        commit.lost(error);
        None
    }

    pub(super) fn result(
        &mut self,
        result: c::ResultMessage,
        feeds: &mut HashSet<String>,
    ) -> Option<c::Overview> {
        let now = Instant::now();
        self.attachments.remove(&result.id);
        if let Some(commit) = self.take_commit(result.id, now) {
            let _ = commit
                .reply
                .send(CommitReply::HostResult(Ok(result.result)));
            return None;
        }
        match self.take_reply(result.id, now) {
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
                if let Some(entry) = self.take_overview(result.id, now) {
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
        let now = Instant::now();
        let client_error = || {
            let message = if let Some(gate) = error.version_gate.as_ref() {
                gate.safe_remote_message()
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
                remote_dispatch: Some(Box::new(runner_core::protocol::RemoteDispatch::HostError(
                    error.code.clone(),
                ))),
                wsl_settings_hint: false,
            }
        };
        if let Some(commit) = self.take_commit(id, now) {
            let _ = commit.reply.send(CommitReply::HostError {
                code: error.code.clone(),
                message: request_error(error).into(),
            });
        }
        if let Some(pending) = self.take_reply(id, now) {
            let _ = pending.reply.send(Err(client_error()));
        }
        self.attachments.remove(&id);
        if let Some(entry) = self.take_overview(id, now) {
            if let Some(reply) = entry.reply {
                let _ = reply.send(Err(client_error()));
            }
        }
    }
}
