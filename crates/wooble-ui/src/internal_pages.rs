//! Native zero-RAM internal pages (`wooble://history`, `wooble://bookmarks`) and the
//! 1-click Chrome/Edge/Brave migration & Windows default-browser controls.
//!
//! Rendered directly in `egui` with zero Servo WebView overhead (~0 KB engine RAM).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Align, Frame, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui, Vec2};
use wooble_core::{
    BookmarkDetails, BookmarkRecord, BrowserCore, DetectedBrowserProfile, HistoryRecord,
    default_browser, detect_chromium_profiles,
};
use wooble_types::tr;

use crate::theme::UiPalette;

/// Persistent UI state for native library pages (`wooble://history`, `wooble://bookmarks`).
#[derive(Default)]
pub struct LibraryPageState {
    pub history_query: String,
    pub confirm_clear_history: bool,
    pub confirm_clear_site_data: bool,
    pub bookmarks_query: String,
    pub selected_folder: Option<String>,
    pub editing_bookmark_url: Option<String>,
    pub edit_folder: String,
    pub edit_tags: String,
    pub(crate) offer_filter_lists: bool,
    /// The first start of a profile: the start page offers the setup steps.
    pub(crate) welcome: bool,
    /// A theme picked there, waiting to be written into the `.wbl` file.
    pub(crate) save_theme: Option<&'static str>,
    /// The built-in theme marked there as chosen.
    pub(crate) theme_in_use: Option<usize>,
    pub(crate) passwords: crate::passwords::PasswordsPage,
    detected_browsers: Option<Vec<DetectedBrowserProfile>>,
    windows_registered: Option<bool>,
}

impl LibraryPageState {
    pub fn detected_browsers(&mut self) -> &[DetectedBrowserProfile] {
        self.detected_browsers
            .get_or_insert_with(detect_chromium_profiles)
    }

    pub fn refresh_detected_browsers(&mut self) {
        self.detected_browsers = Some(detect_chromium_profiles());
    }

    pub fn is_windows_registered(&mut self) -> bool {
        *self
            .windows_registered
            .get_or_insert_with(default_browser::is_registered)
    }

    pub fn mark_windows_registered(&mut self) {
        self.windows_registered = Some(default_browser::is_registered());
    }
}

