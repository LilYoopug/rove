//! In-world GUIs for the scene stream (caps `guis`): the BillboardGuis and
//! SurfaceGuis drawn on the parts a view shows, with their GuiObjects,
//! flattened into `Record::Gui` (crate::scene_format::gui). Read straight
//! from the world like the rest of the stream: no Luau, no getters a game
//! registered.
//!
//! - `GuiIndex` (in the tracker, shared by the views): every enabled GUI the
//!   client would draw in the world (under Workspace, or under the local
//!   PlayerGui with an Adornee) and the part it is drawn on (its Adornee, or
//!   its parent; an Attachment gives its part and position). Looked up again
//!   once a second.
//! - `GuiStream` (per view): the GUIs on parts the view shows, nearest first,
//!   at most `MAX_GUIS`; each read again at most every `REREAD` within a
//!   small time budget a pull, and sent whole when what it shows changed.
use super::*;
use crate::scene_format::gui::{self as g, element_flags as ef, Gui, GuiElement, GuiKind, UDim2};

/// GUIs a view sends at most (the nearest to its focus).
pub(super) const MAX_GUIS: usize = 96;
/// The world's GUIs are looked up this often.
const SCAN_EVERY: Duration = Duration::from_secs(1);
/// A GUI in view is read again this often (text and bars change).
const REREAD: Duration = Duration::from_millis(300);
/// What a pull spends reading GUIs at most (beyond the first `MIN_READS`).
const BUDGET: Duration = Duration::from_millis(2);
const MIN_READS: usize = 4;
/// GUIs the index holds at most.
const MAX_INDEXED: usize = 4096;

/// A GUI the client draws in the world, and where.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct GuiHost {
    pub id: Box<str>,
    pub kind: GuiKind,
    /// The part it is drawn on.
    pub part: Box<str>,
    /// Where on the part (an Attachment's position in the part's frame).
    pub offset: [f32; 3],
}

#[derive(Clone, Debug, Default)]
pub(super) struct GuiIndex {
    pub hosts: Vec<GuiHost>,
    /// The parts GUIs are drawn on: a view keeps them even when they are invisible.
    pub parts: HashSet<Box<str>>,
    scanned: Option<Instant>,
}

/// Whether `id` sits where the client draws GUIs: under Workspace, or under
/// the local player's PlayerGui (then only with an Adornee).
fn drawn_from(w: &World, id: &str, workspace: &str, player_gui: Option<&str>, adorned: bool) -> bool {
    let mut cur = w.nodes.live_parent_str(id).map(|p| p.into_owned());
    for _ in 0..128 {
        let Some(at) = cur else { return false };
        if at == workspace {
            return true;
        }
        if player_gui == Some(at.as_str()) {
            return adorned;
        }
        cur = w.nodes.live_parent_str(&at).map(|p| p.into_owned());
    }
    false
}

/// The part a GUI is drawn on and where on it.
fn host_of(w: &World, id: &str, kind: GuiKind) -> Option<(Box<str>, [f32; 3], bool)> {
    if read_bool(w, id, "Enabled") == Some(false) {
        return None;
    }
    let adornee = read_ref(w, id, "Adornee").filter(|a| w.nodes.is_live(a));
    let adorned = adornee.is_some();
    let target = match adornee {
        Some(a) => a,
        None => w.nodes.live_parent_str(id)?.into_owned(),
    };
    let class = w.nodes.live_class_name(&target)?;
    if class != "Terrain" && world::class_is_a(class, "BasePart") {
        return Some((target.into(), [0.0; 3], adorned));
    }
    if class == "Attachment" && kind == GuiKind::Billboard {
        let part = w.nodes.live_parent_str(&target)?.into_owned();
        let pclass = w.nodes.live_class_name(&part)?;
        if pclass == "Terrain" || !world::class_is_a(pclass, "BasePart") {
            return None;
        }
        let offset = read_vec3(w, &target, "Position")
            .or_else(|| prop(w, &target, "CFrame").as_ref().and_then(frame_of).map(|(p, _)| p.map(|v| v as f32)))
            .unwrap_or([0.0; 3]);
        return Some((part.into(), offset, adorned));
    }
    None
}

