use super::*;
use crate::surfaces::remote_client::{
    model::Access, route_icon_path, short_route_text, LinkState, PeerLink, RemoteClient,
    SettingsPeer,
};
use gpui::{canvas, point, px, Bounds, Hsla, PathBuilder, Pixels, Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Links,
    AllOffline,
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Incoming,
    Outgoing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeadingAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug)]
struct Heading {
    rect: Rect,
    label: &'static str,
    align: HeadingAlign,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn centered(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x: x - w / 2.,
            y: y - h / 2.,
            w,
            h,
        }
    }

    fn right(self) -> f32 {
        self.x + self.w
    }

    fn place<T: Styled>(self, el: T) -> T {
        el.absolute()
            .left(rems(self.x / 16.))
            .top(rems(self.y / 16.))
            .w(rems(self.w / 16.))
            .h(rems(self.h / 16.))
    }
}

#[derive(Clone, Copy)]
struct Node {
    peer: usize,
    more: usize,
    rect: Rect,
    pill: Option<Rect>,
}

#[derive(Clone, Copy)]
struct Edge {
    from: (f32, f32),
    to: (f32, f32),
    style: EdgeStyle,
    direction: Option<Access>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeStyle {
    Link(LinkState),
    Pair,
    Add,
}

struct TopologyLayout {
    mode: Mode,
    centered: Option<Side>,
    width: f32,
    height: f32,
    host: Rect,
    slots: Option<[Rect; 2]>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    offline: Vec<usize>,
}

impl TopologyLayout {
    fn headings(&self) -> Vec<Heading> {
        if self.width < 560. || self.mode == Mode::AllOffline {
            return Vec::new();
        }
        let heading = |x, w, label, align| Heading {
            rect: Rect {
                x,
                y: 10.,
                w,
                h: 18.,
            },
            label,
            align,
        };
        if let Some(side) = self.centered {
            let Some(peer) = self.nodes.first().map(|node| node.rect) else {
                return Vec::new();
            };
            let peer_label = if side == Side::Incoming {
                "remote.incoming_direct"
            } else {
                "remote.outgoing_direct"
            };
            return vec![
                heading(
                    self.host.x,
                    self.host.w,
                    "remote.host_heading",
                    HeadingAlign::Left,
                ),
                heading(peer.x, peer.w, peer_label, HeadingAlign::Left),
            ];
        }
        let labels = if self.mode == Mode::Empty {
            [
                "remote.incoming_direct",
                "remote.host_heading",
                "remote.connect_to_another",
            ]
        } else {
            [
                "remote.incoming_direct",
                "remote.host_heading",
                "remote.outgoing_direct",
            ]
        };
        let [left, right] = match self.slots {
            Some(slots) => [
                heading(slots[0].x, slots[0].w, labels[0], HeadingAlign::Left),
                heading(slots[1].x, slots[1].w, labels[2], HeadingAlign::Right),
            ],
            None => [
                heading(14., 156., labels[0], HeadingAlign::Left),
                heading(self.width - 170., 156., labels[2], HeadingAlign::Right),
            ],
        };
        vec![
            left,
            heading(
                self.host.x + self.host.w / 2. - 55.,
                110.,
                labels[1],
                HeadingAlign::Center,
            ),
            right,
        ]
    }
}

fn compute_topology_layout(links: &[PeerLink], width: f32) -> TopologyLayout {
    let mut incoming = Vec::new();
    let mut outgoing = Vec::new();
    let mut offline = Vec::new();
    for (i, link) in links.iter().enumerate() {
        if link.state == LinkState::Offline {
            offline.push(i);
        } else if link.access == Access::Incoming {
            incoming.push(i);
        } else {
            outgoing.push(i);
        }
    }
    let (mode, centered, left_wing, right_wing) = match (incoming.is_empty(), outgoing.is_empty()) {
        (false, false) => (Mode::Links, None, incoming, outgoing),
        (false, true) => (Mode::Links, Some(Side::Incoming), Vec::new(), incoming),
        (true, false) => (Mode::Links, Some(Side::Outgoing), Vec::new(), outgoing),
        (true, true) if offline.is_empty() => (Mode::Empty, None, Vec::new(), Vec::new()),
        (true, true) => (Mode::AllOffline, None, Vec::new(), Vec::new()),
    };
    let (height, center) = match mode {
        _ if width < 560. => (32., 16.),
        Mode::Empty => (172., 94.),
        Mode::AllOffline => (62., 31.),
        Mode::Links => (248., 132.),
    };
    let compact = width < 720.;
    let margin = if compact { 12. } else { 18. };
    let host_w = if compact { 126. } else { 146. };
    let host_h = if mode == Mode::AllOffline { 50. } else { 96. };
    let one_sided = centered.is_some();
    let peer_w = if one_sided {
        (width * 0.25).clamp(140., 200.)
    } else {
        (width * 0.2).clamp(116., 160.)
    };
    let mut layout = TopologyLayout {
        mode,
        centered,
        width,
        height,
        host: Rect::centered(width / 2., center, host_w, host_h),
        slots: None,
        nodes: Vec::new(),
        edges: Vec::new(),
        offline,
    };
    if width < 560. || mode == Mode::AllOffline {
        return layout;
    }
    if mode == Mode::Empty {
        let w = (layout.host.x - 36.).clamp(168., 224.);
        let left = Rect::centered(margin + w / 2., center, w, 66.);
        let right = Rect::centered(width - margin - w / 2., center, w, 66.);
        layout.slots = Some([left, right]);
        layout.edges.push(Edge {
            from: (layout.host.x, center),
            to: (left.right(), center),
            style: EdgeStyle::Pair,
            direction: Some(Access::Incoming),
        });
        layout.edges.push(Edge {
            from: (layout.host.right(), center),
            to: (right.x, center),
            style: EdgeStyle::Add,
            direction: Some(Access::Outgoing),
        });
        return layout;
    }
    let gap = width * 0.24;
    if one_sided {
        layout.host.x = (width - host_w - gap - peer_w) / 2.;
    }
    for (left, mut wing) in [(true, left_wing), (false, right_wing)] {
        wing.sort_by_key(|&i| match links[i].state {
            LinkState::Active => 1,
            LinkState::Online => 2,
            LinkState::Unpaired => 3,
            LinkState::TurnedOff => 4,
            _ => 0,
        });
        let hub = layout.host;
        let count = wing.len().min(4);
        let step = if count == 4 { 50. } else { 64. };
        for (slot, &peer) in wing.iter().take(count).enumerate() {
            let offset = slot as f32 - (count as f32 - 1.) / 2.;
            let y = center + offset * step;
            let x = if one_sided {
                layout.host.right() + gap + peer_w / 2.
            } else if left {
                margin + peer_w / 2.
            } else {
                width - margin - peer_w / 2.
            };
            let rect = Rect::centered(x, y, peer_w, 44.);
            let more = if slot == 3 && wing.len() > 4 {
                wing.len() - 3
            } else {
                0
            };
            let link = links[peer];
            let from = (
                if left { hub.x } else { hub.right() },
                center + offset * (hub.h / 4.).min(20.),
            );
            let to = (if left { rect.right() } else { rect.x }, y);
            let pill = (more == 0 && link.connected() && link.graph_rtt().is_some())
                .then(|| Rect::centered((from.0 + to.0) / 2., (from.1 + to.1) / 2., 62., 17.));
            if more == 0 && link.state != LinkState::TurnedOff {
                layout.edges.push(Edge {
                    from,
                    to,
                    style: EdgeStyle::Link(link.state),
                    direction: Some(link.access),
                });
            }
            layout.nodes.push(Node {
                peer,
                more,
                rect,
                pill,
            });
        }
    }
    layout
}

fn tone(state: LinkState) -> Hsla {
    match state {
        LinkState::Revoked => theme::danger(),
        LinkState::Reconnecting | LinkState::Degraded => theme::warning(),
        LinkState::Online | LinkState::Unpaired | LinkState::TurnedOff | LinkState::Offline => {
            theme::faint()
        }
        LinkState::Active => theme::accent(),
    }
}

fn paint_graph(
    bounds: Bounds<Pixels>,
    layout: &TopologyLayout,
    can_pair: bool,
    window: &mut Window,
) {
    let scale = f32::from(window.rem_size()) / 16.;
    let p = |x: f32, y: f32| bounds.origin + point(px(x * scale), px(y * scale));
    let mut dots = PathBuilder::fill();
    for x in (16..layout.width as usize).step_by(32) {
        for y in (16..layout.height as usize).step_by(32) {
            let (x, y) = (x as f32, y as f32);
            dots.add_polygon(
                &[p(x - 0.8, y), p(x, y - 0.8), p(x + 0.8, y), p(x, y + 0.8)],
                true,
            );
        }
    }
    if let Ok(grid) = dots.build() {
        window.paint_path(grid, theme::with_alpha(theme::muted(), 0.20));
    }
    for edge in &layout.edges {
        let ((x, y), (u, v)) = (edge.from, edge.to);
        let color = match edge.style {
            EdgeStyle::Link(state) => tone(state),
            EdgeStyle::Pair if can_pair => theme::accent(),
            EdgeStyle::Pair | EdgeStyle::Add => theme::muted(),
        };
        let mut path = PathBuilder::stroke(px(1.55 * scale));
        path = match edge.style {
            EdgeStyle::Pair | EdgeStyle::Add | EdgeStyle::Link(LinkState::Reconnecting) => {
                path.dash_array(&[px(6. * scale), px(4. * scale)])
            }
            EdgeStyle::Link(LinkState::Revoked | LinkState::Unpaired | LinkState::Online) => {
                path.dash_array(&[px(1.8 * scale), px(3.2 * scale)])
            }
            _ => path,
        };
        let mid = (x + u) / 2.;
        path.move_to(p(x, y));
        path.cubic_bezier_to(p(u, v), p(mid, y), p(mid, v));
        if let Ok(line) = path.build() {
            window.paint_path(line, color);
        }
        let mut arrow = |x: f32, y: f32, dir: f32| {
            let mut head = PathBuilder::stroke(px(1.6 * scale));
            head.move_to(p(x + 6. * dir, y - 4.));
            head.line_to(p(x + dir, y));
            head.line_to(p(x + 6. * dir, y + 4.));
            if let Ok(head) = head.build() {
                window.paint_path(head, color);
            }
        };
        if matches!(edge.direction, Some(Access::Both | Access::Incoming)) {
            arrow(x, y, (u - x).signum());
        }
        if matches!(edge.direction, Some(Access::Both | Access::Outgoing)) {
            arrow(u, v, (x - u).signum());
        }
    }
}

fn glyph(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(rems(size / 16.))
        .flex_none()
        .text_color(color)
}

fn overflow(peer: &SettingsPeer, count: usize, offline: bool) -> gpui::Stateful<gpui::Div> {
    let anchor = peer.anchor.clone();
    div()
        .id(SharedString::from(format!("more-{}", peer.key())))
        .debug_selector(|| "REMOTE_TOPOLOGY_MORE".into())
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .bg(theme::raised())
        .cursor_pointer()
        .hover(|el| el.bg(theme::surface_selected()))
        .text_size(theme::text_meta())
        .text_color(theme::muted())
        .child(tr(
            if offline {
                "remote.more_offline"
            } else {
                "remote.more_peers"
            },
            &[("count", &count.to_string())],
        ))
        .on_click(move |_, window, cx| {
            anchor.scroll_to(window, cx);
            window.on_next_frame(|window, _| window.refresh());
        })
}

fn empty_slot(pair: bool, can_pair: bool, cx: &Context<NativeRoot>) -> gpui::Stateful<gpui::Div> {
    let enabled = !pair || can_pair;
    let accent = pair && can_pair;
    let (selector, title, subtitle, icon) = if pair {
        (
            "REMOTE_TOPOLOGY_PAIR_SLOT",
            "remote.pair_slot",
            if enabled {
                "remote.pair_slot_detail"
            } else {
                "remote.pair_slot_off"
            },
            "qr-code.svg",
        )
    } else {
        (
            "REMOTE_TOPOLOGY_ADD_SLOT",
            "remote.add_slot",
            "remote.add_slot_detail",
            "plus.svg",
        )
    };
    div()
        .id(title)
        .debug_selector(move || selector.into())
        .rounded_lg()
        .border_1()
        .border_dashed()
        .border_color(if accent {
            theme::surface_border(theme::accent())
        } else {
            theme::border_strong()
        })
        .bg(theme::panel())
        .flex()
        .items_center()
        .px_3()
        .gap(rems(10. / 16.))
        .child(
            div()
                .size(rems(32. / 16.))
                .flex_none()
                .rounded_md()
                .bg(if accent {
                    theme::surface_bg(theme::accent())
                } else {
                    theme::raised()
                })
                .flex()
                .items_center()
                .justify_center()
                .child(glyph(
                    icon,
                    16.,
                    if accent {
                        theme::accent()
                    } else {
                        theme::muted()
                    },
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_size(theme::text_ui())
                        .line_height(rems(15. / 16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if enabled {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .child(crate::i18n::text(title)),
                )
                .child(
                    div()
                        .when(pair, |el| {
                            el.debug_selector(|| "REMOTE_TOPOLOGY_PAIR_SLOT_SUBTITLE".into())
                        })
                        .text_size(theme::text_caption())
                        .line_height(rems(13. / 16.))
                        .text_color(theme::muted())
                        .child(crate::i18n::text(subtitle)),
                ),
        )
        .when(enabled, |el| {
            el.cursor_pointer()
                .tab_index(0)
                .hover(move |el| {
                    el.border_color(if pair { theme::accent() } else { theme::text() })
                        .bg(theme::surface_selected())
                })
                .on_click(cx.listener(move |root, _, window, cx| {
                    if pair {
                        root.remote_open_pair_device(window, cx);
                    } else {
                        root.remote_client.settings_add_computer(window, cx);
                    }
                }))
        })
}

fn peer_label(link: PeerLink) -> String {
    if link.turned_off {
        crate::i18n::text("remote.turned_off").into()
    } else {
        match link.state {
            LinkState::Revoked => crate::i18n::text("remote.revoked").into(),
            LinkState::Reconnecting => crate::i18n::text("remote.reconnecting").into(),
            LinkState::TurnedOff => crate::i18n::text("remote.turned_off").into(),
            LinkState::Online | LinkState::Unpaired => crate::i18n::text("client.online").into(),
            _ => short_route_text(link.route).to_owned(),
        }
    }
}

fn peer_node(root: &NativeRoot, peer: &SettingsPeer, cx: &Context<NativeRoot>) -> AnyElement {
    let link = peer.link;
    let color = tone(link.state);
    let pair = matches!(link.state, LinkState::Revoked | LinkState::Unpaired);
    let action = if link.state == LinkState::Revoked {
        "remote.repair"
    } else {
        "client.pair"
    };
    let direction = match link.access {
        Access::Both => "⇄",
        Access::Incoming => "↙",
        Access::Outgoing => "↗",
        _ => "",
    };
    let label = peer_label(link);
    let debug_label = label.clone();
    let name = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .child(glyph(peer.icon(), 12., color))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::text_ui())
                .text_color(theme::text())
                .child(peer.name().to_owned()),
        );
    let details = div()
        .debug_selector(|| "REMOTE_TOPOLOGY_DETAILS".into())
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .text_size(theme::text_caption())
        .text_color(color)
        .child(div().flex_none().size(rems(5. / 16.)).rounded_full().bg(
            if matches!(link.state, LinkState::Online | LinkState::Unpaired) {
                theme::accent()
            } else {
                color
            },
        ))
        .child(
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(move || format!("REMOTE_TOPOLOGY_LABEL:{debug_label}"))
                })
                .min_w_0()
                .truncate()
                .child(label),
        )
        .when(!pair && link.state != LinkState::TurnedOff, |el| {
            el.child(direction)
        })
        .when(pair, |el| {
            let tint = if link.state == LinkState::Revoked {
                theme::danger()
            } else {
                theme::accent()
            };
            el.child(
                div()
                    .flex_none()
                    .rounded_sm()
                    .px_1()
                    .bg(theme::surface_bg(tint))
                    .text_color(tint)
                    .child(crate::i18n::text(action)),
            )
        })
        .when_some(link.warning.filter(|_| !pair), |el, (route, _)| {
            let warn_action = RemoteClient::peer_action_with_route(peer, false, Some(route), cx);
            el.child(
                div()
                    .id(SharedString::from(format!(
                        "topology-warning-{}-{}",
                        peer.key(),
                        route.as_str()
                    )))
                    .debug_selector(|| "REMOTE_TOPOLOGY_WARNING".into())
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .gap_0p5()
                    .px_1()
                    .text_color(theme::warning())
                    .bg(theme::surface_bg(theme::warning()))
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        warn_action(event, window, cx);
                    })
                    .child(glyph("triangle-alert.svg", 10., theme::warning()))
                    .child(if route == RouteKind::Lan { "LAN" } else { "TS" }),
            )
        });
    root.remote_client
        .peer_surface(peer, "REMOTE_NODE", cx)
        .debug_selector(|| "REMOTE_TOPOLOGY_PEER".into())
        .size_full()
        .flex()
        .flex_col()
        .justify_center()
        .px_2()
        .gap_0p5()
        .rounded_md()
        .border_1()
        .border_color(theme::surface_border(color))
        .when(
            matches!(
                link.state,
                LinkState::Unpaired | LinkState::Reconnecting | LinkState::Online
            ),
            |el| el.border_dashed(),
        )
        .when(
            root.remote_client.ui.hovered_peer.as_deref() != Some(peer.key()),
            |el| el.bg(theme::panel()),
        )
        .cursor_pointer()
        .hover(move |el| el.border_color(color))
        .on_click(RemoteClient::peer_action(peer, pair, cx))
        .child(name)
        .child(details)
        .into_any_element()
}