/// Actions emitted by internal library pages and applied cleanly after UI layout.
pub(crate) enum LibraryAction {
    Navigate { tab_id: u64, url: String },
    OpenNewTab { url: String },
    DeleteHistory(String),
    ClearHistory,
    ClearSiteData,
    DeleteBookmark(String),
    EditBookmark { url: String, details: BookmarkDetails },
    ImportChromium { label: String, path: PathBuf },
    ImportChromiumFolder,
    ImportBookmarksFile,
    ExportBookmarks(&'static str),
    RegisterDefaultBrowser,
    DownloadFilterLists,
    ShowPassword(wooble_core::Login),
    DeletePassword(wooble_core::Login),
    AskAboutPasswords(String),
}

/// Render a reusable 1-click "Import from Chrome / Edge" menu button.
pub(crate) fn render_chromium_import_menu(
    ui: &mut Ui,
    state: &mut LibraryPageState,
    importing: bool,
    palette: &UiPalette,
    actions: &mut Vec<LibraryAction>,
) {
    let label = if importing {
        tr("Импорт…", "Importing…")
    } else {
        tr("Импорт из Chrome или Edge", "Import from Chrome or Edge")
    };
    ui.add_enabled_ui(!importing, |ui| {
        ui.menu_button(
            RichText::new(label).color(palette.muted),
            |ui| {
                let profiles = state.detected_browsers().to_vec();
                if profiles.is_empty() {
                    ui.label(
                        RichText::new(tr("Профили Chrome, Edge и Brave не найдены.", "No Chrome, Edge or Brave profiles found."))
                            .small()
                            .color(palette.muted),
                    );
                } else {
                    ui.label(
                        RichText::new(tr("Найденные браузеры", "Browsers found"))
                            .monospace()
                            .size(10.0)
                            .color(palette.muted),
                    );
                    ui.add_space(4.0);
                    for profile in profiles {
                        let label = profile.display_label();
                        let mut contents = Vec::new();
                        if profile.has_bookmarks {
                            contents.push(tr("закладки", "bookmarks"));
                        }
                        if profile.has_history {
                            contents.push(tr("история", "history"));
                        }
                        let btn_text = format!("{label}  ({})", contents.join(", "));
                        if ui
                            .button(btn_text)
                            .on_hover_text(profile.path.display().to_string())
                            .clicked()
                        {
                            actions.push(LibraryAction::ImportChromium {
                                label,
                                path: profile.path,
                            });
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                if ui.button(tr("Выбрать папку профиля…", "Choose a profile folder…")).clicked() {
                    actions.push(LibraryAction::ImportChromiumFolder);
                    ui.close();
                }
                if ui.button(tr("Закладки из файла HTML или JSON…", "Bookmarks from an HTML or JSON file…")).clicked() {
                    actions.push(LibraryAction::ImportBookmarksFile);
                    ui.close();
                }
                if ui.small_button(tr("Искать снова", "Search again")).clicked() {
                    state.refresh_detected_browsers();
                }
            },
        );
    });
}

/// A button for something that cannot be undone: true after the second click.
fn confirmed_button(
    ui: &mut Ui,
    palette: &UiPalette,
    enabled: bool,
    asking: &mut bool,
    label: &str,
    confirm: &str,
) -> bool {
    if !*asking {
        let button = egui::Button::new(RichText::new(label).color(palette.danger))
            .fill(palette.bg_deep)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(palette.small_radius());
        *asking = ui.add_enabled(enabled, button).clicked();
        return false;
    }
    let button = egui::Button::new(RichText::new(confirm).strong().color(palette.danger))
        .fill(palette.danger_soft)
        .stroke(Stroke::new(1.0, palette.danger))
        .corner_radius(palette.small_radius());
    let confirmed = ui.add(button).clicked();
    if confirmed || ui.button(tr("Отмена", "Cancel")).clicked() {
        *asking = false;
    }
    confirmed
}

/// Render the native `wooble://history` page inside a viewport pane.
pub(crate) fn render_history_page(
    ui: &mut Ui,
    tab_id: u64,
    records: &[HistoryRecord],
    pending: bool,
    importing: bool,
    state: &mut LibraryPageState,
    palette: &UiPalette,
    actions: &mut Vec<LibraryAction>,
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(tr("История", "History"))
                    .size(palette.font_size + 8.0)
                    .strong()
                    .color(palette.fg),
            );
            ui.label(
                RichText::new(tr!(
                    "Показано: {}",
                    "Shown: {}",
                    records.len()
                ))
                .monospace()
                .size(11.0)
                .color(palette.muted),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if confirmed_button(
                ui, palette, !records.is_empty(), &mut state.confirm_clear_history,
                tr("Очистить историю", "Clear history"), tr("Точно удалить всю историю", "Yes, delete all history"),
            ) {
                actions.push(LibraryAction::ClearHistory);
            }
            if confirmed_button(
                ui, palette, true, &mut state.confirm_clear_site_data,
                tr("Удалить данные сайтов", "Delete site data"), tr("Удалить cookies и выйти из всех аккаунтов", "Delete cookies and sign out everywhere"),
            ) {
                actions.push(LibraryAction::ClearSiteData);
            }

            render_chromium_import_menu(ui, state, importing, palette, actions);
        });
    });

    ui.add_space(12.0);

