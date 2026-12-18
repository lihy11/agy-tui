//! 同步帧终端图片提交器：挂接 `draw_frame` 的 DEC Mode 2026 原子帧，
//! 负责 Kitty/iTerm2/Sixel 图片放置、显存有界驱逐（`d=I`）、旧放置定向清理与硬件光标还原。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Write};
use std::sync::Arc;

use crossterm::style::{
    Attribute, Color as CtColor, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor,
};
use crossterm::{cursor, queue};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use unicode_width::UnicodeWidthStr;

use super::encode::{EncodedGraphic, KITTY_DELETE_ALL_PLACEMENTS, kitty_delete_image_data};
use super::probe::{ImageProtocol, cell_pixel_size, detect_protocol};
use super::{ImagePlacement, encode_placement_cached};

/// 终端 Kitty 显存中最多保留的已上传位图数量，超限时按 FIFO 释放未活跃位图防止显存泄漏。
const MAX_TRANSMITTED_KITTY_IDS: usize = 64;

#[derive(Debug, Clone)]
struct ActivePlacement {
    rect: Rect,
    content_hash: u64,
    crop_top_rows: u16,
    total_rows: u16,
    theme_revision: u64,
    cell_px: (usize, usize),
    graphic: Arc<EncodedGraphic>,
}

/// 跨帧维护已呈现的终端图形放置，避免普通打字重传图片并在移动/消失/遮挡时定向清理。
#[derive(Default)]
pub struct TerminalImagePresenter {
    active: HashMap<String, ActivePlacement>,
    transmitted_kitty_ids: HashSet<u32>,
    transmitted_kitty_order: VecDeque<u32>,
    /// 上一帧的屏幕缓冲区快照（仅在 `Iterm`/`Sixel` 存在活跃图片时保留，用于检测被局部重绘擦掉的图片格）
    prev_frame_buf: Option<Buffer>,
}

impl TerminalImagePresenter {
    /// 创建空白图形提交器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 判断本帧是否需要捕获 `ratatui` 渲染缓冲区快照（仅 `Iterm`/`Sixel` 有活跃或待绘制图片时开启）。
    pub fn needs_frame_buffer(&self, has_next_placements: bool) -> bool {
        matches!(detect_protocol(), ImageProtocol::Iterm | ImageProtocol::Sixel)
            && (!self.active.is_empty() || has_next_placements)
    }

    /// 在 `terminal.draw(...)` 之后、`EndSynchronizedUpdate` 之前同步提交本帧图形放置（无帧缓冲快照简化入口）。
    #[cfg(test)]
    pub fn present<W: Write>(
        &mut self,
        out: &mut W,
        placements: &[ImagePlacement],
        cursor_pos: Option<(u16, u16)>,
    ) -> io::Result<()> {
        self.present_with_buffer(out, placements, cursor_pos, None)
    }

