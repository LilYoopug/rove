//! Strip charts. A stacked area of eighth blocks for any terminal, and the
//! same picture in pixels for terminals that show images. Samples stay
//! optional: missing is not zero.
use crate::theme::{mix, Fill, Theme};
use ratatui::style::Color;
use ratatui::{buffer::Buffer, layout::Rect, widgets::Widget};

pub struct Chart {
    pub primary: Vec<(f64, f64)>,
    pub secondary: Vec<(f64, f64)>,
    pub start: f64,
    pub end: f64,
    pub upper: f64,
    pub guide: Option<f64>,
}
impl Chart {
    pub fn raster(&self, size: (u32, u32), theme: Theme) -> image::DynamicImage {
        use crate::images::{mix as blend, rgba};
        let (w, h) = size;
        let bg = rgba(theme.bg);
        let mut image = image::RgbaImage::from_pixel(w, h, bg);
        let top = |value: f64| (1. - (value / self.upper.max(1.)).clamp(0., 1.)) * h.saturating_sub(1) as f64;
        for y in [0, h / 2] {
            for x in (0..w).filter(|x| x % 6 < 2) {
                image.put_pixel(x, y, rgba(theme.line));
            }
        }
        let secondary = columns(&self.secondary, self.start, self.end, w as usize);
        let primary = columns(&self.primary, self.start, self.end, w as usize);
        for x in 0..w as usize {
            if let Some(value) = secondary[x] {
                let edge = top(value);
                for y in 0..h {
                    if (y as f64 - edge).abs() < 1.2 {
                        let pixel = image.get_pixel_mut(x as u32, y);
                        *pixel = blend(*pixel, rgba(theme.muted), 0.85);
                    }
                }
            }
            if let Some(value) = primary[x] {
                let edge = top(value);
                for y in 0..h {
                    let pixel = image.get_pixel_mut(x as u32, y);
                    let depth = y as f64 - edge;
                    if depth >= 0. {
                        let level = 1. - y as f64 / h.max(1) as f64;
                        let fill = rgba(mix(theme.accent_dim, theme.accent, theme.chart.0 + theme.chart.1 * level));
                        *pixel = blend(*pixel, fill, 0.9);
                    }
                    if depth.abs() < 1.6 {
                        *pixel = blend(*pixel, rgba(theme.accent), 0.95);
                    }
                }
            }
        }
        if let Some(guide) = self.guide.filter(|g| *g > 0. && *g <= self.upper) {
            let y = top(guide).round() as u32;
            for x in (0..w).filter(|x| x % 10 < 6) {
                image.put_pixel(x, y.min(h.saturating_sub(1)), rgba(theme.amber));
            }
        }
        image::DynamicImage::ImageRgba8(image)
    }
}

/// A round top for a chart a little above `value`, in steps fine enough
/// that the data fills most of the height.
pub fn ceiling(value: f64) -> f64 {
    let value = value.max(1.0) * 1.15;
    let power = 10f64.powf(value.log10().floor());
    [1., 1.2, 1.5, 2., 2.5, 3., 4., 5., 6., 8., 10.]
        .into_iter()
        .map(|v| v * power)
        .find(|v| *v >= value)
        .unwrap_or(value)
}