    // Search bar
    Frame::NONE
        .fill(palette.bg_deep)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized(
                    Vec2::new((ui.available_width() - 60.0).max(160.0), 20.0),
                    TextEdit::singleline(&mut state.history_query)
                        .frame(Frame::NONE)
                        .hint_text(tr("Поиск по названию или адресу", "Search by title or address")),
                );
                if !state.history_query.is_empty() && ui.small_button(tr("Сбросить", "Reset")).clicked() {
                    state.history_query.clear();
                }
                if pending {
                    ui.spinner();
                }
            });
        });

    ui.add_space(12.0);

    if records.is_empty() && !pending {
        Frame::NONE
            .fill(palette.bg_deep)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(palette.corner_radius())
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(if state.history_query.trim().is_empty() {
                        tr("История пуста. Её можно импортировать из Chrome или Edge кнопкой выше.", "History is empty. You can import it from Chrome or Edge with the button above.")
                    } else {
                        tr("Ничего не найдено.", "Nothing found.")
                    })
                    .color(palette.muted),
                );
            });
        return;
    }

    let now_secs = unix_now_secs();
    let row_height = 58.0;
    ScrollArea::vertical()
        .id_salt(("wooble_history_rows", tab_id))
        .auto_shrink([false, false])
        .show_rows(ui, row_height, records.len(), |ui, range| {
            for entry in &records[range] {
                Frame::NONE
                    .fill(palette.bg_deep)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(palette.small_radius())
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_height(38.0);
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .small_button("x")
                                    .on_hover_text(tr("Удалить из истории", "Remove from history"))
                                    .clicked()
                                {
                                    actions.push(LibraryAction::DeleteHistory(entry.url.clone()));
                                }
                                if ui
                                    .small_button(tr("В новой вкладке", "In a new tab"))
                                    .on_hover_text(tr("Открыть в новой вкладке", "Open in a new tab"))
                                    .clicked()
                                {
                                    actions.push(LibraryAction::OpenNewTab {
                                        url: entry.url.clone(),
                                    });
                                }
                                ui.label(
                                    RichText::new(format_visit_time(entry.last_visited, now_secs))
                                        .monospace()
                                        .size(10.5)
                                        .color(palette.muted),
                                );
                                if entry.visit_count > 1 {
                                    small_badge(
                                        ui,
                                        &format!("x{}", entry.visit_count),
                                        palette.accent,
                                        palette.accent_soft,
                                        palette,
                                    );
                                }
                                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                    let title = if entry.title.trim().is_empty() {
                                        &entry.url
                                    } else {
                                        &entry.title
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(title).strong().color(palette.fg),
                                            )
                                            .truncate()
                                            .frame(false),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(&entry.url)
                                        .clicked()
                                    {
                                        actions.push(LibraryAction::Navigate {
                                            tab_id,
                                            url: entry.url.clone(),
                                        });
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&entry.url)
                                                .monospace()
                                                .size(10.5)
                                                .color(palette.muted),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                    });
                ui.add_space(4.0);
            }
        });
}

