use super::*;

impl RemoteClient {
    pub(crate) fn open_delete_project(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if let Some(remote) = self.workspace.as_mut() {
            remote.delete_project = Some(crate::surfaces::root::ProjectDeleteConfirm::new(
                id, window, cx,
            ));
            remote.delete_project_force = false;
            remote.delete_project_keep_members = false;
            remote.delete_project_error = None;
            cx.notify();
        }
    }

    pub(crate) fn prepare_delete_project(&mut self, keep_members: bool) -> Option<(String, bool)> {
        let remote = self.workspace.as_mut()?;
        let project = remote.delete_project.as_ref()?.project_id.clone();
        if remote.delete_project_busy {
            return None;
        }
        remote.delete_project_busy = true;
        remote.delete_project_keep_members = keep_members;
        remote.delete_project_error = None;
        Some((project, remote.delete_project_force))
    }

    pub(crate) fn complete_delete_project(
        &mut self,
        guard: &crate::surfaces::front_page::FrontPageClient,
        epoch: u64,
        id: &str,
        result: runner_core::protocol::ClientResult<()>,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if self.ui.epoch != epoch || !guard.valid() {
            return;
        }
        let Some(remote) = self.workspace.as_mut().filter(|remote| {
            remote.front_page.target == guard.target
                && remote
                    .delete_project
                    .as_ref()
                    .is_some_and(|confirm| confirm.project_id == id)
        }) else {
            return;
        };
        remote.delete_project_busy = false;
        remote.delete_project_keep_members = false;
        match result {
            Ok(()) => {
                if let Some(confirm) = remote.delete_project.take() {
                    confirm.restore_focus(window, cx);
                }
            }
            Err(error) => {
                remote.delete_project_force =
                    error.message.to_ascii_lowercase().contains("running");
                remote.delete_project_error = Some(error.to_string());
            }
        }
        cx.notify();
    }

    pub(crate) fn cancel_delete_project(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NativeRoot>,
    ) {
        if let Some(remote) = self.workspace.as_mut() {
            if !remote.delete_project_busy {
                if let Some(confirm) = remote.delete_project.take() {
                    confirm.restore_focus(window, cx);
                }
                remote.delete_project_keep_members = false;
                cx.notify();
            }
        }
    }

    pub(crate) fn project_deletion(
        &self,
        cx: &App,
    ) -> Option<(String, String, FocusHandle, bool, bool)> {
        let remote = self.workspace.as_ref()?;
        let confirm = remote.delete_project.as_ref()?;
        self.app_store
            .read(cx)
            .remote_clients
            .read(cx)
            .overviews
            .get(&remote.computer.id)?
            .projects
            .iter()
            .find(|project| project.id == confirm.project_id)
            .map(|project| {
                (
                    project.id.clone(),
                    project.name.clone(),
                    confirm.focus.clone(),
                    remote.delete_project_busy,
                    remote.delete_project_keep_members,
                )
            })
    }

    pub(crate) fn project_deletion_error(&self) -> Option<&str> {
        self.workspace.as_ref()?.delete_project_error.as_deref()
    }

    pub(crate) fn apply_fresh_catalog(
        &mut self,
        guard: &crate::surfaces::front_page::FrontPageClient,
        catalog: runner_core::companion::Catalog,
        cx: &mut Context<NativeRoot>,
    ) {
        if !guard.valid() {
            return;
        }
        let Some(remote) = self
            .workspace
            .as_mut()
            .filter(|remote| remote.front_page.target == guard.target)
        else {
            return;
        };
        remote.catalog = Some(catalog.clone());
        if remote.library_catalog.is_some() {
            remote.library_catalog = Some(catalog);
        }
        cx.notify();
    }

    pub(crate) fn refresh_remote_catalog(&mut self, cx: &mut Context<NativeRoot>) {
        let Some(remote) = self.workspace.as_ref() else {
            return;
        };
        if !remote.front_page.supports(&["catalog"]) {
            return;
        }
        let client = remote.front_page.clone();
        let guard = client.clone();
        let epoch = self.ui.epoch;
        let work = cx.background_spawn(async move { client.catalog() });
        cx.spawn(async move |weak, cx| {
            let result = work.await;
            let _ = weak.update(cx, |root, cx| {
                if root.remote_client.ui.epoch != epoch || !guard.valid() {
                    return;
                }
                if let Some(remote) = root
                    .remote_client
                    .workspace
                    .as_mut()
                    .filter(|remote| remote.front_page.target == guard.target)
                {
                    if let Ok(catalog) = result {
                        remote.catalog = Some(catalog.clone());
                        if remote.library_catalog.is_some() {
                            remote.library_catalog = Some(catalog);
                        }
                        root.sync_remote_state(cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}
