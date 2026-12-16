//! View-model UI HyperFetch — state MURNI, **tanpa egui**.
//!
//! Semua aturan interaksi tabel queue dan jendela progress hidup di sini supaya bisa
//! dibuktikan headless (tanpa GPU) lewat `tests_rust/suite.rs` mod `gui_vm`. Ini port
//! perilaku dari kode C#:
//!
//! - hover/double-click/seleksi tabel: `src/CustomControls.cs:830-836, 881-929, 987-992`
//!   dan `src/MainForm.cs` (refresh tabel + `ShowDownloadProgressWindow`).
//! - lifecycle jendela progress: `src/DownloadProgressForm.cs` (`SwitchToCompletedMode`
//!   519-553, `SwitchToProgressMode` 555-575, `RefreshStats` 723-749,
//!   `PerformOpenFileAction`/`PerformOpenFolderAction` + `CloseAfterOpenActionIfFinished`
//!   581-646, `CloseAfterOpenAction` 62).
//! - parser switch `--tray`: `src/Models.cs` `StartupOptions.ShouldStartHidden` 98-131.
//!
//! Modul ini hanya bergantung pada `crate::models`; `egui` sengaja tidak diimpor.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use crate::models::{status, DownloadItem};

/// Kolom tabel yang bisa di-sort di UI.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortColumn {
    Name,
    Size,
    Status,
    Progress,
    Speed,
    Parts,
    TimeLeft,
    Category,
    AddedAt,
}

/// Kategori rail yang punya perlakuan khusus (selain pencocokan `item.category`).
pub const ALL_CATEGORIES: &str = "All Downloads";
pub const CATEGORY_FINISHED: &str = "Finished";
pub const CATEGORY_UNFINISHED: &str = "Unfinished";

/// Hasil klik pada satu baris tabel — paritas event C#
/// (`SelectedIndexChanged` vs `RowActivated` di `CustomControls.cs`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowEvent {
    /// Klik di luar baris / indeks tidak valid — tidak ada yang berubah.
    None,
    /// Seleksi berubah (klik pertama atau klik baru).
    Selected,
    /// Double-click pada baris yang sama dalam ambang `double_click_ms`; baris diaktifkan.
    Activated,
}

/// Aksi "buka" pada jendela progress — paritas `PerformOpenFileAction` /
/// `PerformOpenFolderAction` C# (`DownloadProgressForm.cs:581-638`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpenKind {
    File,
    Folder,
}

/// State jendela progress per item. Dibuat oleh `UiState::popup_for` dan di-update
/// `UiState::tick_popup`. Paritas field C#: `_isCompletedMode` → `completed_view`,
/// `_manualDetailsMode` → `manual_details`, `CloseAfterOpenAction` → `close_after_open`.
#[derive(Clone, Debug, PartialEq)]
pub struct PopupState {
    /// `DownloadItem.Id` yang dimiliki popup ini.
    pub item_id: String,
    /// True = panel Completed ditampilkan; false = panel in-progress.
    pub completed_view: bool,
    /// User membuka detail manual ("Details >>"); menahan `tick_popup` memindah ke
    /// completed view (paritas `_manualDetailsMode` di `RefreshStats`).
    pub manual_details: bool,
    /// Panel segmen `Part Info` terbuka/dilipat di window progress.
    pub part_info_expanded: bool,
    /// Jendela terlihat. Tidak berubah saat dashboard disembunyikan ke tray.
    pub visible: bool,
    /// Default `true` (paritas C# `CloseAfterOpenAction = true`): popup completed
    /// menutup diri setelah aksi Open file/Folder.
    pub close_after_open: bool,
}

impl PopupState {
    /// Popup baru: view progress, terlihat, belum manual-details, `close_after_open = true`.
    pub fn new(item_id: &str) -> Self {
        Self {
            item_id: item_id.to_string(),
            completed_view: false,
            manual_details: false,
            part_info_expanded: true,
            visible: true,
            close_after_open: true,
        }
    }
}

