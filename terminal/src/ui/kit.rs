//! Instrument parts: a hairline grid whose lines join where modules meet
//! (rounded at its outer corners), line gauges, sparklines, thin numerals
//! and the text helpers every module shares.
use super::*;
use ratatui::buffer::Buffer;

const L: u8 = 1;
const R: u8 = 2;
const U: u8 = 4;
const D: u8 = 8;

/// Module borders drawn as one grid: shared edges merge and crossings become
/// the right junction (├ ┬ ┼ ...), so adjacent modules never show doubled lines.
pub(super) struct Lines {
    area: Rect,
    cells: Vec<u8>,
}
impl Lines {
    pub(super) fn new(area: Rect) -> Self {
        Self {
            area,
            cells: vec![0; area.width as usize * area.height as usize],
        }
    }
    fn mark(&mut self, x: u16, y: u16, bits: u8) {
        if x >= self.area.x && y >= self.area.y && x < self.area.right() && y < self.area.bottom() {
            let i = (y - self.area.y) as usize * self.area.width as usize + (x - self.area.x) as usize;
            self.cells[i] |= bits;
        }
    }
    pub(super) fn hline(&mut self, x0: u16, x1: u16, y: u16) {
        for x in x0..=x1 {
            let mut bits = 0;
            if x > x0 {
                bits |= L;
            }
            if x < x1 {
                bits |= R;
            }
            self.mark(x, y, if x0 == x1 { L | R } else { bits });
        }
    }
    pub(super) fn vline(&mut self, x: u16, y0: u16, y1: u16) {
        for y in y0..=y1 {
            let mut bits = 0;
            if y > y0 {
                bits |= U;
            }
            if y < y1 {
                bits |= D;
            }
            self.mark(x, y, if y0 == y1 { U | D } else { bits });
        }
    }
    /// The border of `r`, which includes its own edge cells.
    pub(super) fn rect(&mut self, r: Rect) {
        if r.width < 2 || r.height < 2 {
            return;
        }
        let (right, bottom) = (r.right() - 1, r.bottom() - 1);
        self.hline(r.x, right, r.y);
        self.hline(r.x, right, bottom);
        self.vline(r.x, r.y, bottom);
        self.vline(right, r.y, bottom);
    }
    pub(super) fn render(&self, buf: &mut Buffer, color: Color) {
        for (i, bits) in self.cells.iter().enumerate() {
            if *bits == 0 {
                continue;
            }
            let x = self.area.x + (i % self.area.width as usize) as u16;
            let y = self.area.y + (i / self.area.width as usize) as u16;
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_char(glyph(*bits)).set_fg(color);
            }
        }
    }
}
fn glyph(bits: u8) -> char {
    match bits {
        b if b == L | R | U | D => '┼',
        b if b == L | R | D => '┬',
        b if b == L | R | U => '┴',
        b if b == U | D | R => '├',
        b if b == U | D | L => '┤',
        b if b == R | D => '╭',
        b if b == L | D => '╮',
        b if b == R | U => '╰',
        b if b == L | U => '╯',
        b if b & (U | D) != 0 && b & (L | R) == 0 => '│',
        _ => '─',
    }
}
/// Recolour the edge of `r` (already drawn), keeping the joined glyphs.
pub(super) fn outline(buf: &mut Buffer, r: Rect, color: Color) {
    if r.width < 2 || r.height < 2 {
        return;
    }
    for x in r.x..r.right() {
        for y in [r.y, r.bottom() - 1] {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_fg(color);
            }
        }
    }
    for y in r.y..r.bottom() {
        for x in [r.x, r.right() - 1] {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_fg(color);
            }
        }
    }
}
/// Text set into a border row, padded by one space on each side.
pub(super) fn title(frame: &mut Frame, x: u16, y: u16, max: u16, spans: Vec<Span<'static>>) -> u16 {
    let mut line = vec![Span::raw(" ")];
    line.extend(spans);
    line.push(Span::raw(" "));
    let line = Line::from(line);
    let width = (line.width() as u16).min(max);
    frame.render_widget(Paragraph::new(line), Rect::new(x, y, width, 1));
    width
}
/// Right-aligned border text ending `pad` cells before `right`.
pub(super) fn title_right(frame: &mut Frame, right: u16, y: u16, spans: Vec<Span<'static>>) -> Rect {
    let mut line = vec![Span::raw(" ")];
    line.extend(spans);
    line.push(Span::raw(" "));
    let line = Line::from(line);
    let width = line.width() as u16;
    let x = right.saturating_sub(width);
    let r = Rect::new(x, y, width, 1);
    frame.render_widget(Paragraph::new(line), r);
    r
}

