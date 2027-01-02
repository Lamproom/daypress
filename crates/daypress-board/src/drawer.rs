//! GTK4 Layer-Shell drawer UI for `daypress`: Today, Calendar, and Catalog.

use crate::icons;
use crate::linux::load_config;
use crate::raster::{PreviewKey, RasterJob, RasterPool, ThemeSig};
use crate::runner::Runner;
use async_channel::Sender;
use bar_anchor::Anchor;
use bar_anchor::drawer::{Close, Drawer, Opening, Options, ToggleAction};
use bar_anchor::keys::{self, Nav, NavKeys, Press};
use bar_anchor::kit::{self, Emphasis, ellipsized, wrapped};
use bar_anchor::widgets::{self, Again, Header, Notice, Status, Tabs, Tone, label};
use chrono::{Datelike, Local, NaiveDate};
use daypress_core::almanac::{Almanac, Category, Plate, month_theme};
use daypress_core::config::{Config, MIN_DRAWER_WIDTH};
use daypress_core::lamp::{LEAF, Lamp, Loaded, LoadedCache, Moment};
use daypress_core::oklch::ThemePreset;
use daypress_core::paths;
use daypress_core::state::{State, mm_dd_key};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

const DRAWER_MAX_HEIGHT: f64 = 0.80;
const DRAWER_GAP: f64 = 8.0;
/// Plates on one catalog page.
const PAGE: usize = 16;
/// Previews kept; enough for the whole catalog in one theme, some 60 KB each.
const TEXTURES_KEPT: usize = 400;

pub enum Msg {
    OtherDrawerOpened,
    Control {
        cmd: String,
        anchor: Option<Anchor>,
    },
    /// What it shows may have changed: the config, the state, the almanac.
    Refresh,
    /// A `daypress` command finished, with what went wrong if it failed.
    CommandDone(Option<String>),
    /// A background preview raster finished.
    TextureReady {
        key: PreviewKey,
        width: u32,
        height: u32,
        rgba: Option<Vec<u8>>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Today,
    Calendar,
    Catalog,
}

impl Tab {
    const ALL: [(Tab, &'static str); 3] =
        [(Tab::Today, "Today"), (Tab::Calendar, "Calendar"), (Tab::Catalog, "Catalog")];
}

/// The keys the footer lists.
const HINTS: [(&str, &str); 6] =
    [("1-3", "tabs"), ("n", "next"), ("p", "pin"), ("f", "flag"), ("c", "card"), ("Esc", "close")];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CatFilter {
    All,
    Category(Category),
    Flagged,
}

impl CatFilter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Category(c) => c.label(),
            Self::Flagged => "Flagged",
        }
    }
}

fn mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

pub struct Board {
    /// The window, its placement, the open motion and the click outside.
    drawer: Rc<Drawer>,
    #[cfg(test)]
    panel: gtk::Box,
    runner: Runner,
    raster: RasterPool,
    loaded_cache: RefCell<LoadedCache>,
    cfg: RefCell<Config>,
    tab: Cell<Tab>,
    tabs: Tabs<Tab>,
    header: Header,
    notice: Notice,
    content: gtk::Box,
    selected_month: Cell<u32>,
    selected_day: Cell<Option<(u32, u32)>>,
    filter: Cell<CatFilter>,
    page: Cell<usize>,
    /// The plate the first `f` named, which a second `f` flags.
    flag_again: RefCell<Again>,
    active_look: RefCell<Option<ThemeSig>>,
    textures: RefCell<HashMap<PreviewKey, gdk::MemoryTexture>>,
    picture_slots: RefCell<HashMap<PreviewKey, Vec<glib::WeakRef<gtk::Picture>>>>,
    shooting: Cell<bool>,
    /// What the last render drew from, so an echo of it is not drawn again.
    drawn: RefCell<Option<(u64, NaiveDate, Lamp)>>,
}

fn error_card(title: &str, detail: &str) -> gtk::Box {
    let card = kit::card(Some(Status::Stop), Emphasis::Tint);
    card.append(&kit::heading(title, None, Some(Status::Stop)));
    card.append(&wrapped(detail, &["species-meta"]));
    card
}

/// The end cut from text too long for the drawer.
const END: gtk::pango::EllipsizeMode = gtk::pango::EllipsizeMode::End;

fn days_in_month(year: i32, month: u32) -> u32 {
    let next_m = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let start = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_default();
    let end = NaiveDate::from_ymd_opt(next_m.0, next_m.1, 1).unwrap_or(start);
    (end - start).num_days().max(28) as u32
}

fn resolve_active_plate<'a>(
    almanac: &'a Almanac,
    state: &State,
    cfg: &Config,
    today: NaiveDate,
) -> Option<&'a Plate> {
    // What is on the desktop, flagged or not: the buttons act on it.
    if let Some(p) = state.current_plate.as_deref().and_then(|id| almanac.get(id)) {
        return Some(p);
    }
    state.resolve_plate(almanac, today, cfg.cycle).map(|c| c.plate)
}

