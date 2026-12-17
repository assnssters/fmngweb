use std::{collections::HashMap, sync::Arc, time::Duration};

use egui::{Color32, FontId, Galley, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};

pub(crate) const BACKGROUND: Color32 = Color32::from_rgb(17, 20, 27);
const FOREGROUND: Color32 = Color32::from_rgb(220, 225, 233);
const MAX_GLYPHS: usize = 2048;

const ANSI: [Color32; 16] = [
    Color32::from_rgb(24, 27, 34),
    Color32::from_rgb(220, 85, 85),
    Color32::from_rgb(113, 190, 110),
    Color32::from_rgb(218, 184, 96),
    Color32::from_rgb(100, 155, 225),
    Color32::from_rgb(185, 128, 220),
    Color32::from_rgb(94, 187, 197),
    Color32::from_rgb(200, 205, 214),
    Color32::from_rgb(102, 111, 128),
    Color32::from_rgb(255, 122, 122),
    Color32::from_rgb(156, 223, 143),
    Color32::from_rgb(246, 218, 143),
    Color32::from_rgb(146, 189, 255),
    Color32::from_rgb(215, 168, 255),
    Color32::from_rgb(143, 222, 230),
    Color32::from_rgb(248, 249, 252),
];

pub(crate) fn color(color: vt100::Color, default: Color32, bold: bool) -> Color32 {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(index) => match index {
            0..=15 => ANSI[usize::from(if bold && index < 8 { index + 8 } else { index })],
            16..=231 => {
                let value = index - 16;
                let channel = |value: u8| if value == 0 { 0 } else { 55 + 40 * value };
                Color32::from_rgb(
                    channel(value / 36),
                    channel(value / 6 % 6),
                    channel(value % 6),
                )
            }
            232..=255 => {
                let value = 8 + (index - 232) * 10;
                Color32::from_gray(value)
            }
        },
    }
}

fn cell_colors(cell: &vt100::Cell) -> (Color32, Color32) {
    let mut fg = color(cell.fgcolor(), FOREGROUND, cell.bold());
    let mut bg = color(cell.bgcolor(), BACKGROUND, false);
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.dim() {
        fg = Color32::from_rgb(
            ((u16::from(fg.r()) + u16::from(bg.r())) / 2) as u8,
            ((u16::from(fg.g()) + u16::from(bg.g())) / 2) as u8,
            ((u16::from(fg.b()) + u16::from(bg.b())) / 2) as u8,
        );
    }
    (fg, bg)
}

#[derive(Default)]
pub(crate) struct Renderer {
    glyphs: HashMap<(String, bool), Arc<Galley>>,
    pixels_per_point: f32,
    font_size: f32,
}

impl Renderer {
    pub fn cell_size(ui: &egui::Ui, font: &FontId) -> Vec2 {
        ui.fonts_mut(|fonts| {
            egui::vec2(
                fonts.glyph_width(font, 'M').max(1.0),
                fonts.row_height(font).ceil().max(1.0),
            )
        })
    }

    fn glyph(&mut self, painter: &Painter, text: &str, italic: bool, font: &FontId) -> Arc<Galley> {
        let key = (text.to_owned(), italic);
        if let Some(galley) = self.glyphs.get(&key) {
            return Arc::clone(galley);
        }
        let job = egui::text::LayoutJob::single_section(
            key.0.clone(),
            egui::TextFormat {
                font_id: font.clone(),
                color: Color32::PLACEHOLDER,
                italics: italic,
                ..Default::default()
            },
        );
        let galley = painter.layout_job(job);
        if self.glyphs.len() < MAX_GLYPHS {
            self.glyphs.insert(key, Arc::clone(&galley));
        }
        galley
    }

    pub fn show(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        screen: &vt100::Screen,
        font: &FontId,
        cell: Vec2,
        focused: bool,
    ) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let scale = ui.ctx().pixels_per_point();
        if self.font_size != font.size || self.pixels_per_point != scale {
            self.glyphs.clear();
            self.font_size = font.size;
            self.pixels_per_point = scale;
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, BACKGROUND);
        let (rows, cols) = screen.size();
        let rows = rows.get().min(super::MAX_ROWS);
        let cols = cols.get().min(super::MAX_COLS);
        let clip = painter.clip_rect();
        // Do not shape offscreen cells, even when a parent clips this widget.
        let first_row = ((clip.top() - rect.top()) / cell.y).floor().max(0.0) as u16;
        let last_row = (((clip.bottom() - rect.top()) / cell.y).ceil().max(0.0) as u16).min(rows);
        let first_col = ((clip.left() - rect.left()) / cell.x).floor().max(0.0) as u16;
        let last_col = (((clip.right() - rect.left()) / cell.x).ceil().max(0.0) as u16).min(cols);