/// Tipe handler aksi "buka" (di-set root UI; test cukup memakai closure ke `Vec`).
type OpenHandler = Box<dyn Fn(&str)>;

/// State UI murni: query, kategori, baris terlihat, seleksi, hover, popup per item,
/// visibilitas dashboard, dan handler aksi buka.
pub struct UiState {
    /// Teks kotak search (dicocokkan case-insensitive pada `file_name` dan `url`).
    pub query: String,
    /// Kategori rail aktif; `"All Downloads"` = tanpa filter kategori.
    pub category: String,
    /// Snapshot item terakhir dari `refresh` (dipakai untuk filter, hover, popup, path).
    pub items: Vec<DownloadItem>,
    /// Multi-seleksi id item (untuk operasi batch/Ctrl/Shift/checkbox).
    pub selected_ids: BTreeSet<String>,
    /// Anchor untuk seleksi rentang (Shift+Click).
    pub selection_anchor: Option<String>,
    /// Kolom sort aktif (`None` = urutan asli dari manager).
    pub sort_column: Option<SortColumn>,
    /// Arah sort aktif (`true` = ascending, `false` = descending).
    pub sort_ascending: bool,
    /// Salinan item terakhir (indeks setelah filter kategori + search + sort).
    visible: Vec<usize>,
    /// Indeks item terpilih (indeks ke `items`), bukan posisi baris.
    selected: Option<usize>,
    /// Baris terlihat yang sedang di-hover (posisi baris tabel, bukan indeks item).
    /// Tidak ada pembaca di luar `on_hover`; dipakai hanya untuk tahu hover berubah.
    hovered: Option<usize>,
    /// Popup progress/completed per `item.id`.
    popups: HashMap<String, PopupState>,
    /// Dashboard (window utama) terlihat? `--tray` membuat ini false.
    dashboard_visible: bool,
    /// Indeks ITEM klik terakhir (untuk deteksi double-click), None = belum ada.
    /// Disimpan sebagai indeks item (bukan baris terlihat) supaya identitas klik stabil
    /// walau filter berubah dan item berpindah baris.
    last_click_item: Option<usize>,
    /// Waktu klik terakhir (ms) untuk deteksi double-click.
    last_click_ms: u64,
    /// Handler "Open file" (paritas `OpenFileHandler` C#). `None` = pakai shell default.
    pub open_file_handler: Option<OpenHandler>,
    /// Handler "Open folder" (paritas `OpenFolderHandler` C#).
    pub open_folder_handler: Option<OpenHandler>,
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

impl UiState {
    /// State awal: kategori "All Downloads", dashboard terlihat, tanpa seleksi/hover/popup.
    pub fn new() -> Self {
        Self {
            query: String::new(),
            category: ALL_CATEGORIES.to_string(),
            items: Vec::new(),
            selected_ids: BTreeSet::new(),
            selection_anchor: None,
            sort_column: None,
            sort_ascending: true,
            visible: Vec::new(),
            selected: None,
            hovered: None,
            popups: HashMap::new(),
            dashboard_visible: true,
            last_click_item: None,
            last_click_ms: 0,
            open_file_handler: None,
            open_folder_handler: None,
        }
    }

    /// Set teks search lalu hitung ulang baris terlihat.
    pub fn set_query(&mut self, q: &str) {
        self.query = q.to_string();
        self.recompute_visible();
    }

    /// Baca snapshot `PopupState` berdasarkan `item_id` tanpa membuatnya baru.
    pub fn popup_get(&self, id: &str) -> Option<&PopupState> {
        self.popups.get(id)
    }

    /// Ubah `PopupState` yang sudah ada berdasarkan `item_id`.
    pub fn popup_get_mut(&mut self, id: &str) -> Option<&mut PopupState> {
        self.popups.get_mut(id)
    }

