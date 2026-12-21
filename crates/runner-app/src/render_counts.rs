use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Window,
};

#[derive(Clone, Default)]
pub(crate) struct RenderCounts(
    pub(crate) Rc<RefCell<BTreeMap<String, usize>>>,
    Rc<RefCell<BTreeMap<String, String>>>,
    Rc<RefCell<BTreeMap<String, bool>>>,
);

impl gpui::Global for RenderCounts {}

impl RenderCounts {
    pub(crate) fn report(&self, action: &str, start: std::time::Instant) {
        eprintln!("{action} {:?} {:?}", start.elapsed(), self.snapshot());
    }

    pub(crate) fn assert_no_attachment_scans(&self, action: &str) {
        for key in ["scan:chat", "visit:chat", "scan:mission", "visit:mission"] {
            self.assert_zero(action, key);
        }
    }

    pub(crate) fn clear(&self) {
        self.0.borrow_mut().clear();
        self.1.borrow_mut().clear();
        self.2.borrow_mut().clear();
    }

    pub(crate) fn snapshot(&self) -> BTreeMap<String, usize> {
        self.0.borrow().clone()
    }

    pub(crate) fn get(&self, key: &str) -> usize {
        self.0.borrow().get(key).copied().unwrap_or_default()
    }

    pub(crate) fn assert_zero(&self, action: &str, view: &str) {
        let observed = self.get(view);
        assert_eq!(
            observed,
            0,
            "UI work budget exceeded: action={action} view={view} observed={observed} budget=0 counts={:?}",
            self.snapshot()
        );
    }

    pub(crate) fn assert_budget(&self, action: &str, view: &str, min: usize, max: usize) {
        let observed = self.get(view);
        assert!(
            (min..=max).contains(&observed),
            "UI work budget violated: action={action} view={view} observed={observed} budget={min}..={max} counts={:?}",
            self.snapshot()
        );
    }

    pub(crate) fn assert_painted_contains(&self, action: &str, session_id: &str, marker: &str) {
        let painted = self.1.borrow().get(session_id).cloned().unwrap_or_default();
        assert!(
            painted.contains(marker),
            "painted terminal text missing marker: action={action} session={session_id} marker={marker:?} painted={painted:?}"
        );
    }

    pub(crate) fn assert_row_selected(&self, action: &str, row_id: &str, expected: bool) {
        let observed = self.2.borrow().get(row_id).copied();
        assert_eq!(
            observed,
            Some(expected),
            "rendered sidebar row selection mismatch: action={action} row={row_id} observed={observed:?} expected=Some({expected}) all={:?}",
            self.2.borrow()
        );
    }
}

pub(crate) fn count_render(key: &str, cx: &App) {
    if let Some(counts) = cx.try_global::<RenderCounts>() {
        *counts.0.borrow_mut().entry(key.to_owned()).or_default() += 1;
    }
}

pub(crate) fn record_painted_text<'a>(
    session_id: &str,
    spans: impl IntoIterator<Item = &'a str>,
    cx: &App,
) {
    if let Some(counts) = cx.try_global::<RenderCounts>() {
        let mut combined = String::new();
        for text in spans {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(text);
        }
        counts
            .1
            .borrow_mut()
            .insert(session_id.to_owned(), combined);
    }
}

pub(crate) fn record_selected_row(row_id: &str, selected: bool, cx: &App) {
    if let Some(counts) = cx.try_global::<RenderCounts>() {
        counts.2.borrow_mut().insert(row_id.to_owned(), selected);
    }
}

struct LayoutProbeElement {
    key: String,
    child: AnyElement,
}

impl Element for LayoutProbeElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        count_render(&format!("layout:{}", self.key), cx);
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

pub(crate) fn probe_layout(key: impl Into<String>, child: AnyElement) -> AnyElement {
    LayoutProbeElement {
        key: key.into(),
        child,
    }
    .into_any_element()
}