        // Paint every background before glyphs, including wide continuations.
        // Merge background runs to keep shapes bounded on large solid screens.
        for row in first_row..last_row {
            let mut run_start = first_col;
            let mut run_color = BACKGROUND;
            for col in first_col..=last_col {
                let next_color = if col == last_col {
                    BACKGROUND
                } else {
                    screen
                        .cell(row, col)
                        .map_or(BACKGROUND, |cell| cell_colors(cell).1)
                };
                if col == first_col {
                    run_color = next_color;
                }
                if next_color != run_color || col == last_col {
                    if run_color != BACKGROUND {
                        let origin = rect.min
                            + egui::vec2(f32::from(run_start) * cell.x, f32::from(row) * cell.y);
                        painter.rect_filled(
                            Rect::from_min_size(
                                origin,
                                egui::vec2(f32::from(col - run_start) * cell.x, cell.y),
                            ),
                            0.0,
                            run_color,
                        );
                    }
                    run_start = col;
                    run_color = next_color;
                }
            }
        }
        for row in first_row..last_row {
            for col in first_col.saturating_sub(1)..last_col {
                let Some(terminal_cell) = screen.cell(row, col) else {
                    continue;
                };
                if terminal_cell.is_wide_continuation() {
                    continue;
                }
                let (fg, _) = cell_colors(terminal_cell);
                let origin =
                    rect.min + egui::vec2(f32::from(col) * cell.x, f32::from(row) * cell.y);
                let width = cell.x * if terminal_cell.is_wide() { 2.0 } else { 1.0 };
                let cell_rect = Rect::from_min_size(origin, egui::vec2(width, cell.y));
                if terminal_cell.has_contents() && terminal_cell.contents() != " " {
                    let glyph = self.glyph(
                        &painter,
                        terminal_cell.contents(),
                        terminal_cell.italic(),
                        font,
                    );
                    let pos = origin + egui::vec2(0.0, (cell.y - glyph.size().y).max(0.0) / 2.0);
                    let cell_painter = painter.with_clip_rect(cell_rect.intersect(clip));
                    cell_painter.galley(pos, Arc::clone(&glyph), fg);
                    if terminal_cell.bold() {
                        // egui's bundled monospace face has no bold variant.
                        cell_painter.galley(pos + egui::vec2(0.5, 0.0), glyph, fg);
                    }
                }
                if terminal_cell.underline() {
                    let y = cell_rect.bottom() - 2.0;
                    painter.line_segment(
                        [
                            Pos2::new(cell_rect.left(), y),
                            Pos2::new(cell_rect.right(), y),
                        ],
                        Stroke::new(1.0_f32, fg),
                    );
                }
            }
        }
        if screen.scrollback() == 0 && !screen.hide_cursor() {
            let (row, col) = screen.cursor_position();
            if row < rows && col < cols {
                let cursor_rect = Rect::from_min_size(
                    rect.min + egui::vec2(f32::from(col) * cell.x, f32::from(row) * cell.y),
                    cell,
                );
                self.cursor(ui, &painter, cursor_rect, screen.cursor_style(), focused);
            }
        }
    }

    fn cursor(
        &self,
        ui: &egui::Ui,
        painter: &Painter,
        rect: Rect,
        style: vt100::CursorStyle,
        focused: bool,
    ) {
        use vt100::CursorStyle;
        let blink = matches!(
            style,
            CursorStyle::Default
                | CursorStyle::BlinkBlock
                | CursorStyle::BlinkUnderline
                | CursorStyle::BlinkVerticalBar
        );
        if focused && blink {
            let phase = ui.input(|input| input.time).rem_euclid(1.0);
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(if phase < 0.5 {
                    0.5 - phase
                } else {
                    1.0 - phase
                }));
            if phase >= 0.5 {
                return;
            }
        }
        let color = Color32::from_rgb(172, 203, 247);
        if !focused {
            painter.rect_stroke(
                rect.shrink(0.5),
                0.0,
                Stroke::new(1.0_f32, color.gamma_multiply(0.5)),
                StrokeKind::Inside,
            );
            return;
        }
        match style {
            CursorStyle::BlinkUnderline | CursorStyle::SteadyUnderline => {
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 2.0), rect.max),
                    0.0,
                    color,
                );
            }
            CursorStyle::BlinkVerticalBar | CursorStyle::SteadyVerticalBar => {
                painter.rect_filled(
                    Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
                    0.0,
                    color,
                );
            }
            _ => {
                painter.rect_filled(rect, 0.0, color.gamma_multiply(0.35));
                painter.rect_stroke(
                    rect.shrink(0.5),
                    0.0,
                    Stroke::new(1.0_f32, color),
                    StrokeKind::Inside,
                );
            }
        }
    }
}
