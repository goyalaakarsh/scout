#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod scanner;
mod sweep;
mod treemap;

use eframe::egui::{self, Color32, RichText, Stroke};
use scanner::{
    find_broken_links, find_duplicates, find_empty_files, find_empty_folders, find_temp_files,
    format_bytes, is_elevated, list_drives, open_path, reveal_in_explorer,
    scan_root, DuplicateGroup, ScanIndex, ScanProgress,
};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use treemap::{paint_nested_treemap, TreeHit};

const SKY: Color32 = Color32::from_rgb(14, 165, 233);
const SKY_LIGHT: Color32 = Color32::from_rgb(56, 189, 248);
const CANVAS: Color32 = Color32::from_rgb(15, 16, 15);
const SURFACE: Color32 = Color32::from_rgb(22, 24, 22);
const BORDER: Color32 = Color32::from_rgb(34, 38, 34);
const TEXT: Color32 = Color32::from_rgb(237, 241, 237);
const MUTED: Color32 = Color32::from_rgb(154, 162, 154);
const DANGER: Color32 = Color32::from_rgb(244, 63, 94);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Treemap,
    Search,
    Largest,
    Duplicates,
    EmptyFolders,
    EmptyFiles,
    TempFiles,
    BrokenLinks,
    DevCaches,
}

enum KrokietResult {
    Duplicates(Vec<DuplicateGroup>),
    EmptyFolders(Vec<String>),
    EmptyFiles(Vec<String>),
    TempFiles(Vec<(String, u64)>),
    BrokenLinks(Vec<String>),
    DevCaches(Result<sweep::ScanResult, String>),
}