    /// Pasang snapshot `PopupState` ke peta internal.
    pub fn insert_popup(&mut self, state: PopupState) {
        self.popups.insert(state.item_id.clone(), state);
    }

    /// Set kategori rail lalu hitung ulang baris terlihat.
    pub fn set_category(&mut self, c: &str) {
        self.category = c.to_string();
        self.recompute_visible();
    }

    /// Isi ulang snapshot item + indeks baris. Seleksi dipertahankan **berdasarkan id**:
    /// bila item terpilih masih ada (walau posisinya pindah) indeksnya disesuaikan,
    /// bila hilang seleksi menjadi `None`.
    pub fn refresh(&mut self, items: &[DownloadItem]) {
        let selected_id = self
            .selected
            .and_then(|idx| self.items.get(idx))
            .map(|it| it.id.clone());

        self.items = items.to_vec();
        let existing_ids: BTreeSet<&str> = self.items.iter().map(|it| it.id.as_str()).collect();
        self.selected_ids.retain(|id| existing_ids.contains(id.as_str()));
        if let Some(ref anchor) = self.selection_anchor {
            if !existing_ids.contains(anchor.as_str()) {
                self.selection_anchor = None;
            }
        }
        self.recompute_visible();

        self.selected = selected_id.and_then(|id| self.items.iter().position(|it| it.id == id));
        if let Some(idx) = self.selected {
            if self.selected_ids.is_empty() {
                self.selected_ids.insert(self.items[idx].id.clone());
            }
        }
    }

    /// Buang popup yatim untuk item yang sudah dihapus dari snapshot `items`.
    pub fn prune_missing_ids(&mut self) {
        let existing: BTreeSet<&str> = self.items.iter().map(|it| it.id.as_str()).collect();
        self.popups.retain(|id, _| existing.contains(id.as_str()));
        self.selected_ids.retain(|id| existing.contains(id.as_str()));
    }

    /// Toggle sorting pada satu kolom (`asc` -> `desc` -> default).
    pub fn toggle_sort(&mut self, column: SortColumn) {
        if self.sort_column == Some(column) {
            if self.sort_ascending {
                self.sort_ascending = false;
            } else {
                self.sort_column = None;
                self.sort_ascending = true;
            }
        } else {
            self.sort_column = Some(column);
            self.sort_ascending = true;
        }
        self.recompute_visible();
    }

    /// Indeks item yang terlihat setelah filter kategori + search (urutan tetap).
    pub fn visible_rows(&self) -> &[usize] {
        &self.visible
    }

    /// Set hover ke baris `row`. True = perlu repaint (hover berubah), false = hover
    /// baris yang sama (paritas `CustomControls.cs:830-836`: hanya repaint saat `row` berubah).
    pub fn on_hover(&mut self, row: usize) -> bool {
        if self.hovered == Some(row) {
            return false;
        }
        self.hovered = Some(row);
        true
    }

    /// Klik baris terlihat `row`. Baris selalu terseleksi (paritas `SelectRowByIndex` sebelum
    /// cek double-click); `self.selected` menyimpan indeks ITEM hasil `self.visible.get(row)`.
    /// Klik kedua pada ITEM yang sama dalam `double_click_ms` → `Activated` (dan counter double
    /// di-reset supaya klik ketiga bukan double lagi); selain itu → `Selected`. Identitas klik
    /// disimpan sebagai indeks item (bukan indeks baris terlihat) supaya double-click tetap
    /// dikenali walau filter berubah dan item yang sama berpindah baris. Indeks di luar
    /// rentang → `None`.
    pub fn on_click(&mut self, row: usize, now_ms: u64, double_click_ms: u64) -> RowEvent {
        // `row` adalah indeks BARIS TERLIHAT (paritas `CustomControls.cs`, yang mengoperasikan
        // baris tabel setelah filter) — bukan indeks ke `items`. Baris di luar tabel terlihat
        // tidak boleh menyeleksi apa pun.
        let Some(&item_index) = self.visible.get(row) else {
            return RowEvent::None;
        };
        self.selected = Some(item_index);
        if let Some(it) = self.items.get(item_index) {
            self.selected_ids.clear();
            self.selected_ids.insert(it.id.clone());
            self.selection_anchor = Some(it.id.clone());
        }

        // Deteksi double-click memakai INDEKS ITEM (bukan baris terlihat) supaya klik kedua
        // pada item yang sama tetap dikenali walau filter berubah dan barisnya pindah.
        let is_double = self.last_click_item == Some(item_index)
            && now_ms.saturating_sub(self.last_click_ms) <= double_click_ms;

        if is_double {
            self.last_click_item = None;
            self.last_click_ms = 0;
            RowEvent::Activated
        } else {
            self.last_click_item = Some(item_index);
            self.last_click_ms = now_ms;
            RowEvent::Selected
        }
    }