/// Render the native `wooble://bookmarks` page inside a viewport pane.
pub(crate) fn render_bookmarks_page(
    ui: &mut Ui,
    tab_id: u64,
    records: &[BookmarkRecord],
    pending: bool,
    importing: bool,
    state: &mut LibraryPageState,
    palette: &UiPalette,
    actions: &mut Vec<LibraryAction>,
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(tr("Закладки", "Bookmarks"))
                    .size(palette.font_size + 8.0)
                    .strong()
                    .color(palette.fg),
            );
            ui.label(
                RichText::new(tr!(
                    "Всего: {}",
                    "Total: {}",
                    records.len()
                ))
                .monospace()
                .size(11.0)
                .color(palette.muted),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.menu_button(tr("Экспорт", "Export"), |ui| {
                if ui.button(tr("В HTML…", "To HTML…")).clicked() {
                    actions.push(LibraryAction::ExportBookmarks("html"));
                    ui.close();
                }
                if ui.button(tr("В JSON…", "To JSON…")).clicked() {
                    actions.push(LibraryAction::ExportBookmarks("json"));
                    ui.close();
                }
            });
            render_chromium_import_menu(ui, state, importing, palette, actions);
        });
    });

    ui.add_space(12.0);

    // Search box
    Frame::NONE
        .fill(palette.bg_deep)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized(
                    Vec2::new((ui.available_width() - 60.0).max(160.0), 20.0),
                    TextEdit::singleline(&mut state.bookmarks_query)
                        .frame(Frame::NONE)
                        .hint_text(tr("Поиск по названию, адресу, папке или меткам", "Search by title, address, folder or tags")),
                );
                if !state.bookmarks_query.is_empty() && ui.small_button(tr("Сбросить", "Reset")).clicked() {
                    state.bookmarks_query.clear();
                }
                if pending {
                    ui.spinner();
                }
            });
        });

    // Folder filter chips
    let folders: BTreeSet<&str> = records
        .iter()
        .map(|b| b.folder.as_str())
        .filter(|f| !f.is_empty())
        .collect();
    if !folders.is_empty() {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
            let all_selected = state.selected_folder.is_none();
            if folder_chip(ui, &tr!("Все ({})", "All ({})", records.len()), all_selected, palette).clicked()
            {
                state.selected_folder = None;
            }
            for folder in &folders {
                let selected = state.selected_folder.as_deref() == Some(*folder);
                if folder_chip(ui, folder, selected, palette).clicked() {
                    state.selected_folder = Some((*folder).to_string());
                }
            }
        });
    } else if state.selected_folder.is_some() {
        state.selected_folder = None;
    }

    ui.add_space(10.0);

    let filtered_indices: Option<Vec<usize>> = state.selected_folder.as_deref().map(|folder| {
        records
            .iter()
            .enumerate()
            .filter_map(|(idx, b)| (b.folder == folder).then_some(idx))
            .collect()
    });
    let total_shown = filtered_indices.as_ref().map_or(records.len(), Vec::len);

    if total_shown == 0 && !pending {
        Frame::NONE
            .fill(palette.bg_deep)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(palette.corner_radius())
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        tr("Закладок нет. Добавьте страницу звездой в адресной строке или импортируйте из Chrome или Edge.", "No bookmarks. Add a page with the star in the address bar or import from Chrome or Edge."),
                    )
                    .color(palette.muted),
                );
            });
        return;
    }

    // Keep the bookmark edit bar pinned above the virtualized list so every list row keeps uniform height.
    if let Some(editing_url) = state.editing_bookmark_url.clone() {
        Frame::NONE
            .fill(palette.bg_deep)
            .stroke(Stroke::new(1.0, palette.accent))
            .corner_radius(palette.small_radius())
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(
                        RichText::new(&editing_url)
                            .monospace()
                            .size(10.5)
                            .color(palette.muted),
                    )
                    .truncate(),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tr("Папка:", "Folder:")).small().color(palette.muted));
                    ui.add(TextEdit::singleline(&mut state.edit_folder).desired_width(170.0));
                    ui.label(RichText::new(tr("Метки:", "Tags:")).small().color(palette.muted));
                    ui.add(TextEdit::singleline(&mut state.edit_tags).desired_width(160.0));
                    if ui.small_button(tr("Сохранить", "Save")).clicked() {
                        actions.push(LibraryAction::EditBookmark {
                            url: editing_url.clone(),
                            details: BookmarkDetails {
                                folder: state.edit_folder.trim().to_string(),
                                tags: state.edit_tags.trim().to_string(),
                            },
                        });
                        state.editing_bookmark_url = None;
                    }
                    if ui.small_button(tr("Отмена", "Cancel")).clicked() {
                        state.editing_bookmark_url = None;
                    }
                });
            });
        ui.add_space(6.0);
    }

    let row_height = 58.0;
    ScrollArea::vertical()
        .id_salt(("wooble_bookmarks_rows", tab_id))
        .auto_shrink([false, false])
        .show_rows(ui, row_height, total_shown, |ui, range| {
            for pos in range {
                let item = match &filtered_indices {
                    Some(indices) => &records[indices[pos]],
                    None => &records[pos],
                };
                let is_editing = state.editing_bookmark_url.as_deref() == Some(item.url.as_str());
                Frame::NONE
                    .fill(palette.bg_deep)
                    .stroke(Stroke::new(
                        1.0,
                        if is_editing {
                            palette.accent
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(palette.small_radius())
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_height(38.0);
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .small_button("x")
                                    .on_hover_text(tr("Удалить закладку", "Delete the bookmark"))
                                    .clicked()
                                {
                                    actions.push(LibraryAction::DeleteBookmark(item.url.clone()));
                                }
                                if ui.small_button(tr("Изменить", "Edit")).clicked() {
                                    if is_editing {
                                        state.editing_bookmark_url = None;
                                    } else {
                                        state.editing_bookmark_url = Some(item.url.clone());
                                        state.edit_folder = item.folder.clone();
                                        state.edit_tags = item.tags.clone();
                                    }
                                }
                                if ui.small_button(tr("В новой вкладке", "In a new tab")).clicked() {
                                    actions.push(LibraryAction::OpenNewTab {
                                        url: item.url.clone(),
                                    });
                                }
                                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                    ui.horizontal(|ui| {
                                        let title = if item.title.trim().is_empty() {
                                            &item.url
                                        } else {
                                            &item.title
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(format!("★ {title}"))
                                                        .strong()
                                                        .color(palette.fg),
                                                )
                                                .truncate()
                                                .frame(false),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text(&item.url)
                                            .clicked()
                                        {
                                            actions.push(LibraryAction::Navigate {
                                                tab_id,
                                                url: item.url.clone(),
                                            });
                                        }
                                        if !item.folder.is_empty() {
                                            small_badge(
                                                ui,
                                                &item.folder,
                                                palette.accent,
                                                palette.accent_soft,
                                                palette,
                                            );
                                        }
                                        if !item.tags.is_empty() {
                                            small_badge(
                                                ui,
                                                &item.tags,
                                                palette.success,
                                                palette.success_soft,
                                                palette,
                                            );
                                        }
                                    });
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&item.url)
                                                .monospace()
                                                .size(10.5)
                                                .color(palette.muted),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                    });
                ui.add_space(4.0);
            }
        });
}

