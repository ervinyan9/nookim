use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use mod_peer_link::{PeerLinkState, TransferStatus, generate_ssh_proxy_snippet};

use crate::window::NookimWindow;

impl NookimWindow {
    pub(crate) fn render_peer_link_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let state = self.runtime.peer_link.state();
        let peers = self.runtime.peer_link.trusted_peers();
        let diag = self.runtime.peer_link.diagnose();
        let transfers = self.runtime.peer_link.pending_transfers();

        let (state_text, node_id_opt, is_running) = match &state {
            PeerLinkState::Stopped => ("互联引擎未启动（按需开启，不常驻抢路由）".into(), None, false),
            PeerLinkState::Running { node_id, relay_url } => {
                let label = match relay_url {
                    Some(url) => format!("运行中 · 自定义中继 {url}"),
                    None => "运行中 · 局域网直连 + 默认加密中继".into(),
                };
                (label, Some(node_id.clone()), true)
            }
            PeerLinkState::Error(err) => (format!("引擎错误：{err}"), None, false),
        };

        let header_card = div()
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_primary)
                            .child(state_text),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(t.text_muted)
                            .child(match &node_id_opt {
                                Some(id) => format!("本机 NodeId：{}…", id.chars().take(20).collect::<String>()),
                                None => format!("网络：{}", diag.active_link_hint),
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(node_id_opt, |row, id| {
                        row.child(
                            div()
                                .id("pl-copy-node")
                                .px(px(8.0))
                                .py(px(3.5))
                                .rounded(px(5.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .text_size(px(11.0))
                                .text_color(t.text_primary)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.runtime.clipboard.mark_self_copied(&id);
                                    let _ = this.runtime.platform.copy_text(&id);
                                    this.status_hint = Some("已复制本机 NodeId".into());
                                    cx.notify();
                                }))
                                .child("复制 ID"),
                        )
                    })
                    .child(
                        div()
                            .id("pl-pair-code")
                            .px(px(8.0))
                            .py(px(3.5))
                            .rounded(px(5.0))
                            .bg(t.keycap_bg)
                            .border_1()
                            .border_color(t.keycap_border)
                            .text_size(px(11.0))
                            .text_color(t.text_primary)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let code = this.runtime.peer_link.new_pairing_code();
                                this.status_hint = Some(format!("6 位配对码：{}（5 分钟内有效）", code.code));
                                cx.notify();
                            }))
                            .child("配对码"),
                    )
                    .child(
                        div()
                            .id("pl-toggle")
                            .px(px(9.0))
                            .py(px(3.5))
                            .rounded(px(5.0))
                            .bg(t.selected_bg)
                            .border_1()
                            .border_color(t.selected_border)
                            .text_size(px(11.0))
                            .text_color(t.text_primary)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if is_running {
                                    this.runtime.peer_link.stop_daemon();
                                    this.status_hint = Some("已停止统一互联引擎".into());
                                } else {
                                    match this.runtime.peer_link.start_daemon() {
                                        Ok(_) => {
                                            this.status_hint = Some("统一互联引擎已启动".into());
                                        }
                                        Err(e) => this.status_hint = Some(e),
                                    }
                                }
                                cx.notify();
                            }))
                            .child(if is_running { "停止" } else { "启动" }),
                    ),
            );

        let diag_card = div()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(if diag.tun_detected {
                t.accent_metallic
            } else {
                t.hairline
            })
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .text_color(t.text_primary)
                    .child(
                        svg()
                            .path(if diag.tun_detected {
                                "icons/alert-triangle.svg"
                            } else {
                                "icons/globe.svg"
                            })
                            .size(px(13.0))
                            .text_color(if diag.tun_detected {
                                t.accent_metallic
                            } else {
                                t.text_muted
                            }),
                    )
                    .child(format!(
                        "{} · {}",
                        diag.active_link_hint, diag.system_proxy_summary
                    )),
            )
            .children(diag.advice.iter().map(|line| {
                div()
                    .text_size(px(10.5))
                    .text_color(t.text_muted)
                    .child(line.clone())
            }));

        let peers_card = div()
            .flex_1()
            .min_h(px(0.0))
            .rounded(px(8.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.text_muted)
                    .child(format!("已信任设备（{} 台）", peers.len())),
            )
            .when(peers.is_empty(), |col| {
                col.child(
                    div()
                        .py(px(18.0))
                        .text_xs()
                        .text_color(t.text_muted)
                        .child("暂无已信任设备 · 首次互传通过 6 位配对码加入信任簿"),
                )
            })
            .children(peers.into_iter().enumerate().map(|(idx, peer)| {
                let alias_send = peer.alias.clone();
                let alias_ssh = peer.alias.clone();
                let node_short: SharedString = peer.node_id.chars().take(16).collect::<String>().into();
                let snippet = generate_ssh_proxy_snippet(&peer.alias, None, &peer.alias, 22);
                div()
                    .id(("pl-peer", idx))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(t.window_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.text_primary)
                                    .child(peer.alias),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(t.text_muted)
                                    .child(format!("{node_short}… · 允许隧道端口 {:?}", peer.allowed_ports)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id(("pl-send-clip", idx))
                                    .px(px(7.0))
                                    .py(px(2.5))
                                    .rounded(px(5.0))
                                    .bg(t.selected_bg)
                                    .border_1()
                                    .border_color(t.selected_border)
                                    .text_size(px(10.5))
                                    .text_color(t.text_primary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Ok(Some(text)) =
                                            this.runtime.platform.read_clipboard_text()
                                            && !text.is_empty()
                                        {
                                            match this
                                                .runtime
                                                .peer_link
                                                .send_text(&alias_send, &text, false)
                                            {
                                                Ok(_) => {
                                                    this.status_hint =
                                                        Some("已提交发送剪贴板文本".into());
                                                }
                                                Err(e) => this.status_hint = Some(e),
                                            }
                                        } else {
                                            this.status_hint = Some("剪贴板暂无文本可发送".into());
                                        }
                                        cx.notify();
                                    }))
                                    .child("发剪贴板"),
                            )
                            .child(
                                div()
                                    .id(("pl-copy-ssh", idx))
                                    .px(px(7.0))
                                    .py(px(2.5))
                                    .rounded(px(5.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .text_size(px(10.5))
                                    .text_color(t.text_primary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.runtime.clipboard.mark_self_copied(&snippet);
                                        let _ = this.runtime.platform.copy_text(&snippet);
                                        this.status_hint =
                                            Some(format!("已复制 {alias_ssh} 的 SSH ProxyCommand 配置"));
                                        cx.notify();
                                    }))
                                    .child("SSH 片段"),
                            ),
                    )
            }))
            .when(!transfers.is_empty(), |col| {
                col.child(
                    div()
                        .pt(px(4.0))
                        .border_t_1()
                        .border_color(t.hairline)
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .children(transfers.into_iter().take(3).map(|tr| {
                            let st = match tr.status {
                                TransferStatus::NeedsConfirm => "需确认中继",
                                TransferStatus::Completed => "已完成",
                                TransferStatus::Failed => "失败",
                            };
                            div()
                                .text_size(px(10.5))
                                .text_color(t.text_muted)
                                .child(format!("{} · {} ({} B)", tr.name, st, tr.size_bytes))
                        })),
                )
            });

        div()
            .id("pl-stage-scroll")
            .flex_1()
            .min_h(px(0.0))
            .p(px(12.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(header_card)
            .child(diag_card)
            .child(peers_card)
            .into_any_element()
    }
}