fn host_card(status: &RemoteStatus, name: &str, small: bool) -> gpui::Div {
    let chips = [
        (
            "LAN",
            matches!(status.lan, LanListenerStatus::Listening { .. }),
        ),
        (
            "TS",
            matches!(status.tailscale, TailscaleListenerStatus::Listening { .. }),
        ),
        (
            short_route_text(RouteKind::Relay),
            matches!(status.state, RemoteState::Connected { .. }),
        ),
    ];
    div()
        .debug_selector(|| "REMOTE_TOPOLOGY_HOST".into())
        .rounded_lg()
        .border_1()
        .border_color(theme::surface_border(theme::accent()))
        .bg(theme::panel())
        .flex()
        .flex_col()
        .justify_center()
        .px_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(glyph("laptop.svg", 14., theme::accent()))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(theme::text_ui())
                                .child(name.to_owned()),
                        )
                        .child(
                            div()
                                .text_size(theme::text_caption())
                                .text_color(theme::muted())
                                .child(crate::i18n::text("client.this_computer")),
                        ),
                ),
        )
        .when(!small, |el| {
            el.child(
                div()
                    .flex()
                    .gap_1()
                    .mt_3()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme::border())
                    .children(chips.map(|(label, on)| {
                        let color = if on { theme::accent() } else { theme::faint() };
                        div()
                            .rounded_sm()
                            .px_1()
                            .text_size(theme::text_micro())
                            .text_color(color)
                            .bg(theme::surface_bg(color))
                            .border_1()
                            .border_color(theme::surface_border(color))
                            .child(label)
                    })),
            )
        })
}

