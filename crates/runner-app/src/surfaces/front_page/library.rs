use crate::surfaces::remote_client::RemoteItem;
use crate::*;

impl NativeRoot {
    pub(crate) fn open_remote_crew_detail(
        &mut self,
        crew_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.front_page_client(cx).supports(&["catalog"]) {
            return;
        }
        self.dismiss_sidebar_transients(cx);
        self.select_remote_item(RemoteItem::CrewDetail(crew_id), cx);
        self.remote_client.ensure_remote_library(cx);
        window.focus(&self.root_focus, cx);
    }

    pub(crate) fn open_remote_role_detail(
        &mut self,
        role_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.front_page_client(cx).supports(&["catalog"]) {
            return;
        }
        self.dismiss_sidebar_transients(cx);
        self.select_remote_item(RemoteItem::RoleDetail(role_id), cx);
        self.remote_client.ensure_remote_library(cx);
        window.focus(&self.root_focus, cx);
    }
}
