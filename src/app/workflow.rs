//! Workflow around the browser: the Games window (what each known folder is and whether it is ready), the Log window, the Maps
//! tab (zones with their assets: pack the images a zone uses into an IWD, or write the zone's asset list) and "show in folder".

use super::*;
use crate::gameinfo::{self, GameInfo};
use crate::log;
use crate::zone::{export as zexport, fastfile};
use std::collections::HashMap;
use std::path::Path;

/// Opens the folder that holds `path` in the file manager, selecting the file when it is one.
pub(super) fn reveal(path: &Path) {
    crate::platform::reveal_path(path);
}

/// One zone file of the open folder.
pub(super) struct ZoneRow {
    name: String,
    rel: String,
    path: PathBuf,
    build: String,
    size: u64,
    is_map: bool,
    /// Present when this zone lives inside CoDOL `IIPS/*.ifs` and has not been materialized on disk yet.
    ifs_zone: Option<String>,
}

/// Heuristic filter identifying fastfiles that hold playable 3D map geometry (`GfxWorld`) rather than
/// localized string/audio overlays, loadscreens, script patches, UI, or shared engine post-gfx archives.
#[must_use]
pub(super) fn is_likely_map_zone(file_name: &str) -> bool {
    let stem = file_name
        .strip_suffix(".ff")
        .or_else(|| file_name.strip_suffix(".FF"))
        .unwrap_or(file_name)
        .to_ascii_lowercase();
    if stem.is_empty() {
        return false;
    }
    const LOCALE_PREFIXES: &[&str] = &[
        "en_", "ja_", "fr_", "de_", "es_", "it_", "ru_", "pl_", "pt_", "ko_", "zh_", "localized_",
    ];
    if LOCALE_PREFIXES.iter().any(|p| stem.starts_with(p)) {
        return false;
    }
    const NON_MAP_PREFIXES: &[&str] = &[
        "code_pre_gfx",
        "code_post_gfx",
        "common",
        "patch",
        "ui",
        "so_",
        "faction_",
        "dlc0_load",
        "dlc1_load",
        "dlc2_load",
        "dlc3_load",
        "dlc4_load",
        "default",
    ];
    if NON_MAP_PREFIXES.iter().any(|p| stem == *p || stem.starts_with(p)) {
        return false;
    }
    if stem.ends_with("_load")
        || stem.ends_with("_patch")
        || stem.ends_with("_ui")
        || stem.contains("_gump_")
        || stem.contains("_load_")
    {
        return false;
    }
    !matches!(stem.as_str(), "dev" | "frontend" | "credits" | "global_mp" | "global_sp")
}

/// What a background zone job found.
enum MapJob {
    /// Assets of a zone, to be turned into IWD entries on the UI thread.
    Pack {
        zone: String,
        assets: Vec<(String, String)>,
    },
    Message(String),
}

pub(super) struct MapsState {
    rows: Vec<ZoneRow>,
    for_root: Option<PathBuf>,
    rows_rx: Option<Receiver<(PathBuf, Vec<ZoneRow>)>>,
    filter: String,
    maps_only: bool,
    selected: Option<usize>,
    pub(super) message: Option<String>,
    rx: Option<Receiver<MapJob>>,
}

impl Default for MapsState {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            for_root: None,
            rows_rx: None,
            filter: String::new(),
            maps_only: true,
            selected: None,
            message: None,
            rx: None,
        }
    }
}

/// The asset list as zone builder CSV lines (`type,name`), with a comment header.
pub(super) fn asset_list_text(zone: &str, assets: &[(impl AsRef<str>, String)]) -> String {
    let mut s = format!(
        "// asset list of {zone}, written by atlas\n// only the types whose names the zone reader records: xmodel, xmodelsurfs, material, techset, image, xanim\n"
    );
    for (ty, name) in assets {
        s.push_str(&format!("{},{name}\n", ty.as_ref()));
    }
    s
}

impl App {
    // ---- Games window ---------------------------------------------------------------------------------------

    fn save_game_cache(&self) {
        if self.capture.is_some() {
            return;
        }
        self.games.save_cache();
    }