fn breakdown(links: &[PeerLink]) -> String {
    let mut parts = Vec::new();
    for route in RouteKind::ALL {
        let count = links
            .iter()
            .filter(|l| l.connected() && l.route == route)
            .count();
        if count > 0 {
            parts.push(format!("{count} {}", short_route_text(route)));
        }
    }
    for (state, key) in [
        (LinkState::Online, "remote.count_online"),
        (LinkState::Unpaired, "remote.count_unpaired"),
        (LinkState::Reconnecting, "remote.count_reconnecting"),
        (LinkState::Revoked, "remote.count_revoked"),
        (LinkState::TurnedOff, "remote.count_turned_off"),
        (LinkState::Offline, "remote.count_offline"),
    ] {
        let count = links.iter().filter(|l| l.state == state).count();
        if count > 0 {
            parts.push(tr(key, &[("count", &count.to_string())]));
        }
    }
    parts.join(" · ")
}

pub(super) fn pairing_eligible(status: &RemoteStatus) -> bool {
    let direct_ready = matches!(status.lan, LanListenerStatus::Listening { .. })
        || matches!(status.tailscale, TailscaleListenerStatus::Listening { .. });
    let relay_ready = account::signed_in(status) && !matches!(status.state, RemoteState::Paused);
    direct_ready || relay_ready
}