    /// 在 `terminal.draw(...)` 之后、`EndSynchronizedUpdate` 之前同步提交本帧图形放置，
    /// 并借助当前帧缓冲区无损重放 `iTerm2 / Sixel` 过期矩形（彻底消除黑块盖字与局部重绘丢图）。
    ///
    /// 参数:
    /// - `out`: 带缓冲的终端输出流
    /// - `placements`: 本帧所有未被遮挡且完整可见的高清图片放置列表
    /// - `cursor_pos`: 若本帧需要恢复硬件光标显示，传入 `(col, row)`
    /// - `frame_buf`: 本帧刚刚渲染完成的 `ratatui` 屏幕缓冲区（`Iterm`/`Sixel` 协议用于无损重放旧图区域）
    ///
    /// 返回:
    /// - 写入终端成功返回 `Ok(())`
    pub fn present_with_buffer<W: Write>(
        &mut self,
        out: &mut W,
        placements: &[ImagePlacement],
        cursor_pos: Option<(u16, u16)>,
        frame_buf: Option<&Buffer>,
    ) -> io::Result<()> {
        let protocol = detect_protocol();
        if !protocol.uses_native_graphics() {
            if !self.active.is_empty() {
                self.active.clear();
            }
            self.prev_frame_buf = None;
            return Ok(());
        }

        let theme_rev = crate::theme::revision();
        let cell_px = cell_pixel_size();
        let is_cell_bound = matches!(protocol, ImageProtocol::Iterm | ImageProtocol::Sixel);
        let mut next_keys: HashSet<&str> = HashSet::with_capacity(placements.len());
        for p in placements {
            next_keys.insert(p.slot_key.as_str());
        }

        let mut wrote_any = false;
        let mut erased_rects: Vec<Rect> = Vec::new();

        // 1. 清理本帧已消失、被弹窗遮挡、主题/格尺寸变更或位置变化的旧放置
        let stale_keys: Vec<String> = self
            .active
            .iter()
            .filter_map(|(k, prev)| {
                let unchanged = placements.iter().any(|cur| {
                    cur.slot_key == *k
                        && cur.rect == prev.rect
                        && cur.content_hash == prev.content_hash
                        && cur.crop_top_rows == prev.crop_top_rows
                        && cur.total_rows == prev.total_rows
                        && prev.theme_revision == theme_rev
                        && prev.cell_px == cell_px
                });
                (!unchanged || !next_keys.contains(k.as_str())).then(|| k.clone())
            })
            .collect();
        for key in stale_keys {
            if let Some(old) = self.active.remove(&key) {
                if !old.graphic.cleanup.is_empty() {
                    out.write_all(old.graphic.cleanup.as_bytes())?;
                    wrote_any = true;
                } else if matches!(old.graphic.protocol, ImageProtocol::Iterm | ImageProtocol::Sixel)
                {
                    // iTerm2 / Sixel 无独立删除协议：优先按当前帧缓冲区精确重放原矩形单元格
                    // （同时擦除旧图鬼影并保留新滚入的正文与主题背景色），无快照时按主题背景色擦除
                    if let Some(buf) = frame_buf {
                        replay_buffer_rect(out, buf, old.rect)?;
                    } else {
                        erase_rect_cells(out, old.rect, crate::theme::palette().background)?;
                    }
                    erased_rects.push(old.rect);
                    wrote_any = true;
                }
            }
        }

        // 2. 放置新增、位移、主题失效或单元格被局部重绘/邻图擦除波及的图片
        for p in placements {
            let base_unchanged = self.active.get(&p.slot_key).is_some_and(|prev| {
                prev.rect == p.rect
                    && prev.content_hash == p.content_hash
                    && prev.crop_top_rows == p.crop_top_rows
                    && prev.total_rows == p.total_rows
                    && prev.theme_revision == theme_rev
                    && prev.cell_px == cell_px
            });
            let cell_tainted = is_cell_bound
                && (erased_rects.iter().any(|r| rects_intersect(*r, p.rect))
                    || rect_cells_changed(self.prev_frame_buf.as_ref(), frame_buf, p.rect));
            if base_unchanged && !cell_tainted {
                continue;
            }
            let Some(graphic) = encode_placement_cached(p, protocol) else {
                continue;
            };
            if graphic.protocol == ImageProtocol::Kitty
                && let Some(tx) = &graphic.transmission
                && self.transmitted_kitty_ids.insert(graphic.image_id)
            {
                self.transmitted_kitty_order.push_back(graphic.image_id);
                out.write_all(tx.as_bytes())?;
                wrote_any = true;
            }
            if !graphic.payload.is_empty() {
                queue!(out, cursor::MoveTo(p.rect.x, p.rect.y))?;
                out.write_all(graphic.payload.as_bytes())?;
                wrote_any = true;
            }
            self.active.insert(
                p.slot_key.clone(),
                ActivePlacement {
                    rect: p.rect,
                    content_hash: p.content_hash,
                    crop_top_rows: p.crop_top_rows,
                    total_rows: p.total_rows,
                    theme_revision: theme_rev,
                    cell_px,
                    graphic,
                },
            );
        }

        // 2.5 更新 Iterm/Sixel 上一帧缓冲区快照，供下一帧检测局部单元格覆盖
        if is_cell_bound && !self.active.is_empty() {
            self.prev_frame_buf = frame_buf.cloned();
        } else {
            self.prev_frame_buf = None;
        }

        // 3. 当 Kitty 已上传位图数超过阈值时，释放不再活跃的最旧位图（大写 d=I）防止显存泄漏
        if protocol == ImageProtocol::Kitty
            && self.transmitted_kitty_ids.len() > MAX_TRANSMITTED_KITTY_IDS
        {
            wrote_any |= self.evict_stale_kitty_images(out)?;
        }

        // 4. 若本帧写入了图形放置指令，还原硬件光标回输入框位置，防止光标漂移到图片末尾
        if wrote_any && let Some((cx, cy)) = cursor_pos {
            queue!(out, cursor::MoveTo(cx, cy), cursor::Show)?;
        }

        Ok(())
    }