    /// Pilih baris terlihat `row` secara programatik (panah/klik). Di luar rentang diabaikan.
    pub fn select(&mut self, row: usize) {
        if let Some(&item_index) = self.visible.get(row) {
            self.selected = Some(item_index);
            if let Some(it) = self.items.get(item_index) {
                self.selected_ids.clear();
                self.selected_ids.insert(it.id.clone());
                self.selection_anchor = Some(it.id.clone());
            }
        }
    }

    /// Klik dengan modifier keyboard (Ctrl / Shift) untuk multi-select.
    pub fn on_click_with_modifiers(
        &mut self,
        row: usize,
        ctrl: bool,
        shift: bool,
        now_ms: u64,
        double_click_ms: u64,
    ) -> RowEvent {
        if !ctrl && !shift {
            return self.on_click(row, now_ms, double_click_ms);
        }
        let Some(&item_index) = self.visible.get(row) else {
            return RowEvent::None;
        };
        let clicked_id = self.items[item_index].id.clone();

        if shift {
            let anchor_pos = self
                .selection_anchor
                .as_ref()
                .and_then(|aid| {
                    self.visible
                        .iter()
                        .position(|&idx| self.items.get(idx).is_some_and(|it| it.id == *aid))
                })
                .or_else(|| self.selected_visible_row())
                .unwrap_or(row);
            let (lo, hi) = if anchor_pos <= row {
                (anchor_pos, row)
            } else {
                (row, anchor_pos)
            };
            if !ctrl {
                self.selected_ids.clear();
            }
            for vis_idx in lo..=hi {
                if let Some(&idx) = self.visible.get(vis_idx) {
                    if let Some(it) = self.items.get(idx) {
                        self.selected_ids.insert(it.id.clone());
                    }
                }
            }
            self.selected = Some(item_index);
            return RowEvent::Selected;
        }

        // Ctrl+Click toggle
        if self.selected_ids.contains(&clicked_id) {
            self.selected_ids.remove(&clicked_id);
            if self.selected == Some(item_index) {
                self.selected = self
                    .selected_ids
                    .iter()
                    .next()
                    .and_then(|id| self.items.iter().position(|it| it.id == *id));
            }
        } else {
            self.selected_ids.insert(clicked_id.clone());
            self.selected = Some(item_index);
            self.selection_anchor = Some(clicked_id);
        }
        RowEvent::Selected
    }

    /// Toggle checkbox satu baris tanpa menghapus seleksi baris lain.
    pub fn toggle_row_checkbox(&mut self, row: usize) {
        let Some(&item_index) = self.visible.get(row) else {
            return;
        };
        let id = self.items[item_index].id.clone();
        if self.selected_ids.contains(&id) {
            self.selected_ids.remove(&id);
            if self.selected == Some(item_index) {
                self.selected = self
                    .selected_ids
                    .iter()
                    .next()
                    .and_then(|rem| self.items.iter().position(|it| it.id == *rem));
            }
        } else {
            self.selected_ids.insert(id.clone());
            self.selected = Some(item_index);
            self.selection_anchor = Some(id);
        }
    }

