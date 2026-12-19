use std::sync::Arc;

use gpui::{
    div, prelude::*, px, size, AnyWindowHandle, Context, Entity, FocusHandle, Render,
    TestAppContext, VisualTestContext, Window, WindowHandle,
};
use runner_terminal::terminal::TerminalMirror;

use crate::app_settings::{AppSettings, TERMINAL_LINE_HEIGHT_DEFAULT};
use crate::terminal::element::TerminalStyle;
use crate::terminal::graphics::{
    enable_paint_trace, take_paint_trace, PaintEvent, TerminalTextureCache,
};
use crate::terminal::ime::TerminalInput;
use crate::terminal::{TerminalElement, TerminalInteraction};

struct BenchPane {
    terminal: Arc<TerminalMirror>,
    interaction: Entity<TerminalInteraction>,
    input: Entity<TerminalInput>,
    focus: FocusHandle,
}

struct BenchPaneHost {
    pane: BenchPane,
    logical_width: f32,
    logical_height: f32,
}

impl Render for BenchPaneHost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = TerminalStyle {
            palette: runner_terminal::palette::RUNNER,
            font: AppSettings::default().terminal_font_family.font(cx),
            font_size: 14.0,
            app_zoom: 1.0,
            line_height_factor: TERMINAL_LINE_HEIGHT_DEFAULT,
            icon_font: None,
            copy_on_select: false,
        };
        div()
            .w(px(self.logical_width))
            .h(px(self.logical_height))
            .child(TerminalElement::new(
                Arc::clone(&self.pane.terminal),
                self.pane.interaction.clone(),
                self.pane.input.clone(),
                self.pane.focus.clone(),
                true,
                true,
                style,
            ))
    }
}

/// Minimal opt-in host for the Kitty transport Cargo benchmark. Keeps
/// `TerminalElement`, `TerminalTextureCache`, and Kitty paint tracing private.
pub struct KittyBenchWindow {
    window: WindowHandle<BenchPaneHost>,
    visual: VisualTestContext,
}

impl KittyBenchWindow {
    pub fn new(
        mirror: Arc<TerminalMirror>,
        logical_width: f32,
        logical_height: f32,
        scale_factor: f32,
    ) -> Self {
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        cx.update(enable_paint_trace);
        cx.update(|cx| TerminalTextureCache::attach_mirror(&mirror, cx));
        let pane = BenchPane {
            interaction: cx.new(|_| TerminalInteraction::new(Arc::clone(&mirror))),
            input: cx.new(|_| TerminalInput::new(Arc::clone(&mirror))),
            focus: cx.update(|cx| cx.focus_handle()),
            terminal: mirror,
        };
        let window = cx.add_window(|_, _| BenchPaneHost {
            pane,
            logical_width,
            logical_height,
        });
        let visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_scale_factor_change(scale_factor);
        visual.simulate_resize(size(px(logical_width), px(logical_height)));
        let mut host = Self { window, visual };
        host.paint_once();
        host
    }

    fn paint_once(&mut self) {
        let bounds = self
            .window
            .update(&mut self.visual, |_, win, cx| {
                win.refresh();
                cx.notify();
                win.bounds().size
            })
            .unwrap();
        self.visual
            .simulate_window_resize(self.window.into(), bounds);
    }

    pub fn paint_image_samples(&mut self, image_id: u32) -> Vec<(u64, bool)> {
        let target_win: AnyWindowHandle = self.window.into();
        let _ = self.visual.update(|_, cx| take_paint_trace(cx));
        self.paint_once();
        self.visual.run_until_parked();
        let trace = self.visual.update(|_, cx| take_paint_trace(cx));
        trace
            .iter()
            .filter_map(|ev| match ev {
                PaintEvent::Image {
                    window,
                    image_id: id,
                    generation,
                    is_fallback,
                    ..
                } if *window == target_win && *id == image_id => Some((*generation, *is_fallback)),
                _ => None,
            })
            .collect()
    }

    pub fn run_until_parked(&mut self) {
        self.visual.run_until_parked();
    }
}
