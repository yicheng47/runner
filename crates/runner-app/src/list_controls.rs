use runner_core::protocol::ListPage;

#[cfg(test)]
use runner_app::ui::clamp_page;
use runner_app::ui::list::normalize_page_size;
use runner_app::ui::DEFAULT_PAGE_SIZE;

pub(crate) const LIST_QUERY_DEBOUNCE_MS: u64 = 200;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ListRequest {
    pub request_id: u64,
    pub page: usize,
    pub page_size: usize,
    pub query: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct QueryUpdate {
    pub generation: u64,
    pub load_now: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ListControls<T> {
    pub query: String,
    pub debounced_query: String,
    pub page: usize,
    pub items: Vec<T>,
    pub page_size: usize,
    pub filtered_count: usize,
    pub total_count: usize,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    loaded_query: String,
    pending_page: usize,
    failed_page: Option<usize>,
    exhausted: bool,
    request_id: u64,
    items_revision: u64,
    debounce_generation: u64,
}

impl<T> Default for ListControls<T> {
    fn default() -> Self {
        Self {
            query: String::new(),
            debounced_query: String::new(),
            page: 1,
            page_size: DEFAULT_PAGE_SIZE,
            items: Vec::new(),
            filtered_count: 0,
            total_count: 0,
            loaded: false,
            loading: true,
            error: None,
            loaded_query: String::new(),
            pending_page: 1,
            failed_page: None,
            exhausted: false,
            request_id: 0,
            items_revision: 0,
            debounce_generation: 0,
        }
    }
}

impl<T> ListControls<T> {
    #[cfg(test)]
    pub fn reset(&mut self) {
        self.query.clear();
        self.debounced_query.clear();
        self.page = 1;
        self.invalidate();
        self.request_id = self.request_id.wrapping_add(1);
        self.debounce_generation = self.debounce_generation.wrapping_add(1);
    }

    pub fn set_load_error(&mut self, error: Option<String>) {
        self.loading = error.is_none();
        if error.is_none() {
            self.failed_page = None;
        }
        self.error = error;
    }

    pub fn invalidate(&mut self) {
        self.items.clear();
        self.items_revision = self.items_revision.wrapping_add(1);
        self.filtered_count = 0;
        self.total_count = 0;
        self.loaded = false;
        self.loaded_query.clear();
        self.pending_page = 1;
        self.failed_page = None;
        self.exhausted = false;
        self.set_load_error(None);
    }

    pub fn items_revision(&self) -> u64 {
        self.items_revision
    }

    /// Whether the loaded counts answer a search rather than the whole list.
    pub fn searching(&self) -> bool {
        !self.debounced_query.trim().is_empty()
    }

    #[cfg(test)]
    pub fn page_count(&self) -> usize {
        self.filtered_count.div_ceil(self.page_size)
    }

    pub fn has_more(&self) -> bool {
        self.loaded
            && !self.exhausted
            && self.query == self.debounced_query
            && self.loaded_query == self.debounced_query
            && self.failed_page != Some(1)
            && !(self.loading && self.pending_page == 1)
            && self.items.len() < self.filtered_count
    }

    /// Whether the last error came from an incremental load-more request (`page > 1`)
    /// against the current query, so Retry should re-request the next page instead of
    /// reloading page 1.
    pub fn retry_load_more(&self) -> bool {
        self.failed_page.is_some_and(|page| page > 1) && self.has_more()
    }

    pub fn begin_load_first_page(&mut self) -> ListRequest {
        self.begin_load_page(1)
    }

    pub fn begin_load_more(&mut self) -> Option<ListRequest> {
        if !self.loaded || self.loading || !self.has_more() {
            return None;
        }
        let next_page = self.page.saturating_add(1);
        Some(self.begin_load_page(next_page))
    }

    pub fn apply_page(&mut self, request_id: u64, page_number: usize, result: ListPage<T>) -> bool {
        if request_id != self.request_id {
            return false;
        }
        let received_empty = result.items.is_empty();
        if page_number <= 1 {
            self.items = result.items;
            self.exhausted = false;
        } else {
            self.items.extend(result.items);
            if received_empty {
                self.exhausted = true;
            }
        }
        self.items_revision = self.items_revision.wrapping_add(1);
        self.filtered_count = count_to_usize(result.filtered_count);
        self.total_count = count_to_usize(result.total_count);
        self.loaded = true;
        self.loaded_query.clone_from(&self.debounced_query);
        self.loading = false;
        self.error = None;
        self.failed_page = None;
        self.page = page_number.max(1);
        true
    }

    pub fn set_query(&mut self, query: String) -> QueryUpdate {
        self.query = query;
        self.debounce_generation = self.debounce_generation.wrapping_add(1);
        QueryUpdate {
            generation: self.debounce_generation,
            load_now: self.query == self.debounced_query,
        }
    }

    pub fn apply_debounced_query(&mut self, generation: u64) -> bool {
        if generation != self.debounce_generation || self.debounced_query == self.query {
            return false;
        }
        self.debounced_query.clone_from(&self.query);
        true
    }

    #[cfg(test)]
    pub fn set_page(&mut self, page: usize) -> bool {
        let next = clamp_page(page, self.page_count());
        if next == self.page {
            return false;
        }
        self.page = next;
        true
    }

    pub fn set_page_size(&mut self, size: usize) -> bool {
        let size = normalize_page_size(size);
        if self.page_size == size {
            return false;
        }
        self.page_size = size;
        self.page = 1;
        self.request_id = self.request_id.wrapping_add(1);
        true
    }

    fn begin_load_page(&mut self, page: usize) -> ListRequest {
        self.request_id = self.request_id.wrapping_add(1);
        self.pending_page = page.max(1);
        self.loading = true;
        self.error = None;
        self.failed_page = None;
        ListRequest {
            request_id: self.request_id,
            page,
            page_size: self.page_size,
            query: self.debounced_query.clone(),
        }
    }

    #[cfg(test)]
    pub fn begin_load(&mut self) -> ListRequest {
        self.begin_load_page(self.page)
    }

    #[cfg(test)]
    pub fn apply_success(&mut self, request_id: u64, result: ListPage<T>) -> bool {
        if request_id != self.request_id {
            return false;
        }
        self.items = result.items;
        self.items_revision = self.items_revision.wrapping_add(1);
        self.filtered_count = count_to_usize(result.filtered_count);
        self.total_count = count_to_usize(result.total_count);
        self.loaded = true;
        self.loaded_query.clone_from(&self.debounced_query);
        self.loading = false;
        self.failed_page = None;
        let next_page = clamp_page(self.page, self.page_count());
        let page_changed = next_page != self.page;
        self.page = next_page;
        page_changed
    }

    pub fn apply_error(&mut self, request_id: u64, error: String) {
        if request_id != self.request_id {
            return;
        }
        self.error = Some(error);
        self.failed_page = Some(self.pending_page);
        self.loading = false;
    }
}

fn count_to_usize(count: i64) -> usize {
    usize::try_from(count.max(0)).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(items: Vec<&str>, filtered_count: i64, total_count: i64) -> ListPage<String> {
        ListPage {
            items: items.into_iter().map(str::to_owned).collect(),
            filtered_count,
            total_count,
        }
    }

    #[test]
    fn search_resets_page_and_only_latest_debounce_commits() {
        let mut controls = ListControls::<String> {
            page: 3,
            filtered_count: 30,
            ..Default::default()
        };
        let stale = controls.set_query("need".into());
        let latest = controls.set_query("needle".into());

        assert_eq!(controls.page, 3);
        assert!(!stale.load_now);
        assert!(!controls.apply_debounced_query(stale.generation));
        assert_eq!(controls.debounced_query, "");
        assert!(controls.apply_debounced_query(latest.generation));
        assert_eq!(controls.debounced_query, "needle");
        let req = controls.begin_load_first_page();
        assert_eq!((req.page, req.query.as_str()), (1, "needle"));
    }

    #[test]
    fn searching_follows_the_committed_query() {
        let mut controls = ListControls::<String>::default();
        assert!(!controls.searching());
        let update = controls.set_query("  ".into());
        assert!(controls.apply_debounced_query(update.generation));
        assert!(!controls.searching(), "a blank query lists everything");
        let update = controls.set_query("rev".into());
        assert!(
            !controls.searching(),
            "counts still answer the committed query"
        );
        assert!(controls.apply_debounced_query(update.generation));
        assert!(controls.searching());
    }

    #[test]
    fn reverting_to_the_committed_query_loads_the_reset_page_immediately() {
        let mut controls = ListControls::<String> {
            page: 3,
            filtered_count: 30,
            ..Default::default()
        };
        let pending = controls.set_query("needle".into());
        let reverted = controls.set_query(String::new());

        assert!(!pending.load_now);
        assert!(reverted.load_now);
        assert_eq!(
            controls.page, 3,
            "committed page stays intact until replacement page 1 succeeds"
        );
        let immediate = controls.begin_load_first_page();
        assert_eq!((immediate.page, immediate.query.as_str()), (1, ""));
        assert!(!controls.apply_debounced_query(pending.generation));
    }

    #[test]
    fn success_updates_counts_and_requests_reload_when_page_disappears() {
        let mut controls = ListControls::<String> {
            page: 2,
            filtered_count: 11,
            total_count: 11,
            ..Default::default()
        };
        let request = controls.begin_load();
        let reload = controls.apply_success(request.request_id, page(vec!["one"], 10, 10));

        assert!(reload);
        assert_eq!(controls.page, 1);
        assert_eq!(controls.items, ["one"]);
        assert_eq!(controls.filtered_count, 10);
        assert_eq!(controls.total_count, 10);
        assert_eq!(controls.page_count(), 1);
        assert!(controls.loaded);
        assert!(!controls.loading);
    }

    #[test]
    fn stale_results_do_not_replace_the_current_page() {
        let mut controls = ListControls::<String>::default();
        let stale = controls.begin_load();
        let current = controls.begin_load();

        assert!(!controls.apply_success(stale.request_id, page(vec!["stale"], 1, 1)));
        assert!(controls.items.is_empty());
        assert!(!controls.apply_success(current.request_id, page(vec!["current"], 1, 1)));
        assert_eq!(controls.items, ["current"]);
    }

    #[test]
    fn page_changes_are_clamped_to_the_filtered_count() {
        let mut controls = ListControls::<String> {
            page: 1,
            filtered_count: 21,
            ..Default::default()
        };
        assert!(controls.set_page(99));
        assert_eq!(controls.page, 3);
        assert!(!controls.set_page(3));
    }

    #[test]
    fn invalidate_reloads_library_without_resetting_navigation() {
        let mut controls = ListControls {
            query: "needle".into(),
            debounced_query: "needle".into(),
            page: 2,
            page_size: 25,
            items: vec!["old"],
            filtered_count: 30,
            total_count: 50,
            loaded: true,
            loading: false,
            error: Some("old error".into()),
            ..Default::default()
        };
        controls.invalidate();
        assert!(controls.items.is_empty());
        assert_eq!((controls.filtered_count, controls.total_count), (0, 0));
        assert!(!controls.loaded);
        assert!(controls.loading);
        assert_eq!(controls.error, None);
        assert_eq!((controls.page, controls.page_size), (2, 25));
        assert_eq!(controls.query, "needle");
        assert_eq!(controls.debounced_query, "needle");
        controls.set_load_error(Some("failed".into()));
        assert!(!controls.loading);
        assert_eq!(controls.error.as_deref(), Some("failed"));
    }

    #[test]
    fn reset_restores_mount_state_and_invalidates_pending_work() {
        let mut controls = ListControls::<String> {
            page: 2,
            filtered_count: 9,
            total_count: 12,
            loaded: true,
            loading: false,
            error: Some("old error".into()),
            ..Default::default()
        };
        let debounce = controls.set_query("needle".into());
        let request = controls.begin_load();

        controls.reset();

        assert_eq!(controls.query, "");
        assert_eq!(controls.debounced_query, "");
        assert_eq!(controls.page, 1);
        assert!(controls.items.is_empty());
        assert_eq!(controls.filtered_count, 0);
        assert_eq!(controls.total_count, 0);
        assert!(!controls.loaded);
        assert!(controls.loading);
        assert_eq!(controls.error, None);
        assert!(!controls.apply_debounced_query(debounce.generation));
        assert!(!controls.apply_success(request.request_id, page(vec!["stale"], 1, 1)));
    }

    #[test]
    fn page_size_change_preserves_search_and_invalidates_old_results() {
        let mut controls = ListControls::<String>::default();
        assert_eq!(controls.begin_load().page_size, 10);
        let query = controls.set_query("review".into());
        controls.apply_debounced_query(query.generation);
        controls.filtered_count = 61;
        controls.total_count = 100;
        assert!(controls.set_page(3));
        let stale = controls.begin_load();

        assert!(controls.set_page_size(25));
        assert_eq!(controls.page, 1);
        assert_eq!(controls.page_count(), 3);
        assert_eq!(controls.query, "review");
        assert!(!controls.apply_success(stale.request_id, page(vec!["stale"], 61, 100)));
        controls.apply_error(stale.request_id, "stale error".into());
        assert!(controls.error.is_none());
        let request = controls.begin_load();
        assert_eq!(
            (request.page, request.page_size, request.query.as_str()),
            (1, 25, "review")
        );
        assert!(!controls.set_page_size(25));
        assert!(controls.set_page_size(50));
        assert_eq!(controls.page_count(), 2);
        controls.reset();
        assert_eq!(controls.begin_load().page_size, 50);
    }

    #[test]
    fn incremental_paging_appends_next_page_and_resets_on_query_change() {
        let mut controls = ListControls::<String> {
            page_size: 2,
            ..Default::default()
        };
        let first = controls.begin_load_first_page();
        assert_eq!(first.page, 1);
        assert!(controls.apply_page(first.request_id, first.page, page(vec!["a", "b"], 5, 5)));
        assert!(controls.has_more());
        assert_eq!(controls.items, ["a", "b"]);

        let second = controls.begin_load_more().unwrap();
        assert_eq!(second.page, 2);
        assert!(
            controls.begin_load_more().is_none(),
            "in-flight load blocks duplicates"
        );
        assert!(controls.apply_page(second.request_id, second.page, page(vec!["c", "d"], 5, 5)));
        assert!(controls.has_more());
        assert_eq!(controls.items, ["a", "b", "c", "d"]);

        let third = controls.begin_load_more().unwrap();
        assert_eq!(third.page, 3);
        assert!(controls.apply_page(third.request_id, third.page, page(vec!["e"], 5, 5)));
        assert!(!controls.has_more());
        assert!(controls.begin_load_more().is_none());

        let query = controls.set_query("a".into());
        assert!(controls.apply_debounced_query(query.generation));
        let filtered = controls.begin_load_first_page();
        assert_eq!((filtered.page, filtered.query.as_str()), (1, "a"));
        assert!(controls.apply_page(filtered.request_id, filtered.page, page(vec!["a"], 1, 5)));
        assert_eq!(controls.items, ["a"]);
        assert!(!controls.has_more());
    }

    #[test]
    fn failed_middle_page_retries_same_page_and_empty_tail_stops_loading() {
        let mut controls = ListControls::<String> {
            page_size: 2,
            ..Default::default()
        };
        let p1 = controls.begin_load_first_page();
        assert_eq!(p1.page, 1);
        assert!(controls.apply_page(p1.request_id, p1.page, page(vec!["a", "b"], 5, 5)));
        assert_eq!(controls.page, 1);
        assert!(controls.has_more());
        assert!(!controls.retry_load_more());

        let p2_fail = controls.begin_load_more().unwrap();
        assert_eq!(p2_fail.page, 2);
        controls.apply_error(p2_fail.request_id, "transient error".into());
        assert_eq!(controls.error.as_deref(), Some("transient error"));
        assert_eq!(
            controls.page, 1,
            "failed middle page must not advance committed page"
        );
        assert!(controls.has_more());
        assert!(
            controls.retry_load_more(),
            "failed incremental request must retry load-more"
        );

        let p2_retry = controls.begin_load_more().unwrap();
        assert_eq!(p2_retry.page, 2, "retry must request page 2 again, not 3");
        assert!(controls.apply_page(
            p2_retry.request_id,
            p2_retry.page,
            page(vec!["c", "d"], 5, 5)
        ));
        assert_eq!(controls.page, 2);
        assert_eq!(controls.items, ["a", "b", "c", "d"]);
        assert!(controls.has_more());
        assert!(!controls.retry_load_more());

        let p3_empty = controls.begin_load_more().unwrap();
        assert_eq!(p3_empty.page, 3);
        assert!(controls.apply_page(p3_empty.request_id, p3_empty.page, page(vec![], 5, 5)));
        assert!(
            !controls.has_more(),
            "empty tail page must stop load-more loop even if filtered_count is higher"
        );
        assert!(controls.begin_load_more().is_none());
    }

    #[test]
    fn failed_filtered_first_page_retries_page_one_and_never_appends_to_stale_rows() {
        let mut controls = ListControls::<String> {
            page_size: 2,
            ..Default::default()
        };
        let unfiltered_p1 = controls.begin_load_first_page();
        assert!(controls.apply_page(
            unfiltered_p1.request_id,
            unfiltered_p1.page,
            page(vec!["alpha", "beta"], 5, 5),
        ));
        assert!(controls.has_more());

        // Change filter and fail the new query's page-1 request while old rows remain retained.
        let update = controls.set_query("gamma".into());
        assert!(controls.apply_debounced_query(update.generation));
        let filtered_p1_fail = controls.begin_load_first_page();
        assert_eq!(
            (filtered_p1_fail.page, filtered_p1_fail.query.as_str()),
            (1, "gamma")
        );
        controls.apply_error(filtered_p1_fail.request_id, "filter query failed".into());

        assert!(
            !controls.has_more(),
            "stale unfiltered rows must not report has_more for a newer filter query"
        );
        assert!(
            !controls.retry_load_more(),
            "failed page-1 filter request must retry page 1, not page 2"
        );
        assert!(
            controls.begin_load_more().is_none(),
            "load-more must stay disabled while retained rows belong to an older query"
        );

        // Retrying page 1 for the new query replaces the stale rows cleanly.
        let filtered_p1_retry = controls.begin_load_first_page();
        assert_eq!(
            (filtered_p1_retry.page, filtered_p1_retry.query.as_str()),
            (1, "gamma")
        );
        assert!(controls.apply_page(
            filtered_p1_retry.request_id,
            filtered_p1_retry.page,
            page(vec!["gamma-1", "gamma-2"], 3, 5),
        ));
        assert_eq!(controls.items, ["gamma-1", "gamma-2"]);
        assert!(controls.has_more());

        // A subsequent page-2 failure for the same filter DOES retry load-more.
        let filtered_p2_fail = controls.begin_load_more().unwrap();
        assert_eq!(
            (filtered_p2_fail.page, filtered_p2_fail.query.as_str()),
            (2, "gamma")
        );
        controls.apply_error(filtered_p2_fail.request_id, "page 2 failed".into());
        assert!(controls.retry_load_more());

        let filtered_p2_retry = controls.begin_load_more().unwrap();
        assert_eq!(
            (filtered_p2_retry.page, filtered_p2_retry.query.as_str()),
            (2, "gamma")
        );
        assert!(controls.apply_page(
            filtered_p2_retry.request_id,
            filtered_p2_retry.page,
            page(vec!["gamma-3"], 3, 5),
        ));
        assert_eq!(controls.items, ["gamma-1", "gamma-2", "gamma-3"]);
        assert!(!controls.has_more());
    }

    #[test]
    fn failed_same_query_page_one_refresh_after_two_pages_blocks_load_more_and_preserves_page() {
        let mut controls = ListControls::<String> {
            page_size: 2,
            ..Default::default()
        };
        let p1 = controls.begin_load_first_page();
        assert!(controls.apply_page(p1.request_id, p1.page, page(vec!["a", "b"], 6, 6)));
        let p2 = controls.begin_load_more().unwrap();
        assert_eq!(p2.page, 2);
        assert!(controls.apply_page(p2.request_id, p2.page, page(vec!["c", "d"], 6, 6)));
        assert_eq!(controls.page, 2);
        assert!(controls.has_more());

        // Re-entering the same view triggers a same-query page-1 refresh.
        let refresh = controls.begin_load_first_page();
        assert_eq!((refresh.page, refresh.query.as_str()), (1, ""));
        assert_eq!(
            controls.page, 2,
            "committed page must stay intact until replacement page 1 succeeds"
        );
        assert!(
            !controls.has_more(),
            "load-more footer must stay hidden while page-1 refresh is in flight"
        );
        assert!(controls.begin_load_more().is_none());

        // Page-1 refresh fails: retained rows still match the query, yet load-more stays blocked
        // and Retry targets page 1 rather than duplicating page 2.
        controls.apply_error(refresh.request_id, "refresh failed".into());
        assert_eq!(controls.page, 2);
        assert!(!controls.has_more());
        assert!(!controls.retry_load_more());
        assert!(controls.begin_load_more().is_none());

        // Retrying page 1 replaces items cleanly and restores page-2 loading without duplicates.
        let retry = controls.begin_load_first_page();
        assert_eq!(retry.page, 1);
        assert!(controls.apply_page(retry.request_id, retry.page, page(vec!["a", "b"], 6, 6)));
        assert_eq!(controls.page, 1);
        assert_eq!(controls.items, ["a", "b"]);
        assert!(controls.has_more());

        let next = controls.begin_load_more().unwrap();
        assert_eq!(next.page, 2);
        assert!(controls.apply_page(next.request_id, next.page, page(vec!["c", "d"], 6, 6)));
        let last = controls.begin_load_more().unwrap();
        assert_eq!(last.page, 3);
        assert!(controls.apply_page(last.request_id, last.page, page(vec!["e", "f"], 6, 6)));
        assert_eq!(controls.items, ["a", "b", "c", "d", "e", "f"]);
        assert!(!controls.has_more());
    }

    #[test]
    fn pending_debounce_blocks_load_more_and_preserves_committed_page_and_exhaustion() {
        let mut controls = ListControls::<String> {
            page_size: 2,
            ..Default::default()
        };
        let p1 = controls.begin_load_first_page();
        assert!(controls.apply_page(p1.request_id, p1.page, page(vec!["1", "2"], 6, 6)));
        let p2 = controls.begin_load_more().unwrap();
        assert_eq!(p2.page, 2);
        assert!(controls.apply_page(p2.request_id, p2.page, page(vec!["3", "4"], 6, 6)));
        assert_eq!(controls.page, 2);
        assert!(controls.has_more());

        // Between set_query and apply_debounced_query, load-more must be blocked and
        // committed page must remain 2 so page 2 can never be re-requested and duplicated.
        let pending = controls.set_query("new filter".into());
        assert!(!pending.load_now);
        assert_eq!(controls.page, 2);
        assert!(!controls.has_more());
        assert!(controls.begin_load_more().is_none());

        // Once the debounce commits, page 1 loads for the new filter and replaces items.
        assert!(controls.apply_debounced_query(pending.generation));
        assert!(!controls.has_more());
        assert!(controls.begin_load_more().is_none());
        let filtered = controls.begin_load_first_page();
        assert_eq!((filtered.page, filtered.query.as_str()), (1, "new filter"));
        assert!(controls.apply_page(
            filtered.request_id,
            filtered.page,
            page(vec!["n1", "n2"], 5, 6),
        ));
        assert_eq!(controls.page, 1);
        assert_eq!(controls.items, ["n1", "n2"]);
        assert!(controls.has_more());

        // Exhaustion also survives a pending debounce and revert until a replacement succeeds.
        let tail = controls.begin_load_more().unwrap();
        assert!(controls.apply_page(tail.request_id, tail.page, page(vec![], 5, 6)));
        assert!(!controls.has_more());
        let edit = controls.set_query("other".into());
        assert!(!edit.load_now);
        assert!(!controls.has_more());
        assert!(controls.begin_load_more().is_none());
        let revert = controls.set_query("new filter".into());
        assert!(revert.load_now);
        assert!(
            !controls.has_more(),
            "exhaustion must stay preserved until a replacement page 1 succeeds"
        );
        assert!(controls.begin_load_more().is_none());
    }

    #[test]
    fn items_revision_tracks_applied_item_mutations_only() {
        let mut controls = ListControls::<String> {
            page_size: 2,
            ..Default::default()
        };
        assert_eq!(controls.items_revision(), 0);

        let p1 = controls.begin_load_first_page();
        assert_eq!(controls.items_revision(), 0);
        assert!(controls.apply_page(p1.request_id, p1.page, page(vec!["a", "b"], 4, 4)));
        assert_eq!(controls.items_revision(), 1);

        // Stale response and error do not advance items_revision.
        let p2_fail = controls.begin_load_more().unwrap();
        assert!(!controls.apply_page(p1.request_id, 2, page(vec!["stale"], 4, 4)));
        assert_eq!(controls.items_revision(), 1);
        controls.apply_error(p2_fail.request_id, "transient".into());
        assert_eq!(controls.items_revision(), 1);

        let p2 = controls.begin_load_more().unwrap();
        assert!(controls.apply_page(p2.request_id, p2.page, page(vec!["c", "d"], 4, 4)));
        assert_eq!(controls.items_revision(), 2);

        controls.invalidate();
        assert_eq!(controls.items_revision(), 3);
    }
}