/// Apply all queued [`LibraryAction`]s against [`BrowserCore`].
pub(crate) fn apply_library_actions(
    core: &mut BrowserCore,
    script: &dyn wooble_types::ScriptEngine,
    state: &mut LibraryPageState,
    actions: Vec<LibraryAction>,
) {
    for action in actions {
        match action {
            LibraryAction::Navigate { tab_id, url } => core.navigate_tab(tab_id, &url, script),
            LibraryAction::OpenNewTab { url } => {
                core.open_tab(&url, script);
            }
            LibraryAction::DeleteHistory(url) => core.delete_history_entry(&url),
            LibraryAction::ClearHistory => core.clear_all_history(),
            LibraryAction::ClearSiteData => core.clear_site_data(),
            LibraryAction::ShowPassword(login) => core.show_password(&login),
            LibraryAction::DeletePassword(login) => core.delete_login(&login),
            LibraryAction::AskAboutPasswords(origin) => core.never_save_logins(&origin, false),
            LibraryAction::DeleteBookmark(url) => core.delete_bookmark_entry(&url),
            LibraryAction::EditBookmark { url, details } => {
                core.edit_bookmark_entry(&url, details);
            }
            LibraryAction::ImportChromium { label, path } => {
                core.import_chromium_profile(label, path, true, true);
            }
            LibraryAction::ImportChromiumFolder => {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_title(tr("Папка профиля Chrome, Edge или Brave (с файлами Bookmarks и History)", "Chrome, Edge or Brave profile folder (with the Bookmarks and History files)"))
                    .pick_folder()
                {
                    let label = dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Chromium")
                        .to_string();
                    core.import_chromium_profile(label, dir, true, true);
                }
            }
            LibraryAction::ImportBookmarksFile => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(tr("Файлы закладок", "Bookmark files"), &["html", "htm", "json"])
                    .pick_file()
                {
                    core.transfer_bookmarks(path, true);
                }
            }
            LibraryAction::ExportBookmarks(extension) => {
                if let Some(mut path) = rfd::FileDialog::new()
                    .add_filter(tr("Файл закладок", "Bookmark file"), &[extension])
                    .set_file_name(format!("bookmarks.{extension}"))
                    .save_file()
                {
                    if path.extension().is_none() {
                        path.set_extension(extension);
                    }
                    core.transfer_bookmarks(path, false);
                }
            }
            LibraryAction::DownloadFilterLists => core.start_filter_update(),
            LibraryAction::RegisterDefaultBrowser => {
                core.register_as_default_browser();
                state.mark_windows_registered();
            }
        }
    }
}

fn folder_chip(ui: &mut Ui, label: &str, selected: bool, palette: &UiPalette) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .small()
                .strong()
                .color(if selected {
                    palette.accent_fg
                } else {
                    palette.fg
                }),
        )
        .fill(if selected {
            palette.accent
        } else {
            palette.bg_deep
        })
        .stroke(Stroke::new(
            1.0,
            if selected {
                palette.accent
            } else {
                palette.border
            },
        ))
        .corner_radius(palette.small_radius()),
    )
}

fn small_badge(
    ui: &mut Ui,
    text: &str,
    fg: egui::Color32,
    bg: egui::Color32,
    palette: &UiPalette,
) {
    Frame::NONE
        .fill(bg)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(10.0).strong().color(fg));
        });
}

pub(crate) fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub(crate) fn format_visit_time(timestamp: i64, now: i64) -> String {
    if timestamp <= 0 {
        return tr("Раньше", "Earlier").to_string();
    }
    let delta = now.saturating_sub(timestamp);
    if delta < 60 {
        return tr("Только что", "Just now").to_string();
    }
    if delta < 3600 {
        return tr!("{} мин назад", "{} min ago", delta / 60);
    }
    if delta < 86_400 {
        return tr!("{} ч назад", "{} h ago", delta / 3600);
    }
    let (year, month, day) = civil_from_days(timestamp.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01 -> (year, month, day)).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_relative_and_calendar_timestamps() {
        let now = 1_767_225_600; // 2026-01-01 00:00:00 UTC
        assert_eq!(format_visit_time(now - 10, now), tr("Только что", "Just now"));
        assert_eq!(format_visit_time(now - 300, now), tr("5 мин назад", "5 min ago"));
        assert_eq!(format_visit_time(now - 7200, now), tr("2 ч назад", "2 h ago"));
        assert_eq!(format_visit_time(1_767_225_600 - 86_400, now), "2025-12-31");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }
}