/// A line gauge: heavy rule for the level, light rule for the rest, with
/// half-cell steps.
pub(super) fn gauge(ratio: f64, width: u16, fill: Color, track: Color) -> Vec<Span<'static>> {
    let width = width as usize;
    if width == 0 {
        return vec![];
    }
    let halves = ((ratio.clamp(0., 1.) * width as f64 * 2.).round() as usize).min(width * 2);
    let full = halves / 2;
    let half = halves % 2 == 1;
    let rest = width - full - usize::from(half);
    let mut spans = vec![span("━".repeat(full), fill)];
    if half {
        spans.push(span("╸", fill));
    }
    spans.push(span("─".repeat(rest), track));
    spans
}
/// One row of eighth blocks between `low` and `high`. Missing samples stay blank.
pub(super) fn sparkline(values: &[Option<f64>], low: f64, high: f64) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let range = (high - low).max(f64::EPSILON);
    values
        .iter()
        .map(|v| match v {
            Some(v) if v.is_finite() => BARS[(((v - low) / range).clamp(0., 1.) * 7.).round() as usize],
            _ => ' ',
        })
        .collect()
}
/// Sparkline bounds with room around the data, so a steady series sits
/// mid-height and a spike stands out.
pub(super) fn spark_range(values: &[Option<f64>]) -> (f64, f64) {
    let seen: Vec<f64> = values.iter().flatten().copied().filter(|v| v.is_finite()).collect();
    let (lo, hi) = seen.iter().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
    if seen.is_empty() {
        return (0., 1.);
    }
    let pad = ((hi - lo) * 0.6).max(hi.abs() * 0.15).max(1.);
    ((lo - pad).max(0.), hi + pad * 0.3)
}

/// Thin numerals drawn with box-drawing lines: three rows tall, digits
/// three cells wide, one space between glyphs.
pub(super) fn numeral(c: char) -> Option<[&'static str; 3]> {
    Some(match c {
        '0' => ["╭─╮", "│ │", "╰─╯"],
        '1' => ["╶╮ ", " │ ", "╶┴╴"],
        '2' => ["╶─╮", "╭─╯", "╰─╴"],
        '3' => ["╶─╮", " ─┤", "╶─╯"],
        '4' => ["╷ ╷", "╰─┤", "  ╵"],
        '5' => ["╭─╴", "╰─╮", "╶─╯"],
        '6' => ["╭─╴", "├─╮", "╰─╯"],
        '7' => ["╶─╮", "  │", "  ╵"],
        '8' => ["╭─╮", "├─┤", "╰─╯"],
        '9' => ["╭─╮", "╰─┤", "╶─╯"],
        '.' => [" ", " ", "•"],
        ':' => [" ", ":", " "],
        '-' => ["   ", "╶─╴", "   "],
        _ => return None,
    })
}
/// The three rows of `text` in numerals, or None when a character has none.
pub(super) fn numerals(text: &str) -> Option<[String; 3]> {
    let mut rows: [String; 3] = Default::default();
    for (i, c) in text.chars().enumerate() {
        let glyph = numeral(c)?;
        for (row, part) in rows.iter_mut().zip(glyph) {
            if i > 0 {
                row.push(' ');
            }
            row.push_str(part);
        }
    }
    Some(rows)
}
pub(super) fn numerals_width(text: &str) -> Option<u16> {
    numerals(text).map(|rows| rows[0].chars().count() as u16)
}
/// What the numerals show for a figure with its unit in `width` cells: the
/// figure, or its whole part when the decimals don't fit ("181" for
/// 181.7 MB); None when neither fits.
pub(super) fn big_figure(figure: &str, unit: &str, width: u16) -> Option<String> {
    let unit_w = if unit.is_empty() { 0 } else { unit.chars().count() as u16 + 1 };
    let whole = figure.split('.').next().unwrap_or(figure).to_owned();
    [figure.to_owned(), whole]
        .into_iter()
        .find(|text| numerals_width(text).is_some_and(|w| w + unit_w <= width))
}
pub(super) fn draw_numerals(frame: &mut Frame, x: u16, y: u16, text: &str, color: Color) {
    if let Some(rows) = numerals(text) {
        for (n, row) in rows.into_iter().enumerate() {
            let width = row.chars().count() as u16;
            frame.render_widget(Paragraph::new(span(row, color)), Rect::new(x, y + n as u16, width, 1));
        }
    }
}

