//! 「正在安装」任务队列（插件中心顶部面板 + 市场卡片内联进度）。
//!
//! 队列只保存界面状态：下载、校验、解压与落位全部发生在
//! [`melody_core::spawn_marketplace_install_with_progress`] 的后台线程里，
//! 本模块是**纯渲染**，不发起任何 I/O，也不接触通道。
//!
//! 颜色一律来自 [`TokenPalette`]；源码守卫单测
//! （`renderer_has_no_hard_coded_colors`）同样覆盖本文件。

use gpui_kit::component::{h_flex, progress::Progress, v_flex, Icon, Sizable as _, Size};
use gpui_kit::*;
use melody_core::{InstallPhase, InstallProgress, MarketplaceEntry};

use crate::plugins::renderer::TokenPalette;

/// 队列里一条进行中的安装 / 更新任务。
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveInstallTask {
    /// 插件 id。
    pub plugin_id: String,
    /// 插件展示名（来自市场条目）。
    pub plugin_name: String,
    /// 市场条目声明的目标版本。
    pub version: String,
    /// 是否是一次更新（而不是全新安装）。
    pub is_update: bool,
    /// 最近一次进度快照；后台还没上报第一条事件时为 `None`。
    pub progress: Option<InstallProgress>,
}

impl ActiveInstallTask {
    /// 由市场条目创建一条待执行任务（进度未知，界面先显示「准备中…」）。
    pub fn new(entry: &MarketplaceEntry, is_update: bool) -> Self {
        Self {
            plugin_id: entry.id.clone(),
            plugin_name: entry.name.clone(),
            version: entry.version.clone(),
            is_update,
            progress: None,
        }
    }
}

/// 当前阶段的中文文案（下载阶段带已下载 / 总字节数）。
pub fn install_phase_label(progress: Option<&InstallProgress>) -> String {
    let Some(progress) = progress else {
        return "准备中…".to_string();
    };
    match progress.phase {
        InstallPhase::Downloading => match progress.total_bytes {
            Some(total) if total > 0 => format!(
                "下载中 {} / {}",
                format_bytes(progress.downloaded_bytes),
                format_bytes(total)
            ),
            _ => format!("下载中 {}", format_bytes(progress.downloaded_bytes)),
        },
        InstallPhase::Verifying => "校验 SHA-256…".to_string(),
        InstallPhase::Extracting => "解压安装中…".to_string(),
        InstallPhase::Activating => "正在启用…".to_string(),
    }
}

/// 人类可读字节数（1024 进制，保留一位小数；1 KB 以下直接显示字节）。
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.;
    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < KIB * KIB {
        format!("{:.1} KB", value / KIB)
    } else {
        format!("{:.1} MB", value / (KIB * KIB))
    }
}

/// 进度条：总字节已知 → 精确百分比；未知 / 非下载阶段 → 不确定态动画。
///
/// `element_id` 必须在同一帧内唯一（队列行与市场卡片各自带前缀）。
pub fn install_progress_bar(
    element_id: &str,
    progress: Option<&InstallProgress>,
    palette: &TokenPalette,
) -> AnyElement {
    let bar = Progress::new(SharedString::from(format!("install-bar-{element_id}")))
        .with_size(Size::Small)
        .color(palette.primary);
    match progress.and_then(|progress| progress.percent) {
        Some(percent) => bar.value(percent),
        None => bar.loading(true),
    }
    .into_any_element()
}

/// 市场卡片内复用的紧凑进度行：阶段文案 + 细进度条。
pub fn render_compact_install_progress(
    element_id: &str,
    progress: Option<&InstallProgress>,
    palette: &TokenPalette,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(install_phase_label(progress)),
        )
        .child(install_progress_bar(element_id, progress, palette))
        .into_any_element()
}

/// 「正在安装（N）」队列面板；没有进行中任务时返回 `None`。
pub fn render_install_queue(
    tasks: &[ActiveInstallTask],
    palette: &TokenPalette,
) -> Option<AnyElement> {
    if tasks.is_empty() {
        return None;
    }
    Some(
        v_flex()
            .w_full()
            .gap(px(6.))
            .p(px(12.))
            .rounded(px(10.))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(gpui_kit::assets::IconName::LoaderCircle)
                            .with_size(px(14.))
                            .text_color(palette.primary),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.foreground)
                            .child(format!("正在安装（{}）", tasks.len())),
                    ),
            )
            .children(
                tasks
                    .iter()
                    .map(|task| render_queue_row(task, palette))
                    .collect::<Vec<_>>(),
            )
            .into_any_element(),
    )
}

/// 队列里的一行：插件名 + 目标版本 + 阶段文案 + 进度条。
fn render_queue_row(task: &ActiveInstallTask, palette: &TokenPalette) -> AnyElement {
    let action = if task.is_update {
        format!("更新至 v{}", task.version)
    } else {
        format!("安装 v{}", task.version)
    };
    v_flex()
        .w_full()
        .gap(px(4.))
        .pt(px(4.))
        .border_t_1()
        .border_color(palette.border)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.foreground)
                                .child(task.plugin_name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(palette.primary)
                                .child(action),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(palette.muted)
                        .child(install_phase_label(task.progress.as_ref())),
                ),
        )
        .child(install_progress_bar(
            &format!("queue-{}", task.plugin_id),
            task.progress.as_ref(),
            palette,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use melody_core::plugin::MarketplaceEntry;
    use melody_core::{InstallPhase, InstallProgress};

    use super::{format_bytes, install_phase_label, ActiveInstallTask};

    #[test]
    fn phase_labels_cover_every_stage_and_byte_counts() {
        assert_eq!(install_phase_label(None), "准备中…");

        let downloading = InstallProgress::downloading(1_258_291, Some(3_565_158));
        assert_eq!(
            install_phase_label(Some(&downloading)),
            "下载中 1.2 MB / 3.4 MB"
        );

        let unknown_total = InstallProgress::downloading(2048, None);
        assert_eq!(install_phase_label(Some(&unknown_total)), "下载中 2.0 KB");

        for (phase, expected) in [
            (InstallPhase::Verifying, "校验 SHA-256…"),
            (InstallPhase::Extracting, "解压安装中…"),
            (InstallPhase::Activating, "正在启用…"),
        ] {
            assert_eq!(
                install_phase_label(Some(&InstallProgress::at_phase(phase))),
                expected
            );
        }
    }

    #[test]
    fn byte_formatting_stays_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes(32 * 1024 * 1024), "32.0 MB");
    }

    #[test]
    fn active_task_starts_without_progress_and_tracks_entry_identity() {
        let entry = MarketplaceEntry {
            id: "melody.notes".to_string(),
            name: "本地文档库".to_string(),
            version: "1.2.0".to_string(),
            ..MarketplaceEntry::default()
        };
        let task = ActiveInstallTask::new(&entry, true);
        assert_eq!(task.plugin_id, "melody.notes");
        assert_eq!(task.plugin_name, "本地文档库");
        assert_eq!(task.version, "1.2.0");
        assert!(task.is_update);
        assert_eq!(task.progress, None);
        assert_eq!(install_phase_label(task.progress.as_ref()), "准备中…");
    }
}