impl Board {
    /// `shot` builds a plain window that leaves the other drawers alone.
    pub fn new(app: &gtk::Application, tx: Sender<Msg>, shot: bool) -> Rc<Self> {
        let cfg = load_config();

        let header = Header::new("DAYPRESS");
        header.lamp.set_text(LEAF);
        header.set_sub("Daily botanical plates");
        let notice = Notice::new();
        let tabs = Tabs::new(&Tab::ALL, true);
        tabs.set_compact(true);
        tabs.select(Tab::Today);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_child(Some(&content));

        let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        footer.add_css_class("footer");
        footer.append(&kit::footer_hints(&HINTS));

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 10);
        panel.add_css_class("panel");
        panel.append(&header.root);
        panel.append(notice.widget());
        panel.append(tabs.widget());
        panel.append(&scroll);
        panel.append(&footer);

        let width = cfg.bar.drawer_width.max(MIN_DRAWER_WIDTH);
        let defaults = Options::new("daypress", "Daypress");
        let drawer = Drawer::new(
            app,
            &panel,
            Options {
                layer: defaults.layer && !shot,
                plain_size: (width + 48, 980),
                join_drawers: !shot && !paths::is_isolated(),
                width: width as f64,
                max_height: DRAWER_MAX_HEIGHT,
                gap: DRAWER_GAP,
                ..defaults
            },
        );
        bar_anchor::look::install(
            drawer.window(),
            "daypress",
            include_str!("style.css"),
            Some(paths::style_file()),
        );
        bar_anchor::look::set_font(cfg.theme_sync.font.as_deref());