pub(super) fn all_incoming_routes_off(status: &RemoteStatus) -> bool {
    matches!(status.lan, LanListenerStatus::Off)
        && matches!(status.tailscale, TailscaleListenerStatus::Off)
        && (!account::signed_in(status) || matches!(status.state, RemoteState::Paused))
}

impl NativeRoot {
    fn graph(
        &self,
        layout: TopologyLayout,
        peers: &[SettingsPeer],
        status: &RemoteStatus,
        can_pair: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let w = layout.width;
        let mode = layout.mode;
        let mut graph = div()
            .debug_selector(|| "REMOTE_TOPOLOGY_GRAPH".into())
            .relative()
            .h(rems(layout.height / 16.))
            .bg(theme::bg())
            .overflow_hidden();
        if w < 560. {
            return graph
                .debug_selector(|| "REMOTE_TOPOLOGY_SUMMARY".into())
                .flex()
                .items_center()
                .px_3()
                .text_size(theme::text_meta())
                .text_color(theme::muted())
                .child(div().truncate().child(if mode == Mode::Empty {
                    crate::i18n::text("remote.no_links").to_owned()
                } else {
                    breakdown(&peers.iter().map(|peer| peer.link).collect::<Vec<_>>())
                }))
                .into_any_element();
        }
        let layout = Rc::new(layout);
        let paint = layout.clone();
        graph = graph
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| paint_graph(bounds, &paint, can_pair, window),
                )
                .absolute()
                .inset_0(),
            )
            .child(layout.host.place(host_card(
                status,
                &host_display_name(status),
                mode == Mode::AllOffline,
            )));
        if let Some([left, right]) = layout.slots {
            graph = graph
                .child(left.place(empty_slot(true, can_pair, cx)))
                .child(right.place(empty_slot(false, can_pair, cx)));
        }
        for (i, heading) in layout.headings().into_iter().enumerate() {
            let color = if i == 0 && mode == Mode::Empty && can_pair {
                theme::accent()
            } else {
                theme::muted()
            };
            graph = graph.child(
                heading
                    .rect
                    .place(div())
                    .when(cfg!(test), |el| {
                        el.debug_selector(move || format!("REMOTE_TOPOLOGY_HEADING_{i}"))
                    })
                    .truncate()
                    .when(heading.align == HeadingAlign::Center, |el| el.text_center())
                    .when(heading.align == HeadingAlign::Right, |el| el.text_right())
                    .text_size(theme::text_micro())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(crate::i18n::text(heading.label)),
            );
        }
        for node in &layout.nodes {
            let peer = &peers[node.peer];
            if node.more > 0 {
                graph = graph.child(node.rect.place(overflow(peer, node.more, false)));
                continue;
            }
            graph = graph.child(node.rect.place(div()).child(peer_node(self, peer, cx)));
            if let (Some(rect), Some(ms)) = (node.pill, peer.link.graph_rtt()) {
                let color = tone(peer.link.state);
                let route_key = peer.link.route.as_str();
                graph = graph.child(
                    rect.place(div())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .debug_selector(|| "REMOTE_TOPOLOGY_RTT".into())
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_1()
                                .rounded_full()
                                .border_1()
                                .bg(theme::surface_bg(color))
                                .border_color(theme::surface_border(color))
                                .text_color(color)
                                .text_size(theme::text_micro())
                                .child(
                                    div()
                                        .when(cfg!(test), |el| {
                                            el.debug_selector(move || {
                                                format!("REMOTE_TOPOLOGY_RTT_ROUTE:{route_key}")
                                            })
                                        })
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .child(glyph(route_icon_path(peer.link.route), 10., color)),
                                )
                                .child(div().min_w_0().truncate().child(format!("{ms} ms"))),
                        ),
                );
            }
        }
        graph.into_any_element()
    }

    fn offline_tray(
        &self,
        layout: &TopologyLayout,
        peers: &[SettingsPeer],
        cx: &Context<Self>,
    ) -> AnyElement {
        let count = layout.offline.len();
        let slots = if layout.width >= 720. {
            4
        } else if layout.width >= 520. {
            3
        } else if layout.width >= 360. {
            2
        } else {
            1
        };
        let mut tray = div()
            .debug_selector(|| "REMOTE_TOPOLOGY_OFFLINE".into())
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(rems(7. / 16.))
            .border_t_1()
            .border_color(theme::border())
            .text_size(theme::text_caption())
            .text_color(theme::muted())
            .child(format!("{} ({count})", crate::i18n::text("client.offline")));
        for (i, index) in layout.offline.iter().take(slots).enumerate() {
            let peer = &peers[*index];
            if i == slots - 1 && count > slots {
                tray = tray.child(overflow(peer, count - i, true).px_1().flex_none());
                break;
            }
            let name = peer.last_seen().map_or_else(
                || peer.name().to_owned(),
                |time| format!("{} · {time}", peer.name()),
            );
            tray = tray.child(
                self.remote_client
                    .peer_surface(peer, "REMOTE_OFFLINE", cx)
                    .min_w_0()
                    .max_w(rems(148. / 16.))
                    .px_1()
                    .rounded_sm()
                    .when(
                        self.remote_client.ui.hovered_peer.as_deref() != Some(peer.key()),
                        |el| el.bg(theme::bg()),
                    )
                    .cursor_pointer()
                    .truncate()
                    .child(name)
                    .on_click(RemoteClient::peer_action(
                        peer,
                        peer.link.access == Access::Unpaired,
                        cx,
                    )),
            );
        }
        tray.into_any_element()
    }

    pub(super) fn topology_card(
        &self,
        peers: &[SettingsPeer],
        status: &RemoteStatus,
        trust: &RemoteTrust,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let links: Vec<_> = peers.iter().map(|peer| peer.link).collect();
        let layout = compute_topology_layout(&links, width);
        let host = host_display_name(status);
        let active = links.iter().filter(|link| link.connected()).count();
        let attention = links.iter().filter(|link| link.attention()).count();
        let (reach, detail, base, _) = status_card_copy(status, &host);
        let direct_ready = matches!(status.lan, LanListenerStatus::Listening { .. })
            || matches!(status.tailscale, TailscaleListenerStatus::Listening { .. });
        let can_pair = !self.settings_page.remote.busy && pairing_eligible(status);
        let show_all_off_hint = all_incoming_routes_off(status);
        let summary = if links.is_empty()
            && (direct_ready || matches!(status.state, RemoteState::Connected { .. }))
        {
            crate::i18n::text("remote.ready_to_pair").to_owned()
        } else if attention == 1 {
            crate::i18n::text("remote.one_needs_attention").to_owned()
        } else if attention > 1 {
            tr(
                "remote.needs_attention",
                &[("count", &attention.to_string())],
            )
        } else if active == 0 {
            crate::i18n::text("remote.no_links").to_owned()
        } else if active == 1 {
            crate::i18n::text("remote.one_link").to_owned()
        } else {
            tr("remote.active_links", &[("count", &active.to_string())])
        };
        let color = if attention > 0 || matches!(status.state, RemoteState::Reconnecting { .. }) {
            theme::warning()
        } else if active > 0 {
            theme::accent()
        } else {
            base
        };
        let subtitle = if links.is_empty() && width >= 560. {
            tr("remote.no_devices_paired", &[("reach", &reach)])
        } else if width < 560. {
            reach.to_string()
        } else {
            breakdown(&links)
        };
        let fingerprint = if runner_core::remote::shows_hosting_fingerprint(status, trust) {
            account::fingerprint(status, trust)
        } else {
            String::new()
        };
        let remote = &self.settings_page.remote;
        remote.fingerprint_copy.update(cx, |button, cx| {
            button.set_value((!fingerprint.is_empty()).then(|| fingerprint.clone()), cx)
        });
        let root = cx.entity();
        let add_root = cx.weak_entity();
        let fingerprint_chip = (!fingerprint.is_empty()).then(|| {
            let short = match (
                fingerprint.split_whitespace().next(),
                fingerprint.split_whitespace().next_back(),
            ) {
                (Some(first), Some(last)) if fingerprint.contains(' ') => {
                    format!("{first} … {last}")
                }
                _ => fingerprint.clone(),
            };
            div()
                .id("remote-fingerprint-chip")
                .debug_selector(|| "REMOTE_FINGERPRINT_CHIP".into())
                .flex_none()
                .flex()
                .items_center()
                .pl_2()
                .rounded_md()
                .border_1()
                .border_color(theme::border())
                .bg(theme::bg())
                .text_color(theme::muted())
                .text_size(theme::text_caption())
                .font_family(theme::SYSTEM_MONOSPACE_FONT)
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(fingerprint.clone()))
                })
                .child(short)
                .child(remote.fingerprint_copy.clone())
        });
        let action_row = div()
            .flex()
            .items_center()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(
                Button::new(
                    "remote-pair-device",
                    crate::i18n::text("remote.pair_device"),
                )
                .debug_selector("REMOTE_PAIR_DEVICE")
                .icon("qr-code.svg")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Sm)
                .radius(6.)
                .disabled(!can_pair)
                .on_press(move |window, cx| {
                    root.update(cx, |root, cx| root.remote_open_pair_device(window, cx))
                }),
            )
            .child(
                Button::new("add-computer", crate::i18n::text("client.add_computer"))
                    .debug_selector("REMOTE_ADD_COMPUTER")
                    .icon("plus.svg")
                    .variant(PAIRING_CTA)
                    .size(ButtonSize::Sm)
                    .radius(6.)
                    .on_press(move |window, cx| {
                        let _ = add_root.update(cx, |root, cx| {
                            root.remote_client.settings_add_computer(window, cx)
                        });
                    }),
            );
        let actions = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(rems(5. / 16.))
            .ml_auto()
            .flex_none()
            .max_w_full()
            .child(action_row)
            .when(show_all_off_hint, |el| {
                el.child(
                    div()
                        .debug_selector(|| "REMOTE_PAIR_GUIDANCE".into())
                        .max_w_full()
                        .text_right()
                        .text_size(theme::text_meta())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::muted())
                        .child(crate::i18n::text("remote.pair_requires_route")),
                )
            });
        let title_line: AnyElement = if width < 560. {
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::text_body())
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{host} · {summary}"))
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .text_size(theme::text_body())
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().min_w_0().flex_shrink(1.).truncate().child(host))
                .child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .child(format!(" · {summary}")),
                )
                .into_any_element()
        };
        let left_min_width: f32 = if fingerprint_chip.is_some() {
            320.
        } else {
            200.
        };
        let left_min_width = left_min_width.min((width - 24.).max(160.));
        let header = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .border_b_1()
            .border_color(theme::border())
            .px_3()
            .py(rems(if show_all_off_hint { 8. } else { 10. } / 16.))
            .child(
                div()
                    .flex_1()
                    .min_w(rems(left_min_width / 16.))
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(if matches!(status.state, RemoteState::Connecting { .. }) {
                        runner_app::ui::button::spinner(
                            "remote-connecting-spinner",
                            16.,
                            theme::muted(),
                        )
                        .into_any_element()
                    } else {
                        div()
                            .size(rems(20. / 16.))
                            .flex_none()
                            .rounded_full()
                            .bg(theme::with_alpha(color, 0.15))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(rems(8. / 16.)).rounded_full().bg(color))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_shrink(1.)
                            .flex()
                            .flex_col()
                            .child(title_line)
                            .child(
                                div()
                                    .id("remote-summary")
                                    .min_w_0()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::muted())
                                    .truncate()
                                    .tooltip(move |_, cx| {
                                        runner_app::ui::tooltip::tooltip_view(detail.clone(), cx)
                                    })
                                    .child(subtitle),
                            ),
                    )
                    .children(fingerprint_chip),
            )
            .child(actions);
        let tray = (!layout.offline.is_empty()).then(|| self.offline_tray(&layout, peers, cx));
        let mut card = account::card()
            .debug_selector(|| "REMOTE_STATUS_CARD".into())
            .child(header)
            .child(self.graph(layout, peers, status, can_pair, cx))
            .children(tray);
        if remote.busy && remote.opening {
            card = card.child(self.cancel_enrollment_start(cx));
        }
        if let Some(error) = remote.error.as_ref().or(status.last_error.as_ref()) {
            card = card.child(
                div()
                    .px_3()
                    .py_2()
                    .text_color(theme::danger())
                    .child(error.clone()),
            );
        }
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(route: RouteKind, access: Access, state: LinkState) -> PeerLink {
        PeerLink {
            route,
            access,
            state,
            outgoing_rtt: (state != LinkState::TurnedOff).then_some(12),
            warning: None,
            outgoing: (state != LinkState::TurnedOff).then_some(route),
            turned_off: state == LinkState::TurnedOff,
            incoming_allowed: matches!(access, Access::Both | Access::Incoming),
        }
    }

    #[test]
    fn turned_off_node_draws_no_edge_or_rtt_pill_and_is_not_counted_as_active() {
        let active = link(RouteKind::Lan, Access::Both, LinkState::Active);
        let turned_off = link(RouteKind::Lan, Access::Both, LinkState::TurnedOff);
        assert!(!turned_off.connected());
        let layout = compute_topology_layout(&[active, turned_off], 760.);
        assert_eq!(layout.nodes.len(), 2);
        assert_eq!(layout.edges.len(), 1);
        assert!(layout.nodes.iter().any(|n| n.pill.is_none()));

        // A turned-off peer with an active incoming connection retains its incoming edge & count
        // without drawing an outgoing RTT pill.
        let turned_off_with_incoming = PeerLink {
            route: RouteKind::Lan,
            access: Access::Incoming,
            state: LinkState::Active,
            outgoing_rtt: None,
            warning: None,
            outgoing: None,
            turned_off: true,
            incoming_allowed: true,
        };
        assert!(turned_off_with_incoming.connected());
        assert_eq!(turned_off_with_incoming.graph_rtt(), None);
        let incoming_layout = compute_topology_layout(&[turned_off_with_incoming], 760.);
        assert_eq!(incoming_layout.edges.len(), 1);
        assert!(incoming_layout.nodes[0].pill.is_none());
        assert!(breakdown(&[turned_off_with_incoming]).contains("1 "));
    }

    #[test]
    fn empty_layout_has_only_directional_pair_and_add_slots() {
        for width in [560., 640., 719., 720., 760., 792.] {
            let empty = compute_topology_layout(&[], width);
            assert_eq!(empty.mode, Mode::Empty);
            assert!(empty.nodes.is_empty() && empty.centered.is_none() && empty.offline.is_empty());
            assert_eq!(empty.height, 172.);
            assert_eq!((empty.host.y, empty.host.h), (46., 96.));
            let [pair, add] = empty.slots.unwrap();
            assert_eq!(pair.w, add.w);
            assert!((168. ..=224.).contains(&pair.w));
            assert_eq!((pair.y, pair.h), (61., 66.));
            assert_eq!((add.y, add.h), (61., 66.));
            assert_eq!(empty.edges.len(), 2);
            let incoming = empty.edges[0];
            let outgoing = empty.edges[1];
            assert_eq!(incoming.style, EdgeStyle::Pair);
            assert_eq!(incoming.direction, Some(Access::Incoming));
            assert_eq!(incoming.from, (empty.host.x, 94.));
            assert_eq!(incoming.to, (pair.right(), 94.));
            assert_eq!(outgoing.style, EdgeStyle::Add);
            assert_eq!(outgoing.direction, Some(Access::Outgoing));
            assert_eq!(outgoing.from, (empty.host.right(), 94.));
            assert_eq!(outgoing.to, (add.x, 94.));
        }
        let narrow = compute_topology_layout(&[], 559.);
        assert_eq!(narrow.height, 32.);
        assert!(narrow.slots.is_none() && narrow.edges.is_empty());
    }

    #[test]
    fn offline_and_narrow_graphs_do_not_draw_live_edges() {
        let mut peer = link(RouteKind::Lan, Access::Incoming, LinkState::Offline);
        let offline = compute_topology_layout(&[peer; 7], 760.);
        assert_eq!(offline.mode, Mode::AllOffline);
        assert_eq!(offline.offline.len(), 7);
        assert!(offline.slots.is_none());
        assert!(offline.edges.is_empty() && offline.height < 70.);
        peer.state = LinkState::Active;
        let small = compute_topology_layout(&[peer], 559.);
        assert_eq!(small.height, 32.);
        assert!(small.nodes.is_empty() && small.edges.is_empty());
    }

    #[test]
    fn both_wings_cap_and_promote_degraded_reconnecting_and_revoked_above_unpaired() {
        let links: Vec<_> = [
            (Access::Incoming, RouteKind::Lan),
            (Access::Outgoing, RouteKind::Relay),
        ]
        .into_iter()
        .flat_map(|(access, route)| {
            [
                LinkState::Unpaired,
                LinkState::Online,
                LinkState::Active,
                LinkState::Active,
                LinkState::Degraded,
                LinkState::Reconnecting,
                LinkState::Revoked,
                LinkState::Offline,
            ]
            .map(|state| link(route, access, state))
        })
        .collect();
        let layout = compute_topology_layout(&links, 760.);
        assert_eq!(layout.mode, Mode::Links);
        assert_eq!(layout.centered, None);
        assert_eq!(layout.nodes.len(), 8);
        assert_eq!(layout.offline, vec![7, 15]);
        for wing in layout.nodes.as_chunks::<4>().0 {
            assert_eq!(wing[3].more, 4);
            assert_eq!(links[wing[3].peer].state, LinkState::Active);
            assert!(wing[..3].iter().all(|n| links[n.peer].attention()));
        }
        assert_eq!(layout.edges.len(), 6);
        for edges in layout.edges.as_chunks::<3>().0 {
            assert_eq!(edges[0].style, EdgeStyle::Link(LinkState::Degraded));
            assert_eq!(edges[1].style, EdgeStyle::Link(LinkState::Reconnecting));
            assert_eq!(edges[2].style, EdgeStyle::Link(LinkState::Revoked));
        }
    }

    #[test]
    fn layout_across_widths_wing_sizes_and_every_route_keeps_geometry_and_edges_clean() {
        for width in 560..=792 {
            let width = width as f32;
            let expected_host_w = if width < 720. { 126. } else { 146. };
            let expected_centered_peer_w = (width * 0.25).clamp(140., 200.);
            let expected_gap = width * 0.24;
            for route in RouteKind::ALL {
                let mut left = link(route, Access::Incoming, LinkState::Active);
                left.outgoing_rtt = None;
                left.outgoing = None;
                let right = link(route, Access::Both, LinkState::Active);
                for a in 0..=6 {
                    for b in 0..=6 {
                        let mut links = vec![left; a];
                        links.extend(vec![right; b]);
                        let layout = compute_topology_layout(&links, width);
                        let headings = layout.headings();
                        let mut boxes = vec![layout.host];
                        boxes.extend(headings.iter().map(|h| h.rect));
                        boxes.extend(layout.slots.into_iter().flatten());
                        for node in &layout.nodes {
                            boxes.push(node.rect);
                            boxes.extend(node.pill);
                        }
                        for (i, rect) in boxes.iter().enumerate() {
                            assert!(
                                rect.x >= 0.
                                    && rect.right() <= width
                                    && rect.y >= 0.
                                    && rect.y + rect.h <= layout.height,
                                "width={width} route={route:?} ({a},{b}): {rect:?} leaves map"
                            );
                            for other in &boxes[..i] {
                                assert!(
                                    rect.x >= other.right()
                                        || other.x >= rect.right()
                                        || rect.y >= other.y + other.h
                                        || other.y >= rect.y + rect.h,
                                    "width={width} route={route:?} ({a},{b}): {rect:?} overlaps {other:?}"
                                );
                            }
                        }

                        if a == 0 && b == 0 {
                            assert_eq!(layout.mode, Mode::Empty);
                            assert_eq!(headings.len(), 3);
                            continue;
                        }
                        assert_eq!(layout.mode, Mode::Links);
                        assert_eq!((layout.host.w, layout.host.h), (expected_host_w, 96.));
                        let visible_nodes: Vec<_> =
                            layout.nodes.iter().filter(|n| n.more == 0).collect();
                        assert_eq!(layout.edges.len(), visible_nodes.len());

                        if a > 0 && b > 0 {
                            assert_eq!(layout.centered, None);
                            assert!((layout.host.x + layout.host.w / 2. - width / 2.).abs() < 0.01);
                            assert_eq!(headings.len(), 3);
                            assert_eq!(
                                headings
                                    .iter()
                                    .map(|h| (h.label, h.align))
                                    .collect::<Vec<_>>(),
                                vec![
                                    ("remote.incoming_direct", HeadingAlign::Left),
                                    ("remote.host_heading", HeadingAlign::Center),
                                    ("remote.outgoing_direct", HeadingAlign::Right),
                                ]
                            );
                            let left_count = a.min(4);
                            for node in &layout.nodes[..left_count] {
                                assert!(node.rect.right() < layout.host.x);
                            }
                            for node in &layout.nodes[left_count..] {
                                assert!(node.rect.x > layout.host.right());
                            }
                            for (edge, node) in layout.edges.iter().zip(visible_nodes) {
                                let is_left = node.rect.right() < layout.host.x;
                                let expected_from_x = if is_left {
                                    layout.host.x
                                } else {
                                    layout.host.right()
                                };
                                let expected_to_x = if is_left {
                                    node.rect.right()
                                } else {
                                    node.rect.x
                                };
                                assert!((edge.from.0 - expected_from_x).abs() < 0.01);
                                assert!(
                                    edge.from.1 >= layout.host.y
                                        && edge.from.1 <= layout.host.y + layout.host.h
                                );
                                assert!((edge.to.0 - expected_to_x).abs() < 0.01);
                                assert!(
                                    (edge.to.1 - (node.rect.y + node.rect.h / 2.)).abs() < 0.01
                                );
                            }
                        } else {
                            let expected_side = if a > 0 {
                                Side::Incoming
                            } else {
                                Side::Outgoing
                            };
                            let expected_peer_heading = if a > 0 {
                                "remote.incoming_direct"
                            } else {
                                "remote.outgoing_direct"
                            };
                            assert_eq!(layout.centered, Some(expected_side));
                            assert_eq!(headings.len(), 2);
                            assert_eq!(headings[0].label, "remote.host_heading");
                            assert_eq!(headings[0].align, HeadingAlign::Left);
                            assert!((headings[0].rect.x - layout.host.x).abs() < 0.01);
                            assert_eq!(headings[1].label, expected_peer_heading);
                            assert_eq!(headings[1].align, HeadingAlign::Left);
                            assert!((headings[1].rect.x - layout.nodes[0].rect.x).abs() < 0.01);
                            for node in &layout.nodes {
                                assert!((node.rect.w - expected_centered_peer_w).abs() < 0.01);
                                assert_eq!(node.rect.h, 44.);
                                assert!(
                                    (node.rect.x - layout.host.right() - expected_gap).abs() < 0.01
                                );
                                assert!(
                                    (layout.host.x - (width - node.rect.right())).abs() < 0.01,
                                    "width={width} route={route:?} ({a},{b}): off-center"
                                );
                            }
                            for (edge, node) in layout.edges.iter().zip(visible_nodes) {
                                assert!((edge.from.0 - layout.host.right()).abs() < 0.01);
                                assert!(
                                    edge.from.1 >= layout.host.y
                                        && edge.from.1 <= layout.host.y + layout.host.h
                                );
                                assert!((edge.to.0 - node.rect.x).abs() < 0.01);
                                assert!(
                                    (edge.to.1 - (node.rect.y + node.rect.h / 2.)).abs() < 0.01
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sides_depend_only_on_access_and_survive_route_and_state_changes() {
        let incoming_anchor = link(RouteKind::Lan, Access::Incoming, LinkState::Active);
        let outgoing_anchor = link(RouteKind::Lan, Access::Outgoing, LinkState::Active);

        for route in RouteKind::ALL {
            for state in [
                LinkState::Active,
                LinkState::Degraded,
                LinkState::Online,
                LinkState::Unpaired,
                LinkState::Reconnecting,
                LinkState::Revoked,
                LinkState::TurnedOff,
            ] {
                for access in [
                    Access::Incoming,
                    Access::Outgoing,
                    Access::Both,
                    Access::Unpaired,
                ] {
                    let peer = link(route, access, state);
                    let alone = compute_topology_layout(&[peer], 760.);
                    assert_eq!(alone.mode, Mode::Links);
                    let expected_side = if access == Access::Incoming {
                        Side::Incoming
                    } else {
                        Side::Outgoing
                    };
                    assert_eq!(
                        alone.centered,
                        Some(expected_side),
                        "route={route:?} state={state:?} access={access:?}"
                    );

                    // With an anchor on the opposite side, the peer lands in its access column.
                    let anchor = if access == Access::Incoming {
                        outgoing_anchor
                    } else {
                        incoming_anchor
                    };
                    let both = compute_topology_layout(&[peer, anchor], 760.);
                    assert_eq!(both.centered, None);
                    let peer_node = both.nodes.iter().find(|n| n.peer == 0).unwrap();
                    if access == Access::Incoming {
                        assert!(
                            peer_node.rect.right() < both.host.x,
                            "incoming peer must stay left for route={route:?} state={state:?}"
                        );
                    } else {
                        assert!(
                            peer_node.rect.x > both.host.right(),
                            "non-incoming peer must stay right for route={route:?} state={state:?} access={access:?}"
                        );
                    }
                }
            }
        }

        // A computer keeps the exact same side and card geometry when its route changes or closes.
        let mut peer_states = [
            link(RouteKind::Lan, Access::Both, LinkState::Active),
            link(RouteKind::Tailscale, Access::Both, LinkState::Active),
            link(RouteKind::Relay, Access::Both, LinkState::Active),
            link(RouteKind::Relay, Access::Both, LinkState::Online),
            link(RouteKind::Lan, Access::Both, LinkState::Online),
        ];
        peer_states[3].outgoing = None;
        peer_states[3].outgoing_rtt = None;
        peer_states[4].outgoing = None;
        peer_states[4].outgoing_rtt = None;

        let baseline_alone = compute_topology_layout(&[peer_states[0]], 760.);
        let baseline_both = compute_topology_layout(&[incoming_anchor, peer_states[0]], 760.);
        for state in &peer_states[1..] {
            let alone = compute_topology_layout(&[*state], 760.);
            assert_eq!(alone.centered, baseline_alone.centered);
            assert_eq!(alone.host.x, baseline_alone.host.x);
            assert_eq!(alone.nodes[0].rect.x, baseline_alone.nodes[0].rect.x);
            assert_eq!(alone.nodes[0].rect.y, baseline_alone.nodes[0].rect.y);

            let both = compute_topology_layout(&[incoming_anchor, *state], 760.);
            assert_eq!(both.centered, None);
            assert_eq!(both.nodes[1].rect.x, baseline_both.nodes[1].rect.x);
            assert_eq!(both.nodes[1].rect.y, baseline_both.nodes[1].rect.y);
        }
    }

    #[test]
    fn link_colors_follow_connection_state_in_every_theme() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for variant in theme::ThemeVariant::ALL {
            theme::set_active_variant(variant);
            assert_eq!(tone(LinkState::Active), theme::accent());
            assert_eq!(tone(LinkState::Degraded), theme::warning());
            assert_eq!(tone(LinkState::Reconnecting), theme::warning());
            assert_eq!(tone(LinkState::Revoked), theme::danger());
            for state in [
                LinkState::Online,
                LinkState::Unpaired,
                LinkState::TurnedOff,
                LinkState::Offline,
            ] {
                assert_eq!(tone(state), theme::faint());
            }
        }
    }

    #[test]
    fn relay_and_idle_connections_use_line_pill_and_card_labels() {
        let relay_out = link(RouteKind::Relay, Access::Outgoing, LinkState::Active);
        let layout = compute_topology_layout(&[relay_out], 760.);
        assert_eq!(layout.mode, Mode::Links);
        assert_eq!(layout.centered, Some(Side::Outgoing));
        assert_eq!(layout.edges.len(), 1);
        assert_eq!(layout.edges[0].from.0, layout.host.right());
        assert_eq!(layout.edges[0].to.0, layout.nodes[0].rect.x);
        assert_eq!(layout.edges[0].style, EdgeStyle::Link(LinkState::Active));
        assert_eq!(layout.edges[0].direction, Some(Access::Outgoing));
        assert!(
            layout.nodes[0].pill.is_some(),
            "connected outbound relay draws its latency pill"
        );
        assert_eq!(route_icon_path(RouteKind::Relay), "cloud.svg");
        assert_eq!(peer_label(relay_out), short_route_text(RouteKind::Relay));

        // Incoming relay has no outgoing latency pill, keeps Relay label, and points at this computer.
        let mut relay_in = link(RouteKind::Relay, Access::Incoming, LinkState::Active);
        relay_in.outgoing = None;
        relay_in.outgoing_rtt = None;
        let in_layout = compute_topology_layout(&[relay_in], 760.);
        assert_eq!(in_layout.centered, Some(Side::Incoming));
        assert_eq!(in_layout.edges.len(), 1);
        assert_eq!(in_layout.edges[0].direction, Some(Access::Incoming));
        assert!(in_layout.nodes[0].pill.is_none());
        assert_eq!(peer_label(relay_in), short_route_text(RouteKind::Relay));

        // Online but not connected gets a dotted faint line, no pill, and names no route.
        for route in RouteKind::ALL {
            let mut idle = link(route, Access::Both, LinkState::Online);
            idle.outgoing = None;
            idle.outgoing_rtt = None;
            let idle_layout = compute_topology_layout(&[idle], 760.);
            assert_eq!(idle_layout.centered, Some(Side::Outgoing));
            assert_eq!(idle_layout.edges.len(), 1);
            assert_eq!(
                idle_layout.edges[0].style,
                EdgeStyle::Link(LinkState::Online)
            );
            assert!(idle_layout.nodes[0].pill.is_none());
            assert_eq!(peer_label(idle), crate::i18n::text("client.online"));
        }
    }

    #[test]
    fn pairing_eligibility_and_all_incoming_routes_off_are_derived_separately() {
        let now = chrono::Utc::now();
        let lan_listening = LanListenerStatus::Listening {
            interface: "en0".into(),
            ipv4: "192.168.1.42".into(),
            port: 41920,
        };
        let ts_listening = TailscaleListenerStatus::Listening {
            interface: "utun4".into(),
            magic_dns: Some("mac.tail1a2b.ts.net".into()),
            ipv4: "100.88.14.2".into(),
            port: 41920,
        };

        // Direct routes off + relay signed out or paused -> ineligible and all-off hint shown.
        for state in [
            RemoteState::Off,
            RemoteState::Paused,
            RemoteState::Stopped {
                reason: StopReason::Removed,
            },
            RemoteState::Enrolling {
                user_code: "ABCD-EFGH".into(),
                verification_uri: "https://runner.example/add".into(),
                verification_uri_complete: "https://runner.example/add?code=ABCD-EFGH".into(),
                expires_at: now + chrono::Duration::minutes(5),
            },
            RemoteState::Confirming {
                account: Default::default(),
                expires_at: now + chrono::Duration::minutes(5),
            },
        ] {
            let status = RemoteStatus {
                state,
                ..Default::default()
            };
            assert!(!pairing_eligible(&status), "{status:?}");
            assert!(all_incoming_routes_off(&status), "{status:?}");
        }

        // Signed-in, unpaused relay states qualify for pairing and clear the all-off hint.
        for state in [
            RemoteState::Connecting { attempt: 0 },
            RemoteState::Connected { since: now },
            RemoteState::Reconnecting {
                attempt: 1,
                next_retry_at: now + chrono::Duration::seconds(10),
            },
        ] {
            let status = RemoteStatus {
                state,
                ..Default::default()
            };
            assert!(pairing_eligible(&status), "{status:?}");
            assert!(!all_incoming_routes_off(&status), "{status:?}");
        }

        // Listening direct routes qualify even when signed out or relay paused.
        for state in [RemoteState::Off, RemoteState::Paused] {
            for (lan, tailscale) in [
                (lan_listening.clone(), TailscaleListenerStatus::Off),
                (LanListenerStatus::Off, ts_listening.clone()),
            ] {
                let status = RemoteStatus {
                    state: state.clone(),
                    lan,
                    tailscale,
                    ..Default::default()
                };
                assert!(pairing_eligible(&status), "{status:?}");
                assert!(!all_incoming_routes_off(&status), "{status:?}");
            }
        }

        // Enabled direct listeners that are waiting, unavailable or blocked stay ineligible
        // without triggering the all-off hint.
        for lan in [
            LanListenerStatus::NoNetwork,
            LanListenerStatus::PortConflict {
                port: 42345,
                error: "address in use".into(),
            },
            LanListenerStatus::Error {
                message: "bind failed".into(),
            },
        ] {
            let status = RemoteStatus {
                state: RemoteState::Off,
                lan,
                tailscale: TailscaleListenerStatus::Off,
                ..Default::default()
            };
            assert!(!pairing_eligible(&status), "{status:?}");
            assert!(!all_incoming_routes_off(&status), "{status:?}");
        }
        for tailscale in [
            TailscaleListenerStatus::NotInstalled,
            TailscaleListenerStatus::Disconnected,
            TailscaleListenerStatus::PortConflict {
                port: 42345,
                error: "address in use".into(),
            },
            TailscaleListenerStatus::Error {
                message: "bind failed".into(),
            },
        ] {
            let status = RemoteStatus {
                state: RemoteState::Paused,
                lan: LanListenerStatus::Off,
                tailscale,
                ..Default::default()
            };
            assert!(!pairing_eligible(&status), "{status:?}");
            assert!(!all_incoming_routes_off(&status), "{status:?}");
        }
    }
}