    /// Pilih semua baris yang sedang terlihat (`Ctrl+A` / checkbox header).
    pub fn select_all_visible(&mut self) {
        self.selected_ids.clear();
        for &idx in &self.visible {
            if let Some(it) = self.items.get(idx) {
                self.selected_ids.insert(it.id.clone());
            }
        }
        self.selected = self.visible.first().copied();
        self.selection_anchor = self
            .selected
            .and_then(|idx| self.items.get(idx).map(|it| it.id.clone()));
    }

    /// Kosongkan seluruh seleksi multi-select.
    pub fn clear_selection(&mut self) {
        self.selected_ids.clear();
        self.selected = None;
        self.selection_anchor = None;
    }

    /// True bila item dengan `id` sedang dipilih.
    pub fn is_selected(&self, id: &str) -> bool {
        self.selected_ids.contains(id)
    }

    /// Item terpilih dalam urutan tampilan/items.
    pub fn selected_items(&self) -> Vec<&DownloadItem> {
        self.items
            .iter()
            .filter(|it| self.selected_ids.contains(&it.id))
            .collect()
    }

    /// Baris terpilih saat ini (indeks item), `None` bila tidak ada.
    pub fn selected_row(&self) -> Option<usize> {
        self.selected
    }

    /// Posisi baris terlihat dari item terpilih (`None` bila item terpilih sedang tersaring).
    pub fn selected_visible_row(&self) -> Option<usize> {
        let item = self.selected?;
        self.visible.iter().position(|&i| i == item)
    }

    /// Set visibilitas dashboard (window utama).
    pub fn set_dashboard_visible(&mut self, v: bool) {
        self.dashboard_visible = v;
    }

    /// Dashboard (window utama) terlihat?
    pub fn dashboard_visible(&self) -> bool {
        self.dashboard_visible
    }

    /// Sembunyikan dashboard ke notification area (tray). **Tidak** menyentuh
    /// `PopupState` mana pun — jendela progress tetap hidup saat dashboard disembunyikan
    /// (paritas perilaku `MainForm` saat minimize ke tray).
    pub fn dashboard_hidden(&mut self) {
        self.dashboard_visible = false;
    }

    /// Ambil (buat bila belum ada) popup milik `item.id`. Popup independen dari
    /// visibilitas dashboard.
    pub fn popup_for(&mut self, item: &DownloadItem) -> &mut PopupState {
        self.popups
            .entry(item.id.clone())
            .or_insert_with(|| PopupState::new(&item.id))
    }

    /// Perbarui view popup: item `Completed` → completed view, kecuali `manual_details`
    /// menahannya; status lain → kembali ke progress view (paritas `RefreshStats`
    /// `DownloadProgressForm.cs:723-749`). Membuat popup bila belum ada.
    pub fn tick_popup(&mut self, item: &DownloadItem) {
        let manual = self.popup_for(item).manual_details;
        let p = self.popup_for(item);
        if item.status == status::COMPLETED {
            p.completed_view = !manual;
        } else {
            p.completed_view = false;
        }
    }

    /// Jalankan aksi "buka" untuk popup `popup_id`: panggil handler yang sesuai dengan
    /// `save_path` item, kembalikan path itu (walau handler `None`). Popup ditutup
    /// **hanya** bila `close_after_open && completed_view` (paritas
    /// `CloseAfterOpenActionIfFinished` `DownloadProgressForm.cs:640-646`).
    /// `None` bila item untuk `popup_id` tidak ada di snapshot.
    pub fn open_action(&mut self, popup_id: &str, kind: OpenKind) -> Option<String> {
        let path = self
            .items
            .iter()
            .find(|it| it.id == popup_id)
            .map(|it| it.save_path.clone())?;

        match kind {
            OpenKind::File => {
                if let Some(h) = &self.open_file_handler {
                    h(&path);
                }
            }
            OpenKind::Folder => {
                if let Some(h) = &self.open_folder_handler {
                    h(&path);
                }
            }
        }

        if let Some(p) = self.popups.get_mut(popup_id) {
            // Invariant: `completed_view` dan `manual_details` tidak pernah bersamaan
            // (`tick_popup` memaksa `completed_view = !manual_details`), tetapi syarat
            // `!manual_details` ditulis eksplisit supaya tidak bergantung pada invariant itu.
            if p.close_after_open && p.completed_view && !p.manual_details {
                p.visible = false;
            }
        }

        Some(path)
    }

