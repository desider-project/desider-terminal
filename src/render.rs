//! Cairo/Pango rendering of the terminal grid.

use gtk4 as gtk;
use gtk4::cairo;
use gtk4::pango;
use gtk4::prelude::*;
use pangocairo::functions as pc;

use crate::terminal::{CellSnapshot, Terminal};

pub const PAD: f64 = 8.0;
/// Height of the floating topbar area (6px margin + 34px capsule + 6px
/// margin).  The capsule is 32px of content plus a 1px border on each side.
/// Active viewport rows start below it; scrollback context rows from above the
/// viewport are drawn in the topbar area and show through its translucency.
pub const TOPBAR_INSET: f64 = 46.0;

const DEFAULT_FG: (f64, f64, f64) = (0.95, 0.95, 0.95);
const DEFAULT_BG: (f64, f64, f64) = (0.0, 0.0, 0.0);

/// ANSI 16-colour palette tuned for a dark background.
const PALETTE: [(f64, f64, f64); 16] = [
    (0.12, 0.12, 0.12),
    (0.80, 0.25, 0.25),
    (0.35, 0.68, 0.35),
    (0.82, 0.68, 0.28),
    (0.35, 0.55, 0.85),
    (0.62, 0.40, 0.75),
    (0.28, 0.68, 0.70),
    (0.80, 0.80, 0.80),
    (0.45, 0.45, 0.45),
    (0.98, 0.38, 0.38),
    (0.48, 0.85, 0.48),
    (0.98, 0.84, 0.45),
    (0.48, 0.68, 0.98),
    (0.80, 0.55, 0.90),
    (0.40, 0.85, 0.88),
    (0.95, 0.95, 0.95),
];

pub struct Metrics {
    pub cell_w: f64,
    pub cell_h: f64,
    pub text_h: f64,
    pub baseline: f64,
    pub font: pango::FontDescription,
}

pub fn metrics(widget: &gtk::DrawingArea, font_family: &str, font_size: i32) -> Metrics {
    let ctx = widget.pango_context();
    let font = pango::FontDescription::from_string(&format!("{} {}", font_family, font_size));
    let layout = pango::Layout::new(&ctx);
    layout.set_font_description(Some(&font));

    layout.set_text("MMMMMMMMMM");
    let (w, _) = layout.pixel_size();
    let cell_w = (w as f64 / 10.0).max(1.0);

    layout.set_text("Mg");
    let (_, h) = layout.pixel_size();
    let cell_h = (h as f64).max(1.0);
    let baseline = layout.baseline() as f64 / pango::SCALE as f64;

    Metrics {
        cell_w,
        cell_h,
        text_h: h as f64,
        baseline,
        font,
    }
}

pub fn grid_size(width: i32, height: i32, m: &Metrics) -> (u16, u16) {
    let avail_w = (width as f64 - 2.0 * PAD).max(1.0);
    let avail_h = (height as f64 - TOPBAR_INSET - PAD).max(1.0);
    let cols = (avail_w / m.cell_w).floor().max(1.0) as u16;
    let rows = (avail_h / m.cell_h).floor().max(1.0) as u16;
    (rows, cols)
}

fn indexed_color(idx: u8) -> (f64, f64, f64) {
    if idx < 16 {
        return PALETTE[idx as usize];
    }
    if idx < 232 {
        let i = (idx - 16) as u32;
        let r = i / 36;
        let g = (i % 36) / 6;
        let b = i % 6;
        let comp = |v: u32| if v == 0 { 0.0 } else { (55 + 40 * v) as f64 / 255.0 };
        (comp(r), comp(g), comp(b))
    } else {
        let v = (8 + 10 * (idx - 232)) as f64 / 255.0;
        (v, v, v)
    }
}

fn color_rgb(c: vt100::Color) -> Option<(f64, f64, f64)> {
    match c {
        vt100::Color::Default => None,
        vt100::Color::Idx(i) => Some(indexed_color(i)),
        vt100::Color::Rgb(r, g, b) => Some((
            r as f64 / 255.0,
            g as f64 / 255.0,
            b as f64 / 255.0,
        )),
    }
}

