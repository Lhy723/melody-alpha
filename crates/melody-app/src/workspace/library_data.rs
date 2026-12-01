//! 资料空间的演示数据与筛选逻辑。
//!
//! Wave 2 只验证“胶囊 Tabs + 搜索 + 列表/网格双视图”的交互，因此这里是一组
//! 覆盖文档、幻灯片、电子表格、图像、站点与压缩包的静态示例条目。全部筛选
//! 逻辑都是纯函数，方便单元测试，也让后续接入真实数据源时只替换数据层。

use gpui_kit::assets::IconName;

/// 条目的类型，决定图标与所属分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// 文档页面。
    Page,
    /// 幻灯片。
    Slides,
    /// 电子表格。
    Spreadsheet,
    /// 图像。
    Image,
    /// 站点。
    Site,
    /// 压缩包。
    Archive,
}

impl EntryKind {
    /// 中文类型名（列表视图的类型列与网格卡片的角标）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Page => "页面",
            Self::Slides => "幻灯片",
            Self::Spreadsheet => "电子表格",
            Self::Image => "图像",
            Self::Site => "站点",
            Self::Archive => "压缩包",
        }
    }

    /// 类型图标。
    pub fn icon(self) -> IconName {
        match self {
            Self::Page => IconName::FileText,
            Self::Slides => IconName::Presentation,
            Self::Spreadsheet => IconName::FileSpreadsheet,
            Self::Image => IconName::Image,
            Self::Site => IconName::Globe,
            Self::Archive => IconName::FileArchive,
        }
    }

    /// 该类型归属的胶囊分类。
    pub fn category(self) -> LibraryCategory {
        match self {
            Self::Page | Self::Archive => LibraryCategory::Pages,
            Self::Slides => LibraryCategory::Slides,
            Self::Spreadsheet => LibraryCategory::Spreadsheets,
            Self::Image => LibraryCategory::Images,
            Self::Site => LibraryCategory::Sites,
        }
    }
}

/// 胶囊筛选标签。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryCategory {
    /// 推荐（展示全部条目）。
    #[default]
    Recommended,
    /// 页面。
    Pages,
    /// 幻灯片。
    Slides,
    /// 电子表格。
    Spreadsheets,
    /// 图像。
    Images,
    /// 站点。
    Sites,
}

impl LibraryCategory {
    /// 胶囊标签的固定顺序。
    pub const ALL: [Self; 6] = [
        Self::Recommended,
        Self::Pages,
        Self::Slides,
        Self::Spreadsheets,
        Self::Images,
        Self::Sites,
    ];

    /// 标签文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::Recommended => "推荐",
            Self::Pages => "页面",
            Self::Slides => "幻灯片",
            Self::Spreadsheets => "电子表格",
            Self::Images => "图像",
            Self::Sites => "站点",
        }
    }

    /// 主内容区大标题：推荐视图展示的是“全部”。
    pub fn heading(self) -> &'static str {
        match self {
            Self::Recommended => "全部",
            other => other.label(),
        }
    }

    /// 在 [`Self::ALL`] 中的下标。
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|category| *category == self)
            .unwrap_or(0)
    }

    /// 是否接纳该条目。
    pub fn accepts(self, entry: &LibraryEntry) -> bool {
        match self {
            Self::Recommended => true,
            _ => entry.kind.category() == self,
        }
    }
}

/// 一条示例条目。
#[derive(Clone, Copy, Debug)]
pub struct LibraryEntry {
    /// 稳定 id（用于选中集合与元素 id）。
    pub id: &'static str,
    /// 标题。
    pub title: &'static str,
    /// 类型。
    pub kind: EntryKind,
    /// 所有者。
    pub owner: &'static str,
    /// 相对更新时间。
    pub updated: &'static str,
    /// 体积/页数等次要信息。
    pub meta: &'static str,
    /// 一句话摘要（预览面板与网格视图使用）。
    pub summary: &'static str,
    /// 是否被收藏。
    pub starred: bool,
}

