//! 终端图片统一预览引擎：整合协议探测、有界解码、多协议编码、半块兜底与进程内有界缓存。

pub mod decode;
pub mod encode;
pub mod presenter;
pub mod probe;
#[cfg(any(not(windows), test))]
mod probe_response;

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::Span;

pub use decode::{
    COMPOSER_TILE_COLS, COMPOSER_TILE_GAP, COMPOSER_TILE_ROWS, ImageSource,
    is_supported_image_path, probe_dimensions,
};
pub use encode::EncodedGraphic;
pub use presenter::TerminalImagePresenter;
pub use probe::{ImageProtocol, detect_protocol};

const PREVIEW_CACHE_MAX: usize = 48;
const GRAPHIC_CACHE_MAX: usize = 48;

/// 图片放置种类（区分输入框 `6x3` 带边框缩略图、正文/工具块级图与行内/表格居中透明图）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlacementKind {
    ComposerTile,
    ToolInline,
    InlineGraphic,
}

/// 单帧待叠绘的高清图片放置描述（由 UI 层收集，由 `TerminalImagePresenter` 统一提交）。
#[derive(Debug, Clone)]
pub struct ImagePlacement {
    pub slot_key: String,
    pub rect: Rect,
    pub source: ImageSource,
    pub kind: PlacementKind,
    pub content_hash: u64,
    /// 顶部滚出视口的裁切行数（完整可见时为 0）
    pub crop_top_rows: u16,
    /// 图片原始占用的总行数（完整可见时等于 `rect.height`）
    pub total_rows: u16,
}

/// 缓存后的工具条图片预览元数据与真彩半块行。
#[derive(Debug, Clone)]
pub struct ToolImagePreview {
    pub orig_width: u32,
    pub orig_height: u32,
    pub cols: usize,
    pub rows: usize,
    pub halfblock_rows: Vec<Vec<Span<'static>>>,
}