        let today = Local::now().date_naive();
        let d = Rc::new(Self {
            drawer,
            #[cfg(test)]
            panel,
            raster: RasterPool::new(tx.clone()),
            runner: Runner::new(tx),
            loaded_cache: RefCell::new(LoadedCache::new()),
            cfg: RefCell::new(cfg),
            tab: Cell::new(Tab::Today),
            tabs,
            header,
            notice,
            content,
            selected_month: Cell::new(today.month()),
            selected_day: Cell::new(Some((today.month(), today.day()))),
            filter: Cell::new(CatFilter::All),
            page: Cell::new(0),
            flag_again: RefCell::new(Again::default()),
            active_look: RefCell::new(None),
            textures: RefCell::new(HashMap::new()),
            picture_slots: RefCell::new(HashMap::new()),
            shooting: Cell::new(false),
            drawn: RefCell::new(None),
        });
        d.connect();
        d
    }

    pub fn open_flag(&self) -> Arc<AtomicBool> {
        self.drawer.open_flag()
    }

    pub fn enable_idle_exit(self: &Rc<Self>, app: &gtk::Application, timeout: Duration) {
        let w = Rc::downgrade(self);
        self.drawer.enable_idle_exit(app, timeout, move || {
            w.upgrade().is_some_and(|b| !b.runner.busy() && !b.raster.busy())
        });
    }

    fn connect(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.tabs.connect_selected(move |tab| {
            if let Some(d) = w.upgrade() {
                d.set_tab(tab);
            }
        });
        // A first `f` does not carry over to the next time it opens.
        let w = Rc::downgrade(self);
        self.drawer.on_close(move |_| {
            if let Some(d) = w.upgrade() {
                d.flag_again.borrow_mut().reset();
            }
        });
        let w = Rc::downgrade(self);
        keys::attach(self.drawer.window(), move |press| match w.upgrade() {
            Some(d) => d.on_key(press),
            None => glib::Propagation::Proceed,
        });
    }

    /// The shared keys (Esc, Tab, Shift+Tab, 1-3) and the drawer's letters.
    /// Chords never get here, and a held letter acts once.
    fn on_key(self: &Rc<Self>, press: Press) -> glib::Propagation {
        if let Some(nav) = press.nav(NavKeys { tabs: self.tabs.count(), ..NavKeys::default() }) {
            let to = match nav {
                Nav::Close | Nav::Back => {
                    self.hide(Close::Escape);
                    None
                }
                Nav::Tab(i) => self.tabs.nth(i),
                Nav::NextTab => self.tabs.step(1),
                Nav::PrevTab => self.tabs.step(-1),
                Nav::Filter => None,
            };
            if let Some(tab) = to {
                self.set_tab(tab);
            }
            return glib::Propagation::Stop;
        }
        match press.key {
            gdk::Key::n | gdk::Key::p | gdk::Key::f | gdk::Key::c if self.runner.busy() => {}
            gdk::Key::n => self.send_cli(["next"]),
            gdk::Key::p => self.send_cli(["pin"]),
            gdk::Key::f => self.flag("Press f"),
            gdk::Key::c => self.toggle_card(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn send_cli<I, S>(self: &Rc<Self>, args: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        if self.shooting.get() {
            return;
        }
        self.runner.send(args.into_iter().map(Into::into).collect());
    }

    /// Flagging swaps the wallpaper and takes the plate out of rotation, so the
    /// key and the button both ask for themselves twice.
    fn flag(self: &Rc<Self>, how: &str) {
        let today = Local::now().date_naive();
        let target = {
            let mut cache = self.loaded_cache.borrow_mut();
            let loaded = cache.read();
            loaded
                .almanac
                .as_ref()
                .and_then(|a| resolve_active_plate(a, &loaded.state, &loaded.cfg, today))
                .map(|p| (p.id.clone(), p.latin.clone(), loaded.state.is_flagged(&p.id)))
        };
        let Some((id, latin, is_flagged)) = target else {
            return;
        };
        if is_flagged {
            self.show_notice(&format!("{latin} is already flagged"), Tone::Info);
            return;
        }
        let confirmed = self.flag_again.borrow_mut().press(&id, Instant::now());
        if confirmed {
            self.notice.end_flash();
            self.send_cli(["ban", &id, "--reason", "flagged in the drawer"]);
        } else {
            self.show_notice(&format!("{how} again to flag {latin}"), Tone::Info);
        }
    }

    fn toggle_card(self: &Rc<Self>) {
        let cur = {
            let mut cache = self.loaded_cache.borrow_mut();
            let loaded = cache.read();
            loaded.state.show_card_override.unwrap_or(loaded.cfg.show_card)
        };
        self.send_cli(["card", if cur { "off" } else { "on" }]);
    }

    pub fn handle(self: &Rc<Self>, msg: Msg) {
        match msg {
            Msg::OtherDrawerOpened => self.hide(Close::OtherDrawer),
            Msg::Control { cmd, anchor } => match cmd.as_str() {
                // One view: a toggle while open closes it.
                "toggle" => match self.drawer.toggle(true) {
                    ToggleAction::Hide => self.hide(Close::Asked),
                    ToggleAction::Open | ToggleAction::Switch => self.open(anchor),
                    ToggleAction::Ignore => {}
                },
                "show" => self.open(anchor),
                "hide" => self.hide(Close::Asked),
                _ => self.open(anchor),
            },
            Msg::Refresh => self.refresh(),
            Msg::CommandDone(failure) => {
                self.runner.done();
                if let Some(text) = failure {
                    self.show_notice(&text, Tone::Error);
                }
                self.refresh();
            }
            Msg::TextureReady { key, width, height, rgba } => {
                self.on_texture_ready(key, width, height, rgba);
            }
        }
    }

    fn refresh(self: &Rc<Self>) {
        let cfg = self.loaded_cache.borrow_mut().read().cfg.clone();
        if cfg.theme_sync.font != self.cfg.borrow().theme_sync.font {
            bar_anchor::look::set_font(cfg.theme_sync.font.as_deref());
        }
        *self.cfg.borrow_mut() = cfg;
        // The daemon and the file watch both report one command.
        if self.drawer.is_open() && *self.drawn.borrow() != Some(self.what_to_draw()) {
            self.render();
        }
    }

    /// Everything [`Self::render`] draws that does not come from a click.
    fn what_to_draw(&self) -> (u64, NaiveDate, Lamp) {
        let mut cache = self.loaded_cache.borrow_mut();
        let loaded = cache.read();
        let now = Moment::now(&loaded.cfg);
        let lamp = loaded.lamp(now);
        (cache.generation(), now.today, lamp)
    }

    /// A passing line over the tabs: 4 s, or 8 s for what went wrong.
    fn show_notice(&self, text: &str, tone: Tone) {
        self.notice.flash(text, tone, tone.lasts());
    }

    fn open(self: &Rc<Self>, anchor: Option<Anchor>) {
        let d = self.clone();
        self.drawer.open(anchor, move |opening| {
            if opening == Opening::Fresh && !d.shooting.get() {
                let today = Local::now().date_naive();
                d.selected_month.set(today.month());
                d.selected_day.set(Some((today.month(), today.day())));
            }
            d.render();
        });
    }

    fn hide(self: &Rc<Self>, why: Close) {
        self.drawer.close(why);
    }

    fn set_tab(self: &Rc<Self>, tab: Tab) {
        if tab != self.tab.get() {
            self.tab.set(tab);
            self.render();
        }
    }

    fn on_texture_ready(&self, key: PreviewKey, width: u32, height: u32, rgba: Option<Vec<u8>>) {
        let slots = self.picture_slots.borrow_mut().remove(&key).unwrap_or_default();
        let Some(rgba) = rgba else {
            return;
        };
        let is_active = self
            .active_look
            .borrow()
            .as_ref()
            .is_some_and(|(t, l)| *t == key.theme && *l == key.look);
        if !is_active {
            return;
        }
        let bytes = glib::Bytes::from_owned(rgba);
        let tex = gdk::MemoryTexture::new(
            width as i32,
            height as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            (width * 4) as usize,
        );
        {
            let mut textures = self.textures.borrow_mut();
            if textures.len() >= TEXTURES_KEPT {
                textures.clear();
            }
            textures.insert(key, tex.clone());
        }
        for weak in slots {
            if let Some(pic) = weak.upgrade() {
                pic.set_paintable(Some(&tex));
            }
        }
    }

    fn preview_picture(
        &self,
        almanac: &Almanac,
        plate: &Plate,
        theme_name: &str,
        cfg: &Config,
        show_card: bool,
        (w, req_w, req_h): (u32, i32, i32),
    ) -> gtk::Picture {
        let h = ((w as f64) * 9.0 / 16.0).round().max(1.0) as u32;
        let svg_path = almanac.svg_path(&plate.id);
        let key = PreviewKey {
            plate_id: plate.id.clone(),
            theme: theme_name.to_string(),
            show_card,
            width: w,
            look: (cfg.nord_embrace.to_bits(), cfg.show_matte, cfg.custom_bg.clone()),
            files: (mtime(&svg_path), mtime(&almanac.dir.join("almanac.toml"))),
        };
        let pic = gtk::Picture::new();
        pic.set_can_shrink(true);
        pic.set_content_fit(gtk::ContentFit::Contain);
        pic.set_size_request(req_w, req_h);
        if let Some(tex) = self.textures.borrow().get(&key) {
            pic.set_paintable(Some(tex));
            return pic;
        }
        self.picture_slots.borrow_mut().entry(key.clone()).or_default().push(pic.downgrade());
        let theme =
            ThemePreset::parse(theme_name, cfg.custom_bg.as_deref()).unwrap_or(ThemePreset::Nord);
        self.raster.request(RasterJob {
            key,
            svg_path,
            plate: plate.clone(),
            theme,
            embrace: cfg.nord_embrace,
            show_matte: cfg.show_matte,
            show_card,
            width: w,
            height: h,
            date_label: format!("DAYPRESS - NO. {:03}", plate.number),
        });
        pic
    }

    fn update_header(&self, loaded: &Loaded, today: NaiveDate, lamp: &Lamp) {
        let Loaded { cfg, state, .. } = loaded;
        let alm = loaded.almanac.as_ref();
        let (tone, chip) = match lamp.class.as_str() {
            "pinned" => (Status::Caution, "pinned"),
            "low" => (Status::Caution, "low stock"),
            "stale" => (Status::Burn, "stale"),
            "error" => (Status::Stop, "error"),
            _ => (Status::Go, "active"),
        };
        self.header.set_tone(tone, chip);

        let theme_name = &state.theme_name(cfg);
        if !loaded.errors.is_empty() {
            self.header.set_sub("Setup needs attention");
        } else if let Some(a) = alm
            && let Some(p) = resolve_active_plate(a, state, cfg, today)
        {
            self.header.set_sub(&format!("{} ({})", p.latin, theme_name));
        } else if let Some(a) = alm {
            self.header.set_sub(&format!("{} plates ready ({})", a.plates.len(), theme_name));
        } else {
            self.header.set_sub("No plates directory found");
        }
    }

    pub fn render(self: &Rc<Self>) {
        self.picture_slots.borrow_mut().clear();
        self.raster.cancel_queued();

        let drawn = self.what_to_draw();
        let (today, lamp) = (drawn.1, drawn.2.clone());
        *self.drawn.borrow_mut() = Some(drawn);
        let mut cache = self.loaded_cache.borrow_mut();
        let loaded = cache.read();

        self.update_header(loaded, today, &lamp);
        let cur_tab = self.tab.get();
        self.tabs.select(cur_tab);

        widgets::clear(&self.content);
        let Loaded { cfg, state, almanac, errors, .. } = loaded;
        let theme_name = &state.theme_name(cfg);
        let sig = (
            theme_name.to_string(),
            (cfg.nord_embrace.to_bits(), cfg.show_matte, cfg.custom_bg.clone()),
        );
        {
            let mut active = self.active_look.borrow_mut();
            if active.as_ref() != Some(&sig) {
                self.textures.borrow_mut().retain(|k, _| k.theme == sig.0 && k.look == sig.1);
                *active = Some(sig);
            }
        }
        if let Some(e) = &state.last_error {
            self.content.append(&error_card("LAST APPLY FAILED", e));
        } else if errors.is_empty() && matches!(lamp.class.as_str(), "error" | "stale") {
            let (title, detail) = lamp.tooltip.split_once('\n').unwrap_or((&lamp.tooltip, ""));
            self.content.append(&error_card(&title.to_uppercase(), detail));
        }
        for w in &cfg.warnings {
            let card = kit::card(Some(Status::Caution), Emphasis::Outline);
            card.append(&wrapped(&format!("config.toml: {w}"), &["species-meta"]));
            self.content.append(&card);
        }
        // Defaults standing in for a file that can't be read would only
        // mislead, and every command would refuse it too.
        for e in errors {
            self.content.append(&error_card("SETUP PROBLEM", e));
        }
        let Some(almanac) = almanac.as_ref().filter(|_| errors.is_empty()) else { return };

        match cur_tab {
            Tab::Today => self.render_today(almanac, state, cfg, today),
            Tab::Calendar => self.render_calendar(almanac, state, cfg, today),
            Tab::Catalog => self.render_catalog(almanac, state, cfg),
        }
    }

    fn render_today(self: &Rc<Self>, alm: &Almanac, state: &State, cfg: &Config, today: NaiveDate) {
        let theme_name = &state.theme_name(cfg);
        let show_card = state.show_card_override.unwrap_or(cfg.show_card);
        let Some(plate) = resolve_active_plate(alm, state, cfg, today) else {
            let c = kit::card(None, Emphasis::Quiet);
            c.append(&wrapped("Almanac has no active unflagged plates.", &["dim"]));
            self.content.append(&c);
            return;
        };

        // Preview frame
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("preview-frame");
        frame.append(&self.preview_picture(
            alm,
            plate,
            theme_name,
            cfg,
            show_card,
            (384, 362, 204),
        ));
        self.content.append(&frame);

        // Specimen metadata card
        let card = kit::card(None, Emphasis::Quiet);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 1);
        titles.set_hexpand(true);
        titles.append(&ellipsized(&plate.latin, &["species-latin"], END));
        titles.append(&ellipsized(
            &format!("{} - {}", plate.common, plate.family),
            &["species-common"],
            END,
        ));
        let flagged = state.flagged.get(&plate.id);
        if let Some(reason) = flagged {
            titles.append(&ellipsized(&format!("Flagged: {reason}"), &["flag-note"], END));
        }
        top.append(&titles);

        // The kit's badge is text only; this one leads with its icon.
        let badge = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        badge.add_css_class("k-badge");
        badge.add_css_class("k-plain");
        badge.set_valign(gtk::Align::Start);
        badge.append(&icons::category_icon(plate.category, 13));
        badge.append(&label(plate.category.label(), &[]));
        top.append(&badge);
        card.append(&top);

        card.append(&label("IDENTIFICATION", &["key-tag"]));
        card.append(&wrapped(&plate.id_key, &["species-meta"]));
        card.append(&label("FIELD NOTE", &["key-tag"]));
        card.append(&wrapped(&plate.note, &["species-meta"]));
        self.content.append(&card);

        // Actions
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.add_css_class("actions");
        actions.set_homogeneous(true);

        let b_next = gtk::Button::with_label("Next");
        let w = Rc::downgrade(self);
        b_next.connect_clicked(move |_| {
            if let Some(d) = w.upgrade() {
                d.send_cli(["next"]);
            }
        });

        let is_flagged = flagged.is_some();
        let pinned = state.pinned_plate.is_some();
        let b_pin = gtk::Button::with_label(if pinned { "Unpin" } else { "Pin" });
        b_pin.set_sensitive(pinned || !is_flagged);
        if pinned {
            b_pin.add_css_class("active");
        }
        let w = Rc::downgrade(self);
        let plate_id = plate.id.clone();
        b_pin.connect_clicked(move |_| {
            if let Some(d) = w.upgrade() {
                if pinned {
                    d.send_cli(["pin", "off"]);
                } else {
                    d.send_cli(["pin", &plate_id]);
                }
            }
        });

        let b_card = gtk::Button::with_label(if show_card { "Card On" } else { "Card Off" });
        if show_card {
            b_card.add_css_class("active");
        }
        let w = Rc::downgrade(self);
        b_card.connect_clicked(move |_| {
            if let Some(d) = w.upgrade() {
                d.toggle_card();
            }
        });

        let b_flag = gtk::Button::with_label(if is_flagged { "Unflag" } else { "Flag" });
        if !is_flagged {
            b_flag.add_css_class("stop");
        }
        let w = Rc::downgrade(self);
        let pid = plate.id.clone();
        b_flag.connect_clicked(move |_| {
            if let Some(d) = w.upgrade() {
                if is_flagged {
                    d.send_cli(["unban", &pid]);
                } else {
                    d.flag("Click Flag");
                }
            }
        });

        for b in [&b_next, &b_pin, &b_card, &b_flag] {
            b.set_focus_on_click(false);
            actions.append(b);
        }
        self.content.append(&actions);
    }

    fn render_calendar(
        self: &Rc<Self>,
        alm: &Almanac,
        state: &State,
        cfg: &Config,
        today: NaiveDate,
    ) {
        let sel_m = self.selected_month.get().clamp(1, 12);
        let mgrid = gtk::Grid::new();
        mgrid.set_column_spacing(6);
        mgrid.set_row_spacing(6);
        mgrid.set_column_homogeneous(true);

        for m in 1..=12u32 {
            let mt = month_theme(m);
            let count = alm.for_month(m).len();
            let b = gtk::Button::new();
            b.add_css_class("tile");
            b.add_css_class("month-tile");
            b.set_focus_on_click(false);
            b.set_tooltip_text(Some(&format!("{} - {}", mt.name, mt.focus)));
            if m == sel_m {
                b.add_css_class("selected");
            }

            let inner = gtk::Box::new(gtk::Orientation::Vertical, 4);
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            let mname = label(mt.short, &["month-short"]);
            mname.set_hexpand(true);
            let cnt = label(&count.to_string(), &["month-count"]);
            top.append(&mname);
            top.append(&cnt);
            inner.append(&top);

            let glyphs = gtk::Box::new(gtk::Orientation::Horizontal, 3);
            for &cat in mt.categories.iter().take(4) {
                glyphs.append(&icons::category_icon(cat, 13));
            }
            inner.append(&glyphs);
            b.set_child(Some(&inner));

            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    d.selected_month.set(m);
                    d.selected_day.set(Some((m, 1)));
                    d.render();
                }
            });

            let col = ((m - 1) % 4) as i32;
            let row = ((m - 1) / 4) as i32;
            mgrid.attach(&b, col, row, 1, 1);
        }
        self.content.append(&mgrid);

        let mt = month_theme(sel_m);
        let year = today.year();
        self.content.append(&label(
            &format!("{} {} - {}", mt.name.to_uppercase(), year, mt.focus),
            &["section"],
        ));

        let dgrid = gtk::Grid::new();
        dgrid.set_column_spacing(4);
        dgrid.set_row_spacing(4);
        dgrid.set_column_homogeneous(true);
        for (idx, h) in ["S", "M", "T", "W", "T", "F", "S"].iter().enumerate() {
            let lbl = label(h, &["cal-head"]);
            lbl.set_xalign(0.5);
            dgrid.attach(&lbl, idx as i32, 0, 1, 1);
        }

        let first = NaiveDate::from_ymd_opt(year, sel_m, 1).unwrap_or(today);
        let start_col = first.weekday().num_days_from_sunday() as i32;
        let ndays = days_in_month(year, sel_m);
        let sel_day =
            self.selected_day.get().and_then(|(m, day)| if m == sel_m { Some(day) } else { None });

        for day in 1..=ndays {
            let date = NaiveDate::from_ymd_opt(year, sel_m, day).unwrap_or(today);
            let mm_dd = mm_dd_key(date);
            let slot_plate = state.assigned(alm, date).map(|c| c.plate);
            let slot_flagged = slot_plate.is_some_and(|p| state.is_flagged(&p.id));

            let btn = gtk::Button::new();
            btn.add_css_class("tile");
            btn.add_css_class("day-tile");
            btn.set_focus_on_click(false);
            if date == today {
                btn.add_css_class("go");
            }
            if sel_day == Some(day) {
                btn.add_css_class("selected");
            }
            if slot_plate.is_none() {
                btn.add_css_class("empty-day");
            }

            let box_d = gtk::Box::new(gtk::Orientation::Vertical, 1);
            box_d.set_halign(gtk::Align::Center);
            let num = label(&day.to_string(), &["day-num"]);
            num.set_xalign(0.5);
            box_d.append(&num);

            if let Some(p) = slot_plate {
                let dot = icons::category_icon(p.category, 10);
                dot.set_halign(gtk::Align::Center);
                let note = if slot_flagged { ", flagged" } else { "" };
                btn.set_tooltip_text(Some(&format!("{}: {} ({}){note}", mm_dd, p.latin, p.common)));
                if slot_flagged {
                    btn.add_css_class("stop");
                }
                box_d.append(&dot);
            } else {
                let dot = gtk::Label::new(Some("-"));
                dot.add_css_class("dim");
                box_d.append(&dot);
            }
            btn.set_child(Some(&box_d));

            let w = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    d.selected_day.set(Some((sel_m, day)));
                    d.render();
                }
            });

            let cell = start_col + (day as i32 - 1);
            dgrid.attach(&btn, cell % 7, 1 + cell / 7, 1, 1);
        }
        self.content.append(&dgrid);

        // Selected day inspection card
        let day = sel_day.unwrap_or(1).min(ndays);
        let sel_date = NaiveDate::from_ymd_opt(year, sel_m, day).unwrap_or(today);
        let resolved = state.assigned(alm, sel_date).map(|c| c.plate);

        let detail = kit::card(None, Emphasis::Quiet);
        detail.set_orientation(gtk::Orientation::Horizontal);
        detail.set_spacing(10);
        if let Some(p) = resolved {
            let theme_name = &state.theme_name(cfg);
            let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
            frame.add_css_class("preview-frame");
            frame.append(&self.preview_picture(alm, p, theme_name, cfg, false, (144, 132, 74)));
            detail.append(&frame);
            let info = gtk::Box::new(gtk::Orientation::Vertical, 3);
            info.set_hexpand(true);
            info.append(&label(
                &format!("{} - Plate #{:03}", sel_date.format("%b %d"), p.number),
                &["key-tag"],
            ));
            let flagged = state.is_flagged(&p.id);
            info.append(&ellipsized(&p.latin, &["species-common"], END));
            info.append(&ellipsized(&p.common, &["species-meta"], END));
            if flagged {
                info.append(&label("Flagged: skipped on its day", &["flag-note"]));
            }

            let btns = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            btns.add_css_class("actions");
            let b_apply = gtk::Button::with_label("Apply Today");
            b_apply.set_sensitive(!flagged);
            b_apply.set_focus_on_click(false);
            let w = Rc::downgrade(self);
            let pid = p.id.clone();
            b_apply.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    d.send_cli(["apply", "--plate", &pid]);
                }
            });
            let b_pin = gtk::Button::with_label("Pin");
            b_pin.set_sensitive(!flagged);
            b_pin.set_focus_on_click(false);
            let w = Rc::downgrade(self);
            let pid2 = p.id.clone();
            b_pin.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    d.send_cli(["pin", &pid2]);
                }
            });
            btns.append(&b_apply);
            btns.append(&b_pin);
            info.append(&btns);
            detail.append(&info);
        } else {
            let seasonal_n = alm.for_month(sel_m).len();
            let noun = if seasonal_n == 1 { "plate matches" } else { "plates match" };
            detail.append(&wrapped(
                &format!(
                    "{}: no fixed plate assigned yet ({seasonal_n} curated {noun} {}). Seasonal picks rotate dynamically here.",
                    sel_date.format("%b %d"),
                    mt.name
                ),
                &["species-meta"],
            ));
        }
        self.content.append(&detail);
    }

    fn render_catalog(self: &Rc<Self>, alm: &Almanac, state: &State, cfg: &Config) {
        self.content.append(&label("CATEGORIES SHOWN", &["section"]));
        let bias_grid = gtk::Grid::new();
        bias_grid.set_column_spacing(6);
        bias_grid.set_row_spacing(6);
        bias_grid.set_column_homogeneous(true);

        for (idx, &cat) in Category::ALL.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            row.add_css_class("well");
            row.add_css_class("bias-row");
            row.append(&icons::category_icon(cat, 13));
            let short = if cat == Category::Leaf { "Leaf" } else { cat.label() };
            let name = label(short, &["small"]);
            name.set_hexpand(true);
            row.append(&name);

            // Every day has its plate, so a weight can only leave a category
            // out; `daypress bias <cat> 2` is for almanacs with open days.
            let on = state.weight(cat) > 0;
            for (text, wt, set) in [("Off", 0u8, !on), ("On", 1, on)] {
                let b = gtk::Button::with_label(text);
                b.add_css_class("bias-seg");
                b.set_focus_on_click(false);
                if set {
                    b.add_css_class("active");
                }
                let w = Rc::downgrade(self);
                b.connect_clicked(move |_| {
                    if let Some(d) = w.upgrade()
                        && !set
                    {
                        d.send_cli(["bias", cat.slug(), &wt.to_string()]);
                    }
                });
                row.append(&b);
            }
            bias_grid.attach(&row, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
        }
        self.content.append(&bias_grid);

        // Filter bar
        let fwrap = kit::WrapBox::new(4, 4);

        let cur_filter = self.filter.get();
        let mut filters = vec![CatFilter::All];
        for c in Category::ALL {
            filters.push(CatFilter::Category(c));
        }
        filters.push(CatFilter::Flagged);

        for flt in filters {
            let b = gtk::Button::with_label(flt.label());
            b.add_css_class("pill");
            b.set_focus_on_click(false);
            if flt == cur_filter {
                b.add_css_class("active");
            }
            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    d.filter.set(flt);
                    d.page.set(0);
                    d.render();
                }
            });
            fwrap.append(&b);
        }
        self.content.append(&fwrap);

        // Catalog grid (2 columns)
        let theme_name = &state.theme_name(cfg);
        let filtered: Vec<&Plate> = alm
            .plates
            .iter()
            .filter(|p| match cur_filter {
                CatFilter::All => true,
                CatFilter::Category(c) => p.category == c,
                CatFilter::Flagged => state.is_flagged(&p.id),
            })
            .collect();

        let pages = filtered.len().div_ceil(PAGE).max(1);
        let page = self.page.get().min(pages - 1);
        self.page.set(page);
        let shown = &filtered[page * PAGE..filtered.len().min((page + 1) * PAGE)];
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let count = if pages == 1 {
            format!("PLATES ({})", filtered.len())
        } else {
            let first = page * PAGE + 1;
            format!("PLATES ({first}-{} OF {})", page * PAGE + shown.len(), filtered.len())
        };
        let count = label(&count, &["section"]);
        count.set_hexpand(true);
        head.append(&count);
        if pages > 1 {
            for (text, tip, to) in [
                ("\u{2039}", "Earlier plates", page.checked_sub(1)),
                ("\u{203a}", "Later plates", Some(page + 1).filter(|p| *p < pages)),
            ] {
                let b = gtk::Button::with_label(text);
                b.add_css_class("pill");
                b.set_focus_on_click(false);
                b.set_tooltip_text(Some(tip));
                b.set_sensitive(to.is_some());
                let w = Rc::downgrade(self);
                b.connect_clicked(move |_| {
                    if let (Some(d), Some(to)) = (w.upgrade(), to) {
                        d.page.set(to);
                        d.render();
                    }
                });
                head.append(&b);
            }
        }
        self.content.append(&head);

        let grid = gtk::Grid::new();
        grid.set_column_spacing(8);
        grid.set_row_spacing(8);
        grid.set_column_homogeneous(true);

        for (idx, plate) in shown.iter().enumerate() {
            let is_cur = state.current_plate.as_deref() == Some(plate.id.as_str());
            let is_flag = state.is_flagged(&plate.id);

            let btn = gtk::Button::new();
            btn.add_css_class("tile");
            btn.add_css_class("plate-card");
            btn.set_focus_on_click(false);
            if is_cur {
                btn.add_css_class("go");
            }
            if is_flag {
                btn.add_css_class("stop");
            }

            let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
            card.append(&self.preview_picture(alm, plate, theme_name, cfg, false, (160, 156, 88)));
            let title = ellipsized(&plate.latin, &["species-common"], END);
            title.set_max_width_chars(18);
            card.append(&title);

            let meta_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            meta_row.append(&icons::category_icon(plate.category, 12));
            let m = label(
                &format!(
                    "#{:03} {}",
                    plate.number,
                    if is_flag { "[flagged]" } else { &plate.common }
                ),
                &["species-meta"],
            );
            m.set_ellipsize(gtk::pango::EllipsizeMode::End);
            m.set_max_width_chars(16);
            m.set_hexpand(true);
            meta_row.append(&m);
            card.append(&meta_row);

            btn.set_child(Some(&card));
            let w = Rc::downgrade(self);
            let pid = plate.id.clone();
            btn.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    if is_flag {
                        d.send_cli(["unban", &pid]);
                    } else {
                        d.send_cli(["apply", "--plate", &pid]);
                    }
                }
            });

            grid.attach(&btn, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
        }
        if shown.len() == 1 {
            grid.attach(&gtk::Box::new(gtk::Orientation::Horizontal, 0), 1, 0, 1, 1);
        }
        self.content.append(&grid);
    }

    /// Headless screenshot capture (`GDK_BACKEND=broadway`) for docs & visual tests:
    /// opens on `tab`, waits for preview rasters to land, saves the panel to `out` and quits.
    pub fn shoot(self: &Rc<Self>, out: PathBuf, tab: Tab, app: gtk::Application) {
        self.shooting.set(true);
        if tab == Tab::Calendar {
            self.selected_month.set(12);
            self.selected_day.set(Some((12, 6)));
        }
        self.tab.set(tab);
        self.open(None);
        let started = Instant::now();
        let min_delay = Duration::from_millis(800);
        let max_wait = Duration::from_secs(5);
        let d = self.clone();
        let out = std::cell::RefCell::new(Some((out, app)));
        glib::timeout_add_local(Duration::from_millis(25), move || {
            let ready = !d.raster.busy() && d.picture_slots.borrow().is_empty();
            if !ready && started.elapsed() < max_wait {
                return glib::ControlFlow::Continue;
            }
            if let Some((out, app)) = out.borrow_mut().take() {
                let remaining =
                    min_delay.checked_sub(started.elapsed()).unwrap_or(Duration::from_millis(150));
                d.drawer.shoot(out, remaining, app);
            }
            glib::ControlFlow::Break
        });
    }

    /// Gives the mouse binds back to the compositor and quits.
    pub fn quit(&self, app: &gtk::Application) {
        self.raster.shutdown();
        self.drawer.quit(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stylesheet_has_no_hex_colors() {
        assert_eq!(
            kit::has_hex_color(include_str!("style.css")),
            None,
            "style.css must use only @ba_* tokens"
        );
    }

    #[test]
    #[ignore = "requires an isolated display (xvfb-run / broadway)"]
    fn drawer_audit_fits_width_and_font_floor() {
        if gtk::init().is_err() {
            return;
        }
        let app = gtk::Application::new(None::<&str>, gtk::gio::ApplicationFlags::NON_UNIQUE);
        let _ = app.register(None::<&gtk::gio::Cancellable>);
        let ctx = glib::MainContext::default();
        let pump = |ms: u64| {
            let done = Rc::new(Cell::new(false));
            let d = done.clone();
            glib::timeout_add_local_once(Duration::from_millis(ms), move || d.set(true));
            while !done.get() {
                ctx.iteration(true);
            }
        };
        let Some(display) = gdk::Display::default() else { return };
        for (scale_name, scale, is_large) in [
            ("default", bar_anchor::config::Scale::Default, false),
            ("large", bar_anchor::config::Scale::Large, true),
        ] {
            let bcfg =
                bar_anchor::config::Config { scale, ..bar_anchor::config::Config::default() };
            let prov = gtk::CssProvider::new();
            if is_large {
                prov.load_from_string(&bar_anchor::look::base_css_for(&bcfg));
                gtk::style_context_add_provider_for_display(
                    &display,
                    &prov,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 5,
                );
            }
            let (tx, _rx) = async_channel::unbounded();
            let d = Board::new(&app, tx, true);
            if is_large {
                d.drawer.window().add_css_class("scale-large");
            }
            d.open(None);
            let cap = bcfg.effective_width(MIN_DRAWER_WIDTH as f64).round() as i32;
            let floor = kit::DEFAULT_FONT_FLOOR_PX * scale.factor();
            for tab in [Tab::Today, Tab::Calendar, Tab::Catalog] {
                d.set_tab(tab);
                pump(40);
                let label = format!("{scale_name}/{tab:?}");
                kit::assert_width_fit(&d.panel, cap, &label);
                kit::assert_font_floor(&d.panel, floor, &label);
            }
            d.raster.shutdown();
            d.drawer.window().destroy();
            if is_large {
                gtk::style_context_remove_provider_for_display(&display, &prov);
            }
        }
    }
}