fn main() -> eframe::Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok();
    let mut vp = egui::ViewportBuilder::default()
        .with_title("Scout")
        .with_inner_size([1240.0, 740.0])
        .with_min_inner_size([900.0, 560.0]);
    if let Some(ic) = icon {
        vp = vp.with_icon(ic);
    }
    let options = eframe::NativeOptions {
        viewport: vp,
        ..Default::default()
    };

    eframe::run_native(
        "Scout",
        options,
        Box::new(|cc| {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "instrument_sans".to_owned(),
                egui::FontData::from_static(include_bytes!("../assets/InstrumentSans.ttf")).into(),
            );
            fonts.font_data.insert(
                "geist_mono".to_owned(),
                egui::FontData::from_static(include_bytes!("../assets/GeistMono.ttf")).into(),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "instrument_sans".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .insert(0, "geist_mono".to_owned());
            cc.egui_ctx.set_fonts(fonts);

            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = CANVAS;
            visuals.window_fill = SURFACE;
            visuals.extreme_bg_color = Color32::from_rgb(11, 12, 11);
            visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(14, 165, 233, 65);
            visuals.selection.stroke = Stroke::new(1.0, SKY_LIGHT);
            visuals.widgets.noninteractive.bg_fill = SURFACE;
            visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(26, 29, 26);
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(36, 41, 36);
            visuals.widgets.active.bg_fill = SKY;
            visuals.hyperlink_color = Color32::from_rgb(125, 211, 252);
            cc.egui_ctx.set_visuals(visuals);

            let mut app = ScoutApp::new();
            // Auto-scan immediately on launch for max zero-click UX
            app.start_scan(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

struct ScoutApp {
    drives: Vec<String>,
    selected_root: String,
    tab: Tab,
    index: Option<Arc<ScanIndex>>,
    scanning: bool,
    progress: Option<Arc<ScanProgress>>,
    scan_rx: Option<Receiver<Result<ScanIndex, String>>>,

    // Krokiet cleanup state
    krokiet_rx: Option<Receiver<KrokietResult>>,
    krokiet_busy: bool,
    duplicates: Vec<DuplicateGroup>,
    dup_min_mb: u64,
    empty_folders: Vec<String>,
    empty_files: Vec<String>,
    temp_files: Vec<(String, u64)>,
    broken_links: Vec<String>,
    dev_caches: Vec<sweep::Artifact>,
    dev_cache_root: String,
    all_time_reclaimed: u64,
    selected_paths: HashSet<String>,

    // Search & Treemap state
    query: String,
    ext_filter: String,
    cached_search_key: (String, String, usize),
    cached_search_results: Vec<usize>,
    treemap_dir: String,
    status: String,
}

impl ScoutApp {
    fn new() -> Self {
        let drives = list_drives();
        let selected_root = drives.first().cloned().unwrap_or_else(|| r"C:\".to_string());
        let elevated = is_elevated();
        let status = if elevated {
            "Ready — NTFS $MFT direct scan active.".to_string()
        } else {
            "Ready — fast parallel scan active.".to_string()
        };
        Self {
            drives,
            selected_root,
            tab: Tab::Treemap, // Default view: Treemap
            index: None,
            scanning: false,
            progress: None,
            scan_rx: None,
            krokiet_rx: None,
            krokiet_busy: false,
            duplicates: Vec::new(),
            dup_min_mb: 1,
            empty_folders: Vec::new(),
            empty_files: Vec::new(),
            temp_files: Vec::new(),
            broken_links: Vec::new(),
            dev_caches: Vec::new(),
            dev_cache_root: if Path::new(r"E:\Projects").exists() { r"E:\Projects".to_string() } else { r"C:\".to_string() },
            all_time_reclaimed: sweep::load_all_time_reclaimed(),
            selected_paths: HashSet::new(),
            query: String::new(),
            ext_filter: String::new(),
            cached_search_key: (String::new(), String::new(), 0),
            cached_search_results: Vec::new(),
            treemap_dir: String::new(),
            status,
        }
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.scanning {
            return;
        }
        let root = self.selected_root.clone();
        let progress = ScanProgress::new();
        let prog_bg = progress.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_bg = ctx.clone();

        self.scanning = true;
        self.progress = Some(progress);
        self.scan_rx = Some(rx);
        self.duplicates.clear();
        self.empty_folders.clear();
        self.empty_files.clear();
        self.temp_files.clear();
        self.broken_links.clear();
        self.selected_paths.clear();
        self.status = format!("Scanning {} ...", root);

        std::thread::spawn(move || {
            let res = scan_root(&root, prog_bg);
            let _ = tx.send(res);
            ctx_bg.request_repaint();
        });
    }

    fn run_krokiet(&mut self, ctx: &egui::Context, which: Tab) {
        if self.krokiet_busy {
            return;
        }
        let root = self.selected_root.clone();
        let idx = self.index.clone();
        let min_bytes = self.dup_min_mb.max(1) * 1024 * 1024;
        let (tx, rx) = mpsc::channel();
        let ctx_bg = ctx.clone();

        self.krokiet_busy = true;
        self.krokiet_rx = Some(rx);
        self.selected_paths.clear();
        self.status = "Running Krokiet scan...".to_string();

        std::thread::spawn(move || {
            let res = match which {
                Tab::Duplicates => {
                    let files = idx.map(|i| i.files.clone()).unwrap_or_default();
                    KrokietResult::Duplicates(find_duplicates(&files, min_bytes))
                }
                Tab::EmptyFolders => KrokietResult::EmptyFolders(find_empty_folders(&root)),
                Tab::EmptyFiles => {
                    let files = idx.map(|i| i.files.clone()).unwrap_or_default();
                    KrokietResult::EmptyFiles(find_empty_files(&files))
                }
                Tab::TempFiles => {
                    let files = idx.map(|i| i.files.clone()).unwrap_or_default();
                    KrokietResult::TempFiles(find_temp_files(&files))
                }
                Tab::BrokenLinks => KrokietResult::BrokenLinks(find_broken_links(&root)),
                Tab::DevCaches => KrokietResult::DevCaches(sweep::scan_root(&root)),
                _ => KrokietResult::EmptyFiles(Vec::new()),
            };
            let _ = tx.send(res);
            ctx_bg.request_repaint();
        });
    }

    fn poll_jobs(&mut self, ctx: &egui::Context) {
        if self.scanning || self.krokiet_busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        if let Some(rx) = &self.scan_rx {
            if let Ok(res) = rx.try_recv() {
                self.scanning = false;
                self.scan_rx = None;
                self.progress = None;
                match res {
                    Ok(idx) => {
                        self.treemap_dir = idx.root.clone();
                        self.status = format!(
                            "{} • {} files • {} • {} ms",
                            idx.mode_label,
                            idx.files.len(),
                            format_bytes(idx.total_bytes),
                            idx.elapsed_ms
                        );
                        // Pre-populate instant index-based Krokiet tabs right away!
                        self.empty_files = find_empty_files(&idx.files);
                        self.temp_files = find_temp_files(&idx.files);
                        self.cached_search_key = (String::new(), String::new(), 0);
                        self.cached_search_results.clear();
                        self.index = Some(Arc::new(idx));
                    }
                    Err(e) => {
                        self.status = format!("Scan error: {}", e);
                    }
                }
            }
        }
        if let Some(rx) = &self.krokiet_rx {
            if let Ok(res) = rx.try_recv() {
                self.krokiet_busy = false;
                self.krokiet_rx = None;
                match res {
                    KrokietResult::Duplicates(g) => {
                        let wasted: u64 = g.iter().map(|x| x.wasted).sum();
                        self.status = format!("Duplicates: {} groups ({} wasted)", g.len(), format_bytes(wasted));
                        self.duplicates = g;
                    }
                    KrokietResult::EmptyFolders(v) => {
                        self.status = format!("Empty folders: {}", v.len());
                        self.empty_folders = v;
                    }
                    KrokietResult::EmptyFiles(v) => {
                        self.status = format!("Empty files: {}", v.len());
                        self.empty_files = v;
                    }
                    KrokietResult::TempFiles(v) => {
                        let total: u64 = v.iter().map(|(_, s)| *s).sum();
                        self.status = format!("Temp & junk: {} files ({})", v.len(), format_bytes(total));
                        self.temp_files = v;
                    }
                    KrokietResult::BrokenLinks(v) => {
                        self.status = format!("Broken links: {}", v.len());
                        self.broken_links = v;
                    }
                    KrokietResult::DevCaches(Ok(res)) => {
                        self.status = format!(
                            "Dev & AI Caches: {} folders • {} • {} ms",
                            res.artifacts.len(),
                            format_bytes(res.total_bytes),
                            res.elapsed_ms
                        );
                        self.dev_caches = res.artifacts;
                    }
                    KrokietResult::DevCaches(Err(e)) => {
                        self.status = format!("Dev Cache scan error: {}", e);
                    }
                }
            }
        }
    }

    fn trash_selected(&mut self) {
        if self.selected_paths.is_empty() {
            return;
        }
        let paths: Vec<String> = self.selected_paths.drain().collect();
        let mut ok = 0usize;
        let mut fail = 0usize;
        let mut removed: HashSet<String> = HashSet::new();
        for p in paths {
            match trash::delete(&p) {
                Ok(()) => {
                    ok += 1;
                    removed.insert(p);
                }
                Err(_) => fail += 1,
            }
        }
        // Prune removed entries from UI lists immediately
        self.empty_folders.retain(|p| !removed.contains(p));
        self.empty_files.retain(|p| !removed.contains(p));
        self.temp_files.retain(|(p, _)| !removed.contains(p));
        self.broken_links.retain(|p| !removed.contains(p));
        for g in &mut self.duplicates {
            g.paths.retain(|p| !removed.contains(p));
        }
        self.duplicates.retain(|g| g.paths.len() >= 2);
        self.status = format!("Moved {} item(s) to Recycle Bin{}", ok, if fail > 0 { format!(" ({} failed)", fail) } else { String::new() });
    }

    fn trash_one(&mut self, path: &str) {
        match trash::delete(path) {
            Ok(()) => {
                self.empty_folders.retain(|p| p != path);
                self.empty_files.retain(|p| p != path);
                self.temp_files.retain(|(p, _)| p != path);
                self.broken_links.retain(|p| p != path);
                self.status = format!("Moved to Recycle Bin: {}", path);
            }
            Err(e) => self.status = format!("Delete failed: {}", e),
        }
    }
}

impl eframe::App for ScoutApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        handle_zoom(&ctx);
        self.poll_jobs(&ctx);

        // Top Command Bar
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("Scout").color(SKY_LIGHT).strong());
                ui.separator();

                egui::ComboBox::from_id_salt("drive_pick")
                    .selected_text(&self.selected_root)
                    .width(74.0)
                    .show_ui(ui, |ui| {
                        for d in &self.drives {
                            ui.selectable_value(&mut self.selected_root, d.clone(), d);
                        }
                    });

                ui.add(
                    egui::TextEdit::singleline(&mut self.selected_root)
                        .desired_width(220.0)
                        .hint_text("Drive or folder path..."),
                );

                if self.scanning {
                    if ui.button("Cancel").clicked() {
                        if let Some(p) = &self.progress {
                            p.cancel.store(true, Ordering::Relaxed);
                        }
                    }
                } else if ui
                    .add(egui::Button::new(RichText::new("Scan").color(Color32::WHITE)).fill(SKY))
                    .clicked()
                {
                    self.start_scan(&ctx);
                }

                if let Some(idx) = &self.index {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.hyperlink_to(
                            RichText::new("Aakarsh Goyal").size(10.5).color(Color32::from_rgb(210, 210, 218)),
                            "https://aakarshgoyal.in",
                        );
                        ui.label(RichText::new("Scout v1.0.0 · Built by").size(10.5).color(MUTED));
                        ui.separator();
                        ui.label(RichText::new(format!("{} ms", idx.elapsed_ms)).size(11.0).color(MUTED));
                        ui.separator();
                        ui.label(RichText::new(format!("{} files", idx.files.len())).size(11.0).color(MUTED));
                        ui.separator();
                        ui.label(RichText::new(format_bytes(idx.total_bytes)).size(11.5).color(SKY_LIGHT).strong());
                    });
                }
            });
            ui.add_space(4.0);
        });

        // Bottom Status Bar
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.scanning {
                    if let Some(p) = &self.progress {
                        let n = p.files_seen.load(Ordering::Relaxed);
                        let b = p.bytes_seen.load(Ordering::Relaxed);
                        let ph = p.get_phase();
                        ui.spinner();
                        if n > 0 {
                            ui.label(format!("{}  ({} files • {})", ph, n, format_bytes(b)));
                        } else {
                            ui.label(ph);
                        }
                    }
                } else if self.krokiet_busy {
                    ui.spinner();
                    ui.label("Running Krokiet cleanup scan...");
                } else {
                    ui.label(RichText::new(&self.status).size(11.5).color(MUTED));
                }
            });
        });

        // Structured Left Navigation Rail (Explore + Krokiet Clean)
        egui::Panel::left("nav_rail").exact_size(182.0).show(ui, |ui| {
            ui.add_space(8.0);
            ui.label(RichText::new("EXPLORE").size(10.0).color(MUTED).strong());
            ui.add_space(2.0);
            self.nav_btn(ui, Tab::Treemap, "Treemap");
            self.nav_btn(ui, Tab::Search, "Search");
            self.nav_btn(ui, Tab::Largest, "Largest Files");

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(RichText::new("CLEAN (KROKIET + SWEEP)").size(10.0).color(MUTED).strong());
            ui.add_space(2.0);
            self.nav_btn_count(ui, Tab::DevCaches, "Dev & AI Caches", self.dev_caches.len());
            self.nav_btn_count(ui, Tab::Duplicates, "Duplicates", self.duplicates.len());
            self.nav_btn_count(ui, Tab::TempFiles, "Temp & Junk", self.temp_files.len());
            self.nav_btn_count(ui, Tab::EmptyFolders, "Empty Folders", self.empty_folders.len());
            self.nav_btn_count(ui, Tab::EmptyFiles, "Empty Files", self.empty_files.len());
            self.nav_btn_count(ui, Tab::BrokenLinks, "Broken Links", self.broken_links.len());
        });

        // Main Workspace
        egui::CentralPanel::default().show(ui, |ui| {
            if self.index.is_none() {
                ui.vertical_centered(|ui| {
                    ui.add_space(120.0);
                    if self.scanning {
                        ui.spinner();
                        ui.add_space(10.0);
                        if let Some(p) = &self.progress {
                            ui.heading(RichText::new(p.get_phase()).color(TEXT));
                            let n = p.files_seen.load(Ordering::Relaxed);
                            let b = p.bytes_seen.load(Ordering::Relaxed);
                            if n > 0 {
                                ui.label(RichText::new(format!("{} files • {}", n, format_bytes(b))).color(SKY_LIGHT));
                            } else {
                                ui.label(RichText::new("Reading volume metadata — hang tight...").color(MUTED));
                            }
                        }
                    } else {
                        ui.heading(RichText::new("Scout: Fast Search, Treemap & Cleaner").color(TEXT));
                        ui.add_space(10.0);
                        if ui.add(egui::Button::new(RichText::new("Scan Now").color(Color32::WHITE)).fill(SKY)).clicked() {
                            self.start_scan(&ctx);
                        }
                    }
                });
                return;
            }

            match self.tab {
                Tab::Treemap => self.render_treemap(ui),
                Tab::Search => self.render_search(ui),
                Tab::Largest => self.render_largest(ui),
                Tab::Duplicates => self.render_duplicates(ui, &ctx),
                Tab::EmptyFolders => self.render_path_list(ui, &ctx, Tab::EmptyFolders, "Empty Folders", "Find and safely remove empty directories."),
                Tab::EmptyFiles => self.render_path_list(ui, &ctx, Tab::EmptyFiles, "Empty Files (0 B)", "Zero-byte files indexed on the selected root."),
                Tab::TempFiles => self.render_temp_files(ui, &ctx),
                Tab::BrokenLinks => self.render_path_list(ui, &ctx, Tab::BrokenLinks, "Broken Links", "Dangling symlinks & junctions whose target no longer exists."),
                Tab::DevCaches => self.render_dev_caches(ui, &ctx),
            }
        });
    }
}

