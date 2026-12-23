//! When a Sound loads its asset, as Roblox's client does (0.751, checked on
//! a client in Pizza Place and Brookhaven):
//!
//! - A Sound loads while it is in the DataModel and its SoundId names an
//!   asset, whether or not it is ever played. Outside the DataModel it never
//!   loads, even while playing. Leaving the DataModel, being destroyed or
//!   naming another asset unloads it: IsLoaded turns false (signalled) and
//!   TimeLength reads 0 (not signalled).
//! - The load is immediate when another loaded Sound has exactly the same
//!   SoundId text. Otherwise it completes on a later frame: the next one
//!   when the asset was fetched before.
//! - Loading signals IsLoaded, then TimeLength, and fires Loaded(SoundId).
//!   TimeLength is the asset's sample frames over its sample rate; an MP3
//!   counts every frame it holds, with no gapless trim.
//! - A load that fails leaves the Sound unloaded, GetAssetFetchStatus reads
//!   Failure, and the client logs "Failed to load sound <SoundId>: <why>"
//!   (here only for the reasons that do not depend on the network).
//!
//! Only lengths are kept, never samples: the mixer decodes audio itself for
//! the Sounds whose loudness a script reads.
use super::*;
use std::collections::VecDeque;
use std::sync::mpsc::TryRecvError;

const SOUND: &[&str] = &["Sound"];
/// Fetch results kept (a length or a failure per asset); the oldest goes first.
const MAX_RESULTS: usize = 16_384;
/// Failure lines logged per VM, so a game full of broken Sounds cannot flood the console.
const MAX_FAILURE_LINES: usize = 512;
/// Received Sounds remembered until their ancestors arrive.
const MAX_DORMANT: usize = 4096;
/// Assets asked of asset delivery in one request.
const BATCH: usize = 50;

const TEMP_READ: &str = "Temp read failed.";
const NOT_FOUND: &str = "Request asset was not found";
const BAD_ENTRY: &str = "Failed to construct AssetDelivery v3 batch request entry";

/// What a SoundId names, as the client resolves it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Source {
    /// A Roblox asset.
    Asset(u64),
    /// One of the client's own sound files, of this length.
    Bundled(f64),
    /// A file Rove keeps for scripts (`rbxasset://workspace/`), which
    /// playback decodes itself.
    Workspace,
    /// A load that fails: the reason the client logs, empty when unknown.
    Fails(&'static str),
}

/// The asset `uri` names. `rbxassetid://` is case-sensitive and takes
/// digits with spaces around them (`rbxassetid:// 12`, `rbxassetid://012 `);
/// `+12`, `12/` and `12?x=1` fail. Web forms are case-blind and ignore other
/// query fields. Anything else is read as a local file, which fails.
pub(super) fn source(uri: &str) -> Source {
    if let Some(rest) = uri.strip_prefix("rbxassetid://") {
        let digits = rest.trim();
        return match digits.parse::<u64>() {
            Ok(0) => Source::Fails(NOT_FOUND),
            Ok(id) if digits.bytes().all(|b| b.is_ascii_digit()) => Source::Asset(id),
            _ => Source::Fails(BAD_ENTRY),
        };
    }
    if uri.starts_with("rbxasset://workspace/") {
        return Source::Workspace;
    }
    if let Some(path) = strip_prefix_ignore_case(uri, "rbxasset://") {
        return builtin(path);
    }
    web_asset(uri).map_or(Source::Fails(TEMP_READ), Source::Asset)
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
}

/// `http(s)://[www.]roblox.com/asset[/]?id=N` and
/// `https://assetdelivery.roblox.com/v1/asset[/]?id=N`.
fn web_asset(uri: &str) -> Option<u64> {
    if uri.len() > 1024 || uri.starts_with(|c: char| c.is_whitespace()) {
        return None;
    }
    let url = url::Url::parse(uri).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.port().is_some() {
        return None;
    }
    let path = url.path().to_ascii_lowercase();
    let path = path.strip_suffix('/').unwrap_or(&path);
    let known = match url.host_str()? {
        "www.roblox.com" | "roblox.com" => path == "/asset",
        "assetdelivery.roblox.com" => path == "/v1/asset",
        _ => false,
    };
    if !known {
        return None;
    }
    let (_, value) = url.query_pairs().find(|(key, _)| key.eq_ignore_ascii_case("id"))?;
    let digits = value.trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|id| *id > 0)
}

/// The client's own sounds: its legacy content table (paths that became
/// Roblox assets or other files) first, then its bundled files. Paths are
/// matched case-blind with repeated slashes collapsed, as on the client.
fn builtin(path: &str) -> Source {
    let mut normal = String::with_capacity(path.len());
    for part in path.split('/').filter(|part| !part.is_empty()) {
        if !normal.is_empty() {
            normal.push('/');
        }
        normal.push_str(&part.to_ascii_lowercase());
    }
    let file = match LEGACY.binary_search_by(|(key, _)| (*key).cmp(normal.as_str())) {
        Ok(at) => match LEGACY[at].1 {
            Legacy::Asset(id) => return Source::Asset(id),
            Legacy::Bundled(file) => file,
        },
        Err(_) => normal.as_str(),
    };
    BUNDLED
        .iter()
        .find(|(name, _, _)| *name == file)
        .map_or(Source::Fails(TEMP_READ), |(_, frames, rate)| Source::Bundled(*frames as f64 / *rate as f64))
}