/// 内置示例条目（12 条，覆盖全部筛选分类）。
pub const LIBRARY_ENTRIES: [LibraryEntry; 12] = [
    LibraryEntry {
        id: "roadmap-2026",
        title: "路线图 2026.md",
        kind: EntryKind::Page,
        owner: "林涵",
        updated: "3 分钟前",
        meta: "12.4 KB",
        summary: "四个 Wave 的排期、检查点与依赖关系，含每阶段验收清单。",
        starred: true,
    },
    LibraryEntry {
        id: "shell-design-spec",
        title: "壳层视觉规范.sketch",
        kind: EntryKind::Page,
        owner: "林涵",
        updated: "25 分钟前",
        meta: "3.1 MB",
        summary: "三段式布局、圆角半径与毛玻璃参数的对照标注稿。",
        starred: true,
    },
    LibraryEntry {
        id: "wave1-checklist",
        title: "Wave 1 验收清单.md",
        kind: EntryKind::Page,
        owner: "周舟",
        updated: "1 小时前",
        meta: "8.2 KB",
        summary: "CP-1 逐项自查结果与复检修复记录。",
        starred: false,
    },
    LibraryEntry {
        id: "engineering-notes",
        title: "工程笔记 · 原子写盘.md",
        kind: EntryKind::Page,
        owner: "周舟",
        updated: "昨天",
        meta: "21.7 KB",
        summary: "配置落盘策略：临时文件 + fsync + rename，以及损坏备份。",
        starred: false,
    },
    LibraryEntry {
        id: "cp2-review-deck",
        title: "CP-2 评审稿.pptx",
        kind: EntryKind::Slides,
        owner: "林涵",
        updated: "12 分钟前",
        meta: "24 页",
        summary: "标签页系统与 Dock 自定义布局的验收演示。",
        starred: true,
    },
    LibraryEntry {
        id: "design-system-deck",
        title: "设计系统总览.pptx",
        kind: EntryKind::Slides,
        owner: "何岸",
        updated: "上周",
        meta: "38 页",
        summary: "组件库分层：基础组件、样式层与业务模板。",
        starred: false,
    },
    LibraryEntry {
        id: "capacity-sheet",
        title: "季度容量规划.numbers",
        kind: EntryKind::Spreadsheet,
        owner: "何岸",
        updated: "2 小时前",
        meta: "6 个工作表",
        summary: "人力投入、里程碑偏差与缓冲区间测算。",
        starred: false,
    },
    LibraryEntry {
        id: "dependency-sheet",
        title: "依赖版本矩阵.xlsx",
        kind: EntryKind::Spreadsheet,
        owner: "周舟",
        updated: "2 天前",
        meta: "1.2 MB",
        summary: "GPUI Kit 与系统原生能力扩展的版本组合表。",
        starred: false,
    },
    LibraryEntry {
        id: "vibrancy-shot",
        title: "毛玻璃透底对照.png",
        kind: EntryKind::Image,
        owner: "林涵",
        updated: "18 分钟前",
        meta: "2048 × 1280",
        summary: "浅色/深色两种模式下侧栏毛玻璃的实拍对比。",
        starred: true,
    },
    LibraryEntry {
        id: "dock-mockup",
        title: "Dock 分屏草图.svg",
        kind: EntryKind::Image,
        owner: "何岸",
        updated: "4 小时前",
        meta: "矢量",
        summary: "左右分屏、上下分屏与多标签重排的交互草图。",
        starred: false,
    },
    LibraryEntry {
        id: "docs-site",
        title: "melody 帮助中心",
        kind: EntryKind::Site,
        owner: "林涵",
        updated: "昨天",
        meta: "站点",
        summary: "使用文档与快捷键速查，随版本自动构建。",
        starred: false,
    },
    LibraryEntry {
        id: "asset-bundle",
        title: "图标资源包.zip",
        kind: EntryKind::Archive,
        owner: "周舟",
        updated: "上周",
        meta: "18.6 MB",
        summary: "托盘模板图标与应用图标的打包产物。",
        starred: false,
    },
];

