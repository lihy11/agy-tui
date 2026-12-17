//! 正文折叠分区、自适应步长与局部读取展开全文状态。

use super::Transcript;

/// 思考块的展示形态：常态展示末尾 3 行，支持完全收起为单行或展开全文。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThoughtDisplay {
    /// 完全收起为单行标题
    Collapsed,
    /// 常态预览：展示末尾 3 行（超出时上方提供步进展开与收起入口）
    #[default]
    Preview,
    /// 展开全部思考正文
    Expanded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FoldSection {
    UserText,
    Thought,
    ToolCommand,
    ToolPath,
    ToolOutput,
    ToolReadPreview,
    ToolDiff(usize),
}

impl FoldSection {
    /// 返回当前分区点击「多看一批」时的合理增量步长。
    ///
    /// 返回:
    /// - 单次渐进展开追加的视觉行数
    pub fn reveal_step(self) -> usize {
        match self {
            Self::ToolReadPreview | Self::ToolDiff(_) => 40,
            Self::UserText | Self::Thought | Self::ToolOutput | Self::ToolCommand => 20,
            Self::ToolPath => 10,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FoldReveal {
    extra_lines: usize,
    show_all: bool,
}

impl FoldReveal {
    /// 给定默认可见行数 `base`，返回当前分区的视觉行上限。
    pub fn effective_limit(self, base: usize) -> usize {
        if self.show_all {
            usize::MAX
        } else {
            base.saturating_add(self.extra_lines)
        }
    }
}

impl Transcript {
    /// 按 `entry_id` 与 `section` 返回分区展开状态，首次查询返回默认值。
    pub fn fold_reveal(&self, entry_id: u64, section: FoldSection) -> FoldReveal {
        self.fold_reveals
            .get(&(entry_id, section))
            .copied()
            .unwrap_or_default()
    }

    /// 【正文】【展开折叠行】按分区默认步长追加可见行；`all` 为真时取消上限。
    ///
    /// 参数:
    /// - `entry_id`: 时间线条目 ID
    /// - `section`: 被展开的折叠分区
    /// - `all`: 为真时展开全部剩余行
    pub fn reveal_fold(&mut self, entry_id: u64, section: FoldSection, all: bool) {
        self.reveal_fold_by(entry_id, section, section.reveal_step(), all);
    }

    /// 【正文】【按指定步长展开】为指定条目分区追加 `step` 行；`all` 为真时取消上限。
    ///
    /// 参数:
    /// - `entry_id`: 时间线条目 ID
    /// - `section`: 被展开的折叠分区
    /// - `step`: 本次增量展开行数
    /// - `all`: 为真时展开全部剩余行
    pub fn reveal_fold_by(&mut self, entry_id: u64, section: FoldSection, step: usize, all: bool) {
        let state = self.fold_reveals.entry((entry_id, section)).or_default();
        state.show_all |= all;
        state.extra_lines = state.extra_lines.saturating_add(step);
    }

    /// 判断指定读取条目是否已切换为「查看完整文件」模式。
    ///
    /// 参数:
    /// - `entry_id`: 时间线条目 ID
    ///
    /// 返回:
    /// - 已启用完整文件预览时返回 `true`
    pub fn is_read_full_file(&self, entry_id: u64) -> bool {
        self.full_file_reads.contains(&entry_id)
    }

    /// 【正文】【查看完整文件】将局部读取条目切换为完整本地文件预览，并重置该分区的折叠上限防止超长文件瞬时刷屏。
    ///
    /// 参数:
    /// - `entry_id`: 时间线条目 ID
    pub fn enable_read_full_file(&mut self, entry_id: u64) {
        self.full_file_reads.insert(entry_id);
        self.fold_reveals
            .remove(&(entry_id, FoldSection::ToolReadPreview));
    }

    /// 收起 `entry_id` 时清除该条目所有分区的展开记录与完整文件切换状态。
    pub(super) fn reset_entry_reveals(&mut self, entry_id: u64) {
        self.fold_reveals.retain(|(id, _), _| *id != entry_id);
        self.full_file_reads.remove(&entry_id);
    }

    /// 判断当前是否存在启用了「查看完整本地文件」的条目。
    pub fn has_full_file_reads(&self) -> bool {
        !self.full_file_reads.is_empty()
    }

    /// 将当前全部折叠展开状态与问答记录摘要写入哈希器（供 `BuiltBody` 帧间缓存校验）。
    pub fn hash_ui_state(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::{Hash, Hasher};
        self.fold_reveals.len().hash(h);
        let mut fold_acc = 0u64;
        for ((eid, sec), rev) in &self.fold_reveals {
            let mut sub = std::collections::hash_map::DefaultHasher::new();
            eid.hash(&mut sub);
            sec.hash(&mut sub);
            rev.extra_lines.hash(&mut sub);
            rev.show_all.hash(&mut sub);
            fold_acc ^= sub.finish();
        }
        fold_acc.hash(h);

        self.full_file_reads.len().hash(h);
        let mut ff_acc = 0u64;
        for id in &self.full_file_reads {
            ff_acc ^= id.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        ff_acc.hash(h);

        self.expanded_read_groups.len().hash(h);
        let mut rg_acc = 0u64;
        for id in &self.expanded_read_groups {
            rg_acc ^= id.wrapping_mul(0x517C_C1B7_2722_0A95);
        }
        rg_acc.hash(h);

        self.expanded_turn_groups.len().hash(h);
        let mut tg_acc = 0u64;
        for id in &self.expanded_turn_groups {
            tg_acc ^= id.wrapping_mul(0x94D0_49BB_1331_11EB);
        }
        tg_acc.hash(h);

        self.question_records.len().hash(h);
    }
}