enum Legacy {
    Asset(u64),
    Bundled(&'static str),
}

/// The sound files 0.751 ships (`content/sounds`): sample frames and rate,
/// so their lengths need no content folder.
const BUNDLED: &[(&str, u32, u32)] = &[
    ("sounds/action_falling.ogg", 441_000, 44_100),
    ("sounds/action_footsteps_plastic.mp3", 109_440, 44_100),
    ("sounds/action_get_up.mp3", 25_344, 44_100),
    ("sounds/action_jump.mp3", 14_976, 44_100),
    ("sounds/action_jump_land.mp3", 11_520, 44_100),
    ("sounds/action_swim.mp3", 215_424, 44_100),
    ("sounds/impact_explosion_03.mp3", 114_048, 44_100),
    ("sounds/impact_water.mp3", 104_832, 44_100),
    ("sounds/oof.ogg", 7_327, 22_050),
    ("sounds/ouch.ogg", 21_551, 48_000),
    ("sounds/volume_slider.ogg", 40_580, 48_000),
];

/// The sound and music rows of 0.751's legacy content table, lower-cased and
/// sorted (the client consults it before its own files: `ouch.ogg` plays
/// `oof.ogg`).
const LEGACY: &[(&str, Legacy)] = &[
    ("music/ufofly.wav", Legacy::Asset(12221842)),
    ("sounds/action_falling.mp3", Legacy::Bundled("sounds/action_falling.ogg")),
    ("sounds/bass.mp3", Legacy::Asset(911769342)),
    ("sounds/bass.wav", Legacy::Asset(911769342)),
    ("sounds/bfsl-minifigfoots1.mp3", Legacy::Asset(911770185)),
    ("sounds/bfsl-minifigfoots2.mp3", Legacy::Asset(911771202)),
    ("sounds/button.mp3", Legacy::Asset(911771771)),
    ("sounds/button.wav", Legacy::Asset(911771771)),
    ("sounds/clickfast.mp3", Legacy::Asset(911772435)),
    ("sounds/clickfast.wav", Legacy::Asset(911772435)),
    ("sounds/collide.mp3", Legacy::Asset(911773180)),
    ("sounds/collide.wav", Legacy::Asset(911773180)),
    ("sounds/electronicpingshort.mp3", Legacy::Asset(911778514)),
    ("sounds/electronicpingshort.wav", Legacy::Asset(911778514)),
    ("sounds/flashbulb.mp3", Legacy::Asset(911779666)),
    ("sounds/flashbulb.wav", Legacy::Asset(911779666)),
    ("sounds/glassbreak.wav", Legacy::Asset(12222005)),
    ("sounds/grass.mp3", Legacy::Asset(911780223)),
    ("sounds/grass.ogg", Legacy::Asset(911780223)),
    ("sounds/grass2.mp3", Legacy::Asset(913481104)),
    ("sounds/grass2.ogg", Legacy::Asset(913481104)),
    ("sounds/grass3.mp3", Legacy::Asset(911783197)),
    ("sounds/grass3.ogg", Legacy::Asset(911783197)),
    ("sounds/grassstone.mp3", Legacy::Asset(911783809)),
    ("sounds/grassstone.ogg", Legacy::Asset(911783809)),
    ("sounds/grassstone2.mp3", Legacy::Asset(911784377)),
    ("sounds/grassstone2.ogg", Legacy::Asset(911784377)),
    ("sounds/grassstone3.mp3", Legacy::Asset(913482419)),
    ("sounds/grassstone3.ogg", Legacy::Asset(913482419)),
    ("sounds/halloweenghost.wav", Legacy::Asset(12229501)),
    ("sounds/halloweenlightning.wav", Legacy::Asset(12222019)),
    ("sounds/halloweenthunder.wav", Legacy::Asset(12222030)),
    ("sounds/hit.mp3", Legacy::Asset(911784968)),
    ("sounds/hit.wav", Legacy::Asset(911784968)),
    ("sounds/ice.mp3", Legacy::Asset(911785752)),
    ("sounds/ice.ogg", Legacy::Asset(911785752)),
    ("sounds/ice2.mp3", Legacy::Asset(911786217)),
    ("sounds/ice2.ogg", Legacy::Asset(911786217)),
    ("sounds/ice3.mp3", Legacy::Asset(911786648)),
    ("sounds/ice3.ogg", Legacy::Asset(911786648)),
    ("sounds/icegrass.mp3", Legacy::Asset(911787540)),
    ("sounds/icegrass.ogg", Legacy::Asset(911787540)),
    ("sounds/icegrass2.mp3", Legacy::Asset(911787895)),
    ("sounds/icegrass2.ogg", Legacy::Asset(911787895)),
    ("sounds/icegrass3.mp3", Legacy::Asset(911788268)),
    ("sounds/icegrass3.ogg", Legacy::Asset(911788268)),
    ("sounds/icemetal.mp3", Legacy::Asset(911788708)),
    ("sounds/icemetal.ogg", Legacy::Asset(911788708)),
    ("sounds/icemetal2.mp3", Legacy::Asset(911789181)),
    ("sounds/icemetal2.ogg", Legacy::Asset(911789181)),
    ("sounds/icemetal3.mp3", Legacy::Asset(913482932)),
    ("sounds/icemetal3.ogg", Legacy::Asset(913482932)),
    ("sounds/icestone.mp3", Legacy::Asset(913483674)),
    ("sounds/icestone.ogg", Legacy::Asset(913483674)),
    ("sounds/icestone2.mp3", Legacy::Asset(913484155)),
    ("sounds/icestone2.ogg", Legacy::Asset(913484155)),
    ("sounds/icestone3.mp3", Legacy::Asset(911789797)),
    ("sounds/icestone3.ogg", Legacy::Asset(911789797)),
    ("sounds/impact_bodyfall.mp3", Legacy::Asset(911790642)),
    ("sounds/impact_explosion_01.mp3", Legacy::Asset(911791392)),
    ("sounds/impact_explosion_02.mp3", Legacy::Asset(911791984)),
    ("sounds/kerplunk.mp3", Legacy::Asset(911793075)),
    ("sounds/kerplunk.wav", Legacy::Asset(911793075)),
    ("sounds/kid saying ouch.mp3", Legacy::Asset(911794161)),
    ("sounds/kid saying ouch.wav", Legacy::Asset(911794161)),
    ("sounds/launching rocket.wav", Legacy::Asset(12222065)),
    ("sounds/metal.mp3", Legacy::Asset(911794995)),
    ("sounds/metal.ogg", Legacy::Asset(911794995)),
    ("sounds/metal2.mp3", Legacy::Asset(911795871)),
    ("sounds/metal2.ogg", Legacy::Asset(911795871)),
    ("sounds/metal3.mp3", Legacy::Asset(911796387)),
    ("sounds/metal3.ogg", Legacy::Asset(911796387)),
    ("sounds/metalgrass.mp3", Legacy::Asset(911797290)),
    ("sounds/metalgrass.ogg", Legacy::Asset(911797290)),
    ("sounds/metalgrass2.mp3", Legacy::Asset(911810557)),
    ("sounds/metalgrass2.ogg", Legacy::Asset(911810557)),
    ("sounds/metalgrass3.mp3", Legacy::Asset(911811192)),
    ("sounds/metalgrass3.ogg", Legacy::Asset(911811192)),
    ("sounds/metalstone.mp3", Legacy::Asset(911820818)),
    ("sounds/metalstone.ogg", Legacy::Asset(911820818)),
    ("sounds/metalstone2.mp3", Legacy::Asset(911821347)),
    ("sounds/metalstone2.ogg", Legacy::Asset(911821347)),
    ("sounds/metalstone3.mp3", Legacy::Asset(911827855)),
    ("sounds/metalstone3.ogg", Legacy::Asset(911827855)),
    ("sounds/ouch.ogg", Legacy::Bundled("sounds/oof.ogg")),
    ("sounds/paintball.wav", Legacy::Asset(11900833)),
    ("sounds/plasticgrass.mp3", Legacy::Asset(911828855)),
    ("sounds/plasticgrass.ogg", Legacy::Asset(911828855)),
    ("sounds/plasticgrass2.mp3", Legacy::Asset(911829392)),
    ("sounds/plasticgrass2.ogg", Legacy::Asset(911829392)),
    ("sounds/plasticgrass3.mp3", Legacy::Asset(911829851)),
    ("sounds/plasticgrass3.ogg", Legacy::Asset(911829851)),
    ("sounds/plasticice.mp3", Legacy::Asset(911830367)),
    ("sounds/plasticice.ogg", Legacy::Asset(911830367)),
    ("sounds/plasticice2.mp3", Legacy::Asset(911831229)),
    ("sounds/plasticice2.ogg", Legacy::Asset(911831229)),
    ("sounds/plasticice3.mp3", Legacy::Asset(911831740)),
    ("sounds/plasticice3.ogg", Legacy::Asset(911831740)),
    ("sounds/plasticmetal.mp3", Legacy::Asset(911832918)),
    ("sounds/plasticmetal.ogg", Legacy::Asset(911832918)),
    ("sounds/plasticmetal2.mp3", Legacy::Asset(911833342)),
    ("sounds/plasticmetal2.ogg", Legacy::Asset(911833342)),
    ("sounds/plasticmetal3.mp3", Legacy::Asset(911833850)),
    ("sounds/plasticmetal3.ogg", Legacy::Asset(911833850)),
    ("sounds/plasticplastic.mp3", Legacy::Asset(911844016)),
    ("sounds/plasticplastic.ogg", Legacy::Asset(911844016)),
    ("sounds/plasticplastic2.mp3", Legacy::Asset(911844900)),
    ("sounds/plasticplastic2.ogg", Legacy::Asset(911844900)),
    ("sounds/plasticplastic3.mp3", Legacy::Asset(911847771)),
    ("sounds/plasticplastic3.ogg", Legacy::Asset(911847771)),
    ("sounds/plasticstone.mp3", Legacy::Asset(911848836)),
    ("sounds/plasticstone.ogg", Legacy::Asset(911848836)),
    ("sounds/plasticstone2.mp3", Legacy::Asset(911849596)),
    ("sounds/plasticstone2.ogg", Legacy::Asset(911849596)),
    ("sounds/plasticstone3.mp3", Legacy::Asset(911850337)),
    ("sounds/rocket shot.wav", Legacy::Asset(12222084)),
    ("sounds/rocket whoosh 01.wav", Legacy::Asset(12222095)),
    ("sounds/rubber band sling shot.mp3", Legacy::Asset(911852163)),
    ("sounds/rubber band.mp3", Legacy::Asset(911852755)),
    ("sounds/short spring sound.wav", Legacy::Asset(12222124)),
    ("sounds/shoulder fired rocket.wav", Legacy::Asset(12222132)),
    ("sounds/snap.mp3", Legacy::Asset(5941783247)),
    ("sounds/snap.wav", Legacy::Asset(5941783247)),
    ("sounds/splat.mp3", Legacy::Asset(911853182)),
    ("sounds/splat.wav", Legacy::Asset(911853182)),
    ("sounds/stone.mp3", Legacy::Asset(911861152)),
    ("sounds/stone.ogg", Legacy::Asset(911861152)),
    ("sounds/stone2.mp3", Legacy::Asset(911861839)),
    ("sounds/stone2.ogg", Legacy::Asset(911861839)),
    ("sounds/stone3.mp3", Legacy::Asset(911862556)),
    ("sounds/stone3.ogg", Legacy::Asset(911862556)),
    ("sounds/switch.mp3", Legacy::Asset(911863037)),
    ("sounds/switch.wav", Legacy::Asset(911863037)),
    ("sounds/switch3.mp3", Legacy::Asset(911863643)),
    ("sounds/switch3.wav", Legacy::Asset(911863643)),
    ("sounds/swoosh.mp3", Legacy::Asset(911864050)),
    ("sounds/swoosh.wav", Legacy::Asset(911864050)),
    ("sounds/swordlunge.mp3", Legacy::Asset(911864442)),
    ("sounds/swordlunge.wav", Legacy::Asset(911864442)),
    ("sounds/swordslash.mp3", Legacy::Asset(911865258)),
    ("sounds/swordslash.wav", Legacy::Asset(911865258)),
    ("sounds/unsheath.mp3", Legacy::Asset(911865819)),
    ("sounds/unsheath.wav", Legacy::Asset(911865819)),
    ("sounds/uuhhh.mp3", Legacy::Bundled("sounds/oof.ogg")),
    ("sounds/uuhhh.wav", Legacy::Bundled("sounds/oof.ogg")),
    ("sounds/victory.mp3", Legacy::Asset(911866487)),
    ("sounds/victory.wav", Legacy::Asset(911866487)),
    ("sounds/woodgrass.mp3", Legacy::Asset(911866946)),
    ("sounds/woodgrass.ogg", Legacy::Asset(911866946)),
    ("sounds/woodgrass2.mp3", Legacy::Asset(911867581)),
    ("sounds/woodgrass2.ogg", Legacy::Asset(911867581)),
    ("sounds/woodgrass3.mp3", Legacy::Asset(911867906)),
    ("sounds/woodgrass3.ogg", Legacy::Asset(911867906)),
    ("sounds/woodice.mp3", Legacy::Asset(911868344)),
    ("sounds/woodice.ogg", Legacy::Asset(911868344)),
    ("sounds/woodice2.mp3", Legacy::Asset(911868755)),
    ("sounds/woodice2.ogg", Legacy::Asset(911868755)),
    ("sounds/woodice3.mp3", Legacy::Asset(911869335)),
    ("sounds/woodice3.ogg", Legacy::Asset(911869335)),
    ("sounds/woodmetal.mp3", Legacy::Asset(911870168)),
    ("sounds/woodmetal.ogg", Legacy::Asset(911870168)),
    ("sounds/woodmetal2.mp3", Legacy::Asset(911870926)),
    ("sounds/woodmetal2.ogg", Legacy::Asset(911870926)),
    ("sounds/woodmetal3.mp3", Legacy::Asset(911871717)),
    ("sounds/woodmetal3.ogg", Legacy::Asset(911871717)),
    ("sounds/woodplastic.mp3", Legacy::Asset(911872352)),
    ("sounds/woodplastic.ogg", Legacy::Asset(911872352)),
    ("sounds/woodplastic2.mp3", Legacy::Asset(911872923)),
    ("sounds/woodplastic2.ogg", Legacy::Asset(911872923)),
    ("sounds/woodplastic3.mp3", Legacy::Asset(911873417)),
    ("sounds/woodplastic3.ogg", Legacy::Asset(911873417)),
    ("sounds/woodstone.mp3", Legacy::Asset(911874027)),
    ("sounds/woodstone.ogg", Legacy::Asset(911874027)),
    ("sounds/woodstone2.mp3", Legacy::Asset(911874643)),
    ("sounds/woodstone2.ogg", Legacy::Asset(911874643)),
    ("sounds/woodstone3.mp3", Legacy::Asset(911875265)),
    ("sounds/woodstone3.ogg", Legacy::Asset(911875265)),
    ("sounds/woodwood.mp3", Legacy::Asset(911875632)),
    ("sounds/woodwood.ogg", Legacy::Asset(911875632)),
    ("sounds/woodwood2.mp3", Legacy::Asset(911876321)),
    ("sounds/woodwood2.ogg", Legacy::Asset(911876321)),
    ("sounds/woodwood3.mp3", Legacy::Asset(911877131)),
    ("sounds/woodwood3.ogg", Legacy::Asset(911877131)),
];

/// The URI a Roblox asset is fetched under, whatever form names it.
fn fetch_key(id: u64) -> Rc<str> {
    format!("rbxassetid://{id}").into()
}

/// A tracked Sound: the SoundId text it loads, the length once it has loaded
/// (kept while it is outside the DataModel: the Sound still holds its asset,
/// so it loads again at once when it returns), and whether it is inside.
struct Entry {
    uri: Rc<str>,
    length: Option<f64>,
    inside: bool,
}

impl Entry {
    fn loaded(&self) -> Option<f64> {
        self.length.filter(|_| self.inside)
    }
}

/// One world's Sounds.
#[derive(Default)]
struct Book {
    /// The world this book is for (a new world can reuse a dropped one's address).
    world: std::rc::Weak<RefCell<world::World>>,
    /// Whether every Sound present when loading started has been looked at.
    scanned: bool,
    sounds: HashMap<Box<str>, Entry>,
    /// SoundId text -> Sounds loaded with it (checked when used).
    holders: HashMap<Rc<str>, Vec<Box<str>>>,
    /// Fetch key -> Sounds waiting for its fetch.
    waiting: HashMap<Rc<str>, Vec<Box<str>>>,
    /// Sounds whose asset is known: they load on the next step.
    due: Vec<Box<str>>,
    /// Fetch keys with a new result for this world's waiters.
    ready: Vec<Rc<str>>,
    /// Received Sounds outside the DataModel, looked at again when more arrives.
    dormant: Vec<Box<str>>,
}

impl Book {
    /// Stop tracking Sound `id` (destroyed): it no longer holds its asset.
    fn release(&mut self, id: &str) -> Option<Entry> {
        let entry = self.sounds.remove(id)?;
        if let Some(list) = self.holders.get_mut(&entry.uri) {
            list.retain(|held| &**held != id);
            if list.is_empty() {
                self.holders.remove(&entry.uri);
            }
        }
        Some(entry)
    }
    /// The length of a live Sound holding exactly this SoundId text (one
    /// that loaded it and was not destroyed or pointed elsewhere since).
    fn held(&mut self, ctx: &WorldRef, uri: &Rc<str>) -> Option<f64> {
        let list = self.holders.get_mut(uri)?;
        let world = ctx.borrow();
        let sounds = &self.sounds;
        list.retain(|id| {
            sounds.get(id).is_some_and(|e| e.uri == *uri && e.length.is_some()) && world.nodes.is_live(id)
        });
        list.dedup();
        let found = list.first().and_then(|id| sounds.get(id)?.length);
        if list.is_empty() {
            self.holders.remove(uri);
        }
        found
    }
}

/// One worker's batch of fetches.
struct Job {
    keys: Vec<Rc<str>>,
    done: Vec<bool>,
    results: Receiver<(usize, Option<f64>)>,
}

#[derive(Default)]
pub(super) struct Loads {
    worlds: HashMap<usize, Book>,
    /// Fetch key (or the SoundId text of a file or a failure) -> length, or None for a failure.
    results: HashMap<Rc<str>, Option<f64>>,
    order: VecDeque<Rc<str>>,
    jobs: Vec<Job>,
    /// Fetches waiting for a worker; the front goes first.
    queue: VecDeque<Rc<str>>,
    queued: HashSet<Rc<str>>,
    /// Outstanding fetches a script waits on (Play, PreloadAsync): counted by
    /// ContentProvider.RequestQueueSize.
    demanded: HashSet<Rc<str>>,
    lines: usize,
}

impl Loads {
    /// The book for `ctx`'s world, replacing one left by a dropped world.
    fn book(&mut self, ctx: &WorldRef) -> &mut Book {
        let book = self.worlds.entry(world_key(ctx)).or_default();
        if !std::ptr::eq(book.world.as_ptr(), Rc::as_ptr(ctx)) || book.world.strong_count() == 0 {
            *book = Book { world: Rc::downgrade(ctx), ..Book::default() };
        }
        book
    }
    fn book_ref(&self, ctx: &WorldRef) -> Option<&Book> {
        self.worlds
            .get(&world_key(ctx))
            .filter(|book| std::ptr::eq(book.world.as_ptr(), Rc::as_ptr(ctx)) && book.world.strong_count() > 0)
    }
    fn remember(&mut self, key: Rc<str>, result: Option<f64>) {
        if self.results.insert(key.clone(), result).is_none() {
            self.order.push_back(key);
            while self.order.len() > MAX_RESULTS {
                if let Some(old) = self.order.pop_front() {
                    self.results.remove(&old);
                }
            }
        }
    }
    fn in_job(&self, key: &str) -> bool {
        self.jobs.iter().any(|job| job.keys.iter().zip(&job.done).any(|(k, done)| !done && &**k == key))
    }
    fn fetching(&self, key: &str) -> bool {
        self.queued.contains(key) || self.in_job(key)
    }
    fn request(&mut self, key: Rc<str>, first: bool) {
        if self.results.contains_key(&key) || self.in_job(&key) {
            return;
        }
        if self.queued.contains(&key) {
            if first {
                if let Some(at) = self.queue.iter().position(|k| *k == key).filter(|at| *at > 0) {
                    let key = self.queue.remove(at).unwrap();
                    self.queue.push_front(key);
                }
            }
            return;
        }
        self.queued.insert(key.clone());
        if first {
            self.queue.push_front(key);
        } else {
            self.queue.push_back(key);
        }
    }
}

enum Effect {
    Unload(Box<str>),
    Load(Box<str>, Rc<str>, f64),
    Fail(Box<str>, Rc<str>, &'static str),
    Status(Rc<str>, content_status::Status),
}

/// Loading runs in a world with an asset host, outside Actor forks (which
/// read the root's results).
pub(super) fn enabled(lua: &Lua, ctx: &WorldRef) -> bool {
    lua.app_data_ref::<std::sync::Arc<dyn crate::animation_assets::AnimationBackend>>().is_some()
        && !world::uses_actor_namespace(ctx)
}

fn loads(lua: &Lua) -> mlua::AppDataRefMut<'_, Loads> {
    if lua.app_data_ref::<Loads>().is_none() {
        lua.set_app_data(Loads::default());
    }
    lua.app_data_mut::<Loads>().expect("sound loads installed")
}

fn current_uri(ctx: &WorldRef, id: &str) -> String {
    world::get_property(ctx, id, "SoundId")
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Whether Sound `id` should hold `uri` loaded: live, in the DataModel and naming something.
fn wants(ctx: &WorldRef, id: &str, uri: &str) -> bool {
    let world = ctx.borrow();
    !uri.is_empty()
        && world.nodes.is_live(id)
        && world.nodes.class_name(id) == Some("Sound")
        && world::in_data_model(&world, id)
}

/// Bring Sound `id`'s load state in line with where it is and what it names.
pub(super) fn refresh(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    if !enabled(lua, ctx) {
        return Ok(());
    }
    let uri = current_uri(ctx, id);
    refresh_as(lua, ctx, id, uri)
}

/// `refresh` with the SoundId a write is storing (read before its twin settles).
pub(super) fn refresh_as(lua: &Lua, ctx: &WorldRef, id: &str, uri: String) -> mlua::Result<()> {
    if !enabled(lua, ctx) {
        return Ok(());
    }
    let effects = plan(lua, ctx, id, uri);
    apply(lua, ctx, effects)
}

fn plan(lua: &Lua, ctx: &WorldRef, id: &str, uri: String) -> Vec<Effect> {
    let (sound, inside) = {
        let world = ctx.borrow();
        let sound = world.nodes.is_live(id) && world.nodes.class_name(id) == Some("Sound");
        (sound, sound && world::in_data_model(&world, id))
    };
    let tracked = sound && !uri.is_empty() && source(&uri) != Source::Workspace;
    let mut effects = Vec::new();
    let mut guard = loads(lua);
    let state = &mut *guard;
    let book = state.book(ctx);
    if let Some(entry) = book.sounds.get_mut(id) {
        if tracked && *entry.uri == *uri {
            if entry.inside == inside {
                return effects;
            }
            entry.inside = inside;
            match (inside, entry.length) {
                (false, Some(_)) => effects.push(Effect::Unload(id.into())),
                (true, Some(length)) => effects.push(Effect::Load(id.into(), entry.uri.clone(), length)),
                (true, None) => {
                    let uri = entry.uri.clone();
                    book.sounds.remove(id);
                    start_load(state, id, uri, &mut effects, ctx);
                }
                (false, None) => {}
            }
            return effects;
        }
        let entry = book.release(id).unwrap();
        if entry.loaded().is_some() {
            effects.push(Effect::Unload(id.into()));
        }
    }
    if tracked && inside {
        start_load(state, id, uri.into(), &mut effects, ctx);
    }
    effects
}

/// Sound `id` (in the DataModel, untracked) begins loading `uri`: at once
/// when a live Sound holds that SoundId text, else on a later step.
fn start_load(state: &mut Loads, id: &str, uri: Rc<str>, effects: &mut Vec<Effect>, ctx: &WorldRef) {
    let book = state.book(ctx);
    if let Some(length) = book.held(ctx, &uri) {
        book.sounds.insert(id.into(), Entry { uri: uri.clone(), length: Some(length), inside: true });
        book.holders.entry(uri.clone()).or_default().push(id.into());
        effects.push(Effect::Load(id.into(), uri, length));
        return;
    }
    book.sounds.insert(id.into(), Entry { uri: uri.clone(), length: None, inside: true });
    let Source::Asset(asset) = source(&uri) else {
        book.due.push(id.into());
        return;
    };
    let key = fetch_key(asset);
    let known = state.results.contains_key(&key);
    let book = state.book(ctx);
    if known {
        book.due.push(id.into());
        return;
    }
    book.waiting.entry(key.clone()).or_default().push(id.into());
    let fresh = !state.fetching(&key);
    state.request(key, false);
    if fresh {
        effects.push(Effect::Status(uri, content_status::Status::Loading));
    }
}

fn apply(lua: &Lua, ctx: &WorldRef, effects: Vec<Effect>) -> mlua::Result<()> {
    if effects.is_empty() {
        return Ok(());
    }
    let hub = lua.app_data_ref::<super::super::signals::SignalHubRef>().is_some();
    for effect in effects {
        match effect {
            Effect::Unload(id) => {
                if !ctx.borrow().nodes.contains_key(&id) {
                    continue;
                }
                world::set_engine_property(ctx, &id, "IsLoaded", json!(false), None)?;
                world::set_engine_property(ctx, &id, "TimeLength", json!(0.), None)?;
                transport(lua, ctx, &id, None);
                if hub {
                    world::emit_property_changed(lua, ctx, &id, "IsLoaded")?;
                }
            }
            Effect::Load(id, uri, length) => {
                if !ctx.borrow().nodes.is_live(&id) {
                    continue;
                }
                world::set_engine_property(ctx, &id, "IsLoaded", json!(true), None)?;
                world::set_engine_property(ctx, &id, "TimeLength", json!(length), None)?;
                transport(lua, ctx, &id, Some(length));
                if hub {
                    world::emit_property_changed(lua, ctx, &id, "IsLoaded")?;
                    if length != 0. {
                        world::emit_property_changed(lua, ctx, &id, "TimeLength")?;
                    }
                    playback_event(lua, ctx, &id, "Loaded", vec![Value::String(lua.create_string(&*uri)?)])?;
                }
            }
            Effect::Fail(id, uri, reason) => {
                let log = !reason.is_empty() && {
                    let mut state = loads(lua);
                    state.lines += 1;
                    state.lines <= MAX_FAILURE_LINES
                };
                if log && ctx.borrow().nodes.is_live(&id) {
                    let line = format!("Failed to load sound {uri}: {reason}");
                    super::super::source_helpers::engine_log(lua, ctx, line.as_bytes(), "MessageError")?;
                }
            }
            Effect::Status(uri, status) => content_status::publish(lua, ctx, &uri, status)?,
        }
    }
    Ok(())
}

/// Mirror a load into the Sound's transport, if it has one.
fn transport(lua: &Lua, ctx: &WorldRef, id: &str, length: Option<f64>) {
    let wk = world_key(ctx);
    // A busy store catches up when the Sound's transport next loads (`sound_load`).
    let Ok(Some(mut store)) = lua.try_app_data_mut::<Store>() else { return };
    if let Some(index) = store.find_sound(wk, id) {
        let s = &mut store.sounds[index];
        s.attempted = true;
        s.decode_failed = false;
        s.loaded = length.is_some();
        s.duration = length;
    }
}

/// What the loader knows of Sound `id` naming `uri`: None when it does not
/// track that SoundId (no asset host, or a script file), else its length
/// when loaded. Never starts anything.
pub(super) fn peek(lua: &Lua, ctx: &WorldRef, id: &str, uri: &str) -> Option<Option<f64>> {
    if !enabled(lua, ctx) || uri.starts_with("rbxasset://workspace/") {
        return None;
    }
    let state = lua.app_data_ref::<Loads>();
    let entry = state.as_ref().and_then(|s| s.book_ref(ctx)?.sounds.get(id));
    Some(entry.filter(|e| &*e.uri == uri).and_then(Entry::loaded))
}

/// IsLoaded / TimeLength for a read: `peek`, taking up a Sound the hooks
/// have not seen yet.
pub(super) fn loaded(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Option<f64>>> {
    let uri = current_uri(ctx, id);
    let Some(known) = peek(lua, ctx, id, &uri) else { return Ok(None) };
    if known.is_some() {
        return Ok(Some(known));
    }
    let untracked = lua.app_data_ref::<Loads>().is_none_or(|s| {
        s.book_ref(ctx).is_none_or(|b| !b.sounds.contains_key(id))
    });
    if untracked && wants(ctx, id, &uri) {
        refresh_as(lua, ctx, id, uri.clone())?;
        return Ok(peek(lua, ctx, id, &uri));
    }
    Ok(Some(None))
}

/// A script waits on Sound `id`'s asset (Play, Resume, PreloadAsync, a load
/// signal): fetch it before the rest. `prefetch` fetches it even when the
/// Sound itself cannot load (PreloadAsync of a Sound outside the DataModel
/// fetches its asset; the Sound stays unloaded).
pub(super) fn demand(lua: &Lua, ctx: &WorldRef, id: &str, prefetch: bool) -> mlua::Result<()> {
    if !enabled(lua, ctx) {
        return Ok(());
    }
    let uri = current_uri(ctx, id);
    refresh_as(lua, ctx, id, uri.clone())?;
    let Source::Asset(asset) = source(&uri) else { return Ok(()) };
    let key = fetch_key(asset);
    let waiting = {
        let state = loads(lua);
        state.book_ref(ctx).is_some_and(|b| b.waiting.get(&key).is_some_and(|w| w.iter().any(|s| &**s == id)))
    };
    if !waiting && !prefetch {
        return Ok(());
    }
    let fresh = {
        let mut state = loads(lua);
        let fresh = !state.results.contains_key(&key) && !state.fetching(&key);
        if !state.results.contains_key(&key) {
            state.demanded.insert(key.clone());
        }
        state.request(key, true);
        fresh
    };
    if fresh {
        content_status::publish(lua, ctx, &uri, content_status::Status::Loading)?;
    }
    Ok(())
}

/// A script stored `value` as Sound `id`'s SoundId or AudioContent: before
/// that write signals, unload the old asset and load the new one when
/// another Sound already holds it (the client's order: IsLoaded, IsLoaded,
/// TimeLength, SoundId, AudioContent).
pub(in crate::rust_host) fn asset_written(lua: &Lua, ctx: &WorldRef, id: &str, value: &Json) -> mlua::Result<()> {
    if !enabled(lua, ctx) {
        return Ok(());
    }
    let uri = match super::super::reflection::as_address(value.clone()) {
        Json::String(uri) => uri,
        _ => String::new(),
    };
    refresh_as(lua, ctx, id, uri)
}

/// Instance `id` moved from `old_parent`: when that took its subtree into or
/// out of the DataModel, its Sounds load or unload.
pub(in crate::rust_host) fn moved(lua: &Lua, ctx: &WorldRef, id: &str, old_parent: Option<&str>) -> mlua::Result<()> {
    if !enabled(lua, ctx) {
        return Ok(());
    }
    let sounds = {
        let world = ctx.borrow();
        if world.nodes.static_class_count(SOUND) == 0 {
            return Ok(());
        }
        let was = old_parent.is_some_and(|parent| world::in_data_model(&world, parent));
        if was == world::in_data_model(&world, id) {
            return Ok(());
        }
        sounds_under(&world, id)
    };
    for sound in sounds {
        refresh(lua, ctx, &sound)?;
    }
    Ok(())
}

fn sounds_under(world: &world::World, id: &str) -> Vec<String> {
    // Few Sounds: look up from each; else walk the moved subtree.
    if world.nodes.static_class_count(SOUND) <= 64 {
        let mut out: Vec<String> = world
            .nodes
            .class_ids_unordered(SOUND)
            .into_iter()
            .filter(|sound| world.nodes.is_live(sound) && descends(world, sound, id))
            .collect();
        out.sort_unstable();
        return out;
    }
    let mut out = Vec::new();
    if world.nodes.class_name(id) == Some("Sound") {
        out.push(id.to_owned());
    }
    out.extend(
        world::world_descendants(world, id)
            .into_iter()
            .filter(|d| world.nodes.class_name(d) == Some("Sound")),
    );
    out
}

/// Whether `id` is `root` or below it.
fn descends(world: &world::World, id: &str, root: &str) -> bool {
    let mut cursor = std::borrow::Cow::Borrowed(id);
    for _ in 0..4096 {
        if cursor == root {
            return true;
        }
        match world.nodes.live_parent_str(&cursor) {
            Some(parent) => cursor = parent,
            None => return false,
        }
    }
    false
}

/// A script is destroying `ids`: loaded Sounds among them unload first
/// (IsLoaded signals before Parent, as on the client).
pub(in crate::rust_host) fn destroying(lua: &Lua, ctx: &WorldRef, ids: &[String]) -> mlua::Result<()> {
    if !enabled(lua, ctx) || ctx.borrow().nodes.static_class_count(SOUND) == 0 {
        return Ok(());
    }
    let effects = {
        let mut state = loads(lua);
        if state.book_ref(ctx).is_none_or(|book| book.sounds.is_empty()) {
            return Ok(());
        }
        let book = state.book(ctx);
        let mut effects = Vec::new();
        for id in ids {
            if let Some(entry) = book.release(id) {
                if entry.loaded().is_some() {
                    effects.push(Effect::Unload(id.as_str().into()));
                }
            }
        }
        effects
    };
    apply(lua, ctx, effects)
}

/// Sound `id` is gone: drop what is kept for it.
pub(in crate::rust_host) fn forget(lua: &Lua, ctx: &WorldRef, id: &str) {
    if let Some(mut state) = lua.app_data_mut::<Loads>() {
        if state.book_ref(ctx).is_some() {
            state.book(ctx).release(id);
        }
    }
}

/// Received changes (after they are applied, before their events): removed
/// Sounds unload, new Sounds and new SoundIds load; Sounds waiting for their
/// ancestors are looked at again when instances arrive.
pub(in crate::rust_host) fn received(lua: &Lua, ctx: &WorldRef, actions: &[Json], after: u64) -> mlua::Result<()> {
    if !enabled(lua, ctx) {
        return Ok(());
    }
    let mut created = false;
    let mut removed = false;
    let mut sounds = Vec::new();
    for action in actions {
        if action.get("sequence").and_then(Json::as_u64).unwrap_or(0) <= after {
            continue;
        }
        match action["kind"].as_str() {
            Some("remove" | "destroy") => removed = true,
            Some("create") => {
                created = true;
                if action["node"]["class_name"] == "Sound" {
                    if let Some(id) = action["node"]["id"].as_str() {
                        sounds.push(id.to_owned());
                    }
                }
            }
            Some("set" | "set_property") => {
                let asset = action["fields"].as_object().is_some_and(|fields| {
                    fields.contains_key("SoundId") || fields.contains_key("AudioContent")
                }) || matches!(
                    action["property"].as_str().or_else(|| action["key"].as_str()),
                    Some("SoundId" | "AudioContent")
                );
                if let Some(id) = action["id"].as_str().filter(|_| asset) {
                    if ctx.borrow().nodes.class_name(id) == Some("Sound") {
                        sounds.push(id.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    if removed {
        // A removal takes its subtree out of the DataModel: loaded Sounds in
        // it unload, signalled, as when a script destroys them.
        let effects = {
            let mut state = loads(lua);
            let mut effects = Vec::new();
            if state.book_ref(ctx).is_some_and(|book| !book.sounds.is_empty()) {
                let book = state.book(ctx);
                let mut gone: Vec<Box<str>> = {
                    let world = ctx.borrow();
                    book.sounds.keys().filter(|id| !world.nodes.is_live(id)).cloned().collect()
                };
                gone.sort_unstable();
                for id in gone {
                    if book.release(&id).is_some_and(|entry| entry.loaded().is_some()) {
                        effects.push(Effect::Unload(id));
                    }
                }
            }
            effects
        };
        apply(lua, ctx, effects)?;
    }
    if created {
        let mut state = loads(lua);
        sounds.extend(state.book(ctx).dormant.drain(..).map(String::from));
    }
    if sounds.is_empty() {
        return Ok(());
    }
    let mut dormant = Vec::new();
    for id in sounds {
        let outside = {
            let world = ctx.borrow();
            world.nodes.is_live(&id) && !world::in_data_model(&world, &id)
        };
        if outside {
            dormant.push(id);
            continue;
        }
        refresh(lua, ctx, &id)?;
    }
    if !dormant.is_empty() {
        let mut state = loads(lua);
        let book = state.book(ctx);
        for id in dormant {
            if book.dormant.len() < MAX_DORMANT && !book.dormant.iter().any(|d| **d == *id) {
                book.dormant.push(id.into());
            }
        }
    }
    Ok(())
}

/// Once per frame: look at a new world's Sounds, collect finished fetches,
/// start queued ones, and load the Sounds whose assets are known.
pub(super) fn step(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    if !enabled(lua, ctx) {
        return Ok(());
    }
    let wk = world_key(ctx);
    let first = {
        let mut state = loads(lua);
        // Books of dropped worlds (a teleport's old place) go.
        state.worlds.retain(|_, book| book.world.strong_count() > 0);
        let book = state.book(ctx);
        !std::mem::replace(&mut book.scanned, true)
    };
    if first {
        let ids = {
            let world = ctx.borrow();
            let mut ids: Vec<String> = world.nodes.class_ids_unordered(SOUND)
                .into_iter()
                .filter(|id| world.nodes.is_live(id))
                .collect();
            ids.sort_unstable();
            ids
        };
        for id in ids {
            refresh(lua, ctx, &id)?;
        }
    }
    let mut effects = Vec::new();
    {
        let mut guard = loads(lua);
        let state = &mut *guard;
        let mut finished = Vec::new();
        state.jobs.retain_mut(|job| loop {
            match job.results.try_recv() {
                Ok((index, result)) => {
                    if let Some(done) = job.done.get_mut(index).filter(|done| !**done) {
                        *done = true;
                        finished.push((job.keys[index].clone(), result));
                    }
                }
                Err(TryRecvError::Empty) => break true,
                Err(TryRecvError::Disconnected) => {
                    for (key, done) in job.keys.iter().zip(&job.done) {
                        if !done {
                            finished.push((key.clone(), None));
                        }
                    }
                    break false;
                }
            }
        });
        while !state.queue.is_empty() {
            let mut keys = Vec::new();
            while keys.len() < BATCH {
                let Some(key) = state.queue.pop_front() else { break };
                state.queued.remove(&key);
                match state.results.get(&key) {
                    Some(result) => finished.push((key, *result)),
                    None => keys.push(key),
                }
            }
            if keys.is_empty() {
                continue;
            }
            let uris = keys.iter().map(|k| k.to_string()).collect();
            match super::modern_audio::audio_samples::load_lengths(lua, uris) {
                Ok(results) => {
                    let done = vec![false; keys.len()];
                    state.jobs.push(Job { keys, done, results });
                }
                Err(super::modern_audio::audio_samples::LoadError::Busy) => {
                    for key in keys.into_iter().rev() {
                        state.queued.insert(key.clone());
                        state.queue.push_front(key);
                    }
                    break;
                }
                Err(super::modern_audio::audio_samples::LoadError::Unavailable) => {
                    finished.extend(keys.into_iter().map(|key| (key, None)));
                }
            }
        }
        for (key, result) in finished {
            state.remember(key.clone(), result);
            state.demanded.remove(&key);
            for book in state.worlds.values_mut() {
                book.ready.push(key.clone());
            }
            let status = if result.is_some() { content_status::Status::Success } else { content_status::Status::Failure };
            effects.push(Effect::Status(key, status));
        }
        let Loads { worlds, results, .. } = state;
        let Some(book) = worlds.get_mut(&wk) else { return Ok(()) };
        let ready = std::mem::take(&mut book.ready);
        let mut settle = std::mem::take(&mut book.due);
        for key in ready {
            settle.extend(book.waiting.remove(&key).unwrap_or_default());
        }
        let world = ctx.borrow();
        let mut seen = HashSet::new();
        let mut refetch = Vec::new();
        for id in settle {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(entry) = book.sounds.get_mut(&id) else { continue };
            if entry.length.is_some() || !entry.inside || !world.nodes.is_live(&id) {
                continue;
            }
            let uri = entry.uri.clone();
            let result = match source(&uri) {
                Source::Bundled(length) => {
                    record(results, &uri, Some(length));
                    Ok(length)
                }
                Source::Fails(reason) => {
                    record(results, &uri, None);
                    Err(reason)
                }
                Source::Asset(asset) => match results.get(&fetch_key(asset)) {
                    Some(Some(length)) => Ok(*length),
                    Some(None) => Err(""),
                    None => {
                        // Evicted meanwhile: wait for a new fetch.
                        book.waiting.entry(fetch_key(asset)).or_default().push(id.clone());
                        refetch.push(fetch_key(asset));
                        continue;
                    }
                },
                Source::Workspace => continue,
            };
            match result {
                Ok(length) => {
                    entry.length = Some(length);
                    book.holders.entry(uri.clone()).or_default().push(id.clone());
                    effects.push(Effect::Load(id, uri, length));
                }
                Err(reason) => {
                    effects.push(Effect::Fail(id, uri.clone(), reason));
                    effects.push(Effect::Status(uri, content_status::Status::Failure));
                }
            }
        }
        drop(world);
        for key in refetch {
            state.request(key, false);
        }
    }
    let mut published = HashSet::new();
    effects.retain(|effect| match effect {
        Effect::Status(uri, status) => published.insert((uri.clone(), *status as u8)),
        _ => true,
    });
    apply(lua, ctx, effects)
}

/// A file's or failure's result, for GetAssetFetchStatus (bounded with the rest).
fn record(results: &mut HashMap<Rc<str>, Option<f64>>, uri: &Rc<str>, result: Option<f64>) {
    if uri.len() <= 256 && (results.len() < MAX_RESULTS || results.contains_key(uri)) {
        results.insert(uri.clone(), result);
    }
}

/// ContentProvider:GetAssetFetchStatus for what the loader fetched.
pub(super) fn status(lua: &Lua, uri: &str) -> Option<content_status::Status> {
    let state = lua.app_data_ref::<Loads>()?;
    let found = |key: &str| {
        state.results.get(key).map(|r| {
            if r.is_some() { content_status::Status::Success } else { content_status::Status::Failure }
        })
    };
    match source(uri) {
        Source::Asset(asset) => {
            let key = fetch_key(asset);
            found(&key).or_else(|| state.fetching(&key).then_some(content_status::Status::Loading))
        }
        Source::Bundled(_) | Source::Fails(_) => found(uri),
        Source::Workspace => None,
    }
}

/// Outstanding fetches scripts wait on, for RequestQueueSize.
pub(super) fn demanded(lua: &Lua) -> Vec<String> {
    lua.app_data_ref::<Loads>()
        .map(|s| s.demanded.iter().filter(|k| s.fetching(k)).map(|k| k.to_string()).collect())
        .unwrap_or_default()
}

/// Bytes kept by the loader, for the memory report.
pub(super) fn storage_bytes(lua: &Lua) -> usize {
    use std::mem::size_of;
    let Some(state) = lua.app_data_ref::<Loads>() else { return 0 };
    let mut bytes = state.results.capacity() * (size_of::<Rc<str>>() + size_of::<Option<f64>>())
        + state.results.keys().map(|k| k.len()).sum::<usize>()
        + state.order.capacity() * size_of::<Rc<str>>();
    for book in state.worlds.values() {
        bytes += book.sounds.capacity() * (size_of::<Box<str>>() + size_of::<Entry>())
            + book.sounds.keys().map(|k| k.len()).sum::<usize>()
            + book.holders.values().map(|v| v.capacity() * size_of::<Box<str>>()).sum::<usize>()
            + book.waiting.values().map(|v| v.capacity() * size_of::<Box<str>>()).sum::<usize>();
    }
    bytes
}

/// Whether no fetch or load is outstanding (tests step until it is).
#[cfg(test)]
pub(super) fn idle(lua: &Lua) -> bool {
    lua.app_data_ref::<Loads>().is_none_or(|s| {
        s.jobs.is_empty() && s.queue.is_empty() && s.worlds.values().all(|b| b.due.is_empty() && b.ready.is_empty())
    })
}

#[cfg(test)]
#[path = "sound_loading_tests.rs"]
mod tests;