    /// Hitung ulang `visible` dari `items` menurut kategori + query.
    fn recompute_visible(&mut self) {
        let q = self.query.trim().to_ascii_lowercase();
        let cat = self.category.trim();

        let all = cat.is_empty() || cat.eq_ignore_ascii_case(ALL_CATEGORIES);
        let finished = cat.eq_ignore_ascii_case(CATEGORY_FINISHED);
        let unfinished = cat.eq_ignore_ascii_case(CATEGORY_UNFINISHED);

        self.visible = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                let cat_ok = if all {
                    true
                } else if finished {
                    it.status == status::COMPLETED
                } else if unfinished {
                    it.status != status::COMPLETED
                } else {
                    it.category.eq_ignore_ascii_case(cat)
                };
                if !cat_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                it.file_name.to_ascii_lowercase().contains(&q)
                    || it.url.to_ascii_lowercase().contains(&q)
            })
            .map(|(idx, _)| idx)
            .collect();

        if let Some(col) = self.sort_column {
            let asc = self.sort_ascending;
            let items = &self.items;
            self.visible.sort_by(|&a_idx, &b_idx| {
                let a = &items[a_idx];
                let b = &items[b_idx];
                let ord = compare_items_by_column(a, b, col);
                if asc {
                    ord
                } else {
                    ord.reverse()
                }
            });
        }
    }
}

fn compare_items_by_column(a: &DownloadItem, b: &DownloadItem, col: SortColumn) -> Ordering {
    match col {
        SortColumn::Name => a
            .file_name
            .to_ascii_lowercase()
            .cmp(&b.file_name.to_ascii_lowercase()),
        SortColumn::Size => a.total_bytes.cmp(&b.total_bytes),
        SortColumn::Status => a.status.cmp(&b.status),
        SortColumn::Progress => a
            .progress_percent()
            .partial_cmp(&b.progress_percent())
            .unwrap_or(Ordering::Equal),
        SortColumn::Speed => a
            .speed_bps
            .partial_cmp(&b.speed_bps)
            .unwrap_or(Ordering::Equal),
        SortColumn::Parts => a.segments.len().cmp(&b.segments.len()),
        SortColumn::TimeLeft => {
            let eta = |it: &DownloadItem| -> f64 {
                if it.status == status::DOWNLOADING
                    && it.speed_bps.is_finite()
                    && it.speed_bps > 1.0
                    && it.total_bytes > it.downloaded_bytes
                {
                    (it.total_bytes - it.downloaded_bytes) as f64 / it.speed_bps
                } else {
                    f64::MAX
                }
            };
            eta(a).partial_cmp(&eta(b)).unwrap_or(Ordering::Equal)
        }
        SortColumn::Category => a
            .category
            .to_ascii_lowercase()
            .cmp(&b.category.to_ascii_lowercase()),
        SortColumn::AddedAt => a.added_at.cmp(&b.added_at),
    }
}

/// Paritas `StartupOptions.ShouldStartHidden` C# (`src/Models.cs:98-131`): true bila salah
/// satu argumen (setelah trim, case-insensitive) adalah switch hidden
/// (`--tray`, `/tray`, `-tray`, `--hidden`, `--minimized`, `--silent`, `/minimized`).
pub fn parse_start_hidden(args: &[String]) -> bool {
    crate::models::StartupOptions::should_start_hidden(args)
}