    pub(super) fn games_window(&mut self, ctx: &egui::Context) {
        if self.games.poll() {
            self.save_game_cache();
        }
        if !self.games_open {
            self.games.was_open = false;
            return;
        }
        if !self.games.was_open {
            self.games.was_open = true;
            self.games.verified.clear();
        }
        let mut open = true;
        // known folders: the one open now and the recent ones
        let mut folders: Vec<String> = Vec::new();
        if let Some(r) = &self.root {
            folders.push(r.display().to_string());
        }
        for r in &self.settings.recent {
            if !folders.contains(r) {
                folders.push(r.clone());
            }
        }
        let mut open_folder = None;
        let mut remove = None;
        let mut check = None;
        let mut check_shallow = Vec::new();
        let mut revalidate = Vec::new();
        super::extras::floater(ctx, "Games", &mut open).default_width(560.0).default_height(420.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Add a folder…").clicked()
                    && let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder()
                {
                    open_folder = Some(dir);
                }
                ui.weak("Folders you open are remembered here and cached on disk. Use Check again to refresh.");
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if folders.is_empty() {
                    ui.weak("No folder yet: use Add a folder, or open one from the top bar.");
                }
                for f in &folders {
                    let checking = self.games.is_checking(f);
                    let cached = self.games.cache.get(f).cloned();
                    if cached.is_none() && !checking {
                        check_shallow.push(f.clone());
                    } else if let Some(info) = &cached
                        && !checking
                        && self.games.verified.insert(f.clone())
                    {
                        revalidate.push((f.clone(), info.clone()));
                    }
                    let current = self.root.as_ref().is_some_and(|r| r.display().to_string() == *f);
                    if let Some(info) = cached {
                        ui.horizontal(|ui| {
                            ui.heading(&info.name);
                            if current {
                                ui.label(egui::RichText::new("open").color(ui.visuals().hyperlink_color));
                            }
                            if checking {
                                ui.spinner();
                                ui.weak("Checking…");
                            }
                        });
                        ui.weak(f);
                        for z in &info.zones {
                            ui.label(format!("• {z}"));
                        }
                        for i in &info.images {
                            ui.label(format!("• images: {i}"));
                        }
                        for n in &info.notes {
                            let (mark, colour) = if n.ok { ("ok", crate::app::extras::col(self.theme.colors.success)) } else { ("!", crate::app::extras::col(self.theme.colors.error)) };
                            ui.colored_label(colour, format!("[{mark}] {}", n.text));
                        }
                    } else {
                        let fallback = Path::new(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.clone());
                        ui.horizontal(|ui| {
                            ui.heading(fallback);
                            if current {
                                ui.label(egui::RichText::new("open").color(ui.visuals().hyperlink_color));
                            }
                            ui.spinner();
                            ui.weak("Checking…");
                        });
                        ui.weak(f);
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!current, egui::Button::new("Open")).clicked() {
                            open_folder = Some(PathBuf::from(f));
                        }
                        if ui.button("Show in folder").clicked() {
                            reveal(Path::new(f));
                        }
                        if ui.add_enabled(!checking, egui::Button::new("Check again")).on_hover_text("Looks again in the background, including whether the client key can be found").clicked() {
                            check = Some(f.clone());
                        }
                        if ui.button("Forget").clicked() {
                            remove = Some(f.clone());
                        }
                    });
                    ui.separator();
                }
            });
        });
        self.games_open = open;
        for f in check_shallow {
            self.games.verified.insert(f.clone());
            self.games.start_check(ctx, &self.jobs, f, false);
        }
        for (f, prev) in revalidate {
            self.games.revalidate_if_stale(ctx, &self.jobs, f, prev);
        }
        if let Some(f) = check {
            self.games.verified.insert(f.clone());
            self.games.start_check(ctx, &self.jobs, f, true);
        }
        if let Some(f) = remove {
            self.settings.recent.retain(|r| *r != f);
            self.games.forget(&f);
            self.save_settings();
            self.save_game_cache();
        }
        if let Some(dir) = open_folder {
            self.open_root(dir);
        }
    }

    // ---- Log window -----------------------------------------------------------------------------------------

    pub(super) fn log_window(&mut self, ctx: &egui::Context) {
        if !self.log_open {
            return;
        }
        let mut open = true;
        super::extras::floater(ctx, "Log", &mut open)
            .default_width(640.0)
            .default_height(300.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(log::lines().join("\n"));
                    }
                    if ui.button("Clear").clicked() {
                        log::clear();
                    }
                    ui.weak(format!("{} lines", log::count()));
                });
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for l in log::lines() {
                            ui.label(egui::RichText::new(l).monospace().size(12.0));
                        }
                    });
            });
        self.log_open = open;
        // keep refreshing while it is open, so lines from background jobs appear
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    // ---- Maps tab ---------------------------------------------------------------------------------------------

    fn load_zone_rows(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.maps.for_root.as_ref() == Some(&root) {
            return;
        }
        self.maps.for_root = Some(root.clone());
        self.maps.rows.clear();
        self.maps.selected = None;
        self.maps.message = Some("Loading zones…".to_string());
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.maps.rows_rx = Some(rx);
        let job = self.jobs.start("Surveying map zones");
        std::thread::spawn(move || {
            let _job = job;
            // Survey loose `.ff` files first without extracting all CoDOL `.ifs` archives upfront.
            let files = zexport::survey_files_loose(&root);
            let ifs_zones = crate::ifs::IfsStore::shared(&root)
                .map(|s| s.zone_entries())
                .unwrap_or_default();
            let total = files.len() + ifs_zones.len();
            _job.set_progress(0, total);
            let mut seen_names = std::collections::HashSet::new();
            let mut rows: Vec<ZoneRow> = files
                .into_iter()
                .enumerate()
                .filter_map(|(idx, p)| {
                    _job.set_progress(idx + 1, total);
                    let fname = p.file_name()?.to_string_lossy().into_owned();
                    _job.set_detail(fname.clone());
                    // the NX1 development build (`NXff0100` / `NXffu100`) is not a CoDOL/S1 fastfile: label it from its own header.
                    let build = match fastfile::peek(&p) {
                        Ok(peek) => fastfile::version_info(peek.family, peek.version)
                            .build
                            .to_string(),
                        Err(_) => {
                            use std::io::Read;
                            let mut head = [0u8; 12];
                            std::fs::File::open(&p).ok()?.read_exact(&mut head).ok()?;
                            if head.starts_with(b"NXff") {
                                format!(
                                    "Future Warfare (NX1, v{})",
                                    u32::from_be_bytes(head[8..12].try_into().ok()?)
                                )
                            } else {
                                return None;
                            }
                        }
                    };
                    let rel = p
                        .strip_prefix(&root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    seen_names.insert(fname.to_ascii_lowercase());
                    let is_map = is_likely_map_zone(&fname);
                    Some(ZoneRow {
                        name: fname,
                        rel,
                        build,
                        size: std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
                        path: p,
                        is_map,
                        ifs_zone: None,
                    })
                })
                .collect();
            let base_done = rows.len();
            for (k, (_, member, zone_key)) in ifs_zones.into_iter().enumerate() {
                _job.set_progress(base_done + k + 1, total);
                let fname = format!("{zone_key}.ff");
                if !seen_names.insert(fname.to_ascii_lowercase()) {
                    continue;
                }
                _job.set_detail(fname.clone());
                let cached_path = crate::ifs::zone_cache_dir()
                    .map(|d| d.join(&fname))
                    .unwrap_or_else(|| root.join(&fname));
                let size = std::fs::metadata(&cached_path).map(|m| m.len()).unwrap_or(0);
                let is_map = is_likely_map_zone(&fname);
                rows.push(ZoneRow {
                    name: fname,
                    rel: member.replace('\\', "/"),
                    path: cached_path,
                    build: "Call of Duty Online 3.19 (IIPS)".to_string(),
                    size,
                    is_map,
                    ifs_zone: Some(zone_key),
                });
            }
            rows.sort_by(|a, b| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
                    .then_with(|| a.rel.cmp(&b.rel))
            });
            let _ = tx.send((root, rows));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_maps(&mut self) {
        if let Some(rx) = &self.maps.rows_rx {
            match rx.try_recv() {
                Ok((root, rows)) => {
                    if self.maps.for_root.as_ref() == Some(&root) {
                        self.maps.message = Some(format!("{} zones", rows.len()));
                        self.maps.rows = rows;
                    }
                    self.maps.rows_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.maps.rows_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let Some(rx) = &self.maps.rx else { return };
        let Ok(job) = rx.try_recv() else { return };
        self.maps.rx = None;
        match job {
            MapJob::Message(m) => {
                log::log(&m);
                self.maps.message = Some(m);
            }
            MapJob::Pack { zone, assets } => {
                let Some(cat) = self.catalog.clone() else {
                    self.maps.message =
                        Some("Open the game folder's images first (Images tab).".into());
                    return;
                };
                let (mut entries, mut missing) = (Vec::new(), 0usize);
                for (ty, name) in assets.iter().filter(|(t, _)| t == "image") {
                    let _ = ty;
                    let key = name.to_ascii_lowercase();
                    match cat
                        .entries
                        .binary_search_by(|e| e.name.as_str().cmp(key.as_str()))
                    {
                        Ok(i) => entries.extend(self.pack_entry(&cat, i, None)),
                        Err(_) => missing += 1,
                    }
                }
                let m = format!(
                    "{zone}: {} image(s) added to the Pack IWD window{}",
                    entries.len(),
                    if missing > 0 {
                        format!(", {missing} not installed as images here")
                    } else {
                        String::new()
                    }
                );
                log::log(&m);
                self.iwd.add(entries);
                self.maps.message = Some(m);
            }
        }
    }

    /// Runs `work` on a thread against the zone's cached (or freshly extracted) asset list.
    fn zone_job(
        &mut self,
        row: usize,
        work: impl FnOnce(Vec<(String, String)>, String) -> MapJob + Send + 'static,
    ) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(zr) = self.maps.rows.get(row) else {
            return;
        };
        let (mut path, name, ifs_zone) = (zr.path.clone(), zr.name.clone(), zr.ifs_zone.clone());
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.maps.message = Some(format!("Reading {name} ..."));
        log::log(format!("reading zone {name}"));
        let job = self.jobs.start(format!("Reading zone: {name}"));
        std::thread::spawn(move || {
            let _job = job;
            if !path.is_file()
                && let Some(zk) = ifs_zone.as_deref()
                && let Some(store) = crate::ifs::IfsStore::shared(&root)
                && let Some(extracted) = store.ensure_zone_file(zk)
            {
                path = extracted;
            }
            let job = crate::zone_cache::codol_asset_list(&root, &path)
                .map(|assets| work(assets, name))
                .unwrap_or_else(|e| MapJob::Message(format!("{e:#}")));
            let _ = tx.send(job);
            ctx.request_repaint();
        });
        self.maps.rx = Some(rx);
    }

    pub(super) fn maps_ui(&mut self, ui: &mut egui::Ui) {
        self.load_zone_rows();
        self.poll_maps();
        if let Some(want) = self.pending_map.clone() {
            // a zone file name, or the end of its path (`iw4x/x86/english/mp_rust.ff`) to pick one of several folders' copies
            let tail = want.replace('\\', "/").to_ascii_lowercase();
            if let Some(row) = self.maps.rows.iter().find(|r| {
                r.name.eq_ignore_ascii_case(&want)
                    || (tail.contains('/')
                        && r.path
                            .to_string_lossy()
                            .replace('\\', "/")
                            .to_ascii_lowercase()
                            .ends_with(&tail))
            }) {
                let (path, name) = (row.path.clone(), row.name.clone());
                self.pending_map = None;
                self.open_map(path, name);
            }
        }
        if self.root.is_none() {
            crate::app::assetlist::empty_folder_state(ui, "Maps");
            return;
        }
        let map_count = self.maps.rows.iter().filter(|r| r.is_map).count();
        let total_count = self.maps.rows.len();
        let has_non_maps = map_count > 0 && map_count < total_count;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.maps.filter)
                    .hint_text("Filter maps…")
                    .desired_width(200.0),
            );
            if has_non_maps {
                ui.checkbox(&mut self.maps.maps_only, "Maps only").on_hover_text(
                    "Hide localized overlays (en_*, ja_*), loadscreens (*_load), patches, UI, and common post-gfx zones that contain no 3D map world",
                );
            }
            if self.maps.rows_rx.is_some() {
                ui.spinner();
            }
            if has_non_maps && self.maps.maps_only {
                ui.weak(format!("{map_count} maps ({total_count} zones)"));
            } else {
                ui.weak(format!("{total_count} zones"));
            }
        });
        let words: Vec<String> = self
            .maps
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let filter_maps = has_non_maps && self.maps.maps_only;
        let shown: Vec<usize> = (0..self.maps.rows.len())
            .filter(|&i| {
                let r = &self.maps.rows[i];
                (!filter_maps || r.is_map)
                    && words.iter().all(|w| {
                        r.name.to_ascii_lowercase().contains(w)
                            || r.rel.to_ascii_lowercase().contains(w)
                    })
            })
            .collect();
        // actions for the selected zone
        let selected = self.maps.selected.filter(|i| *i < self.maps.rows.len());
        ui.horizontal_wrapped(|ui| {
            let busy = self.maps.rx.is_some();
            let can = selected.is_some() && !busy;
            if ui
                .add_enabled(
                    selected.is_some() && self.mapview.rx.is_none(),
                    egui::Button::new("View map"),
                )
                .on_hover_text(
                    "Open the zone's 3D world geometry in the viewport (or double-click a row)",
                )
                .clicked()
                && let Some(i) = selected
            {
                let (path, name) = (
                    self.maps.rows[i].path.clone(),
                    self.maps.rows[i].name.clone(),
                );
                self.open_map(path, name);
            }
            if ui
                .add_enabled(can, egui::Button::new("Pack its images into an IWD"))
                .on_hover_text(
                    "Reads the zone and adds the images it defines to the Pack IWD window",
                )
                .clicked()
                && let Some(i) = selected
            {
                self.zone_job(i, |assets, name| MapJob::Pack {
                    zone: name,
                    assets,
                });
            }
            if ui
                .add_enabled(can, egui::Button::new("Write asset list…"))
                .on_hover_text("Zone builder CSV lines (type,name) for the assets the zone defines")
                .clicked()
                && let Some(i) = selected
            {
                let stem = self.maps.rows[i].name.trim_end_matches(".ff").to_string();
                if let Some(out) = rfd::FileDialog::new()
                    .set_file_name(format!("{stem}.csv"))
                    .add_filter("CSV", &["csv"])
                    .save_file()
                {
                    self.zone_job(i, move |assets, name| {
                        match std::fs::write(&out, asset_list_text(&name, &assets)) {
                            Ok(()) => MapJob::Message(format!(
                                "{name}: {} assets written to {}",
                                assets.len(),
                                out.display()
                            )),
                            Err(e) => MapJob::Message(format!("{}: {e}", out.display())),
                        }
                    });
                }
            }
            if ui
                .add_enabled(
                    selected.is_some_and(|i| self.maps.rows[i].path.is_file()),
                    egui::Button::new("Show in folder"),
                )
                .clicked()
                && let Some(i) = selected
            {
                reveal(&self.maps.rows[i].path);
            }
        });
        ui.separator();
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        let mut open_double_clicked: Option<(PathBuf, String)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, shown.len(), |ui, range| {
                for k in range {
                    let i = shown[k];
                    let r = &self.maps.rows[i];
                    let sz_label = if r.size > 0 {
                        format!("{:.1} MB", r.size as f64 / 1_048_576.0)
                    } else {
                        "IIPS".to_string()
                    };
                    let text = format!("{:<40} {:>9}   {}", r.name, sz_label, r.build);
                    let resp = ui
                        .selectable_label(
                            self.maps.selected == Some(i),
                            egui::RichText::new(text).monospace(),
                        )
                        .on_hover_text(&r.rel);
                    if resp.clicked() {
                        self.maps.selected = Some(i);
                    }
                    if resp.double_clicked() && self.mapview.rx.is_none() {
                        self.maps.selected = Some(i);
                        open_double_clicked = Some((r.path.clone(), r.name.clone()));
                    }
                }
            });
        if let Some((path, name)) = open_double_clicked {
            self.open_map(path, name);
        }
    }
}