/// Interpolate short sampling intervals, retain spikes when downsampling, and
/// leave longer gaps blank rather than implying the connection was measured.
pub fn columns(points: &[(f64, f64)], start: f64, end: f64, width: usize) -> Vec<Option<f64>> {
    let mut result: Vec<Option<f64>> = vec![None; width];
    if width == 0 || end <= start {
        return result;
    }
    let scale = width.saturating_sub(1) as f64 / (end - start);
    let mut prev: Option<(f64, f64)> = None;
    for &(time, value) in points {
        if !time.is_finite() || !value.is_finite() || value < 0.0 {
            prev = None;
            continue;
        }
        if let Some((pt, pv)) = prev {
            if time > pt && time - pt <= 2.0 && time >= start && pt <= end {
                let left = ((pt.max(start) - start) * scale).ceil() as usize;
                let right = (((time.min(end) - start) * scale).floor() as usize).min(width - 1);
                for (x, out) in result.iter_mut().enumerate().take(right + 1).skip(left) {
                    let at = start + x as f64 / scale.max(f64::EPSILON);
                    let v = pv + (value - pv) * ((at - pt) / (time - pt)).clamp(0., 1.);
                    *out = Some(out.map_or(v, |old| old.max(v)));
                }
            }
        }
        if time >= start && time <= end {
            let x = (((time - start) * scale).round() as usize).min(width - 1);
            result[x] = Some(result[x].map_or(value, |old| old.max(value)));
        }
        prev = Some((time, value));
    }
    result
}
/// The row (from the top) of a `height`-row chart that holds `value`.
pub fn row_of(value: f64, upper: f64, height: u16) -> u16 {
    let h = height.max(1) as f64;
    let filled = ((value / upper.max(f64::EPSILON)).clamp(0., 1.) * h).floor() as u16;
    height.saturating_sub(1).saturating_sub(filled.min(height.saturating_sub(1)))
}
const LOWER: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// The cell chart. The primary series is a violet area: its top edge in the
/// accent, its body a gradient that deepens toward the floor (two xterm-256
/// colours, or a shaded body under an accent edge with fewer colours). The
/// secondary series (a total that includes it) is a fine dotted line above
/// it. A guide value (the RAM budget) is a dashed amber rule when in range.
pub struct History<'a> {
    pub primary: &'a [(f64, f64)],
    pub secondary: &'a [(f64, f64)],
    pub start: f64,
    pub end: f64,
    pub upper: f64,
    pub guide: Option<f64>,
    pub theme: Theme,
    /// How the area is coloured for this terminal.
    pub fill: Fill,
}
/// Braille dots of a line through `points`, two columns and four rows per cell.
fn dots(points: &[(f64, f64)], start: f64, end: f64, upper: f64, w: usize, h: usize) -> Vec<u8> {
    const BIT: [[u8; 2]; 4] = [[0, 3], [1, 4], [2, 5], [6, 7]];
    let mut cells = vec![0u8; w * h];
    let rows = h * 4;
    let mut previous: Option<usize> = None;
    for (sx, value) in columns(points, start, end, w * 2).into_iter().enumerate() {
        let Some(value) = value else {
            previous = None;
            continue;
        };
        let row = ((1. - (value / upper.max(f64::EPSILON)).clamp(0., 1.)) * (rows - 1) as f64).round() as usize;
        let (low, high) = previous.map_or((row, row), |p| (p.min(row), p.max(row)));
        for r in low..=high {
            cells[r / 4 * w + sx / 2] |= 1 << BIT[r % 4][sx % 2];
        }
        previous = Some(row);
    }
    cells
}
impl Widget for History<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let t = self.theme;
        let (w, h) = (area.width as usize, area.height as usize);
        let primary = columns(self.primary, self.start, self.end, w);
        let total = dots(self.secondary, self.start, self.end, self.upper.max(1.), w, h);
        let eighths = |v: f64| ((v / self.upper.max(1.)).clamp(0., 1.) * (h * 8) as f64).round() as usize;
        let grid = [0, row_of(self.upper / 2., self.upper, area.height)];
        let guide = self
            .guide
            .filter(|g| *g > 0. && *g < self.upper)
            .map(|g| row_of(g, self.upper, area.height));
        let (base, rise) = t.chart;
        let top_colour = match self.fill {
            Fill::TwoTone { top, .. } => Color::Indexed(top),
            _ => t.accent,
        };
        let total_colour = if self.fill == Fill::Flat { t.faint } else { t.muted };
        for x in 0..w {
            let a = primary[x].map(eighths);
            for y in 0..h {
                let below = (h - 1 - y) * 8;
                let fa = a.map_or(0, |v| v.saturating_sub(below).min(8));
                let level = 1. - y as f64 / h as f64;
                let Some(cell) = buf.cell_mut((area.x + x as u16, area.y + y as u16)) else {
                    continue;
                };
                cell.set_bg(t.bg);
                let line = total[y * w + x];
                if fa > 0 {
                    // The cell holding the top edge, then the body below it.
                    if a.is_some_and(|v| v <= below + 8) {
                        cell.set_char(LOWER[fa]).set_fg(top_colour);
                    } else {
                        match self.fill {
                            Fill::Gradient => cell.set_char('█').set_fg(mix(t.accent_dim, t.accent, base + rise * level)),
                            Fill::TwoTone { body, .. } => cell.set_char('█').set_fg(Color::Indexed(body)),
                            Fill::Flat => cell.set_char('░').set_fg(t.faint),
                        };
                    }
                } else if line != 0 {
                    cell.set_char(char::from_u32(0x2800 + line as u32).unwrap_or(' ')).set_fg(total_colour);
                } else if guide == Some(y as u16) {
                    cell.set_char('╌').set_fg(t.amber);
                } else if grid.contains(&(y as u16)) {
                    cell.set_char('┈').set_fg(t.line);
                } else {
                    cell.set_char(' ');
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resampling_keeps_spikes_and_missing_intervals() {
        let data = [(0., 1.), (0.1, 100.), (0.2, 1.), (8., 3.)];
        let out = columns(&data, 0., 10., 10);
        assert_eq!(out[0], Some(100.));
        assert!(out[3..7].iter().all(Option::is_none));
        assert!(columns(&[], 0., 1., 10).iter().all(Option::is_none));
    }
    #[test]
    fn supports_single_columns_invalid_data_and_useful_scales() {
        assert_eq!(columns(&[(0., 8.)], 0., 1., 1), vec![Some(8.)]);
        assert_eq!(columns(&[(0., f64::NAN)], 0., 1., 2), vec![None, None]);
        assert_eq!(ceiling(42.), 50.);
        assert!(ceiling(128.) > 128.);
        assert_eq!(ceiling(210.), 250.);
        assert_eq!(ceiling(17.), 20.);
    }
    #[test]
    fn the_area_holds_the_client_and_a_dotted_line_the_total() {
        let primary = [(0., 40.), (1., 40.), (2., 40.)];
        let secondary = [(0., 60.), (1., 60.), (2., 60.)];
        let area = Rect::new(0, 0, 3, 4);
        let mut buf = Buffer::empty(area);
        History {
            primary: &primary,
            secondary: &secondary,
            start: 0.,
            end: 2.,
            upper: 80.,
            guide: Some(70.),
            theme: crate::theme::THEMES[0],
            fill: Fill::Gradient,
        }
        .render(area, &mut buf);
        let column: Vec<String> = (0..4).map(|y| buf[(1, y)].symbol().to_owned()).collect();
        // 40 of 80 fills two rows; the total, 60, is a braille line in the row above.
        assert_eq!(column[2], "█");
        assert_eq!(column[3], "█");
        assert!(column[1].chars().all(|c| ('\u{2801}'..='\u{28ff}').contains(&c)), "{column:?}");
        assert_eq!(column[0], "╌");
        assert_eq!(row_of(80., 80., 4), 0);
        assert_eq!(row_of(0., 80., 4), 3);
        // The top edge is the accent; the body deepens toward the floor in
        // 24-bit colour, is one quiet colour in 256, and shaded with fewer.
        let t = crate::theme::THEMES[0];
        assert_eq!(buf[(1, 2)].fg, t.accent);
        assert!(matches!(buf[(1, 3)].fg, Color::Rgb(..)) && buf[(1, 3)].fg != t.accent);
        let tall = Rect::new(0, 0, 3, 6);
        for (fill, body, body_fg, top_fg) in [
            (Fill::Flat, "░", t.faint, t.accent),
            (Fill::TwoTone { top: 99, body: 60 }, "█", Color::Indexed(60), Color::Indexed(99)),
        ] {
            let mut buf = Buffer::empty(tall);
            History { primary: &[(0., 50.), (2., 50.)], secondary: &[], start: 0., end: 2., upper: 80., guide: None, theme: t, fill }
                .render(tall, &mut buf);
            assert_eq!(buf[(1, 5)].symbol(), body);
            assert_eq!(buf[(1, 5)].fg, body_fg);
            assert_eq!(buf[(1, 2)].symbol(), "▆");
            assert_eq!(buf[(1, 2)].fg, top_fg);
        }
        let empty = [(0., 1.)];
        let mut buf = Buffer::empty(area);
        History { primary: &empty, secondary: &[], start: 5., end: 9., upper: 10., guide: None, theme: crate::theme::THEMES[0], fill: Fill::Flat }
            .render(area, &mut buf);
        assert!(buf.content.iter().all(|c| matches!(c.symbol(), " " | "┈")));
    }
}
