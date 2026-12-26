//! Picture frames for the search preview, the gallery and the session card.
use super::*;

/// A hairline frame around a picture; returns the picture's area.
pub(super) fn frame(frame: &mut Frame, r: Rect, color: Color) -> Rect {
    if r.width < 3 || r.height < 3 {
        return Rect::default();
    }
    let mut lines = Lines::new(r);
    lines.rect(r);
    lines.render(frame.buffer_mut(), color);
    Rect::new(r.x + 1, r.y + 1, r.width - 2, r.height - 2)
}
/// Cells are about twice as tall as wide: a 16:9 picture `h` rows tall is
/// `h * 32 / 9` cells wide.
fn width_for(rows: u16) -> u16 {
    (rows as f64 * 32. / 9.).round() as u16
}
fn rows_for(width: u16) -> u16 {
    (width as f64 * 9. / 32.).round() as u16
}
/// The width of a framed 16:9 picture `height` rows tall, frame included.
pub(super) fn frame_width(height: u16) -> u16 {
    width_for(height.saturating_sub(2)) + 2
}
/// The frame for a picture in the 16:9 shape of Roblox artwork, as large as
/// fits in `r`, centred.
pub(super) fn stage(r: Rect) -> Rect {
    if r.width < 6 || r.height < 3 {
        return r;
    }
    let (mut w, mut h) = (width_for(r.height - 2), r.height - 2);
    if w + 2 > r.width {
        w = r.width - 2;
        h = rows_for(w).clamp(1, r.height - 2);
    }
    Rect::new(r.x + (r.width - w - 2) / 2, r.y + (r.height - h - 2) / 2, w + 2, h + 2)
}
/// A frameless 16:9 picture as wide as `r` allows, at its top.
pub(super) fn cover(r: Rect) -> Rect {
    let (mut w, mut h) = (r.width, rows_for(r.width));
    if h > r.height {
        h = r.height;
        w = width_for(h).min(r.width);
    }
    Rect::new(r.x + (r.width - w) / 2, r.y, w, h)
}
/// An empty picture: a centred crosshair and one line of status.
pub(super) fn placeholder(frame: &mut Frame, area: Rect, t: Theme, detail: &str) {
    if area.is_empty() {
        return;
    }
    fill(frame, area, t.well);
    if area.height < 3 || area.width < 12 {
        return;
    }
    let y = area.y + area.height / 2;
    let rule = "─".repeat((area.width / 6).clamp(3, 10) as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![span(rule.clone(), t.line), span(" + ", t.faint), span(rule, t.line)])).alignment(Alignment::Center),
        Rect::new(area.x, y.saturating_sub(1), area.width, 1),
    );
    if area.height >= 5 && !detail.is_empty() {
        frame.render_widget(
            Paragraph::new(span(kit::fit(detail, area.width.saturating_sub(2) as usize), t.muted)).alignment(Alignment::Center),
            Rect::new(area.x, y + 1, area.width, 1),
        );
    }
}
/// Why there are no pictures, in one line: they need 256 colours, or they
/// were turned off.
pub(super) fn off_line(app: &App, count: usize) -> Option<String> {
    let images = app.images.borrow();
    if images.enabled() {
        return None;
    }
    let why = if theme::pictures() { "pictures are off" } else { "pictures need 256 colours" };
    Some(match count {
        0 => why.to_owned(),
        1 => format!("1 photo · {why}"),
        n => format!("{n} photos · {why}"),
    })
}
/// Nothing selected yet: the mark (or the R tile) and how to start.
pub(super) fn empty(frame: &mut Frame, app: &App, inside: Rect, t: Theme, active: bool) {
    let mark = super::dashboard::mark_shown(app, t) && inside.height >= 18 && inside.width >= 24;
    let tile = !mark && !theme::plain(&t) && inside.height >= 9;
    let mark_h = if mark { inside.height.saturating_sub(12).min(8) } else if tile { 3 } else { 0 };
    let total = mark_h + if mark_h > 0 { 2 } else { 0 } + 3;
    let mut y = inside.y + inside.height.saturating_sub(total) / 2;
    if mark {
        let w = mark_h * 2;
        if active {
            draw_mark(frame, app, Slot::Welcome, Rect::new(inside.x + inside.width.saturating_sub(w) / 2, y, w, mark_h), t);
        }
    } else if tile {
        self::tile(frame, Rect::new(inside.x, y, inside.width, 3), t);
    }
    if mark_h > 0 {
        y += mark_h + 2;
    }
    let lines = [
        Line::from(span("Search by name, or paste a place ID or game link.", t.text)),
        Line::from(""),
        Line::from(span("Enter joins the selected game.", t.muted)),
    ];
    frame.render_widget(
        Paragraph::new(lines.to_vec()).alignment(Alignment::Center).wrap(Wrap { trim: true }),
        Rect::new(inside.x, y, inside.width, inside.bottom().saturating_sub(y)),
    );
}
/// The R tile: the mark drawn with cells, for 256 colours and up.
pub(super) fn tile(frame: &mut Frame, r: Rect, t: Theme) {
    if r.height < 3 || r.width < 5 || theme::plain(&t) {
        return;
    }
    let x = r.x + (r.width - 5) / 2;
    let face = Span::styled(" R ", style(t.bg).bg(t.accent).add_modifier(Modifier::BOLD));
    let rows = [
        Line::from(span("▗▄▄▄▖", t.accent)),
        Line::from(vec![span("▐", t.accent), face, span("▌", t.accent)]),
        Line::from(span("▝▀▀▀▘", t.accent)),
    ];
    for (i, line) in rows.into_iter().enumerate() {
        put(frame, Rect::new(x, r.y + i as u16, 5, 1), line);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn thumbnails(
    frame: &mut Frame,
    app: &App,
    t: Theme,
    areas: &[Rect],
    game_id: u64,
    pictures: &[std::sync::Arc<image::DynamicImage>],
    selected: usize,
    active: bool,
) {
    let slots = [Slot::Thumb0, Slot::Thumb1, Slot::Thumb2];
    for (index, area) in areas.iter().copied().take(3).enumerate() {
        let chosen = index == selected;
        let box_ = area;
        let inside = self::frame(frame, box_, if chosen { t.accent } else { t.line });
        kit::title(
            frame,
            box_.x,
            box_.bottom().saturating_sub(1),
            box_.width.saturating_sub(2),
            vec![span(format!("{:02}", index + 1), if chosen { t.accent_text } else { t.faint })],
        );
        if let Some(image) = pictures.get(index) {
            let drawn = active
                && !inside.is_empty()
                && picture(app, frame, slots[index], ImageKey::new(game_id, 0, app.theme, inside), inside, t, || Source::Picture(image.clone()));
            if !drawn {
                fill(frame, inside, t.well);
            }
        } else {
            fill(frame, inside, t.well);
        }
    }
}