impl GuiIndex {
    /// Looks the world's GUIs up again when it is time (or `force`).
    pub(super) fn refresh(&mut self, w: &World, workspace: Option<&str>, now: Instant, force: bool) {
        if !force && self.scanned.is_some_and(|at| now.duration_since(at) < SCAN_EVERY) {
            return;
        }
        self.scanned = Some(now);
        self.hosts.clear();
        self.parts.clear();
        let Some(workspace) = workspace else { return };
        let player_gui = crate::rust_host::services::live_local_player(w).and_then(|p| w.first_child_of_class(p, "PlayerGui"));
        for (class, kind) in [("BillboardGui", GuiKind::Billboard), ("SurfaceGui", GuiKind::Surface)] {
            for id in w.nodes.live_class_ids(class) {
                if self.hosts.len() >= MAX_INDEXED {
                    break;
                }
                let Some((part, offset, adorned)) = host_of(w, id, kind) else { continue };
                if !drawn_from(w, id, workspace, player_gui.as_deref(), adorned) {
                    continue;
                }
                self.parts.insert(part.clone());
                self.hosts.push(GuiHost { id: id.into(), kind, part, offset });
            }
        }
        self.hosts.sort_by(|a, b| a.id.cmp(&b.id));
    }
}

// ----- reading a GUI

fn udim2_of(v: &Json) -> Option<UDim2> {
    let a = v.get("$udim2")?.as_array().filter(|a| a.len() == 2)?;
    let axis = |u: &Json| -> Option<(f32, f32)> {
        let p = u.get("$udim")?.as_array().filter(|p| p.len() == 2)?;
        Some((number(&p[0])? as f32, number(&p[1])? as f32))
    };
    let (xs, xo) = axis(&a[0])?;
    let (ys, yo) = axis(&a[1])?;
    Some(UDim2::new(xs, xo, ys, yo))
}

fn read_udim2(w: &World, id: &str, key: &str) -> Option<UDim2> {
    prop(w, id, key).as_ref().and_then(udim2_of)
}

fn read_udim(w: &World, id: &str, key: &str) -> Option<[f32; 2]> {
    let v = prop(w, id, key)?;
    let p = v.get("$udim")?.as_array().filter(|p| p.len() == 2)?;
    Some([number(&p[0])? as f32, number(&p[1])? as f32])
}

fn read_vec2(w: &World, id: &str, key: &str) -> Option<[f32; 2]> {
    let v = prop(w, id, key)?;
    let a = v.get("$vector2").unwrap_or(&v).as_array().filter(|a| a.len() == 2)?;
    Some([number(&a[0])? as f32, number(&a[1])? as f32])
}

/// A colour and its opacity as the stream's sRGB bytes.
fn rgba(c: Option<[f32; 3]>, default: [f32; 3], transparency: f32) -> [u8; 4] {
    let [r, g, b] = rgb8(c.unwrap_or(default));
    [r, g, b, unit8(1.0 - transparency.clamp(0.0, 1.0))]
}