#[derive(Default)]
pub(super) struct GamesState {
    pub cache: HashMap<String, GameInfo>,
    in_flight: HashMap<String, u64>,
    generation: HashMap<String, u64>,
    verified: std::collections::HashSet<String>,
    was_open: bool,
    next_gen: u64,
    tx: Option<Sender<(String, u64, GameInfo)>>,
    rx: Option<Receiver<(String, u64, GameInfo)>>,
}

impl GamesState {
    pub fn load_cache(&mut self) {
        if let Some(p) = gameinfo::cache_path() {
            self.cache = gameinfo::load_cache(&p);
        }
    }

    pub fn save_cache(&self) {
        if let Some(p) = gameinfo::cache_path() {
            let _ = gameinfo::save_cache(&p, &self.cache);
        }
    }

    fn is_checking(&self, folder: &str) -> bool {
        self.in_flight.contains_key(folder)
    }

    fn ensure_channel(&mut self) -> Sender<(String, u64, GameInfo)> {
        if self.tx.is_none() {
            let (tx, rx) = channel();
            self.tx = Some(tx);
            self.rx = Some(rx);
        }
        self.tx.as_ref().unwrap().clone()
    }

    fn start_check(&mut self, ctx: &egui::Context, jobs: &super::jobs::JobBoard, folder: String, deep: bool) {
        let tx = self.ensure_channel();
        self.next_gen += 1;
        let id = self.next_gen;
        self.generation.insert(folder.clone(), id);
        self.in_flight.insert(folder.clone(), id);
        let ctx = ctx.clone();
        let job = jobs.start(format!("Checking game: {}", Path::new(&folder).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| folder.clone())));
        std::thread::spawn(move || {
            let _job = job;
            let info = gameinfo::detect(Path::new(&folder), deep);
            let _ = tx.send((folder, id, info));
            ctx.request_repaint();
        });
    }

    fn revalidate_if_stale(&mut self, ctx: &egui::Context, jobs: &super::jobs::JobBoard, folder: String, prev: GameInfo) {
        let tx = self.ensure_channel();
        self.next_gen += 1;
        let id = self.next_gen;
        self.generation.insert(folder.clone(), id);
        let ctx = ctx.clone();
        let job = jobs.start(format!("Revalidating: {}", Path::new(&folder).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| folder.clone())));
        std::thread::spawn(move || {
            let _job = job;
            if prev.is_stale() {
                let info = gameinfo::detect(Path::new(&folder), prev.deep);
                let _ = tx.send((folder, id, info));
                ctx.request_repaint();
            }
        });
    }

    fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        let mut changed = false;
        while let Ok((folder, id, info)) = rx.try_recv() {
            if self.in_flight.get(&folder) == Some(&id) {
                self.in_flight.remove(&folder);
            }
            if self.generation.get(&folder) == Some(&id) {
                log::log(format!("checked {folder}: {}", info.name));
                self.cache.insert(folder, info);
                changed = true;
            }
        }
        changed
    }

    fn forget(&mut self, folder: &str) {
        self.cache.remove(folder);
        self.in_flight.remove(folder);
        self.generation.remove(folder);
        self.verified.remove(folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_asset_list_is_zone_builder_csv_with_a_comment_header() {
        let t = asset_list_text(
            "mp_x.ff",
            &[("xmodel", "a_b".into()), ("image", "c".into())],
        );
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("//") && lines[1].starts_with("//"));
        assert_eq!(&lines[2..], ["xmodel,a_b", "image,c"]);
    }

    #[test]
    fn forgotten_or_stale_game_checks_do_not_overwrite_cache() {
        let mut gs = GamesState::default();
        let (tx, rx) = channel();
        gs.tx = Some(tx.clone());
        gs.rx = Some(rx);
        gs.generation.insert("D:/a".into(), 2);
        gs.in_flight.insert("D:/a".into(), 2);
        // stale generation 1 arrives after gen 2 was issued
        let _ = tx.send((
            "D:/a".into(),
            1,
            GameInfo {
                name: "old".into(),
                ..Default::default()
            },
        ));
        assert!(!gs.poll());
        assert!(gs.cache.is_empty());
        assert!(gs.is_checking("D:/a"));
        // gen 2 arrives
        let _ = tx.send((
            "D:/a".into(),
            2,
            GameInfo {
                name: "new".into(),
                ..Default::default()
            },
        ));
        assert!(gs.poll());
        assert_eq!(gs.cache.get("D:/a").unwrap().name, "new");
        assert!(!gs.is_checking("D:/a"));
        // forgotten while in flight must stay absent
        gs.generation.insert("D:/b".into(), 3);
        gs.in_flight.insert("D:/b".into(), 3);
        gs.forget("D:/b");
        let _ = tx.send((
            "D:/b".into(),
            3,
            GameInfo {
                name: "ghost".into(),
                ..Default::default()
            },
        ));
        assert!(!gs.poll());
        assert!(!gs.cache.contains_key("D:/b"));
    }
}
