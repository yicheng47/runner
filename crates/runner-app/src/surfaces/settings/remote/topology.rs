use super::*;
use crate::surfaces::remote_client::{
    model::Access, route_icon_path, short_route_text, LinkState, PeerLink, RemoteClient,
    SettingsPeer,
};
use gpui::{canvas, point, px, Bounds, Hsla, PathBuilder, Pixels, Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Balanced,
    RelayOnly,
    DirectOnly,
    AllOffline,
    Empty,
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
    route: RouteKind,
    state: LinkState,
    direction: Option<Access>,
}

struct TopologyLayout {
    mode: Mode,
    width: f32,
    height: f32,
    host: Rect,
    relay: Option<Rect>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    offline: Vec<usize>,
}

impl TopologyLayout {
    fn headings(&self) -> [Rect; 3] {
        let (left_width, middle) = if self.mode == Mode::RelayOnly {
            (self.host.w, self.relay.unwrap())
        } else {
            (156., self.host)
        };
        [
            Rect::centered(14. + left_width / 2., 19., left_width, 18.),
            Rect::centered(middle.x + middle.w / 2., 19., 110., 18.),
            Rect::centered(self.width - 92., 19., 156., 18.),
        ]
    }
}

fn compute_topology_layout(links: &[PeerLink], width: f32) -> TopologyLayout {
    let mut direct = Vec::new();
    let mut relay = Vec::new();
    let mut offline = Vec::new();
    for (i, link) in links.iter().enumerate() {
        if link.state == LinkState::Offline {
            offline.push(i);
        } else if link.route == RouteKind::Relay {
            relay.push(i);
        } else {
            direct.push(i);
        }
    }
    let mode = match (direct.is_empty(), relay.is_empty()) {
        (false, false) => Mode::Balanced,
        (true, false) => Mode::RelayOnly,
        (false, true) => Mode::DirectOnly,
        (true, true) if offline.is_empty() => Mode::Empty,
        _ => Mode::AllOffline,
    };
    let height = match mode {
        _ if width < 560. => 32.,
        Mode::Empty => 112.,
        Mode::AllOffline => 62.,
        _ => 248.,
    };
    let compact = width < 720.;
    let margin = if compact { 12. } else { 18. };
    let center = if height == 248. { 132. } else { height / 2. };
    let host_w = if compact { 126. } else { 146. };
    let host_h = if mode == Mode::AllOffline { 50. } else { 96. };
    let peer_w = (width * 0.2).clamp(116., 160.);
    let mut layout = TopologyLayout {
        mode,
        width,
        height,
        host: Rect::centered(width / 2., center, host_w, host_h),
        relay: None,
        nodes: Vec::new(),
        edges: Vec::new(),
        offline,
    };
    if width < 560. || matches!(mode, Mode::Empty | Mode::AllOffline) {
        return layout;
    }
    if mode == Mode::DirectOnly {
        (direct, relay) = direct
            .into_iter()
            .partition(|i| links[*i].access == Access::Incoming);
    } else {
        let relay_w = if compact { 36. } else { 78. };
        let host = &mut layout.host;
        host.x = if mode == Mode::RelayOnly {
            margin
        } else {
            margin + peer_w + width * 0.145
        };
        let badge_x = if mode == Mode::RelayOnly {
            width * 0.38
        } else {
            (host.right() + width - margin - peer_w) / 2.
        };
        let badge = Rect::centered(badge_x, center, relay_w, if compact { 36. } else { 64. });
        layout.relay = Some(badge);
        layout.edges.push(Edge {
            from: (host.right(), center),
            to: (badge.x, center),
            route: RouteKind::Relay,
            state: LinkState::Active,
            direction: None,
        });
    }
    for (left, mut wing) in [(true, direct), (false, relay)] {
        wing.sort_by_key(|&i| match links[i].state {
            LinkState::Active => 1,
            LinkState::Online => 2,
            LinkState::Unpaired => 3,
            _ => 0,
        });
        let hub = if left {
            layout.host
        } else {
            layout.relay.unwrap_or(layout.host)
        };
        let wide = mode == Mode::RelayOnly;
        let count = wing.len().min(4);
        let w = if wide {
            width - margin - hub.right() - width * 0.10
        } else {
            peer_w
        };
        let step = if count == 4 { 50. } else { 64. };
        for (slot, &peer) in wing.iter().take(count).enumerate() {
            let offset = slot as f32 - (count as f32 - 1.) / 2.;
            let y = center + offset * step;
            let rect = Rect::centered(
                if left {
                    margin + w / 2.
                } else {
                    width - margin - w / 2.
                },
                y,
                w,
                if wide { 36. } else { 44. },
            );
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
            let pill = (more == 0 && link.route != RouteKind::Relay && link.graph_rtt().is_some())
                .then(|| Rect::centered((from.0 + to.0) / 2., (from.1 + to.1) / 2., 62., 17.));
            if more == 0 {
                layout.edges.push(Edge {
                    from,
                    to,
                    route: link.route,
                    state: link.state,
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

fn tone(route: RouteKind, state: LinkState) -> Hsla {
    match state {
        LinkState::Revoked => theme::danger(),
        LinkState::Reconnecting | LinkState::Degraded => theme::warning(),
        LinkState::Online | LinkState::Unpaired | LinkState::Offline => theme::faint(),
        LinkState::Active => match route {
            RouteKind::Lan => theme::accent(),
            RouteKind::Tailscale => theme::info(),
            RouteKind::Relay => theme::muted(),
        },
    }
}

fn paint_graph(bounds: Bounds<Pixels>, layout: &TopologyLayout, window: &mut Window) {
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
        let color = tone(edge.route, edge.state);
        let mut path = PathBuilder::stroke(px(1.55 * scale));
        path = match edge.state {
            LinkState::Reconnecting => path.dash_array(&[px(6. * scale), px(4. * scale)]),
            LinkState::Revoked | LinkState::Unpaired | LinkState::Online => {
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

fn peer_node(
    root: &NativeRoot,
    peer: &SettingsPeer,
    wide: bool,
    cx: &Context<NativeRoot>,
) -> AnyElement {
    let link = peer.link;
    let color = tone(link.route, link.state);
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
    let label = match link.state {
        LinkState::Revoked => crate::i18n::text("remote.revoked").into(),
        LinkState::Reconnecting => crate::i18n::text("remote.reconnecting").into(),
        LinkState::Online | LinkState::Unpaired => crate::i18n::text("client.online").into(),
        _ if link.route == RouteKind::Relay => link
            .graph_rtt()
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| crate::i18n::text("remote.link_connected").to_owned()),
        _ => short_route_text(link.route).to_owned(),
    };
    let name = div()
        .min_w_0()
        .when(wide, |el| el.flex_1())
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
        .when(wide, |el| el.flex_none())
        .flex()
        .items_center()
        .gap_1()
        .text_size(theme::text_caption())
        .text_color(color)
        .child(div().flex_none().size(rems(5. / 16.)).rounded_full().bg(
            if !link.attention() && link.route == RouteKind::Relay {
                theme::accent()
            } else {
                color
            },
        ))
        .child(div().min_w_0().truncate().child(label))
        .when(!pair, |el| el.child(direction))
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
            el.child(
                div()
                    .debug_selector(|| "REMOTE_TOPOLOGY_WARNING".into())
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .gap_0p5()
                    .px_1()
                    .text_color(theme::warning())
                    .bg(theme::surface_bg(theme::warning()))
                    .child(glyph("triangle-alert.svg", 10., theme::warning()))
                    .child(if route == RouteKind::Lan { "LAN" } else { "TS" }),
            )
        });
    root.remote_client
        .peer_surface(peer, "REMOTE_NODE", cx)
        .debug_selector(|| "REMOTE_TOPOLOGY_PEER".into())
        .size_full()
        .flex()
        .justify_center()
        .px_2()
        .gap_0p5()
        .map(|el| {
            if wide {
                el.items_center().justify_between().gap_2()
            } else {
                el.flex_col()
            }
        })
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
            theme::accent(),
        ),
        (
            "TS",
            matches!(status.tailscale, TailscaleListenerStatus::Listening { .. }),
            theme::info(),
        ),
        (
            short_route_text(RouteKind::Relay),
            matches!(status.state, RemoteState::Connected { .. }),
            theme::accent(),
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
                    .children(chips.map(|(label, on, tint)| {
                        let color = if on { tint } else { theme::faint() };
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
        (LinkState::Offline, "remote.count_offline"),
    ] {
        let count = links.iter().filter(|l| l.state == state).count();
        if count > 0 {
            parts.push(tr(key, &[("count", &count.to_string())]));
        }
    }
    parts.join(" · ")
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
                    move |bounds, _, window, _| paint_graph(bounds, &paint, window),
                )
                .absolute()
                .inset_0(),
            )
            .child(layout.host.place(host_card(
                status,
                &host_display_name(status),
                mode == Mode::AllOffline,
            )));
        if mode == Mode::Empty {
            for (left, label) in [(true, "remote.pair_slot"), (false, "remote.add_slot")] {
                let enabled = !left || can_pair;
                graph = graph.child(
                    Rect::centered(
                        if left {
                            layout.host.x / 2.
                        } else {
                            w - layout.host.x / 2.
                        },
                        56.,
                        (layout.host.x - 28.).min(188.),
                        54.,
                    )
                    .place(
                        div()
                            .id(label)
                            .debug_selector(move || {
                                if left {
                                    "REMOTE_TOPOLOGY_PAIR_SLOT".into()
                                } else {
                                    "REMOTE_TOPOLOGY_ADD_SLOT".into()
                                }
                            })
                            .border_1()
                            .border_dashed()
                            .border_color(theme::border_strong())
                            .rounded_lg()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(theme::text_ui())
                            .text_color(if enabled {
                                theme::accent()
                            } else {
                                theme::muted()
                            })
                            .child(crate::i18n::text(label))
                            .when(!enabled, |el| {
                                el.tooltip(|_, cx| {
                                    runner_app::ui::tooltip::tooltip_view(
                                        crate::i18n::text("remote.reachable_off_detail"),
                                        cx,
                                    )
                                })
                            })
                            .when(enabled, |el| {
                                el.cursor_pointer()
                                    .hover(|el| el.bg(theme::surface_selected()))
                                    .on_click(cx.listener(move |root, _, window, cx| {
                                        if left {
                                            root.remote_open_pair_device(window, cx);
                                        } else {
                                            root.remote_client.settings_add_computer(window, cx);
                                        }
                                    }))
                            }),
                    ),
                );
            }
        } else if mode != Mode::AllOffline {
            let labels = match mode {
                Mode::DirectOnly => [
                    "remote.incoming_direct",
                    "remote.host_heading",
                    "remote.outgoing_direct",
                ],
                Mode::RelayOnly => [
                    "remote.host_heading",
                    "remote.cloud_hop",
                    "remote.via_relay",
                ],
                _ => [
                    "remote.direct_heading",
                    "remote.host_heading",
                    "remote.via_relay",
                ],
            };
            for (i, (rect, label)) in layout.headings().into_iter().zip(labels).enumerate() {
                let color = if i == 0 && mode == Mode::Balanced {
                    theme::accent()
                } else {
                    theme::muted()
                };
                graph = graph.child(
                    rect.place(div())
                        .truncate()
                        .when(i == 1, |el| el.text_center())
                        .when(i == 2, |el| el.text_right())
                        .text_size(theme::text_micro())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(crate::i18n::text(label)),
                );
            }
        }
        if let Some(badge) = layout.relay {
            graph = graph.child(
                badge.place(
                    div()
                        .debug_selector(|| "REMOTE_TOPOLOGY_RELAY".into())
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::raised())
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .text_size(theme::text_meta())
                        .child(glyph("cloud.svg", 15., theme::text()))
                        .when(w >= 720., |el| {
                            el.child(short_route_text(RouteKind::Relay)).child(
                                div()
                                    .text_size(theme::text_micro())
                                    .text_color(theme::muted())
                                    .child(crate::i18n::text("remote.encrypted")),
                            )
                        }),
                ),
            );
        }
        for node in &layout.nodes {
            let peer = &peers[node.peer];
            if node.more > 0 {
                graph = graph.child(node.rect.place(overflow(peer, node.more, false)));
                continue;
            }
            graph = graph.child(node.rect.place(div()).child(peer_node(
                self,
                peer,
                mode == Mode::RelayOnly,
                cx,
            )));
            if let (Some(rect), Some(ms)) = (node.pill, peer.link.graph_rtt()) {
                let color = tone(peer.link.route, peer.link.state);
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
                                .child(glyph(route_icon_path(peer.link.route), 10., color))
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
        let summary = if attention == 1 {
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
        let subtitle = if links.is_empty() || width < 560. {
            reach.to_string()
        } else {
            breakdown(&links)
        };
        let fingerprint = account::fingerprint(status, trust);
        let remote = &self.settings_page.remote;
        remote.fingerprint_copy.update(cx, |button, cx| {
            button.set_value((!fingerprint.is_empty()).then(|| fingerprint.clone()), cx)
        });
        let can_pair = !remote.busy
            && (matches!(status.lan, LanListenerStatus::Listening { .. })
                || matches!(status.tailscale, TailscaleListenerStatus::Listening { .. })
                || (account::signed_in(status) && !matches!(status.state, RemoteState::Paused)));
        let root = cx.entity();
        let mut header = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .border_b_1()
            .border_color(theme::border())
            .px_3()
            .py(rems(10. / 16.))
            .child(if matches!(status.state, RemoteState::Connecting { .. }) {
                runner_app::ui::button::spinner("remote-connecting-spinner", 16., theme::muted())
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
                    .flex_1()
                    .min_w(rems(165. / 16.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::text_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{host} · {summary}")),
                    )
                    .child(
                        div()
                            .id("remote-summary")
                            .text_size(theme::text_meta())
                            .text_color(theme::muted())
                            .truncate()
                            .tooltip(move |_, cx| {
                                runner_app::ui::tooltip::tooltip_view(detail.clone(), cx)
                            })
                            .child(subtitle),
                    ),
            );
        if !fingerprint.is_empty() {
            let short = match (
                fingerprint.split_whitespace().next(),
                fingerprint.split_whitespace().next_back(),
            ) {
                (Some(first), Some(last)) if fingerprint.contains(' ') => {
                    format!("{first} … {last}")
                }
                _ => fingerprint.clone(),
            };
            header = header.child(
                div()
                    .id("remote-fingerprint-chip")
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
                    .child(remote.fingerprint_copy.clone()),
            );
        }
        header = header.child(
            Button::new(
                "remote-pair-device",
                crate::i18n::text("remote.pair_device"),
            )
            .debug_selector("REMOTE_PAIR_DEVICE")
            .icon("qr-code.svg")
            .variant(PAIRING_CTA)
            .size(ButtonSize::Sm)
            .radius(6.)
            .disabled(!can_pair)
            .on_press(move |window, cx| {
                root.update(cx, |root, cx| root.remote_open_pair_device(window, cx))
            }),
        );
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
            outgoing_rtt: Some(12),
            warning: None,
            outgoing: Some(route),
        }
    }

    #[test]
    fn empty_offline_and_narrow_graphs_do_not_draw_live_edges() {
        let mut peer = link(RouteKind::Lan, Access::Incoming, LinkState::Offline);
        let empty = compute_topology_layout(&[], 760.);
        assert_eq!(empty.mode, Mode::Empty);
        assert!(empty.nodes.is_empty() && empty.relay.is_none() && empty.height < 120.);
        let offline = compute_topology_layout(&[peer; 7], 760.);
        assert_eq!(offline.mode, Mode::AllOffline);
        assert_eq!(offline.offline.len(), 7);
        assert!(offline.edges.is_empty() && offline.height < 70.);
        peer.state = LinkState::Active;
        let small = compute_topology_layout(&[peer], 559.);
        assert_eq!(small.height, 32.);
        assert!(small.nodes.is_empty() && small.edges.is_empty() && small.relay.is_none());
    }

    #[test]
    fn direct_relay_and_balanced_graphs_use_only_host_and_relay_hops() {
        let incoming = link(RouteKind::Lan, Access::Incoming, LinkState::Active);
        let outgoing = link(RouteKind::Tailscale, Access::Outgoing, LinkState::Active);
        let both = link(RouteKind::Lan, Access::Both, LinkState::Active);
        let cloud = link(RouteKind::Relay, Access::Both, LinkState::Active);
        let direct = compute_topology_layout(&[incoming, outgoing, both], 760.);
        assert_eq!(direct.mode, Mode::DirectOnly);
        assert!(direct.relay.is_none());
        assert!(direct.nodes[0].rect.right() < direct.host.x);
        assert!(direct.nodes[1..]
            .iter()
            .all(|n| n.rect.x > direct.host.right()));
        assert_eq!(direct.edges.len(), 3);
        assert_eq!(direct.edges[2].direction, Some(Access::Both));
        let relay = compute_topology_layout(&[cloud], 760.);
        assert_eq!(relay.mode, Mode::RelayOnly);
        assert!(relay.host.x < 24.);
        assert!(relay.nodes[0].rect.w > 300.);
        assert_eq!(relay.edges.len(), 2);
        let mixed = compute_topology_layout(&[outgoing, cloud], 760.);
        assert_eq!(mixed.mode, Mode::Balanced);
        assert_eq!(mixed.edges.len(), 3);
        assert_eq!(mixed.edges[0].from.0, mixed.host.right());
        assert_eq!(mixed.edges[0].to.0, mixed.relay.unwrap().x);
        assert_eq!(mixed.edges[1].from.0, mixed.host.x);
        assert_eq!(mixed.edges[2].from.0, mixed.relay.unwrap().right());
        assert_eq!(mixed.edges[1].route, RouteKind::Tailscale);
    }

    #[test]
    fn both_wings_cap_and_promote_degraded_reconnecting_and_revoked_above_unpaired() {
        let links: Vec<_> = [RouteKind::Lan, RouteKind::Relay]
            .into_iter()
            .flat_map(|route| {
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
                .map(|state| link(route, Access::Outgoing, state))
            })
            .collect();
        let layout = compute_topology_layout(&links, 760.);
        assert_eq!(layout.nodes.len(), 8);
        assert_eq!(layout.offline, vec![7, 15]);
        for wing in layout.nodes.as_chunks::<4>().0 {
            assert_eq!(wing[3].more, 4);
            assert_eq!(links[wing[3].peer].state, LinkState::Active);
            assert!(wing[..3].iter().all(|n| links[n.peer].attention()));
        }
        assert_eq!(layout.edges.len(), 7);
        for edges in layout.edges[1..].as_chunks::<3>().0 {
            assert_eq!(edges[0].state, LinkState::Degraded);
            assert_eq!(edges[1].state, LinkState::Reconnecting);
            assert_eq!(edges[2].state, LinkState::Revoked);
        }
    }

    #[test]
    fn cards_badges_and_rtt_pills_stay_separate_across_breakpoints_and_wing_sizes() {
        let left = link(RouteKind::Lan, Access::Incoming, LinkState::Active);
        for width in 560..=792 {
            let width = width as f32;
            for right in [RouteKind::Relay, RouteKind::Tailscale] {
                for a in 0..=6 {
                    for b in 0..=6 {
                        let mut links = vec![left; a];
                        links.extend(vec![link(right, Access::Both, LinkState::Active); b]);
                        let layout = compute_topology_layout(&links, width);
                        let mut boxes = vec![layout.host];
                        if !layout.nodes.is_empty() {
                            boxes.extend(layout.headings());
                        }
                        if let Some(badge) = layout.relay {
                            assert_eq!(badge.w < 40., width < 720.);
                            boxes.push(badge);
                        }
                        for node in layout.nodes {
                            boxes.push(node.rect);
                            boxes.extend(node.pill);
                        }
                        for (i, rect) in boxes.iter().enumerate() {
                            assert!(
                                rect.x >= 0.
                                    && rect.right() <= width
                                    && rect.y >= 0.
                                    && rect.y + rect.h <= layout.height
                            );
                            for other in &boxes[..i] {
                                assert!(
                                    rect.x >= other.right()
                                        || other.x >= rect.right()
                                        || rect.y >= other.y + other.h
                                        || other.y >= rect.y + rect.h,
                                    "{width} {:?}: {rect:?} overlaps {other:?}",
                                    layout.mode
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
