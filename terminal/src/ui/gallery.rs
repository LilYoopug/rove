//! Picture frames for the search preview and gallery.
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
/// The frame for a cover picture: the 16:9 shape of Roblox artwork
/// (cells are about twice as tall as wide), centred in `r`.
pub(super) fn stage(r: Rect) -> Rect {
    let inner_h = r.height.saturating_sub(2) as f64;
    let width = ((inner_h * 2. * 16. / 9.).round() as u16 + 2).max(12);
    if width >= r.width {
        return r;
    }
    Rect::new(r.x + (r.width - width) / 2, r.y, width, r.height)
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
        Paragraph::new(Line::from(vec![span(rule.clone(), t.line_hi), span(" + ", t.faint), span(rule, t.line_hi)]))
            .alignment(Alignment::Center),
        Rect::new(area.x, y.saturating_sub(1), area.width, 1),
    );
    if area.height >= 5 && !detail.is_empty() {
        frame.render_widget(
            Paragraph::new(span(kit::fit(detail, area.width.saturating_sub(2) as usize), t.muted)).alignment(Alignment::Center),
            Rect::new(area.x, y + 1, area.width, 1),
        );
    }
}
/// Nothing selected yet: the mark and how to start.
pub(super) fn empty(frame: &mut Frame, app: &App, inside: Rect, t: Theme, active: bool) {
    let logo_h = inside.height.saturating_sub(9).min(12);
    let logo = Rect::new(inside.x, inside.y + 1, inside.width, logo_h);
    let drawn = active && logo_h >= 4 && draw_mark(frame, app, Slot::Welcome, logo, t);
    let y = if drawn { logo.bottom() + 2 } else { inside.y + inside.height.saturating_sub(5) / 2 };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(bold("rove", t.accent_text)),
            Line::from(""),
            Line::from(span("Search by name, or paste a place ID or game link.", t.muted)),
            Line::from(span("Enter joins the selected game.", t.faint)),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true }),
        Rect::new(inside.x, y, inside.width, inside.bottom().saturating_sub(y)),
    );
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
        let inside = self::frame(frame, area, if chosen { t.accent } else { t.line });
        kit::title(
            frame,
            area.x,
            area.bottom().saturating_sub(1),
            area.width.saturating_sub(2),
            vec![span(format!("{:02}", index + 1), if chosen { t.accent_text } else { t.faint })],
        );
        if let Some(image) = pictures.get(index) {
            let drawn = active
                && !inside.is_empty()
                && picture(
                    app,
                    frame,
                    slots[index],
                    ImageKey::new(game_id, 0, app.theme, inside),
                    inside,
                    t,
                    || Source::Picture(image.clone()),
                );
            if !drawn {
                fill(frame, inside, t.well);
            }
        } else {
            fill(frame, inside, t.well);
        }
    }
}
