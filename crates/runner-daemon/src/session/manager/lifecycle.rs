use super::*;

impl SessionManager {
    pub fn begin_shutdown(&self) {
        *self.shutdown.write().unwrap() = true;
        let states: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
        for state in states {
            state.lock().unwrap().invalidate_graphics();
        }
    }
    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown.read().unwrap()
    }
    /// Run a short local operation while holding the shutdown read lock so
    /// `begin_shutdown()` cannot interleave between checking shutdown and
    /// committing a DB claim write before `stamp_shutdown_sessions`.
    pub fn run_unless_shutting_down<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
        let shutdown = self.shutdown.read().unwrap();
        if *shutdown {
            return None;
        }
        Some(f())
    }
    /// Per-session lock serializing the fast post-spawn publication gate with
    /// archive/close DB transitions without ever blocking across `spawn_runtime`.
    /// Entries reclaim automatically when the last holder/waiter drops its guard.
    pub(crate) fn lock_publish(&self, session_id: &str) -> KeyedLockGuard<'_> {
        self.publish_locks.lock(session_id)
    }

    /// Per-mission lock serializing mission-slot publication with mission archive
    /// so an archived mission can never retain an unmounted live agent.
    pub(crate) fn lock_mission_publish(&self, mission_id: &str) -> KeyedLockGuard<'_> {
        self.mission_publish_locks.lock(mission_id)
    }

    #[cfg(test)]
    pub(crate) fn publish_lock_count(&self) -> usize {
        self.publish_locks.len()
    }

    #[cfg(test)]
    pub(crate) fn mission_publish_lock_count(&self) -> usize {
        self.mission_publish_locks.len()
    }

    #[cfg(test)]
    pub(crate) fn wait_for_publish_waiters(
        &self,
        session_id: &str,
        min_waiters: usize,
        timeout: Duration,
    ) -> bool {
        self.publish_locks
            .wait_for_waiters(session_id, min_waiters, timeout)
    }

    #[cfg(test)]
    pub(crate) fn wait_for_mission_publish_waiters(
        &self,
        mission_id: &str,
        min_waiters: usize,
        timeout: Duration,
    ) -> bool {
        self.mission_publish_locks
            .wait_for_waiters(mission_id, min_waiters, timeout)
    }

    pub(super) fn retain_unstopped_late_handle(&self, handle: UnstoppedLateHandle) {
        let entry = Arc::new(RetainedLateHandleEntry {
            session_id: handle.session_id.clone(),
            mission_id: handle.mission_id.clone(),
            role_id: handle.role_id.clone(),
            cleared: AtomicBool::new(false),
            handle: Mutex::new(Some(handle)),
        });
        self.unstopped_late_handles.lock().unwrap().push(entry);
    }

    fn try_stop_retained_entry(&self, entry: &RetainedLateHandleEntry) -> Result<bool> {
        let mut guard = entry.handle.lock().unwrap();
        let Some(handle) = guard.as_ref() else {
            entry.cleared.store(true, Ordering::Release);
            return Ok(true);
        };
        match self.runtime.stop(&handle.runtime_session) {
            Ok(()) => {
                let handle = guard.take().unwrap();
                // Signal the reader stop flag and drop the OutputStream only
                // AFTER `runtime.stop` confirms the child has exited and been
                // reaped, matching normal `kill` ordering.
                handle.output.stop_flag().store(true, Ordering::SeqCst);
                drop(handle.output);
                if let Some(pool) = handle.rollback_pool {
                    if let Ok(conn) = pool.get() {
                        let _ = crate::repo::session::set_exit_status(
                            &conn,
                            &handle.session_id,
                            crate::model::SessionStatus::Stopped,
                            Utc::now(),
                        );
                    }
                }
                if let Some(path) = handle.system_prompt_path.as_deref() {
                    crate::session::system_prompt::remove_file(path);
                }
                entry.cleared.store(true, Ordering::Release);
                Ok(true)
            }
            Err(error) => Err(Error::msg(format!("{}: {error}", handle.session_id))),
        }
    }

    fn stop_retained_late_handles_matching(
        &self,
        predicate: impl Fn(&RetainedLateHandleEntry) -> bool,
    ) -> Result<()> {
        // Filter solely on immutable identity fields so an unrelated wedged
        // retained stop never blocks healthy sessions or global list sweeps.
        let matching: Vec<Arc<RetainedLateHandleEntry>> = self
            .unstopped_late_handles
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| !entry.cleared.load(Ordering::Acquire) && predicate(entry))
            .cloned()
            .collect();
        if matching.is_empty() {
            return Ok(());
        }
        let mut failures = Vec::new();
        let mut cleared_any = false;
        if matching.len() == 1 {
            match self.try_stop_retained_entry(&matching[0]) {
                Ok(cleared) => cleared_any |= cleared,
                Err(error) => failures.push(error.to_string()),
            }
        } else {
            std::thread::scope(|scope| {
                let workers: Vec<_> = matching
                    .iter()
                    .map(|entry| scope.spawn(move || self.try_stop_retained_entry(entry)))
                    .collect();
                for worker in workers {
                    match worker.join().unwrap() {
                        Ok(cleared) => cleared_any |= cleared,
                        Err(error) => failures.push(error.to_string()),
                    }
                }
            });
        }
        if cleared_any {
            self.unstopped_late_handles
                .lock()
                .unwrap()
                .retain(|entry| !entry.cleared.load(Ordering::Acquire));
        }
        if !failures.is_empty() {
            return Err(Error::msg(failures.join("; ")));
        }
        Ok(())
    }

    pub fn stop_retained_late_handles(&self) -> Result<()> {
        self.stop_retained_late_handles_matching(|_| true)
    }

    pub fn stop_retained_late_handles_for_session(&self, session_id: &str) -> Result<()> {
        self.stop_retained_late_handles_matching(|entry| entry.session_id == session_id)
    }

    fn stop_retained_late_handles_for_mission(&self, mission_id: &str) -> Result<()> {
        self.stop_retained_late_handles_matching(|entry| {
            entry.mission_id.as_deref() == Some(mission_id)
        })
    }

    fn stop_retained_late_handles_for_role(&self, role_id: &str) -> Result<()> {
        self.stop_retained_late_handles_matching(|entry| entry.role_id.as_deref() == Some(role_id))
    }

    #[cfg(test)]
    pub(crate) fn retained_late_handle_ids(&self) -> Vec<String> {
        self.unstopped_late_handles
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| !entry.cleared.load(Ordering::Acquire))
            .map(|entry| entry.session_id.clone())
            .collect()
    }

    pub fn cancel_all_pending_spawns(&self) {
        for flag in self.pending_mission_cancels.lock().unwrap().values() {
            flag.store(true, Ordering::Release);
        }
    }
    pub fn drain_terminal_workers(&self) {
        let states: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
        let mut workers = Vec::new();
        for state in states {
            let mut state = state.lock().unwrap();
            workers.extend(state.release_terminal());
        }
        for worker in workers {
            let _ = worker.join();
        }
        self.runtime.drain_workers();
    }

    fn runtime_session_matches(a: &RuntimeSession, b: &RuntimeSession) -> bool {
        a.runtime == b.runtime && a.session_id == b.session_id
    }

    /// Kill the child and wait for the reader thread to reap it.
    ///
    /// Sequence:
    ///   1. Mark the session intentionally killed and clone the runtime handle.
    ///   2. Ask the runtime to stop the child. If this fails, leave the live
    ///      handle installed so the caller can retry.
    ///   3. After `runtime.stop` succeeds, clear only the live handle and flip
    ///      the forwarder's stop flag.
    ///   4. Join the forwarder thread. It waits the child, updates the DB row
    ///      to stopped/crashed, emits `session/exit`. Only after this
    ///      returns is the caller allowed to consider the session dead —
    ///      which is what `mission_stop` needs in order to flip the mission
    ///      row without lying about termination.
    pub fn kill(&self, session_id: &str) -> Result<()> {
        // Mark the kill as intentional so the forwarder thread
        // classifies the upcoming non-zero exit as `stopped`, not
        // `crashed`. We roll this back below if `runtime.stop`
        // fails so a future successful kill applies cleanly.
        //
        // Look up the rt_session WITHOUT removing the handle yet.
        // The handle stays present until we know
        // `runtime.stop` succeeded. If it fails (child survived the
        // stop request), bailing here leaves the live handle intact
        // and the caller can retry; if we'd already removed the
        // handle + flipped the cancellation flag, the forwarder
        // thread would reconcile the DB row to `stopped` even
        // though the child is still alive.
        let Some(state) = self.session_state(session_id) else {
            return self.stop_retained_late_handles_for_session(session_id);
        };
        #[cfg(test)]
        if let Some(hook) = self
            .before_kill_control_lock_hooks
            .lock()
            .unwrap()
            .remove(session_id)
        {
            hook();
        }
        let (rt_session, gen_stop) = {
            // Serialize the killed-state transition with terminal admission in the established
            // control-then-state lock order, releasing both locks before runtime.stop or joins.
            let _control = self.terminal_control.lock().unwrap();
            let mut state = state.lock().unwrap();
            match state
                .handle
                .as_ref()
                .map(|h| (h.runtime_session.clone(), Arc::clone(&h.stop)))
            {
                Some((rt_session, gen_stop)) => {
                    state.killed = true;
                    state.killed_generation = Some(Arc::clone(&gen_stop));
                    (rt_session, gen_stop)
                }
                None => {
                    // Already gone from live map; still retry any retained late handle.
                    drop(state);
                    drop(_control);
                    return self.stop_retained_late_handles_for_session(session_id);
                }
            }
        };

        // Stop verifies that the child is dead and reaped. Returns Err
        // while either half of that contract is unmet.
        if let Err(e) = self.runtime.stop(&rt_session) {
            // Roll back only if the same generation is still installed; if it
            // retired and another generation took its place while stop was in
            // flight, leave the replacement's state untouched.
            let still_same = {
                let mut state = state.lock().unwrap();
                let matches = state
                    .handle
                    .as_ref()
                    .is_some_and(|h| Arc::ptr_eq(&h.stop, &gen_stop));
                if matches {
                    state.killed = false;
                    state.killed_generation = None;
                }
                matches
            };
            if still_same {
                Self::rearm_deferred_resize_after_rollback(session_id, &state);
            }
            return Err(e.into());
        }

        // Stop succeeded. Tear down the handle only if the same generation we
        // stopped is still installed; if the old forwarder retired while stop
        // was in flight and a newer generation replaced it, never touch the
        // replacement handle or its prompt file.
        let gate = state.lock().unwrap().delivery_gate.clone();
        let (stop, forwarder, prompt_path) = {
            let mut delivery = gate.state.lock().unwrap();
            let mut state = state.lock().unwrap();
            let matches = state
                .handle
                .as_ref()
                .is_some_and(|h| Arc::ptr_eq(&h.stop, &gen_stop));
            if !matches {
                return Ok(());
            }
            state.invalidate_graphics();
            match state.handle.take() {
                Some(mut h) => {
                    state.delivery_pending = false;
                    state.delivery_hold = None;
                    state.codex_input = Default::default();
                    delivery.generation = delivery.generation.wrapping_add(1);
                    delivery.in_flight = false;
                    delivery.next_ticket = 0;
                    delivery.next_served = 0;
                    delivery.cancelled_tickets.clear();
                    gate.ready.notify_all();
                    if let Some(terminal) = &state.terminal {
                        terminal.clear_program_status();
                    }
                    state.model.apply(
                        SessionEvent::Detached { stopped: true },
                        crate::session::clock::state_now(),
                    );
                    state.mission_status_sink = None;
                    state.last_requested_size = None;
                    state.last_requested_size_dirty = false;
                    state.bump_resize_stamp();
                    state.pending_resize = None;
                    (
                        h.stop.clone(),
                        h.forwarder.take(),
                        h.system_prompt_path.take(),
                    )
                }
                None => return Ok(()), // raced with another caller; no-op
            }
        };
        if let Some(path) = prompt_path.as_deref() {
            crate::session::system_prompt::remove_file(path);
        }
        self.notify_delivery_event(session_id, router::SessionDeliveryEvent::Exited);

        // Flip the explicit cancellation flag so the consumer
        // breaks out within ~500ms regardless of how the reader EOF
        // and channel-disconnect path progresses.
        stop.store(true, std::sync::atomic::Ordering::SeqCst);

        // Wait for the forwarder to drain + reconcile so the
        // caller (mission_stop) gets the no-live-sessions-after-
        // we-return contract.
        if let Some(h) = forwarder {
            let _ = h.join();
        }
        self.clear_killed_for_generation(session_id, &gen_stop);
        self.stop_retained_late_handles_for_session(session_id)
    }

    pub fn kill_many(&self, ids: &[String]) -> Result<()> {
        let failures = std::thread::scope(|scope| {
            let handles: Vec<_> = ids
                .iter()
                .map(|id| (id, scope.spawn(move || self.kill(id))))
                .collect();
            let mut failures = Vec::new();
            for (id, handle) in handles {
                if let Err(error) = handle.join().unwrap() {
                    failures.push(format!("{id}: {error}"));
                }
            }
            failures
        });
        if !failures.is_empty() {
            return Err(Error::msg(failures.join("; ")));
        }
        Ok(())
    }

    /// Register a fresh cancellation flag for a mission's background
    /// PTY-spawn task. Called from `mission_start` before dispatching
    /// `complete_mission_session_spawn`. Returns the shared flag the
    /// dispatcher and the background task both hold; setting it (via
    /// `cancel_pending_mission_spawns`) is what aborts queued slots.
    ///
    /// A prior flag for the same mission_id is replaced defensively.
    /// The new spawn batch supersedes any stale background task, and
    /// the old task's flag remains reachable only from its own closure.
    pub fn has_pending_mission_spawns(&self, mission_id: &str) -> bool {
        self.pending_mission_cancels
            .lock()
            .unwrap()
            .contains_key(mission_id)
    }

    pub fn register_pending_mission_cancel(&self, mission_id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.pending_mission_cancels
            .lock()
            .unwrap()
            .insert(mission_id.to_string(), Arc::clone(&flag));
        flag
    }

    /// Clear the cancellation flag for a mission once its background
    /// spawn task drains. Per-batch identity-checked: only the task
    /// that owns `expected` may unregister it. Without this guard, a
    /// slow draining task could outlive a replacement registration
    /// and remove the *new* batch's flag — leaving the next Stop or
    /// Archive with no flag to flip and pending slots uncancellable.
    /// Callers pass an `Arc::clone(&cancel)` of the flag they received
    /// from `register_pending_mission_cancel`.
    pub fn drop_pending_mission_cancel(&self, mission_id: &str, expected: &Arc<AtomicBool>) {
        let mut map = self.pending_mission_cancels.lock().unwrap();
        if let Some(current) = map.get(mission_id) {
            if Arc::ptr_eq(current, expected) {
                map.remove(mission_id);
            }
        }
    }

    /// Flip the cancellation flag for `mission_id` (if one is
    /// registered) so any queued background spawns observe it and
    /// abort before their PTYs come up. Safe to call when no flag
    /// is registered. Invoked from `kill_all_for_mission`, which is
    /// in the call path of `mission_stop` and `mission_archive`.
    pub fn cancel_pending_mission_spawns(&self, mission_id: &str) {
        if let Some(flag) = self.pending_mission_cancels.lock().unwrap().get(mission_id) {
            flag.store(true, Ordering::Release);
        }
    }

    /// Kill every live session; used on mission_stop and at app shutdown.
    /// Returns only after all reader threads have joined — callers rely on
    /// that for the "no live sessions after we return" contract.
    ///
    /// Also flips the per-mission cancellation flag so any pending
    /// `complete_mission_session_spawn` tasks abort before their PTYs
    /// come up — without this, slots that were still asleep in the
    /// claude-code launch gate would spawn into a now-stopped mission.
    pub fn kill_all_for_mission(&self, mission_id: &str) -> Result<()> {
        self.cancel_pending_mission_spawns(mission_id);
        let ids: Vec<String> = {
            let sessions: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
            sessions
                .into_iter()
                .filter_map(|state| {
                    let state = state.lock().unwrap();
                    let handle = state.handle.as_ref()?;
                    (handle.mission_id.as_deref() == Some(mission_id)).then(|| handle.id.clone())
                })
                .collect()
        };
        let live_res = self.kill_many(&ids);
        let late_res = self.stop_retained_late_handles_for_mission(mission_id);
        live_res
            .and(late_res)
            .map_err(|error| Error::msg(format!("failed to kill mission sessions: {error}")))
    }

    /// Kill every live session for `role_id` — both mission-scoped and
    /// direct-chat. Used by `role_delete` so deleting the role's
    /// `sessions` rows doesn't strand the PTY children running underneath.
    /// Returns only after every reader thread has joined.
    pub fn kill_all_for_role(&self, role_id: &str) -> Result<()> {
        let ids: Vec<String> = {
            let sessions: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
            sessions
                .into_iter()
                .filter_map(|state| {
                    let state = state.lock().unwrap();
                    let handle = state.handle.as_ref()?;
                    (handle.role_id.as_deref() == Some(role_id)).then(|| handle.id.clone())
                })
                .collect()
        };
        let live_res = self.kill_many(&ids);
        let late_res = self.stop_retained_late_handles_for_role(role_id);
        live_res
            .and(late_res)
            .map_err(|error| Error::msg(format!("failed to kill runner sessions: {error}")))
    }

    pub(super) fn remove_handle_system_prompt(&self, session_id: &str, stop: &Arc<AtomicBool>) {
        let path = self.session_state(session_id).and_then(|state| {
            let mut state = state.lock().unwrap();
            state
                .handle
                .as_mut()
                .filter(|h| Arc::ptr_eq(&h.stop, stop))
                .and_then(|h| h.system_prompt_path.take())
        });
        if let Some(path) = path.as_deref() {
            crate::session::system_prompt::remove_file(path);
        }
    }

    pub(super) fn forget_runtime_handle(
        &self,
        session_id: &str,
        runtime_session: &RuntimeSession,
    ) -> Result<()> {
        self.forget_runtime_handle_for_generation(session_id, runtime_session, None)
    }

    pub(super) fn forget_runtime_handle_for_generation(
        &self,
        session_id: &str,
        runtime_session: &RuntimeSession,
        stop: Option<&Arc<AtomicBool>>,
    ) -> Result<()> {
        let retain_terminal = {
            #[cfg(test)]
            if let Some(before_read) = self.terminal_retention_read.lock().unwrap().take() {
                before_read();
            }
            self.runtime_updates
                .lock()
                .unwrap()
                .tasks
                .iter()
                .any(|task| task.id == session_id)
        };
        let control = self.terminal_control.lock().unwrap();
        let mut exited = false;
        let mut workers = Vec::new();
        let mut prompt_path = None;
        // Update tasks retain output until dismissal or their success timeout.
        if let Some(state) = self.session_state(session_id) {
            let gate = state.lock().unwrap().delivery_gate.clone();
            let mut delivery = gate.state.lock().unwrap();
            let mut state = state.lock().unwrap();
            if state.handle.as_ref().is_some_and(|h| {
                Self::runtime_session_matches(&h.runtime_session, runtime_session)
                    && stop.is_none_or(|expected| Arc::ptr_eq(&h.stop, expected))
            }) {
                state.delivery_pending = false;
                state.delivery_hold = None;
                state.codex_input = Default::default();
                delivery.generation = delivery.generation.wrapping_add(1);
                delivery.in_flight = false;
                delivery.next_ticket = 0;
                delivery.next_served = 0;
                delivery.cancelled_tickets.clear();
                gate.ready.notify_all();
                prompt_path = state
                    .handle
                    .take()
                    .and_then(|mut handle| handle.system_prompt_path.take());
                workers = if retain_terminal {
                    state.invalidate_graphics();
                    state.finish_companion_terminals();
                    state.terminal_input = None;
                    for sub in state.subscribers.drain(..) {
                        sub.queue.close();
                    }
                    state.terminal_input_worker.take().into_iter().collect()
                } else {
                    state.release_terminal()
                };
                state.model.apply(
                    SessionEvent::Detached { stopped: false },
                    crate::session::clock::state_now(),
                );
                state.mission_status_sink = None;
                exited = true;
            }
        }
        drop(control);
        if let Some(path) = prompt_path.as_deref() {
            crate::session::system_prompt::remove_file(path);
        }
        // A handle can install while these finish: a retired input worker's input and a
        // released terminal's replies are refused.
        for worker in workers {
            let _ = worker.join();
        }
        if exited {
            self.notify_delivery_event(session_id, router::SessionDeliveryEvent::Exited);
        }
        self.prune_empty_session_state(session_id);
        Ok(())
    }
}