/// `15,565`
pub(super) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
/// Fit text to `width` display cells, ending with `…` when cut.
pub(super) fn fit(text: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let total: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
    if total <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

/// `label ········ value`: dotted leaders in `faint` when the gap between
/// a label and its value is 6 cells or more, plain space otherwise.
pub(super) fn leaders(label: Vec<Span<'static>>, value: Vec<Span<'static>>, width: usize, faint: Color) -> Line<'static> {
    let used = Line::from(label.clone()).width() + Line::from(value.clone()).width();
    let gap = width.saturating_sub(used);
    let mut spans = label;
    if gap >= 6 {
        spans.push(Span::raw(" "));
        spans.push(span("·".repeat(gap - 2), faint));
        spans.push(Span::raw(" "));
    } else {
        spans.push(Span::raw(" ".repeat(gap)));
    }
    spans.extend(value);
    Line::from(spans)
}

/// A game name as shown: pictographs, variation selectors and joiners are
/// dropped (terminals disagree about their width, which pushes a row out of
/// its column), spaces they leave are folded. The second value maps each
/// original character to its shown position, for match highlights.
pub(super) fn plain(text: &str) -> (String, Vec<Option<usize>>) {
    use unicode_width::UnicodeWidthChar;
    let mut out = String::new();
    let mut map = Vec::new();
    let mut shown = 0usize;
    let mut last_space = true;
    for c in text.chars() {
        let cp = c as u32;
        let drop = matches!(cp, 0xFE00..=0xFE0F | 0x200D | 0x20E3 | 0xE0020..=0xE007F | 0x1F3FB..=0x1F3FF)
            || (0x1F000..=0x1FAFF).contains(&cp)
            || ((0x2300..=0x2BFF).contains(&cp) && c.width() == Some(2));
        if drop || (c == ' ' && last_space) {
            map.push(None);
            continue;
        }
        last_space = c == ' ';
        out.push(c);
        map.push(Some(shown));
        shown += 1;
    }
    let trimmed = out.trim_end().to_owned();
    if trimmed.is_empty() {
        return (text.to_owned(), (0..text.chars().count()).map(Some).collect());
    }
    let len = trimmed.chars().count();
    (trimmed, map.into_iter().map(|m| m.filter(|i| *i < len)).collect())
}
pub(super) fn name(text: &str) -> String {
    plain(text).0
}

