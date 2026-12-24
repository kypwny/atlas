//! The list behaviour every tab shares: a word-AND search box, sorting, one row metric and a count line. Tabs with their
//! own property DSL (Sounds, Materials) run their query first and then sort the surviving indices with the same keys.

use crate::settings::{ListPrefs, SortDir, SortKey, TabId};
use eframe::egui;

/// The value a sort key compares. Which field of this enum is used is decided by `ListPrefs::sort`.
#[derive(Clone, Debug, PartialEq)]
pub enum SortVal {
    /// Already lowercased.
    Name(String),
    Bytes(u64),
    Rows(u64),
    Format(u8),
}

/// Sorts `order` in place by the preferences' key and direction (stable, so equal keys keep their incoming order).
pub fn sort_indices(order: &mut [usize], key: impl Fn(usize) -> SortVal, prefs: &ListPrefs) {
    order.sort_by(|&a, &b| {
        let (left, right) = (key(a), key(b));
        let ord = match (&left, &right) {
            (SortVal::Name(x), SortVal::Name(y)) => x.cmp(y),
            (SortVal::Bytes(x), SortVal::Bytes(y)) => x.cmp(y),
            (SortVal::Rows(x), SortVal::Rows(y)) => x.cmp(y),
            (SortVal::Format(x), SortVal::Format(y)) => x.cmp(y),
            _ => std::cmp::Ordering::Equal,
        };
        match prefs.dir {
            SortDir::Asc => ord,
            SortDir::Desc => ord.reverse(),
        }
    });
}

/// The indices to show: every name containing all the query words (case-insensitive), sorted by `prefs`.
pub fn visible<'a>(n: usize, name: impl Fn(usize) -> &'a str, key: impl Fn(usize) -> SortVal, prefs: &ListPrefs) -> Vec<usize> {
    let words: Vec<String> = prefs.query.split_whitespace().map(|w| w.to_lowercase()).collect();
    let mut out: Vec<usize> = (0..n)
        .filter(|&i| {
            let l = name(i).to_lowercase();
            words.iter().all(|w| l.contains(w.as_str()))
        })
        .collect();
    sort_indices(&mut out, key, prefs);
    out
}

/// The search field, the sort key and the direction of a tab.
pub fn controls(ui: &mut egui::Ui, tab: TabId, prefs: &mut ListPrefs, keys: &[SortKey], focus: &mut bool, icons: &crate::theme::IconMap) {
    ui.horizontal(|ui| {
        // the glyph is drawn as its own label so the field keeps the row's text styling
        crate::app::extras::icon_label(ui, crate::theme::Icon::Search, "", icons);
        let resp = ui.add(
            egui::TextEdit::singleline(&mut prefs.query)
                .id_salt(format!("search_{}", tab.code()))
                .hint_text(format!("search {}…  (Ctrl+F)", tab.label().to_lowercase()))
                .desired_width(220.0),
        );
        if *focus {
            *focus = false;
            resp.request_focus();
        }
        if keys.len() > 1 {
            egui::ComboBox::from_id_salt(format!("sort_{}", tab.code())).selected_text(prefs.sort.label()).show_ui(ui, |ui| {
                for &key in keys {
                    ui.selectable_value(&mut prefs.sort, key, key.label());
                }
            });
            let arrow = match prefs.dir {
                SortDir::Asc => "Asc",
                SortDir::Desc => "Desc",
            };
            if ui.small_button(arrow).on_hover_text("Sort direction").clicked() {
                prefs.dir = match prefs.dir {
                    SortDir::Asc => SortDir::Desc,
                    SortDir::Desc => SortDir::Asc,
                };
            }
        }
    });
}

/// The shared row height: the body text's line height plus a little breathing room, so rows follow the interface scale.
pub fn row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body) + 6.0
}

/// A virtualised list of `count` rows, each drawn by `f`.
pub fn rows<R>(ui: &mut egui::Ui, count: usize, mut f: impl FnMut(&mut egui::Ui, usize) -> R) {
    let height = row_height(ui);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, height, count, |ui, range| {
        for i in range {
            f(ui, i);
        }
    });
}

/// "shown of total extra", in the weak text colour.
pub fn count_label(ui: &mut egui::Ui, shown: usize, total: usize, extra: &str) {
    ui.weak(format!("{shown} of {total} {extra}"));
}

/// Shared empty-state placeholder when no game folder or project is open yet.
pub fn empty_folder_state(ui: &mut egui::Ui, tab_label: &str) {
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.strong(format!("No game folder open for {tab_label}"));
            ui.add_space(4.0);
            ui.weak("Use File -> Open folder… or open a project workspace.");
        });
    });
}