fn cell_x(m: &Metrics, col: usize) -> f64 {
    // Snap cell boundaries to whole pixels so adjacent colored cells share an
    // exact edge instead of leaving antialiased seams between background runs.
    (PAD + col as f64 * m.cell_w).round()
}

fn row_span(m: &Metrics, y: f64) -> (f64, f64) {
    let top = y.round();
    let bottom = (y + m.cell_h).round();
    (top, (bottom - top).max(1.0))
}

fn draw_row_backgrounds(
    cr: &cairo::Context,
    m: &Metrics,
    cells: &[CellSnapshot],
    y: f64,
) {
    let (y0, h) = row_span(m, y);
    let len = cells.len();
    for (col, cell) in cells.iter().enumerate() {
        // The second half of a wide character carries default attributes
        // (vt100 clears continuation cells). Its background must come from
        // the wide cell that owns it, otherwise inverse/coloured backgrounds
        // leave a black gap under the right half of every CJK glyph.
        if cell.wide_cont {
            continue;
        }
        let inverse = cell.inverse;
        let mut bg = color_rgb(cell.bg).unwrap_or(DEFAULT_BG);
        if inverse {
            let fg = color_rgb(cell.fg).unwrap_or(DEFAULT_FG);
            bg = fg;
        }
        let bg_opaque = inverse || !matches!(cell.bg, vt100::Color::Default);
        if bg_opaque {
            let span = if cell.wide
                && col + 1 < len
                && cells[col + 1].wide_cont
            {
                2
            } else {
                1
            };
            let x0 = cell_x(m, col);
            let x1 = cell_x(m, col + span);
            if x1 <= x0 {
                continue;
            }
            cr.set_source_rgba(bg.0, bg.1, bg.2, 1.0);
            cr.rectangle(x0, y0, x1 - x0, h);
            let _ = cr.fill();
        }
    }
}

fn draw_row_text(
    cr: &cairo::Context,
    layout: &pango::Layout,
    m: &Metrics,
    cells: &[CellSnapshot],
    y: f64,
    baseline_offset: f64,
) {
    for (col, cell) in cells.iter().enumerate() {
        if cell.wide_cont {
            continue;
        }
        let text = cell.text.as_str();
        if text.is_empty() || text == " " {
            continue;
        }
        let x = PAD + col as f64 * m.cell_w;

        let inverse = cell.inverse;
        let mut fg = color_rgb(cell.fg).unwrap_or(DEFAULT_FG);
        let mut bg = color_rgb(cell.bg).unwrap_or(DEFAULT_BG);
        if inverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        let alpha = if cell.dim { 0.6 } else { 1.0 };

        let mut desc = m.font.clone();
        if cell.bold {
            desc.set_weight(pango::Weight::Bold);
        }
        if cell.italic {
            desc.set_style(pango::Style::Italic);
        }
        layout.set_font_description(Some(&desc));
        layout.set_text(text);
        let layout_baseline = layout.baseline() as f64 / pango::SCALE as f64;
        let ty = y + baseline_offset - layout_baseline;

        cr.set_source_rgba(fg.0, fg.1, fg.2, alpha);
        cr.move_to(x, ty);
        pc::show_layout(cr, layout);

        if cell.underline {
            let w = if cell.wide { m.cell_w * 2.0 } else { m.cell_w };
            cr.set_source_rgba(fg.0, fg.1, fg.2, alpha);
            cr.rectangle(x, y + baseline_offset + 1.5, w, 1.0);
            let _ = cr.fill();
        }
    }
}