/// 按分类 + 关键词筛选示例条目。
///
/// 关键词匹配标题、所有者与类型名，忽略大小写与首尾空白。
///
/// 说明：示例数据只有 12 条，直接渲染即可；接入真实数据源后这里应换成
/// `gpui_component::VirtualList`（`v_virtual_list`）以避免一次性构建上千个
/// 节点，筛选结果的形状可以保持不变。
pub fn filter_entries(category: LibraryCategory, query: &str) -> Vec<&'static LibraryEntry> {
    let needle = query.trim().to_lowercase();

    LIBRARY_ENTRIES
        .iter()
        .filter(|entry| category.accepts(entry))
        .filter(|entry| {
            if needle.is_empty() {
                return true;
            }
            entry.title.to_lowercase().contains(&needle)
                || entry.owner.to_lowercase().contains(&needle)
                || entry.kind.label().to_lowercase().contains(&needle)
        })
        .collect()
}

/// 按 id 查找示例条目。
pub fn find_entry(id: &str) -> Option<&'static LibraryEntry> {
    LIBRARY_ENTRIES.iter().find(|entry| entry.id == id)
}

#[cfg(test)]
mod tests {
    use super::{filter_entries, find_entry, EntryKind, LibraryCategory, LIBRARY_ENTRIES};

    #[test]
    fn every_category_has_at_least_one_entry() {
        for category in LibraryCategory::ALL {
            let entries = filter_entries(category, "");
            assert!(
                !entries.is_empty(),
                "分类「{}」没有任何示例条目，胶囊标签会显示空态",
                category.label()
            );
        }
    }

    #[test]
    fn recommended_shows_everything() {
        assert_eq!(
            filter_entries(LibraryCategory::Recommended, "").len(),
            LIBRARY_ENTRIES.len()
        );
    }

    #[test]
    fn category_filter_only_keeps_matching_kinds() {
        let pages = filter_entries(LibraryCategory::Pages, "");
        assert!(!pages.is_empty());
        assert!(pages
            .iter()
            .all(|entry| entry.kind.category() == LibraryCategory::Pages));

        let slides = filter_entries(LibraryCategory::Slides, "");
        assert!(slides.iter().all(|entry| entry.kind == EntryKind::Slides));
    }

    #[test]
    fn search_matches_title_owner_and_kind() {
        let by_title = filter_entries(LibraryCategory::Recommended, "路线图");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].id, "roadmap-2026");

        let by_owner = filter_entries(LibraryCategory::Recommended, "何岸");
        assert_eq!(by_owner.len(), 3);

        let by_kind = filter_entries(LibraryCategory::Recommended, "幻灯片");
        assert_eq!(by_kind.len(), 2);

        // 搜索与分类叠加生效。
        let combined = filter_entries(LibraryCategory::Pages, "验收");
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].id, "wave1-checklist");

        assert!(filter_entries(LibraryCategory::Images, "路线图").is_empty());
    }

    #[test]
    fn search_ignores_case_and_surrounding_space() {
        assert_eq!(
            filter_entries(LibraryCategory::Recommended, "  WAVE 1 ").len(),
            1,
            "应忽略大小写与首尾空白"
        );
    }

    #[test]
    fn ids_are_unique_and_resolvable() {
        for entry in LIBRARY_ENTRIES {
            assert!(
                find_entry(entry.id).is_some(),
                "条目 {} 无法按 id 找回",
                entry.id
            );
        }
        for (index, entry) in LIBRARY_ENTRIES.iter().enumerate() {
            let duplicates = LIBRARY_ENTRIES
                .iter()
                .skip(index + 1)
                .filter(|other| other.id == entry.id)
                .count();
            assert_eq!(duplicates, 0, "条目 id 重复：{}", entry.id);
        }
    }
}