    /// 清除屏幕上全部 Kitty 图片放置与显存位图并重置状态（用于外置编辑器暂停或退出程序）。
    pub fn clear_all<W: Write>(&mut self, out: &mut W) -> io::Result<()> {
        if detect_protocol() == ImageProtocol::Kitty
            && (!self.active.is_empty() || !self.transmitted_kitty_ids.is_empty())
        {
            out.write_all(KITTY_DELETE_ALL_PLACEMENTS.as_bytes())?;
        }
        self.active.clear();
        self.transmitted_kitty_ids.clear();
        self.transmitted_kitty_order.clear();
        self.prev_frame_buf = None;
        Ok(())
    }

    /// 切换/恢复会话时重置 Kitty 显存与已传输索引，避免旧会话残留或失步导致公式空白；
    /// 保留 `iTerm2 / Sixel` 的 `active` 与帧缓冲快照以便无缝重放擦除旧图矩形。
    pub fn reset_kitty_graphics<W: Write>(&mut self, out: &mut W) -> io::Result<()> {
        if detect_protocol() != ImageProtocol::Kitty {
            return Ok(());
        }
        if !self.active.is_empty() || !self.transmitted_kitty_ids.is_empty() {
            out.write_all(KITTY_DELETE_ALL_PLACEMENTS.as_bytes())?;
        }
        self.active.clear();
        self.transmitted_kitty_ids.clear();
        self.transmitted_kitty_order.clear();
        Ok(())
    }

    fn evict_stale_kitty_images<W: Write>(&mut self, out: &mut W) -> io::Result<bool> {
        let active_ids: HashSet<u32> = self
            .active
            .values()
            .filter(|a| a.graphic.protocol == ImageProtocol::Kitty)
            .map(|a| a.graphic.image_id)
            .collect();
        let mut evicted = false;
        let max_attempts = self.transmitted_kitty_order.len();
        let mut checked = 0;
        while self.transmitted_kitty_ids.len() > MAX_TRANSMITTED_KITTY_IDS && checked < max_attempts
        {
            checked += 1;
            let Some(id) = self.transmitted_kitty_order.pop_front() else {
                break;
            };
            if active_ids.contains(&id) {
                self.transmitted_kitty_order.push_back(id);
                continue;
            }
            if self.transmitted_kitty_ids.remove(&id) {
                out.write_all(kitty_delete_image_data(id).as_bytes())?;
                evicted = true;
            }
        }
        Ok(evicted)
    }
}

fn rects_intersect(a: Rect, b: Rect) -> bool {
    a.width > 0
        && a.height > 0
        && b.width > 0
        && b.height > 0
        && a.x < b.right()
        && b.x < a.right()
        && a.y < b.bottom()
        && b.y < a.bottom()
}

/// 检测 `rect` 内任意单元格在前后两帧之间是否被 `ratatui` 重绘过（从而擦除了绑定在该格上的 iTerm2/Sixel 图片）。
fn rect_cells_changed(prev: Option<&Buffer>, curr: Option<&Buffer>, rect: Rect) -> bool {
    let (Some(prev), Some(curr)) = (prev, curr) else {
        return false;
    };
    if prev.area != curr.area {
        return true;
    }
    let clipped = rect.intersection(curr.area);
    for y in clipped.y..clipped.bottom() {
        for x in clipped.x..clipped.right() {
            if prev[(x, y)] != curr[(x, y)] {
                return true;
            }
        }
    }
    false
}