pub fn draw(
    cr: &cairo::Context,
    widget: &gtk::DrawingArea,
    term: &mut Terminal,
    width: i32,
    height: i32,
    m: &Metrics,
) {
    let _ = (width, height);
    let hist_wanted = (TOPBAR_INSET / m.cell_h).ceil() as usize;
    let (history, active) = term.snapshot_rows(hist_wanted);
    let pixel_offset = term.scroll_fraction() * m.cell_h;
    let hist_count = history.len();
    let cols = active.first().map(|r| r.len()).unwrap_or(0) as u16;
    let rows = active.len() as u16;
    if rows == 0 || cols == 0 {
        return;
    }

    let ctx = widget.pango_context();
    let layout = pango::Layout::new(&ctx);
    let baseline_offset = (m.cell_h - m.text_h) / 2.0 + m.baseline;

    // Rows from the scrollback sit immediately above the active viewport, in
    // the topbar area. Index 0 is the oldest visible context row.
    let history_y =
        |i: usize| TOPBAR_INSET - (hist_count - i) as f64 * m.cell_h + pixel_offset;
    let active_y = |row: usize| TOPBAR_INSET + row as f64 * m.cell_h + pixel_offset;

    // Backgrounds: history context then active viewport.
    for (i, row) in history.iter().enumerate() {
        draw_row_backgrounds(cr, m, row, history_y(i));
    }
    for (r, row) in active.iter().enumerate() {
        draw_row_backgrounds(cr, m, row, active_y(r));
    }

    // Selection highlight sits above backgrounds and below text.
    if let Some(sel) = term.selection() {
        let (sr, sc) = sel.start;
        let (er, ec) = sel.end;
        cr.set_source_rgba(0.42, 0.62, 1.0, 0.34);
        for row in sr..=er.min(rows.saturating_sub(1)) {
            let c0 = if row == sr { sc } else { 0 };
            let c1 = if row == er { ec } else { cols - 1 };
            if c0 > c1 || c0 >= cols {
                continue;
            }
            let c1 = c1.min(cols - 1);
            let x0 = cell_x(m, c0 as usize);
            let x1 = cell_x(m, (c1 + 1) as usize);
            let (y0, h) = row_span(m, active_y(row as usize));
            if x1 > x0 {
                cr.rectangle(x0, y0, x1 - x0, h);
                let _ = cr.fill();
            }
        }
    }

    // Text: history context then active viewport.
    for (i, row) in history.iter().enumerate() {
        draw_row_text(cr, &layout, m, row, history_y(i), baseline_offset);
    }
    for (r, row) in active.iter().enumerate() {
        draw_row_text(cr, &layout, m, row, active_y(r), baseline_offset);
    }

    if let Some((h_row, start_col, end_col)) = term.hovered_link() {
        if usize::from(h_row) < active.len() && end_col > start_col {
            let x = cell_x(m, usize::from(start_col));
            let w = f64::from(end_col - start_col) * m.cell_w;
            let y = active_y(usize::from(h_row)) + baseline_offset + 1.5;
            cr.set_source_rgba(0.92, 0.94, 0.98, 0.95);
            cr.rectangle(x, y, w, 1.0);
            let _ = cr.fill();
        }
    }

    // Cursor (only when the live viewport is showing).
    let screen = term.screen();
    if !screen.hide_cursor() && !term.is_scrolled() {
        let (crow, ccol) = screen.cursor_position();
        if crow < rows && ccol < cols {
            let x = PAD + ccol as f64 * m.cell_w;
            let y = active_y(crow as usize);
            let x0 = cell_x(m, ccol as usize);
            let x1 = cell_x(m, (ccol + 1) as usize);
            let (y0, h) = row_span(m, y);
            cr.set_source_rgba(DEFAULT_FG.0, DEFAULT_FG.1, DEFAULT_FG.2, 0.78);
            if x1 > x0 {
                cr.rectangle(x0, y0, x1 - x0, h);
                let _ = cr.fill();
            }

            if let Some(cell) = screen.cell(crow, ccol) {
                let text = cell.contents();
                if !text.is_empty() && text != " " && !cell.is_wide_continuation() {
                    let mut desc = m.font.clone();
                    if cell.bold() {
                        desc.set_weight(pango::Weight::Bold);
                    }
                    if cell.italic() {
                        desc.set_style(pango::Style::Italic);
                    }
                    layout.set_font_description(Some(&desc));
                    layout.set_text(text);
                    let layout_baseline = layout.baseline() as f64 / pango::SCALE as f64;
                    cr.set_source_rgb(0.0, 0.0, 0.0);
                    cr.move_to(x, y + baseline_offset - layout_baseline);
                    pc::show_layout(cr, &layout);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::CellSnapshot;

    fn metrics() -> Metrics {
        Metrics {
            cell_w: 9.6,
            cell_h: 17.6,
            text_h: 14.0,
            baseline: 11.0,
            font: pango::FontDescription::from_string("Monospace 12"),
        }
    }

    fn cell(bg: vt100::Color) -> CellSnapshot {
        CellSnapshot {
            text: String::new(),
            fg: vt100::Color::Default,
            bg,
            bold: false,
            italic: false,
            underline: false,
            dim: false,
            inverse: false,
            wide: false,
            wide_cont: false,
        }
    }

    fn pixel(surface: &mut cairo::ImageSurface, x: usize, y: usize) -> [u8; 3] {
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let i = y * stride + x * 4;
        [data[i], data[i + 1], data[i + 2]]
    }

    #[test]
    fn adjacent_background_cells_have_no_seams() {
        let m = metrics();
        let width = 110;
        let height = 30;
        let mut surface =
            cairo::ImageSurface::create(cairo::Format::Rgb24, width, height).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            cr.paint().unwrap();

            // Alternating colors exercise both equal and different neighbors;
            // fractional cell sizes used to leave antialiased grid seams.
            let cells: Vec<_> = (0..8)
                .map(|i| {
                    cell(vt100::Color::Idx(if i % 2 == 0 { 4 } else { 1 }))
                })
                .collect();
            draw_row_backgrounds(&cr, &m, &cells, 3.3);
            // Second row underneath: checks horizontal seams between rows.
            draw_row_backgrounds(&cr, &m, &cells, 3.3 + m.cell_h);
        }

        let x0 = cell_x(&m, 0) as usize;
        let x1 = cell_x(&m, 8) as usize;
        let row = 10;
        let blue = pixel(&mut surface, x0 + 2, row);
        let red = pixel(&mut surface, x0 + 14, row);
        assert_ne!(blue, [0, 0, 0]);
        assert_ne!(red, [0, 0, 0]);
        assert_ne!(blue, red);

        for y in 3..29 {
            for x in x0..x1 {
                let p = pixel(&mut surface, x, y);
                assert!(
                    p == blue || p == red,
                    "seam pixel at ({x},{y}): {p:?} (blue={blue:?}, red={red:?})"
                );
            }
        }
    }

    #[test]
    fn wide_char_background_covers_continuation_cell() {
        let m = metrics();
        let mut surface =
            cairo::ImageSurface::create(cairo::Format::Rgb24, 80, 30).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            cr.paint().unwrap();

            let mut wide = cell(vt100::Color::Default);
            wide.text = "中".into();
            wide.inverse = true;
            wide.wide = true;
            // Continuation cells are cleared to default attributes by vt100.
            let mut cont = cell(vt100::Color::Default);
            cont.wide_cont = true;
            let tail = cell(vt100::Color::Default);
            draw_row_backgrounds(&cr, &m, &[wide, cont, tail], 3.3);
        }

        let x0 = cell_x(&m, 0) as usize + 1;
        let x1 = cell_x(&m, 2) as usize - 1;
        let y = 10;
        let white = pixel(&mut surface, x0, y);
        assert_eq!(white, [243, 243, 243]);
        // The whole 2-cell span, including the continuation cell, is filled.
        for x in x0..=x1 {
            let p = pixel(&mut surface, x, y);
            assert_eq!(p, white, "gap under wide glyph at x={x}");
        }
        assert_eq!(pixel(&mut surface, cell_x(&m, 2) as usize, y), [0, 0, 0]);
    }
}