impl ScoutApp {
    fn nav_btn(&mut self, ui: &mut egui::Ui, tab: Tab, label: &str) {
        let active = self.tab == tab;
        let btn = ui.add_sized(
            [ui.available_width(), 28.0],
            egui::Button::new(RichText::new(label).color(if active { SKY_LIGHT } else { TEXT }))
                .fill(if active { Color32::from_rgba_unmultiplied(14, 165, 233, 38) } else { Color32::TRANSPARENT }),
        );
        if btn.clicked() {
            self.tab = tab;
            self.selected_paths.clear();
        }
    }

    fn nav_btn_count(&mut self, ui: &mut egui::Ui, tab: Tab, label: &str, count: usize) {
        let active = self.tab == tab;
        let text = if count > 0 { format!("{}  ({})", label, count) } else { label.to_string() };
        let btn = ui.add_sized(
            [ui.available_width(), 28.0],
            egui::Button::new(RichText::new(text).color(if active { SKY_LIGHT } else { TEXT }))
                .fill(if active { Color32::from_rgba_unmultiplied(14, 165, 233, 38) } else { Color32::TRANSPARENT }),
        );
        if btn.clicked() {
            self.tab = tab;
            self.selected_paths.clear();
        }
    }

    fn render_treemap(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.index.clone() else { return; };
        if self.treemap_dir.is_empty() {
            self.treemap_dir = index.root.clone();
        }

        ui.horizontal(|ui| {
            if self.treemap_dir != index.root && ui.button("⬅ Up").clicked() {
                if let Some(p) = Path::new(self.treemap_dir.trim_end_matches('\\')).parent() {
                    self.treemap_dir = scanner::normalize_dir(&p.to_string_lossy());
                }
            }
            ui.label(RichText::new(&self.treemap_dir).color(SKY_LIGHT).strong());
            if let Some(st) = index.dirs.get(&self.treemap_dir) {
                ui.label(RichText::new(format!("({} • {} files)", format_bytes(st.total_size), st.file_count)).color(MUTED));
            }
        });
        ui.add_space(4.0);

        let avail = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(avail, egui::Sense::click());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_rgb(10, 11, 12));

