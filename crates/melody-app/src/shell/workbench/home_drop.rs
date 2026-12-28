//! 首页文件拖拽覆盖层（Kettu `new-session.tsx:580` + `attachments/drop-overlay.tsx`）。
//!
//! 拖入文件时在首页铺一层提示；落下时把路径交给既有附件链路
//! （[`super::attachments::classify`] → `attached_files` / `attached_images`），与
//! 首页输入卡、贴底 Composer 的 `on_drop` 完全同一条路径，不另造一份附件逻辑。
//!
//! 动效：覆盖层淡入走 `motion::animated_fade_overlay`（只动 `opacity`，有限一轮）；
//! `reduce_motion` 时直接渲染静态覆盖层。

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::{v_flex, Icon, Sizable as _};
use gpui_kit::*;

use super::attachments;
use super::view::{probe, Palette, WorkbenchView};

impl WorkbenchView {
    /// 把拖入的原始路径分类并附加到当前消息（文件 / 图片 / 拒绝原因）。
    ///
    /// 返回实际附加的条目数（文件 + 图片）。`raw` 是平台给的绝对路径，规范化与
    /// 工作区相对路径换算复用 Composer 的同一份逻辑。
    pub(super) fn attach_dropped_paths(
        &mut self,
        raw: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> usize {
        let root = self.workspace_cwd();
        let dropped = attachments::classify(
            root.as_deref(),
            crate::plugins::drop_target::normalize_dropped_paths(raw),
        );
        let added = dropped.files.len() + dropped.images.len();
        self.attached_files.extend(dropped.files);
        self.attached_images.extend(dropped.images);
        if let Some(reason) = dropped.rejected.first() {
            if let Some(session_id) = self.active_session.clone() {
                self.chats
                    .entry(session_id)
                    .or_default()
                    .notice(reason.clone());
            }
        }
        self.home.set_drop_hover(false);
        cx.notify();
        added
    }

    /// 拖入文件时首页上的覆盖提示；没有悬停时返回 `None`。
    ///
    /// 覆盖层不带交互监听：命中之后事件继续冒泡到首页的 `on_drop`，只有一处落下
    /// 入口。`motion` 为 `true` 时淡入，`false` 时静态呈现。
    pub(super) fn render_home_drop_overlay(
        &self,
        motion: bool,
        palette: &Palette,
    ) -> Option<AnyElement> {
        if !self.home.drop_hover() {
            return None;
        }
        let Palette {
            primary,
            surface,
            muted,
            ..
        } = *palette;
        // 对齐 Kettu `drop-overlay.tsx`：外层 `bg-card p-4.5`（18px），
        // 内层 `rounded-[14px] border-[1.5px] border-dashed border-control-on bg-control-on/6`。
        let overlay = probe(
            div()
                .id("wb-home-drop")
                .absolute()
                .inset_0()
                .bg(surface.opacity(0.92))
                .p(px(18.)),
            "wb-home-drop",
        )
        .child(
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded(px(14.))
                .border_2()
                .border_dashed()
                .border_color(primary)
                .bg(primary.alpha(0.06))
                .child(
                    Icon::new(IconName::Download)
                        .with_size(px(20.))
                        .text_color(primary),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(primary)
                        .child("松开以附加文件"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(muted)
                        .child("图片与文件会随本条消息一起发送"),
                ),
        );
        Some(if motion {
            crate::motion::animated_fade_overlay(
                crate::motion::transition_id("wb-home-drop", "", self.home.generation()),
                true,
                overlay,
            )
        } else {
            overlay.into_any_element()
        })
    }
}