/// RichText's tags taken out and its escapes decoded: the text as shown.
pub(super) fn plain_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        match rest[at..].find('>') {
            Some(end) => {
                let tag = &rest[at + 1..at + end];
                if tag.eq_ignore_ascii_case("br") || tag.eq_ignore_ascii_case("br/") || tag.eq_ignore_ascii_case("br /") {
                    out.push('\n');
                }
                rest = &rest[at + end + 1..];
            }
            None => {
                out.push_str(&rest[at..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Bold, italic, monospaced: from `FontFace` (weight, style, family), else the `Font` enum.
fn font_flags(w: &World, id: &str) -> u16 {
    let mut flags = 0;
    if let Some(font) = prop(w, id, "FontFace").and_then(|f| f.get("$font").cloned()) {
        if font.get("weight").and_then(Json::as_f64).unwrap_or(400.0) >= 600.0 {
            flags |= ef::BOLD;
        }
        if font.get("style").and_then(|s| s.as_i64().or_else(|| s.get("$enum")?.get("value")?.as_i64())).unwrap_or(0) == 1 {
            flags |= ef::ITALIC;
        }
        let family = font.get("family").and_then(Json::as_str).unwrap_or("").to_ascii_lowercase();
        if family.contains("mono") || family.contains("code") || family.contains("ubuntumono") {
            flags |= ef::MONO;
        }
        return flags;
    }
    // Enum.Font: the bold ones (ArialBold, SourceSansBold, GothamBold, GothamBlack, ...).
    match read_enum(w, id, "Font").unwrap_or(0) {
        2 | 4 | 19 | 20 | 22 | 24 | 26 | 32 | 48 | 49 | 51 => flags |= ef::BOLD,
        10 | 41 => flags |= ef::MONO,
        6 => flags |= ef::ITALIC,
        _ => {}
    }
    flags
}

const GUI_OBJECTS: [&str; 9] = ["Frame", "ScrollingFrame", "CanvasGroup", "ViewportFrame", "TextLabel", "TextButton", "TextBox", "ImageLabel", "ImageButton"];

/// One GuiObject (not its children): what it draws and its modifiers'
/// effects (UICorner, UIStroke, UIListLayout, UITextSizeConstraint).
fn read_element(w: &World, id: &str, class: &str, children: &[(String, String)]) -> GuiElement {
    let kind = match class {
        "TextLabel" | "TextButton" | "TextBox" => g::kind::TEXT,
        "ImageLabel" | "ImageButton" => g::kind::IMAGE,
        _ => g::kind::FRAME,
    };
    let bg_t = read_f32(w, id, "BackgroundTransparency").unwrap_or(0.0);
    let mut e = GuiElement {
        parent: g::ROOT,
        kind,
        flags: 0,
        z_index: read_f32(w, id, "ZIndex").unwrap_or(1.0).clamp(i16::MIN as f32, i16::MAX as f32) as i16,
        position: read_udim2(w, id, "Position").unwrap_or_default(),
        size: read_udim2(w, id, "Size").unwrap_or_default(),
        anchor: read_vec2(w, id, "AnchorPoint").unwrap_or([0.0; 2]),
        background: rgba(read_color(w, id, "BackgroundColor3"), [0.639, 0.635, 0.647], bg_t),
        border: rgba(read_color(w, id, "BorderColor3"), [0.106, 0.165, 0.208], bg_t),
        border_size: read_f32(w, id, "BorderSizePixel").unwrap_or(1.0).clamp(0.0, 255.0) as u8,
        layout_index: g::UNLISTED,
        ..GuiElement::default()
    };
    if read_bool(w, id, "ClipsDescendants") == Some(true) || class == "ScrollingFrame" {
        e.flags |= ef::CLIPS;
    }
    if kind == g::kind::TEXT {
        let mut text = read_text(w, id, "Text");
        let mut color = read_color(w, id, "TextColor3");
        if class == "TextBox" && text.is_empty() {
            text = read_text(w, id, "PlaceholderText");
            color = read_color(w, id, "PlaceholderColor3").or(Some([0.7, 0.7, 0.7]));
        }
        if read_bool(w, id, "RichText") == Some(true) {
            text = plain_text(&text);
        }
        e.text = text;
        e.text_color = rgba(color, [0.106, 0.165, 0.208], read_f32(w, id, "TextTransparency").unwrap_or(0.0));
        e.text_size = read_f32(w, id, "TextSize").unwrap_or(14.0).round().clamp(1.0, 255.0) as u8;
        if read_bool(w, id, "TextScaled") == Some(true) {
            e.flags |= ef::TEXT_SCALED;
        }
        if read_bool(w, id, "TextWrapped") == Some(true) {
            e.flags |= ef::TEXT_WRAPPED;
        }
        let x = match read_enum(w, id, "TextXAlignment").unwrap_or(2) {
            0 => 0,
            1 => 1,
            _ => 2,
        };
        let y = match read_enum(w, id, "TextYAlignment").unwrap_or(1) {
            0 => 0,
            2 => 2,
            _ => 1,
        };
        e.align = x | (y << 4);
        e.flags |= font_flags(w, id);
        let stroke_t = read_f32(w, id, "TextStrokeTransparency").unwrap_or(1.0);
        if stroke_t < 1.0 {
            e.stroke = rgba(read_color(w, id, "TextStrokeColor3"), [0.0; 3], stroke_t);
            e.stroke_size = 1;
        }
    } else if kind == g::kind::IMAGE {
        e.image = read_asset(w, id, &["Image", "ImageContent"]);
        e.image_color = rgba(read_color(w, id, "ImageColor3"), [1.0; 3], read_f32(w, id, "ImageTransparency").unwrap_or(0.0));
    }
    for (child, class) in children {
        match class.as_str() {
            "UICorner" => {
                e.flags |= ef::CORNER;
                e.corner = read_udim(w, child, "CornerRadius").unwrap_or([0.0, 8.0]);
            }
            "UIStroke" if read_bool(w, child, "Enabled") != Some(false) => {
                let color = rgba(read_color(w, child, "Color"), [0.0; 3], read_f32(w, child, "Transparency").unwrap_or(0.0));
                let thickness = read_f32(w, child, "Thickness").unwrap_or(1.0).round().clamp(0.0, 255.0) as u8;
                let border = read_enum(w, child, "ApplyStrokeMode").unwrap_or(0) == 1 || kind != g::kind::TEXT;
                if border {
                    e.flags |= ef::STROKE_BORDER;
                    e.border = color;
                    e.border_size = thickness;
                } else {
                    e.stroke = color;
                    e.stroke_size = thickness;
                }
            }
            "UIListLayout" => {
                e.layout = if read_enum(w, child, "FillDirection").unwrap_or(1) == 0 { g::layout::HORIZONTAL } else { g::layout::VERTICAL };
                let h = match read_enum(w, child, "HorizontalAlignment").unwrap_or(1) {
                    0 => 1,
                    2 => 2,
                    _ => 0,
                };
                let v = match read_enum(w, child, "VerticalAlignment").unwrap_or(1) {
                    0 => 1,
                    2 => 2,
                    _ => 0,
                };
                e.layout_align = h | (v << 4);
                e.layout_padding = read_udim(w, child, "Padding").unwrap_or([0.0; 2]);
            }
            "UITextSizeConstraint" => {
                e.max_text_size = read_f32(w, child, "MaxTextSize").unwrap_or(100.0).round().clamp(1.0, 255.0) as u8;
            }
            _ => {}
        }
    }
    e
}

/// The live children of `id` with their classes, in the world's order.
fn children_of(w: &World, id: &str) -> Vec<(String, String)> {
    world::world_children(w, id).into_iter().filter_map(|c| w.nodes.live_class_name(&c).map(|k| (c.clone(), k.to_string()))).collect()
}

/// Appends `parent`'s visible GuiObjects (and theirs) to `out`, each sibling
/// group in draw order (ZIndex, then the world's order); Folders are looked into.
fn walk(w: &World, children: &[(String, String)], parent: u8, list: Option<i64>, out: &mut Vec<GuiElement>, depth: u32) {
    if depth > 32 {
        return;
    }
    // This level's GuiObjects, Folders opened in place.
    let mut objects: Vec<(String, String)> = Vec::new();
    let mut stack: Vec<(String, String)> = children.iter().rev().cloned().collect();
    while let Some((id, class)) = stack.pop() {
        if class == "Folder" {
            stack.extend(children_of(w, &id).into_iter().rev());
        } else if GUI_OBJECTS.contains(&class.as_str()) && read_bool(w, &id, "Visible") != Some(false) {
            objects.push((id, class));
        }
        if objects.len() >= g::MAX_ELEMENTS {
            break;
        }
    }
    let mut items: Vec<(i16, usize, String, String, Vec<(String, String)>, GuiElement)> = Vec::with_capacity(objects.len());
    for (n, (id, class)) in objects.into_iter().enumerate() {
        let kids = children_of(w, &id);
        let e = read_element(w, &id, &class, &kids);
        items.push((e.z_index, n, id, class, kids, e));
    }
    // The parent's UIListLayout orders them by LayoutOrder (else Name, else as they are).
    if let Some(sort) = list {
        // Enum.SortOrder: Name 0, Custom 1, LayoutOrder 2.
        let keys: Vec<(i64, String, usize)> = items
            .iter()
            .map(|(_, n, id, ..)| {
                let order = if sort == 2 { read_f32(w, id, "LayoutOrder").unwrap_or(0.0) as i64 } else { 0 };
                let name = if sort == 0 { w.nodes.header_name(id).map(|s| s.into_owned()).unwrap_or_default() } else { String::new() };
                (order, name, *n)
            })
            .collect();
        let mut by: Vec<usize> = (0..items.len()).collect();
        by.sort_by(|&a, &b| keys[a].cmp(&keys[b]));
        for (rank, i) in by.into_iter().enumerate() {
            items[i].5.layout_index = rank.min(254) as u8;
        }
    }
    items.sort_by_key(|(z, n, ..)| (*z, *n));
    for (_, _, _, _, kids, mut e) in items {
        if out.len() >= g::MAX_ELEMENTS {
            return;
        }
        e.parent = parent;
        let layout_sort = (e.layout != g::layout::NONE).then(|| {
            kids.iter().find(|(_, c)| c == "UIListLayout").map_or(2, |(l, _)| read_enum(w, l, "SortOrder").unwrap_or(2))
        });
        out.push(e);
        let index = (out.len() - 1) as u8;
        walk(w, &kids, index, layout_sort, out, depth + 1);
    }
}

/// What a GUI shows now (its id and part are the stream's, filled in by the view).
pub(super) fn read_gui(w: &World, id: &str, kind: GuiKind) -> Gui {
    let mut gui = Gui { kind, ..Gui::default() };
    if read_bool(w, id, "AlwaysOnTop") == Some(true) {
        gui.flags |= g::flags::ALWAYS_ON_TOP;
    }
    if read_bool(w, id, "ClipsDescendants") == Some(true) {
        gui.flags |= g::flags::CLIPS;
    }
    // Enum.ZIndexBehavior: Global 0, Sibling 1.
    if read_enum(w, id, "ZIndexBehavior").unwrap_or(1) == 0 {
        gui.flags |= g::flags::GLOBAL_Z;
    }
    gui.max_distance = read_f32(w, id, "MaxDistance").filter(|d| *d > 0.0 && *d < 1.0e9).unwrap_or(0.0);
    gui.light_influence = read_f32(w, id, "LightInfluence").unwrap_or(0.0);
    gui.brightness = read_f32(w, id, "Brightness").unwrap_or(1.0);
    match kind {
        GuiKind::Billboard => {
            gui.size = read_udim2(w, id, "Size").unwrap_or_default();
            gui.studs_offset = read_vec3(w, id, "StudsOffset").unwrap_or([0.0; 3]);
            gui.studs_offset_world = read_vec3(w, id, "StudsOffsetWorldSpace").unwrap_or([0.0; 3]);
            gui.extents_offset = read_vec3(w, id, "ExtentsOffset").unwrap_or([0.0; 3]);
            gui.extents_offset_world = read_vec3(w, id, "ExtentsOffsetWorldSpace").unwrap_or([0.0; 3]);
            gui.size_offset = read_vec2(w, id, "SizeOffset").unwrap_or([0.0; 2]);
        }
        GuiKind::Surface => {
            gui.face = read_enum(w, id, "Face").unwrap_or(5).clamp(0, 5) as u8;
            gui.canvas_size = read_vec2(w, id, "CanvasSize").unwrap_or([800.0, 600.0]);
            gui.pixels_per_stud = read_f32(w, id, "PixelsPerStud").unwrap_or(50.0);
            gui.sizing_mode = read_enum(w, id, "SizingMode").unwrap_or(0).clamp(0, 1) as u8;
            gui.z_offset = read_f32(w, id, "ZOffset").unwrap_or(0.0);
        }
    }
    let kids = children_of(w, id);
    walk(w, &kids, g::ROOT, None, &mut gui.elements, 0);
    gui
}

fn gui_hash(gui: &Gui) -> u64 {
    // Every field: the record's own bytes.
    let mut bytes = Vec::with_capacity(256);
    crate::scene_format::gui::put(&mut bytes, gui);
    hash_of(bytes)
}

// ----- the view's side

/// A GUI as the viewer holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShownGui {
    pub gid: u32,
    pub hash: u64,
}

struct Cached {
    read_at: Instant,
    gui: Gui,
}

#[derive(Default)]
pub(super) struct GuiStream {
    cache: HashMap<Box<str>, Cached>,
    gids: HashMap<Box<str>, u32>,
    next_gid: u32,
    /// GUIs read in the last pull (stats).
    pub(super) reads: u32,
}

impl GuiStream {
    pub(super) fn clear(&mut self) {
        self.cache.clear();
        self.gids.clear();
    }

    fn gid(&mut self, id: &str) -> u32 {
        if let Some(&gid) = self.gids.get(id) {
            return gid;
        }
        self.next_gid = self.next_gid.wrapping_add(1).max(1);
        self.gids.insert(id.into(), self.next_gid);
        self.next_gid
    }
}

/// What the GUI part of one frame wants: the GUIs to send (or keep) with the
/// part each is drawn on (stream id) and its distance from the focus.
pub(super) struct Candidate<'a> {
    pub host: &'a GuiHost,
    pub part: u32,
    pub distance: f32,
}

/// Writes the GUI records of a frame: removals, then the GUIs that are new or
/// changed, nearest first. Answers the ops the frame commits and whether
/// something didn't fit.
#[allow(clippy::too_many_arguments)]
pub(super) fn write(
    stream: &mut GuiStream,
    committed: &HashMap<Box<str>, ShownGui>,
    mut candidates: Vec<Candidate>,
    w: &World,
    writer: &mut Writer,
    deadline: Instant,
    now: Instant,
    ops: &mut Vec<(Box<str>, Option<ShownGui>)>,
) -> bool {
    let mut full = false;
    candidates.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(a.host.id.cmp(&b.host.id)));
    candidates.truncate(MAX_GUIS);
    let wanted: HashSet<&str> = candidates.iter().map(|c| &*c.host.id).collect();
    // GUIs that left the view.
    let mut gone: Vec<(&Box<str>, &ShownGui)> = committed.iter().filter(|(id, _)| !wanted.contains(&***id)).collect();
    gone.sort_by(|a, b| a.0.cmp(b.0));
    for (id, shown) in gone {
        if !writer.push(&Record::GuiDel { id: shown.gid }) {
            return true;
        }
        ops.push((id.clone(), None));
    }
    stream.cache.retain(|id, _| wanted.contains(&**id));
    stream.gids.retain(|id, _| wanted.contains(&**id) || committed.contains_key(id));
    stream.reads = 0;
    let read_deadline = deadline.min(now + BUDGET);
    for c in candidates {
        let stale = stream.cache.get(&c.host.id).is_none_or(|k| now.duration_since(k.read_at) >= REREAD);
        if stale && (stream.reads < MIN_READS as u32 || Instant::now() < read_deadline) {
            let gui = read_gui(w, &c.host.id, c.host.kind);
            stream.reads += 1;
            stream.cache.insert(c.host.id.clone(), Cached { read_at: now, gui });
        }
        let gid = stream.gid(&c.host.id);
        let Some(cached) = stream.cache.get(&c.host.id) else { continue };
        let mut gui = cached.gui.clone();
        gui.id = gid;
        gui.part = c.part;
        gui.offset = c.host.offset;
        let hash = gui_hash(&gui);
        if committed.get(&c.host.id).is_some_and(|s| s.hash == hash && s.gid == gid) {
            continue;
        }
        if gui.elements.is_empty() && !committed.contains_key(&c.host.id) {
            // Nothing to draw yet: no record.
            continue;
        }
        if full || !writer.push(&Record::Gui(Box::new(gui))) {
            full = true;
            continue;
        }
        ops.push((c.host.id.clone(), Some(ShownGui { gid, hash })));
    }
    full
}

#[cfg(test)]
mod tests {
    use super::plain_text;

    #[test]
    fn rich_text_shows_its_text() {
        assert_eq!(plain_text("<b>Gold</b>: <font color=\"#ff0\">50</font>"), "Gold: 50");
        assert_eq!(plain_text("a<br/>b &lt;3 &amp; more"), "a\nb <3 & more");
        assert_eq!(plain_text("1 < 2"), "1 < 2");
    }
}