/// Break text into rows of at most `width` cells, at a space when one is
/// near; at most `max` rows, the last ending with `…` when text remains.
pub(super) fn wrap(text: &str, width: usize, max: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let width = width.max(4);
    let mut rows: Vec<String> = Vec::new();
    let mut rest: Vec<char> = text.chars().collect();
    while !rest.is_empty() && rows.len() < max {
        let mut used = 0;
        let mut cut = rest.len();
        for (i, c) in rest.iter().enumerate() {
            let w = c.width().unwrap_or(0);
            if used + w > width {
                cut = i;
                break;
            }
            used += w;
        }
        if cut < rest.len() {
            if let Some(space) = rest[..cut].iter().rposition(|c| *c == ' ').filter(|p| *p > cut / 2) {
                cut = space + 1;
            }
        }
        let piece: String = rest[..cut.max(1)].iter().collect();
        rest.drain(..cut.max(1));
        rows.push(piece.trim_end().to_owned());
    }
    if !rest.is_empty() {
        if let Some(last) = rows.last_mut() {
            let mut chars: Vec<char> = last.chars().collect();
            while chars.iter().map(|c| c.width().unwrap_or(0)).sum::<usize>() + 1 > width {
                chars.pop();
            }
            *last = chars.into_iter().collect::<String>().trim_end().to_owned() + "…";
        }
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows
}

/// Cut a line of spans to `width` cells, ending with `…` when cut.
pub(super) fn clip(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    use unicode_width::UnicodeWidthStr;
    let total: usize = spans.iter().map(|s| s.content.width()).sum();
    if total <= width {
        return spans;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let w = s.content.width();
        if used + w < width {
            used += w;
            out.push(s);
        } else {
            let room = width.saturating_sub(used);
            if room > 0 {
                let style = s.style;
                let text = fit(&s.content, room);
                out.push(Span::styled(text, style));
            }
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_lines_join_where_modules_share_an_edge() {
        let area = Rect::new(0, 0, 9, 5);
        let mut lines = Lines::new(area);
        lines.rect(Rect::new(0, 0, 5, 5));
        lines.rect(Rect::new(4, 0, 5, 3));
        lines.rect(Rect::new(4, 2, 5, 3));
        let mut buf = Buffer::empty(area);
        lines.render(&mut buf, Color::Reset);
        let rows: Vec<String> = (0..5)
            .map(|y| (0..9).map(|x| buf[(x, y)].symbol().to_owned()).collect())
            .collect();
        assert_eq!(rows, ["╭───┬───╮", "│   │   │", "│   ├───┤", "│   │   │", "╰───┴───╯"]);
    }
    #[test]
    fn gauges_fill_in_half_cells_and_keep_their_width() {
        let text = |r| gauge(r, 10, Color::Reset, Color::Reset).iter().map(|s| s.content.to_string()).collect::<String>();
        assert_eq!(text(0.0), "──────────");
        assert_eq!(text(0.25), "━━╸───────");
        assert_eq!(text(1.0), "━━━━━━━━━━");
        assert_eq!(text(7.0), "━━━━━━━━━━");
    }
    #[test]
    fn numerals_are_distinct_evenly_wide_and_drop_decimals_before_giving_up() {
        let digits: std::collections::HashSet<_> = ('0'..='9').map(|c| numeral(c).unwrap()).collect();
        assert_eq!(digits.len(), 10);
        for c in '0'..='9' {
            assert!(numeral(c).unwrap().iter().all(|row| row.chars().count() == 3), "{c}");
        }
        assert_eq!(numerals_width("51.2"), Some(13));
        assert_eq!(numerals_width("00:47"), Some(17));
        assert!(numerals("4.4").unwrap()[2].contains('•'));
        assert!(numerals("00:15").unwrap()[1].contains(':'));
        assert!(numerals("—").is_none());
        assert_eq!(big_figure("44.4", "MB", 19).as_deref(), Some("44.4"));
        assert_eq!(big_figure("181.7", "MB", 19).as_deref(), Some("181"));
        assert_eq!(big_figure("1840.5", "MB", 12), None);
        assert_eq!(big_figure("00:47", "", 17).as_deref(), Some("00:47"));
        let line = leaders(vec![span("pings", Color::Reset)], vec![span("1,204", Color::Reset)], 20, Color::Reset);
        assert_eq!(line.to_string(), "pings ········ 1,204");
        let tight = leaders(vec![span("pings", Color::Reset)], vec![span("1,204", Color::Reset)], 14, Color::Reset);
        assert_eq!(tight.to_string(), "pings    1,204");
        assert_eq!(grouped(15565), "15,565");
        assert_eq!(grouped(999), "999");
        assert_eq!(fit("Natural Disaster Survival", 10), "Natural D…");
        assert_eq!(sparkline(&[Some(0.), None, Some(10.)], 0., 10.), "▁ █");
        let (lo, hi) = spark_range(&[Some(10.), Some(11.), Some(12.)]);
        assert!(lo < 10. && hi > 12. && lo >= 0.);
        assert_eq!(name("🌊Tsunami Disaster Island Survival🌴"), "Tsunami Disaster Island Survival");
        assert_eq!(name("[❄\u{fe0f}EVENT!] Disaster Island 🏝\u{fe0f} Survival"), "[❄EVENT!] Disaster Island Survival");
        assert_eq!(name("🔥🔥"), "🔥🔥");
        assert_eq!(wrap("one two three four", 9, 6), ["one two", "three", "four"]);
        assert_eq!(wrap("abcdefghij", 4, 2), ["abcd", "efg…"]);
        assert_eq!(wrap("", 10, 3), [""]);
        let (shown, map) = plain("🌊Obby");
        assert_eq!((shown.as_str(), map[1]), ("Obby", Some(0)));
    }
}