/// 提取主题背景与边框 RGB（透明模式下按前景亮度自动推断亮/暗表面色）。
fn theme_tile_colors() -> ([u8; 3], [u8; 3]) {
    let p = crate::theme::palette();
    let to_rgb = |c: Color, fallback: [u8; 3]| match c {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => fallback,
    };
    let is_light_transparent = p.surface == Color::Reset
        && match p.text {
            Color::Rgb(r, g, b) => {
                (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000 < 128
            }
            _ => false,
        };
    let bg = to_rgb(
        p.surface,
        if is_light_transparent {
            [236, 238, 246]
        } else {
            [36, 38, 52]
        },
    );
    let border = to_rgb(p.faint, [112, 118, 148]);
    (bg, border)
}

/// 获取输入框 `6x3` 缩略图的真彩半块行（用于不支持原生图形的终端兜底或单元测试验证）。
///
/// 参数:
/// - `source`: 附加图片来源
///
/// 返回:
/// - 3 行 × 6 列的 `Span` 集合；解码失败返回 `None`
pub fn composer_tile_halfblocks(source: &ImageSource) -> Option<Arc<Vec<Vec<Span<'static>>>>> {
    let (bg, border) = theme_tile_colors();
    let mut h = DefaultHasher::new();
    0xC0u8.hash(&mut h);
    source.cache_key().hash(&mut h);
    bg.hash(&mut h);
    border.hash(&mut h);
    let key = h.finish();

    static CACHE: OnceLock<Mutex<VecDeque<(u64, Option<Arc<Vec<Vec<Span<'static>>>>>)>>> =
        OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(guard) = lock.lock()
        && let Some((_, cached)) = guard.iter().find(|(k, _)| *k == key)
    {
        return cached.clone();
    }

    let cell_px = probe::cell_pixel_size();
    let built = decode::decode_image(source).ok().map(|img| {
        let tile = decode::compose_composer_tile(&img, cell_px, bg, border);
        let rows = encode::encode_halfblock_rows(
            &image::DynamicImage::ImageRgb8(tile),
            COMPOSER_TILE_COLS,
            COMPOSER_TILE_ROWS,
            bg,
        );
        Arc::new(rows)
    });

    if let Ok(mut guard) = lock.lock() {
        while guard.len() >= PREVIEW_CACHE_MAX {
            guard.pop_front();
        }
        guard.push_back((key, built.clone()));
    }
    built
}

/// 获取工具条内联图片预览（含原图尺寸、精确终端单元格占位与真彩半块渲染行）。
///
/// 参数:
/// - `source`: 图片来源
/// - `max_cols`: 允许最大列宽
/// - `max_rows`: 允许最大行高
///
/// 返回:
/// - 缓存后的 `Arc<ToolImagePreview>`；图片不可读或解码失败返回 `None`
pub fn tool_image_preview(
    source: &ImageSource,
    max_cols: usize,
    max_rows: usize,
) -> Option<Arc<ToolImagePreview>> {
    let cell_px = probe::cell_pixel_size();
    let (bg, _) = theme_tile_colors();
    let mut h = DefaultHasher::new();
    0x70u8.hash(&mut h);
    source.cache_key().hash(&mut h);
    max_cols.hash(&mut h);
    max_rows.hash(&mut h);
    cell_px.hash(&mut h);
    bg.hash(&mut h);
    let key = h.finish();

    static CACHE: OnceLock<Mutex<VecDeque<(u64, Option<Arc<ToolImagePreview>>)>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(guard) = lock.lock()
        && let Some((_, cached)) = guard.iter().find(|(k, _)| *k == key)
    {
        return cached.clone();
    }

    let built = decode::decode_image(source).ok().map(|img| {
        let orig_width = img.width();
        let orig_height = img.height();
        let (cols, rows) = decode::fit_inline_cells(orig_width, orig_height, max_cols, max_rows, cell_px);
        let halfblock_rows = encode::encode_halfblock_rows(&img, cols, rows, bg);
        Arc::new(ToolImagePreview {
            orig_width,
            orig_height,
            cols,
            rows,
            halfblock_rows,
        })
    });

    if let Ok(mut guard) = lock.lock() {
        while guard.len() >= PREVIEW_CACHE_MAX {
            guard.pop_front();
        }
        guard.push_back((key, built.clone()));
    }
    built
}

/// 为原生图形放置生成并缓存编码结果（按槽位、尺寸、协议与内容哈希缓存）。
pub fn encode_placement_cached(
    placement: &ImagePlacement,
    protocol: ImageProtocol,
) -> Option<Arc<EncodedGraphic>> {
    let cell_px = probe::cell_pixel_size();
    let (bg, border) = theme_tile_colors();
    let mut h = DefaultHasher::new();
    placement.slot_key.hash(&mut h);
    placement.content_hash.hash(&mut h);
    placement.kind.hash(&mut h);
    placement.rect.width.hash(&mut h);
    placement.rect.height.hash(&mut h);
    placement.crop_top_rows.hash(&mut h);
    placement.total_rows.hash(&mut h);
    protocol.hash(&mut h);
    cell_px.hash(&mut h);
    bg.hash(&mut h);
    border.hash(&mut h);
    crate::theme::revision().hash(&mut h);
    let key = h.finish();

    static CACHE: OnceLock<Mutex<VecDeque<(u64, Option<Arc<EncodedGraphic>>)>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(guard) = lock.lock()
        && let Some((_, cached)) = guard.iter().find(|(k, _)| *k == key)
    {
        return cached.clone();
    }

    let built = decode::decode_image(&placement.source).ok().and_then(|img| {
        let cols = usize::from(placement.rect.width.max(1));
        let vis_rows_u16 = placement.rect.height.max(1);
        let vis_rows = usize::from(vis_rows_u16);
        let total_rows_u16 = placement.total_rows.max(vis_rows_u16);
        let total_rows = usize::from(total_rows_u16);
        let encoded = match placement.kind {
            PlacementKind::ComposerTile => {
                let canvas = decode::compose_composer_tile(&img, cell_px, bg, border);
                encode::encode_native_graphic(&canvas, cols, vis_rows, cell_px, protocol)
            }
            PlacementKind::ToolInline | PlacementKind::InlineGraphic => {
                let center_x = placement.kind == PlacementKind::InlineGraphic;
                let full_canvas =
                    encode::rasterize_inline_rgba(&img, cols, total_rows, cell_px, center_x);
                if protocol == ImageProtocol::Kitty {
                    // Kitty 原生支持源矩形裁剪 (x,y,w,h)，滚动全过程复用同一张整图 image_id 零重传
                    let src_rect = encode::compute_crop_pixel_rect(
                        full_canvas.width(),
                        full_canvas.height(),
                        placement.crop_top_rows,
                        vis_rows_u16,
                        total_rows_u16,
                    );
                    encode::encode_native_rgba_graphic(
                        &full_canvas,
                        cols,
                        vis_rows,
                        cell_px,
                        protocol,
                        bg,
                        src_rect,
                    )
                } else {
                    let final_canvas = if placement.crop_top_rows > 0 || vis_rows_u16 < total_rows_u16
                    {
                        encode::crop_rgba_rows(
                            &full_canvas,
                            placement.crop_top_rows,
                            vis_rows_u16,
                            total_rows_u16,
                        )
                    } else {
                        full_canvas
                    };
                    encode::encode_native_rgba_graphic(
                        &final_canvas,
                        cols,
                        vis_rows,
                        cell_px,
                        protocol,
                        bg,
                        None,
                    )
                }
            }
        };
        encoded.ok().map(Arc::new)
    });

    if let Ok(mut guard) = lock.lock() {
        while guard.len() >= GRAPHIC_CACHE_MAX {
            guard.pop_front();
        }
        guard.push_back((key, built.clone()));
    }
    built
}

/// 生成一张内置轻量 PNG 示例图（供 `--demo` 离线演示与单元测试使用，零外部资源依赖）。
pub fn generate_demo_png_base64() -> String {
    let mut img = image::RgbImage::new(160, 96);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let fx = x as f32 / 159.0;
        let fy = y as f32 / 95.0;
        let wave = ((fx * 6.28).sin() * 0.5 + 0.5) * 40.0;
        let r = (36.0 + fx * 110.0 + fy * 35.0).clamp(0.0, 255.0) as u8;
        let g = (48.0 + (1.0 - fx) * 95.0 + wave).clamp(0.0, 255.0) as u8;
        let b = (115.0 + fy * 120.0).clamp(0.0, 255.0) as u8;
        *px = image::Rgb([r, g, b]);
    }
    // 中央高亮菱形标识
    for y in 24..72u32 {
        for x in 56..104u32 {
            let dx = (x as i32 - 80).abs();
            let dy = (y as i32 - 48).abs();
            if dx + dy <= 20 && dx + dy >= 15 {
                img.put_pixel(x, y, image::Rgb([244, 240, 255]));
            }
        }
    }
    let mut png = Vec::new();
    let _ = image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut png),
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgb8,
    );
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_vt_probe_is_disabled_on_windows_to_prevent_startup_garbage() {
        assert!(!probe::supports_active_vt_probe(true));
        assert!(probe::supports_active_vt_probe(false));
    }

    #[test]
    fn recognizes_kitty_hosts_and_respects_multiplexer_guard() {
        assert!(probe::known_kitty_graphics_from_env(
            false,
            false,
            Some("xterm-256color"),
            Some("Ghostty")
        ));
        assert!(probe::known_kitty_graphics_from_env(
            false,
            false,
            Some("xterm-kitty"),
            None
        ));
        assert!(probe::known_kitty_graphics_from_env(
            false,
            false,
            Some("xterm-256color"),
            Some("ELYTerminal")
        ));
        assert!(!probe::known_kitty_graphics_from_env(
            false,
            true,
            Some("xterm-256color"),
            Some("Ghostty")
        ));
    }

    #[test]
    fn decodes_demo_png_renders_halfblock_and_encodes_all_native_protocols() {
        let b64 = generate_demo_png_base64();
        let src = ImageSource::Base64 {
            mime_type: "image/png".into(),
            data: Arc::from(b64),
            path: None,
        };
        assert_eq!(probe_dimensions(&src), Some((160, 96)));

        let tile = composer_tile_halfblocks(&src).expect("composer tile halfblocks");
        assert_eq!(tile.len(), COMPOSER_TILE_ROWS);
        assert_eq!(tile[0].len(), COMPOSER_TILE_COLS);

        let preview = tool_image_preview(&src, 24, 8).expect("tool image preview");
        assert_eq!((preview.orig_width, preview.orig_height), (160, 96));
        assert!(preview.cols <= 24 && preview.rows <= 8);
        assert_eq!(preview.halfblock_rows.len(), preview.rows);

        let placement = ImagePlacement {
            slot_key: "test:0".into(),
            rect: Rect::new(4, 10, 6, 3),
            source: src,
            kind: PlacementKind::ComposerTile,
            content_hash: 42,
            crop_top_rows: 0,
            total_rows: 3,
        };
        let kitty = encode_placement_cached(&placement, ImageProtocol::Kitty).unwrap();
        assert!(kitty.transmission.as_deref().unwrap().starts_with("\x1b_Ga=t,t=d,f=100,q=2,i="));
        assert!(kitty.payload.contains("c=6,r=3\x1b\\"));
        assert!(kitty.cleanup.starts_with("\x1b_Ga=d,d=i,q=2,i="));

        let iterm = encode_placement_cached(&placement, ImageProtocol::Iterm).unwrap();
        assert!(iterm.payload.starts_with("\x1b]1337;File=inline=1;width=6;height=3"));

        let sixel = encode_placement_cached(&placement, ImageProtocol::Sixel).unwrap();
        assert!(sixel.payload.starts_with("\x1bPq\"1;1;"));
        assert!(sixel.payload.ends_with("\x1b\\"));
    }

    #[test]
    fn presenter_transmits_kitty_once_and_cleans_removed_placement() {
        probe::test_override::set(Some(ImageProtocol::Kitty));
        let mut presenter = TerminalImagePresenter::new();
        let src = ImageSource::Base64 {
            mime_type: "image/png".into(),
            data: Arc::from(generate_demo_png_base64()),
            path: None,
        };
        let p = ImagePlacement {
            slot_key: "composer:0".into(),
            rect: Rect::new(2, 20, 6, 3),
            content_hash: src.cache_key(),
            source: src,
            kind: PlacementKind::ComposerTile,
            crop_top_rows: 0,
            total_rows: 3,
        };

        let mut frame1 = Vec::new();
        presenter.present(&mut frame1, std::slice::from_ref(&p), Some((5, 24))).unwrap();
        let f1 = String::from_utf8_lossy(&frame1);
        assert!(f1.contains("\x1b_Ga=t,t=d,f=100"), "first frame transmits png");
        assert!(f1.contains("\x1b_Ga=p,q=2,C=1"), "first frame places image");

        // 同一帧位置与内容未变：零重传零闪烁
        let mut frame2 = Vec::new();
        presenter.present(&mut frame2, &[p], Some((5, 24))).unwrap();
        assert!(frame2.is_empty(), "unchanged kitty placement should not re-emit");

        // 图片被移除：发送定向清理指令
        let mut frame3 = Vec::new();
        presenter.present(&mut frame3, &[], Some((5, 24))).unwrap();
        let f3 = String::from_utf8_lossy(&frame3);
        assert!(f3.contains("\x1b_Ga=d,d=i,q=2,i="), "removed placement sends targeted cleanup");

        probe::test_override::set(None);
    }

    #[test]
    fn iterm_presenter_replays_scrolled_text_without_black_boxes_and_reemits_dirty_cells() {
        use ratatui::buffer::Buffer;
        use ratatui::style::{Color, Style};

        probe::test_override::set(Some(ImageProtocol::Iterm));
        let mut presenter = TerminalImagePresenter::new();
        let src = ImageSource::Base64 {
            mime_type: "image/png".into(),
            data: Arc::from(generate_demo_png_base64()),
            path: None,
        };
        let p_old = ImagePlacement {
            slot_key: "md:1:math:0".into(),
            rect: Rect::new(2, 4, 14, 2),
            content_hash: src.cache_key(),
            source: src.clone(),
            kind: PlacementKind::ToolInline,
            crop_top_rows: 0,
            total_rows: 2,
        };

        let area = Rect::new(0, 0, 40, 12);
        let bg_style = Style::new().fg(Color::Rgb(220, 224, 240)).bg(Color::Rgb(31, 31, 41));
        let mut buf1 = Buffer::empty(area);
        buf1.set_style(area, bg_style);

        // 1. 首帧在 y=4..6 放置 OSC 1337 图片
        let mut out1 = Vec::new();
        presenter
            .present_with_buffer(&mut out1, std::slice::from_ref(&p_old), Some((2, 11)), Some(&buf1))
            .unwrap();
        assert!(
            String::from_utf8_lossy(&out1).contains("\x1b]1337;File=inline=1;"),
            "first frame must emit OSC 1337 payload"
        );

        // 2. 滚轮向下位移 3 行：旧区域 y=4 滚入了正文「思考 Token 数」，必须原样重放文字与主题背景色而非黑空格
        let mut buf2 = Buffer::empty(area);
        buf2.set_style(area, bg_style);
        buf2.set_string(2, 4, "思考 Token 数", bg_style);
        let mut p_moved = p_old.clone();
        p_moved.rect = Rect::new(2, 7, 14, 2);

        let mut out2 = Vec::new();
        presenter
            .present_with_buffer(&mut out2, std::slice::from_ref(&p_moved), Some((2, 11)), Some(&buf2))
            .unwrap();
        let s2 = String::from_utf8_lossy(&out2);
        assert!(
            s2.contains("思考 Token 数"),
            "stale Iterm rect must replay underlying text instead of blanking it: {s2:?}"
        );
        assert!(
            s2.contains("48;2;31;31;41"),
            "stale Iterm rect must preserve theme RGB background instead of default black: {s2:?}"
        );

        // 3. 图片位置未变且单元格无变化：跳过重发
        let mut out3 = Vec::new();
        presenter
            .present_with_buffer(&mut out3, std::slice::from_ref(&p_moved), Some((2, 11)), Some(&buf2))
            .unwrap();
        assert!(out3.is_empty(), "untouched Iterm image should skip redundant re-emission");

        // 4. 图片位置未变但 ratatui 重绘了其所在单元格：必须检测脏格并自动重发 OSC 1337 防止图片蒸发
        let mut buf4 = buf2.clone();
        buf4[(3, 7)].set_bg(Color::Rgb(40, 42, 56));
        let mut out4 = Vec::new();
        presenter
            .present_with_buffer(&mut out4, std::slice::from_ref(&p_moved), Some((2, 11)), Some(&buf4))
            .unwrap();
        assert!(
            String::from_utf8_lossy(&out4).contains("\x1b]1337;File=inline=1;"),
            "dirty cell inside active Iterm rect must trigger re-emission"
        );

        probe::test_override::set(None);
    }

    #[test]
    fn composer_image_strip_renders_thumbnails_placements_and_removes_on_right_click() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use unicode_width::UnicodeWidthStr;

        crate::theme::init(crate::theme::ThemePreset::CatppuccinMocha, true);
        let b64 = generate_demo_png_base64();
        let loaded = crate::clipboard::LoadedImage {
            mime_type: "image/png".into(),
            byte_len: b64.len(),
            base64_data: b64,
            path: None,
        };

        let mut app = crate::app::App::new(None, "/tmp/agy-tui".into(), None, false, false);
        app.connecting = false;
        app.editor.insert_image_atom("[图片 #1]".into());
        app.pending_images.push(crate::app::PendingImage {
            label: "[图片 #1]".into(),
            image: loaded,
        });

        // 1. Halfblock 终端：输入框内部顶部绘制真彩半块缩略图（▀），高度增加 4 行
        probe::test_override::set(Some(ImageProtocol::Halfblock));
        let mut term = Terminal::new(TestBackend::new(90, 28)).unwrap();
        term.draw(|f| app.render(f)).unwrap();
        assert_eq!(app.last_hits.composer_images.len(), 1);
        assert!(app.last_hits.image_placements.is_empty());
        let tile = app.last_hits.composer_images[0].rect;
        assert_eq!((tile.width, tile.height), (6, 3));
        let buf = term.backend().buffer();
        assert_eq!(buf[(tile.x, tile.y)].symbol(), "▀");

        // 2. Kitty 终端：生成 ComposerTile 放置且不绘制半块字符
        probe::test_override::set(Some(ImageProtocol::Kitty));
        term.draw(|f| app.render(f)).unwrap();
        assert_eq!(app.last_hits.image_placements.len(), 1);
        assert_eq!(app.last_hits.image_placements[0].kind, PlacementKind::ComposerTile);
        assert_eq!(app.last_hits.image_placements[0].rect, tile);

        // 3. 右键点击缩略图：移除待发图片与输入框中的 [图片 #1] 芯片
        let changed = app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: tile.x + 1,
            row: tile.y + 1,
            modifiers: KeyModifiers::NONE,
        });
        assert!(changed);
        assert!(app.pending_images.is_empty());
        assert!(!app.editor.text().contains("[图片 #1]"));
        term.draw(|f| app.render(f)).unwrap();
        assert!(app.last_hits.image_placements.is_empty());

        // 4. 工具条图片：generate_image 完成后自动展示首图，Kitty 模式下收集 ToolInline 放置且弹窗打开时隐藏防穿透
        let mut tool_app = crate::app::App::new(None, "/tmp/agy-tui".into(), None, false, false);
        tool_app.connecting = false;
        tool_app.transcript.push_user("帮我画一张系统架构示意图".into(), Vec::new());
        let gen_id = tool_app.transcript.upsert_tool(
            "call_gen_1".into(),
            Some("generate_image".into()),
            Some("架构示意图".into()),
            Some("other".into()),
            Some("completed".into()),
            None,
            None,
            Vec::new(),
        );
        tool_app.transcript.attach_tool_images(
            gen_id,
            vec![crate::acp::ToolImage {
                path: None,
                mime_type: Some("image/png".into()),
                base64_data: Some(generate_demo_png_base64()),
            }],
        );
        let mut wide = Terminal::new(TestBackend::new(100, 36)).unwrap();
        wide.draw(|f| tool_app.render(f)).unwrap();
        assert!(
            tool_app
                .last_hits
                .image_placements
                .iter()
                .any(|p| p.kind == PlacementKind::ToolInline),
            "generate_image tool should emit ToolInline placement in Kitty mode"
        );
        // 打开 /theme 弹窗后，原生图片放置必须被暂停，防止图像穿透浮在弹窗上方
        tool_app.editor.set_text("/theme");
        tool_app.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            KeyModifiers::NONE,
        ));
        wide.draw(|f| tool_app.render(f)).unwrap();
        assert!(
            tool_app.last_hits.image_placements.is_empty(),
            "native image placements must be suppressed while modal picker is open"
        );

        // 5. Halfblock 模式下工具条默认紧凑显示图片尺寸徽标与「打开原图」入口，点击展开工具后显示半块像素行
        probe::test_override::set(Some(ImageProtocol::Halfblock));
        tool_app.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            KeyModifiers::NONE,
        ));
        wide.draw(|f| tool_app.render(f)).unwrap();
        let buf = wide.backend().buffer();
        let mut text = String::new();
        for y in 0..36u16 {
            let mut x = 0u16;
            while x < 100 {
                let sym = buf[(x, y)].symbol();
                text.push_str(sym);
                x += u16::try_from(sym.width()).unwrap_or(1).max(1);
            }
            text.push('\n');
        }
        assert!(text.contains("PNG 160×96"), "missing image size badge:\n{text}");
        assert!(text.contains("打开原图"), "missing compact open-image action:\n{text}");

        tool_app.transcript.toggle_entry(gen_id);
        wide.draw(|f| tool_app.render(f)).unwrap();
        let buf_exp = wide.backend().buffer();
        let mut text_exp = String::new();
        for y in 0..36u16 {
            let mut x = 0u16;
            while x < 100 {
                let sym = buf_exp[(x, y)].symbol();
                text_exp.push_str(sym);
                x += u16::try_from(sym.width()).unwrap_or(1).max(1);
            }
            text_exp.push('\n');
        }
        assert!(text_exp.contains('▀'), "missing halfblock pixels in expanded tool card:\n{text_exp}");

        probe::test_override::set(None);
    }
}