/// 按当前帧缓冲区 `buf` 的真实字符与配色样式重放 `rect` 区域：
/// 既物理覆盖擦除 `iTerm2 / Sixel` 旧图残影，又完整保留新滚入的正文与主题背景色（杜绝黑块盖字）。
fn replay_buffer_rect<W: Write>(out: &mut W, buf: &Buffer, rect: Rect) -> io::Result<()> {
    let clipped = rect.intersection(buf.area);
    if clipped.width == 0 || clipped.height == 0 {
        return Ok(());
    }
    let mut last_style: Option<(Color, Color, Modifier)> = None;
    for y in clipped.y..clipped.bottom() {
        // 若左边界恰好切到双宽汉字/Emoji 的右半续格，则向左退 1 列整字重放，避免半字乱码
        let mut x = clipped.x;
        if x > buf.area.x
            && (buf[(x, y)].skip || buf[(x - 1, y)].symbol().width() > 1)
        {
            x -= 1;
        }
        let x_end = clipped.right();
        queue!(out, cursor::MoveTo(x, y))?;
        while x < x_end {
            let cell = &buf[(x, y)];
            if cell.skip {
                x += 1;
                continue;
            }
            let style_key = (cell.fg, cell.bg, cell.modifier);
            if last_style != Some(style_key) {
                apply_cell_style(out, cell.fg, cell.bg, cell.modifier)?;
                last_style = Some(style_key);
            }
            let sym = cell.symbol();
            if sym.is_empty() {
                out.write_all(b" ")?;
                x += 1;
            } else {
                out.write_all(sym.as_bytes())?;
                let w = u16::try_from(sym.width()).unwrap_or(1).max(1);
                x = x.saturating_add(w);
            }
        }
    }
    queue!(out, SetAttribute(Attribute::Reset), ResetColor)?;
    Ok(())
}

fn apply_cell_style<W: Write>(
    out: &mut W,
    fg: Color,
    bg: Color,
    modifier: Modifier,
) -> io::Result<()> {
    queue!(out, SetAttribute(Attribute::Reset))?;
    if let Some(c) = to_crossterm_color(fg) {
        queue!(out, SetForegroundColor(c))?;
    }
    if let Some(c) = to_crossterm_color(bg) {
        queue!(out, SetBackgroundColor(c))?;
    }
    if modifier.contains(Modifier::BOLD) {
        queue!(out, SetAttribute(Attribute::Bold))?;
    }
    if modifier.contains(Modifier::DIM) {
        queue!(out, SetAttribute(Attribute::Dim))?;
    }
    if modifier.contains(Modifier::ITALIC) {
        queue!(out, SetAttribute(Attribute::Italic))?;
    }
    if modifier.contains(Modifier::UNDERLINED) {
        queue!(out, SetAttribute(Attribute::Underlined))?;
    }
    if modifier.contains(Modifier::REVERSED) {
        queue!(out, SetAttribute(Attribute::Reverse))?;
    }
    if modifier.contains(Modifier::CROSSED_OUT) {
        queue!(out, SetAttribute(Attribute::CrossedOut))?;
    }
    Ok(())
}

fn to_crossterm_color(c: Color) -> Option<CtColor> {
    Some(match c {
        Color::Reset => return None,
        Color::Black => CtColor::Black,
        Color::Red => CtColor::DarkRed,
        Color::Green => CtColor::DarkGreen,
        Color::Yellow => CtColor::DarkYellow,
        Color::Blue => CtColor::DarkBlue,
        Color::Magenta => CtColor::DarkMagenta,
        Color::Cyan => CtColor::DarkCyan,
        Color::Gray => CtColor::Grey,
        Color::DarkGray => CtColor::DarkGrey,
        Color::LightRed => CtColor::Red,
        Color::LightGreen => CtColor::Green,
        Color::LightYellow => CtColor::Yellow,
        Color::LightBlue => CtColor::Blue,
        Color::LightMagenta => CtColor::Magenta,
        Color::LightCyan => CtColor::Cyan,
        Color::White => CtColor::White,
        Color::Rgb(r, g, b) => CtColor::Rgb { r, g, b },
        Color::Indexed(i) => CtColor::AnsiValue(i),
    })
}

fn erase_rect_cells<W: Write>(out: &mut W, rect: Rect, bg: Color) -> io::Result<()> {
    if rect.width == 0 || rect.height == 0 {
        return Ok(());
    }
    if let Some(c) = to_crossterm_color(bg) {
        queue!(out, SetBackgroundColor(c))?;
    } else {
        queue!(out, ResetColor)?;
    }
    let blanks = " ".repeat(usize::from(rect.width));
    for row in 0..rect.height {
        queue!(out, cursor::MoveTo(rect.x, rect.y + row))?;
        out.write_all(blanks.as_bytes())?;
    }
    queue!(out, ResetColor)?;
    Ok(())
}