        let mut hits: Vec<TreeHit> = Vec::with_capacity(512);
        paint_nested_treemap(&painter, rect, &self.treemap_dir, &index.dirs, &index.files, &mut hits, 0);

        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        let hovered_item = hover_pos.and_then(|p| hits.iter().find(|h| h.rect.contains(p)));

        if let Some(h) = hovered_item {
            painter.rect_stroke(h.rect, 0.0, Stroke::new(1.5, Color32::WHITE), egui::StrokeKind::Inside);
            let pct = (h.size as f64 / h.parent_size.max(1) as f64) * 100.0;
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), egui::Id::unique("treemap_tip"), egui::PopupAnchor::Pointer).show(|ui| {
                ui.label(RichText::new(&h.name).strong());
                ui.label(format!("{}  ({:.1}% of parent)", format_bytes(h.size), pct));
                ui.label(RichText::new(&h.path).size(10.0).color(MUTED));
                ui.label(RichText::new(if h.is_dir { "Click to zoom into folder" } else { "Click to reveal in Explorer" }).size(9.5).color(SKY_LIGHT));
            });
            if response.clicked() {
                if h.is_dir {
                    if let Some(ref z) = h.zoom_dir {
                        self.treemap_dir = z.clone();
                    }
                } else {
                    reveal_in_explorer(&h.path);
                }
            }
        }
    }

    fn render_search(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.index.clone() else { return; };
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.query).desired_width(360.0).hint_text("Instant search filename or path..."));
            ui.add(egui::TextEdit::singleline(&mut self.ext_filter).desired_width(100.0).hint_text("ext (mp4)"));
            if (!self.query.is_empty() || !self.ext_filter.is_empty()) && ui.button("Clear").clicked() {
                self.query.clear();
                self.ext_filter.clear();
            }
        });
        ui.add_space(6.0);

        let q = self.query.trim().to_ascii_lowercase();
        let ext_f = self.ext_filter.trim().trim_start_matches('.').to_ascii_lowercase();
        let key = (q.clone(), ext_f.clone(), index.files.len());
        if self.cached_search_key != key {
            let mut results = Vec::with_capacity(300);
            for (i, f) in index.files.iter().enumerate() {
                if !ext_f.is_empty() && f.ext != ext_f {
                    continue;
                }
                if !q.is_empty()
                    && !f.name_lower.contains(&q)
                    && !scanner::contains_ascii_icase(&f.path, &q)
                {
                    continue;
                }
                results.push(i);
                if results.len() >= 300 {
                    break;
                }
            }
            self.cached_search_results = results;
            self.cached_search_key = key;
        }
        let matches = &self.cached_search_results;
        ui.label(RichText::new(format!("{} match(es){}", matches.len(), if matches.len() == 300 { " (capped at 300)" } else { "" })).size(11.0).color(MUTED));
        ui.separator();

        let mut action: Option<(u8, String)> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for &idx in matches {
                let f = &index.files[idx];
                ui.horizontal(|ui| {
                    ui.colored_label(f.category.color(), "●");
                    ui.label(RichText::new(&f.name).strong());
                    ui.label(RichText::new(format_bytes(f.size)).color(SKY_LIGHT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Trash").clicked() { action = Some((2, f.path.clone())); }
                        if ui.small_button("Reveal").clicked() { action = Some((1, f.path.clone())); }
                        if ui.small_button("Open").clicked() { action = Some((0, f.path.clone())); }
                        ui.label(RichText::new(&f.path).size(10.5).color(MUTED));
                    });
                });
                ui.separator();
            }
        });
        if let Some((k, p)) = action {
            match k { 0 => open_path(&p), 1 => reveal_in_explorer(&p), 2 => self.trash_one(&p), _ => {} }
        }
    }

    fn render_largest(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.index.clone() else { return; };
        ui.horizontal_wrapped(|ui| {
            for (cat, bytes) in &index.cat_totals {
                ui.colored_label(cat.color(), "■");
                ui.label(format!("{}: {}", cat.label(), format_bytes(*bytes)));
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Top Extensions:").size(10.5).color(MUTED));
            for es in index.ext_stats.iter().take(10) {
                ui.colored_label(es.category.color(), format!("{} ({} / {})", es.ext, format_bytes(es.size), es.count));
            }
        });
        ui.separator();

        let max_size = index.largest_indices.first().map(|&i| index.files[i].size.max(1)).unwrap_or(1);
        let mut action: Option<(u8, String)> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for &idx in &index.largest_indices {
                let f = &index.files[idx];
                let pct = (f.size as f32 / max_size as f32).clamp(0.0, 1.0);
                ui.horizontal(|ui| {
                    ui.colored_label(f.category.color(), "●");
                    ui.add(egui::ProgressBar::new(pct).desired_width(110.0).text(format_bytes(f.size)));
                    ui.label(RichText::new(&f.name).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Trash").clicked() { action = Some((2, f.path.clone())); }
                        if ui.small_button("Reveal").clicked() { action = Some((1, f.path.clone())); }
                        if ui.small_button("Open").clicked() { action = Some((0, f.path.clone())); }
                    });
                });
                ui.label(RichText::new(&f.path).size(10.0).color(MUTED));
                ui.separator();
            }
        });
        if let Some((k, p)) = action {
            match k { 0 => open_path(&p), 1 => reveal_in_explorer(&p), 2 => self.trash_one(&p), _ => {} }
        }
    }

    fn render_duplicates(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.label("Min MB:");
            ui.add(egui::DragValue::new(&mut self.dup_min_mb).range(1..=5000));
            if ui.add(egui::Button::new(RichText::new("Scan Duplicates").color(Color32::WHITE)).fill(SKY)).clicked() {
                self.run_krokiet(ctx, Tab::Duplicates);
            }
            if !self.duplicates.is_empty() {
                if ui.button("Select All Except First").clicked() {
                    self.selected_paths.clear();
                    for g in &self.duplicates {
                        for p in g.paths.iter().skip(1) {
                            self.selected_paths.insert(p.clone());
                        }
                    }
                }
                if !self.selected_paths.is_empty() && ui.add(egui::Button::new(RichText::new(format!("Trash Selected ({})", self.selected_paths.len())).color(Color32::WHITE)).fill(DANGER)).clicked() {
                    self.trash_selected();
                }
            }
        });
        ui.separator();

        if self.duplicates.is_empty() {
            ui.label(RichText::new("Run a 2-stage BLAKE3 duplicate scan (size → 64 KB head → full BLAKE3).").color(MUTED));
            return;
        }
        let mut reveal_path: Option<String> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for g in &self.duplicates {
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} × {} copies", format_bytes(g.size), g.paths.len())).strong());
                        ui.label(RichText::new(format!("({} wasted)", format_bytes(g.wasted))).color(SKY_LIGHT));
                        ui.label(RichText::new(format!("#{}", g.hash)).size(10.0).color(MUTED).monospace());
                    });
                    for p in &g.paths {
                        let mut sel = self.selected_paths.contains(p);
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut sel, "").changed() {
                                if sel { self.selected_paths.insert(p.clone()); } else { self.selected_paths.remove(p); }
                            }
                            ui.label(RichText::new(p).size(11.0).monospace());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Reveal").clicked() { reveal_path = Some(p.clone()); }
                            });
                        });
                    }
                });
            }
        });
        if let Some(p) = reveal_path {
            reveal_in_explorer(&p);
        }
    }

    fn render_temp_files(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let total: u64 = self.temp_files.iter().map(|(_, s)| *s).sum();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Temp & Junk — {} files ({})", self.temp_files.len(), format_bytes(total))).strong());
            if ui.button("Rescan").clicked() { self.run_krokiet(ctx, Tab::TempFiles); }
            if ui.button("Select All").clicked() {
                self.selected_paths = self.temp_files.iter().map(|(p, _)| p.clone()).collect();
            }
            if !self.selected_paths.is_empty() && ui.add(egui::Button::new(RichText::new(format!("Trash Selected ({})", self.selected_paths.len())).color(Color32::WHITE)).fill(DANGER)).clicked() {
                self.trash_selected();
            }
        });
        ui.separator();

        let mut reveal_path: Option<String> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (p, sz) in &self.temp_files {
                let mut sel = self.selected_paths.contains(p);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut sel, "").changed() {
                        if sel { self.selected_paths.insert(p.clone()); } else { self.selected_paths.remove(p); }
                    }
                    ui.label(RichText::new(format_bytes(*sz)).color(SKY_LIGHT).monospace());
                    ui.label(RichText::new(p).size(11.0).monospace());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Reveal").clicked() { reveal_path = Some(p.clone()); }
                    });
                });
            }
        });
        if let Some(p) = reveal_path {
            reveal_in_explorer(&p);
        }
    }

    fn render_path_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, which: Tab, title: &str, desc: &str) {
        let len = match which {
            Tab::EmptyFolders => self.empty_folders.len(),
            Tab::EmptyFiles => self.empty_files.len(),
            Tab::BrokenLinks => self.broken_links.len(),
            _ => 0,
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} ({})", title, len)).strong());
            if ui.add(egui::Button::new(RichText::new("Scan").color(Color32::WHITE)).fill(SKY)).clicked() {
                self.run_krokiet(ctx, which);
            }
            if len > 0 && ui.button("Select All").clicked() {
                let slice: &[String] = match which {
                    Tab::EmptyFolders => &self.empty_folders,
                    Tab::EmptyFiles => &self.empty_files,
                    Tab::BrokenLinks => &self.broken_links,
                    _ => &[],
                };
                self.selected_paths = slice.iter().cloned().collect();
            }
            if !self.selected_paths.is_empty() && ui.add(egui::Button::new(RichText::new(format!("Trash Selected ({})", self.selected_paths.len())).color(Color32::WHITE)).fill(DANGER)).clicked() {
                self.trash_selected();
            }
        });
        ui.label(RichText::new(desc).size(11.0).color(MUTED));
        ui.separator();

        if len == 0 {
            ui.label(RichText::new("No items found yet — click Scan.").color(MUTED));
            return;
        }
        let slice: &[String] = match which {
            Tab::EmptyFolders => &self.empty_folders,
            Tab::EmptyFiles => &self.empty_files,
            Tab::BrokenLinks => &self.broken_links,
            _ => &[],
        };
        let mut reveal_path: Option<String> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for p in slice {
                let mut sel = self.selected_paths.contains(p);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut sel, "").changed() {
                        if sel { self.selected_paths.insert(p.clone()); } else { self.selected_paths.remove(p); }
                    }
                    ui.label(RichText::new(p).size(11.0).monospace());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Reveal").clicked() { reveal_path = Some(p.clone()); }
                    });
                });
            }
        });
        if let Some(p) = reveal_path {
            reveal_in_explorer(&p);
        }
    }

    fn render_dev_caches(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let total: u64 = self.dev_caches.iter().map(|a| a.size_bytes).sum();
        ui.horizontal(|ui| {
            ui.label("Root:");
            ui.add(egui::TextEdit::singleline(&mut self.dev_cache_root).desired_width(220.0));
            if ui.add(egui::Button::new(RichText::new("Scan Caches").color(Color32::WHITE)).fill(SKY)).clicked() {
                let target = self.dev_cache_root.clone();
                if !self.krokiet_busy {
                    let (tx, rx) = mpsc::channel();
                    let ctx_bg = ctx.clone();
                    self.krokiet_busy = true;
                    self.krokiet_rx = Some(rx);
                    self.status = format!("Scanning dev & AI caches in {} ...", target);
                    std::thread::spawn(move || {
                        let _ = tx.send(KrokietResult::DevCaches(sweep::scan_root(&target)));
                        ctx_bg.request_repaint();
                    });
                }
            }
            if !self.dev_caches.is_empty() {
                if ui.button("Select Safe").on_hover_text("Select non-tracked, non-active (<1h) cache folders").clicked() {
                    for a in &mut self.dev_caches {
                        a.selected = a.git_safety != sweep::GitSafety::TrackedWarning && !a.is_active_recent;
                    }
                }
                if ui.button("Clear").clicked() {
                    for a in &mut self.dev_caches { a.selected = false; }
                }
                let sel_bytes: u64 = self.dev_caches.iter().filter(|a| a.selected).map(|a| a.size_bytes).sum();
                let sel_count = self.dev_caches.iter().filter(|a| a.selected).count();
                if sel_count > 0 && ui.add(egui::Button::new(RichText::new(format!("Trash {} ({})", sel_count, format_bytes(sel_bytes))).color(Color32::WHITE)).fill(DANGER)).clicked() {
                    let mut freed = 0u64;
                    let mut kept = Vec::new();
                    for a in self.dev_caches.drain(..) {
                        if a.selected {
                            if trash::delete(&a.path).is_ok() {
                                freed = freed.saturating_add(a.size_bytes);
                                continue;
                            }
                        }
                        kept.push(a);
                    }
                    self.dev_caches = kept;
                    if freed > 0 {
                        self.all_time_reclaimed = sweep::add_all_time_reclaimed(freed);
                        self.status = format!("Reclaimed {} to Recycle Bin!", format_bytes(freed));
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Found: {} folders ({})", self.dev_caches.len(), format_bytes(total))).size(11.0).color(MUTED));
            ui.separator();
            ui.label(RichText::new(format!("All-time reclaimed: {}", format_bytes(self.all_time_reclaimed))).size(11.0).color(SKY_LIGHT));
        });
        ui.separator();

        if self.dev_caches.is_empty() {
            ui.label(RichText::new("Scan your projects folder to reclaim node_modules, Rust target, .next, Python venvs & AI caches safely.").color(MUTED));
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for a in &mut self.dev_caches {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut a.selected, "");
                    ui.label(RichText::new(format_bytes(a.size_bytes)).color(SKY_LIGHT).strong());
                    ui.label(RichText::new(&a.project).strong());
                    ui.label(RichText::new(&a.folder_name).color(MUTED));
                    ui.label(RichText::new(a.kind.label()).size(10.0).color(MUTED));
                    if a.git_safety == sweep::GitSafety::TrackedWarning {
                        ui.label(RichText::new("TRACKED!").size(10.0).color(DANGER).strong());
                    }
                    if a.is_active_recent {
                        ui.label(RichText::new("ACTIVE <1h").size(10.0).color(Color32::from_rgb(245, 158, 11)));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Reveal").clicked() { reveal_in_explorer(&a.path.to_string_lossy()); }
                        ui.label(RichText::new(format!("{}d idle • {} files", a.days_idle, a.file_count)).size(10.0).color(MUTED));
                    });
                });
                ui.separator();
            }
        });
    }
}

fn handle_zoom(ctx: &egui::Context) {
    let mut z = ctx.zoom_factor();
    let mut changed = false;
    ctx.input(|i| {
        if i.modifiers.ctrl || i.modifiers.command {
            if i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals) {
                z += 0.1;
                changed = true;
            }
            if i.key_pressed(egui::Key::Minus) {
                z -= 0.1;
                changed = true;
            }
            if i.key_pressed(egui::Key::Num0) {
                z = 1.0;
                changed = true;
            }
            if i.smooth_scroll_delta.y.abs() > 0.5 {
                z += if i.smooth_scroll_delta.y > 0.0 { 0.06 } else { -0.06 };
                changed = true;
            }
        }
    });
    if changed {
        ctx.set_zoom_factor(z.clamp(0.6, 2.0));
    }
}
