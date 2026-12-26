//! The visual page of the settings drawer (`Ctrl+E`). Every change shows at once and is written into the
//! `.wbl` file, where it touches only its own field.

use std::path::Path;
use std::time::{Duration, SystemTime};

use egui::{Align, Color32, CornerRadius, DragValue, Rect, RichText, Sense, Slider, SliderClamping, Stroke, Ui, Vec2};
use egui::color_picker::{Alpha, color_edit_button_srgba};
use wooble_core::BrowserCore;
use wooble_lang::edit::{self, Limits};
use wooble_types::{Color, LangDiagnostic, MemoryPolicy, ScriptEngine, StatusBarConfig, TabLayout, ThemeConfig, TopbarStyle, WorkspaceConfig, tr};

use crate::icons::{self, Icon};
use crate::presets::{PRESETS, preset_index, preset_themes};
use crate::shortcuts::{Shortcuts, bad_chord_message, bad_chords};
use crate::tabs::workspace_accent;
use crate::theme::{UiPalette, is_dark_color, mix, semibold, text_line, to_color32};

const UNDO_STEPS: usize = 50;

const ACCENTS: [Color; 8] = [
    Color::rgb(0x2f, 0x5b, 0xd8),
    Color::rgb(0x6c, 0x8c, 0xff),
    Color::rgb(0x7c, 0x4d, 0xd6),
    Color::rgb(0xc2, 0x3b, 0x7a),
    Color::rgb(0xc9, 0x3c, 0x2e),
    Color::rgb(0xd9, 0x82, 0x1b),
    Color::rgb(0x2b, 0x8a, 0x57),
    Color::rgb(0x0f, 0x7c, 0x86),
];

#[derive(Default)]
pub struct SettingsState {
    /// Show the `.wbl` text instead of the controls.
    pub(crate) code: bool,
    /// What was in use before changes that are not written yet: a drag writes once, at its end.
    theme_before: Option<ThemeConfig>,
    limits: Option<Limits>,
    status_bar: Option<StatusBarConfig>,
    workspaces: Option<Vec<WorkspaceConfig>>,
    pub(crate) shortcuts: Shortcuts,
    pub(crate) packs: crate::packs::Packs,
    pub(crate) editor: crate::code_editor::CodeEditor,
    /// Texts to go back to, and the one the last change made. After any other edit they are stale.
    undo: Vec<String>,
    written: String,
}

/// Compile `source` and put it into use. Errors go to `diagnostics` and leave everything as it was.
pub(crate) fn apply(
    core: &mut BrowserCore,
    script: &mut dyn ScriptEngine,
    config_path: &Path,
    source: &str,
    diagnostics: &mut Vec<LangDiagnostic>,
) -> bool {
    let known = bad_chords(script);
    if let Err(errors) = script.reload(source) {
        *diagnostics = errors;
        return false;
    }
    for chord in bad_chords(script).iter().filter(|chord| !known.contains(chord)) {
        core.push_toast(bad_chord_message(chord));
    }
    diagnostics.clear();
    core.sync_request_filter(script);
    core.sync_script_context(script, Some(config_path));
    core.sync_workspaces(script.workspaces());
    core.enforce_memory_policy(script);
    true
}

/// Replace the file in one step: a crash or a power loss leaves the old text or the new one, never a damaged file.
pub(crate) fn write_file(path: &Path, source: &str) -> std::io::Result<()> {
    // A link keeps pointing to its file.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let temp = path.with_extension("wbl.tmp");
    let replaced = std::fs::File::create(&temp)
        .and_then(|mut file| std::io::Write::write_all(&mut file, source.as_bytes()).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&temp, &path));
    // Another program may keep the file open, or the folder may be read-only.
    replaced.or_else(|_| {
        let _ = std::fs::remove_file(&temp);
        std::fs::write(&path, source)
    })
}

/// Write the applied text. The new modification time keeps the hot reload from loading it again.
pub(crate) fn save(core: &mut BrowserCore, config_path: &Path, source: &str, last_file_mtime: &mut Option<SystemTime>) -> bool {
    if let Err(error) = write_file(config_path, source) {
        core.push_toast(tr!("Применено, но файл не сохранён: {error}", "Applied, but the file was not saved: {error}"));
        return false;
    }
    *last_file_mtime = std::fs::metadata(config_path).and_then(|m| m.modified()).ok();
    true
}

/// The `.wbl` file as the settings see it.
pub(crate) struct Config<'a> {
    pub path: &'a Path,
    pub text: &'a mut String,
    pub diagnostics: &'a mut Vec<LangDiagnostic>,
    pub mtime: &'a mut Option<SystemTime>,
}

impl SettingsState {
    pub(crate) fn commit(
        &mut self,
        core: &mut BrowserCore,
        script: &mut dyn ScriptEngine,
        config: &mut Config,
        edited: Result<String, Vec<LangDiagnostic>>,
    ) -> bool {
        let source = match edited {
            Ok(source) => source,
            Err(errors) => {
                *config.diagnostics = errors;
                return false;
            }
        };
        if !apply(core, script, config.path, &source, config.diagnostics) {
            return false;
        }
        if self.written != *config.text {
            self.undo.clear();
        }
        if self.undo.len() == UNDO_STEPS {
            self.undo.remove(0);
        }
        self.undo.push(std::mem::replace(config.text, source));
        self.written.clone_from(config.text);
        save(core, config.path, config.text, config.mtime);
        true
    }

    /// Put the theme of `preset` into the file and leave the rest of it.
    pub(crate) fn choose_theme(&mut self, core: &mut BrowserCore, script: &mut dyn ScriptEngine, config: &mut Config, preset: &str) {
        let theme = PRESETS.iter().position(|other| other.source == preset).map(|index| &preset_themes()[index]);
        let edited = match (script.theme_mode(), theme) {
            (Some(dark), Some(theme)) => edit::with_theme_change(config.text, script.theme(), theme, Some(dark)),
            _ => edit::with_theme(config.text, preset),
        };
        self.commit(core, script, config, edited);
    }

    /// Write the changes made with the controls, once the pointer is up and no number is being typed.
    pub(crate) fn save_changes(&mut self, ctx: &egui::Context, core: &mut BrowserCore, script: &mut dyn ScriptEngine, config: &mut Config) {
        if self.theme_before.is_none() && self.limits.is_none() && self.status_bar.is_none() && self.workspaces.is_none() {
            return;
        }
        if ctx.input(|input| input.pointer.any_down()) || ctx.text_edit_focused() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        // The parts of the window drawn before the drawer still show the old values.
        ctx.request_repaint();
        let before = self.theme_before.take();
        let theme = script.theme().clone();
        let limits = self.limits.take();
        let status_bar = self.status_bar.take();
        let workspaces = self.workspaces.take().map(with_unique_names);
        let mut edited = Ok(config.text.clone());
        if let Some(before) = &before {
            edited = edited.and_then(|source| edit::with_theme_change(&source, before, &theme, script.theme_mode()));
        }
        if let Some(limits) = limits {
            edited = edited.and_then(|source| edit::with_limits(&source, limits_of(script.memory_policy()), limits));
        }
        if let Some(bar) = status_bar {
            edited = edited.and_then(|source| edit::with_status_bar(&source, bar));
        }
        if let Some(workspaces) = &workspaces {
            edited = edited.and_then(|source| edit::with_workspaces(&source, script.workspaces(), workspaces));
        }
        if !self.commit(core, script, config, edited) {
            if let Some(before) = before {
                script.preview_theme(before);
            }
            return;
        }
        let same_theme = before.is_none() || ThemeConfig { name: theme.name.clone(), ..script.theme().clone() } == theme;
        if !same_theme
            || limits.is_some_and(|limits| limits != limits_of(script.memory_policy()))
            || status_bar.is_some_and(|bar| bar != script.status_bar())
            || workspaces.is_some_and(|workspaces| workspaces != script.workspaces())
        {
            core.push_toast(set_by_import());
        }
    }

    fn can_undo(&self, text: &str) -> bool {
        !self.undo.is_empty() && self.written == text
    }

    fn undo(&mut self, core: &mut BrowserCore, script: &mut dyn ScriptEngine, config: &mut Config) {
        let Some(source) = self.undo.pop() else { return };
        if apply(core, script, config.path, &source, config.diagnostics) {
            self.written.clone_from(&source);
            *config.text = source;
            save(core, config.path, config.text, config.mtime);
        }
    }

    /// The controls, for the space above and including the undo button.
    pub(crate) fn show(&mut self, ui: &mut Ui, core: &mut BrowserCore, script: &mut dyn ScriptEngine, palette: &UiPalette, config: &mut Config) {
        let mut preset = None;
        let mut follow = script.has_system_themes();
        let followed = follow;
        let broken = !config.diagnostics.is_empty();
        if broken {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("В коде настроек есть ошибка, поэтому менять их здесь нельзя.", "The settings code has an error, so nothing can be changed here.")).color(palette.fg));
                if ui.button(tr("Показать ошибку", "Show the error")).clicked() {
                    self.code = true;
                }
            });
            ui.add_space(8.0);
        }
        egui::ScrollArea::vertical()
            .id_salt("wooble_settings_scroll")
            .max_height((ui.available_height() - 40.0).max(80.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_enabled_ui(!broken, |ui| {
                    // The scroll bar floats over the right edge.
                    ui.set_width(ui.available_width() - 10.0);
                    // Check boxes and slider rails would melt into the drawer in light themes.
                    ui.visuals_mut().widgets.inactive.bg_fill = mix(palette.bg_deep, palette.fg, 0.18);
                    ui.add_space(3.0);
                    preset = theme_cards(ui, palette, preset_index(script.theme()));
                    ui.checkbox(&mut follow, tr("Менять цвета вслед за Windows", "Change the colors with Windows"))
                        .on_hover_text(tr("Отдельные цвета для светлой и тёмной темы Windows", "Separate colors for the light and the dark theme of Windows"));
                    if follow {
                        let note = match script.theme_mode() {
                            Some(true) => tr("Сейчас вы настраиваете цвета для тёмной темы Windows.", "You are changing the colors for a dark Windows."),
                            Some(false) => tr("Сейчас вы настраиваете цвета для светлой темы Windows.", "You are changing the colors for a light Windows."),
                            None => tr("Сейчас вы настраиваете основные цвета.", "You are changing the main colors."),
                        };
                        ui.label(RichText::new(note).small().color(palette.muted));
                    }
                    self.controls(ui, core, script, palette);
                    heading(ui, tr("Наборы", "Packs"), palette);
                    self.packs.rows(ui, config.text, palette);
                });
            });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let undo = ui.add_enabled(self.can_undo(config.text), egui::Button::new(tr("Отменить изменение", "Undo the change")));
            if undo.clicked() {
                self.undo(core, script, config);
                ui.ctx().request_repaint();
            }
            ui.label(RichText::new(tr("Сохраняется сразу", "Saved at once")).small().color(palette.muted))
                .on_hover_text(config.path.display().to_string());
        });
        if let Some(preset) = preset {
            self.choose_theme(core, script, config, preset);
        }
        self.change_packs(core, script, config);
        if let Some(change) = self.shortcuts.edit.take() {
            match change.apply(config.text) {
                Ok(None) => core.push_toast(set_by_import()),
                Ok(Some(source)) => {
                    self.commit(core, script, config, Ok(source));
                }
                Err(errors) => *config.diagnostics = errors,
            }
        }
        if follow != followed {
            let edited = if follow {
                let dark = !palette.is_dark;
                let theme = preset_themes().iter().find(|theme| is_dark_color(to_color32(theme.bg)) == dark);
                edit::with_system_theme(config.text, dark, theme.unwrap_or(script.theme()))
            } else {
                edit::without_system_themes(config.text)
            };
            if self.commit(core, script, config, edited) && script.has_system_themes() != follow {
                core.push_toast(set_by_import());
            }
        }
    }

    fn controls(&mut self, ui: &mut Ui, core: &BrowserCore, script: &mut dyn ScriptEngine, palette: &UiPalette) {
        let mut theme = script.theme().clone();

        heading(ui, tr("Главный цвет", "Main color"), palette);
        ui.horizontal_wrapped(|ui| {
            for color in ACCENTS {
                if swatch(ui, color, theme.accent == color, palette).clicked() {
                    theme.accent = color;
                }
            }
            color_button(ui, &mut theme.accent).on_hover_text(tr("Любой другой цвет", "Any other color"));
        });
        if core.workspaces.iter().any(|ws| ws.id == core.active_workspace && ws.color.is_some()) {
            let note = tr("У открытого пространства свой цвет, он выбирается ниже.", "The open workspace has its own color, set below.");
            ui.label(RichText::new(note).small().color(palette.muted));
        } else if theme.tabs == TabLayout::Folders {
            let note = tr("Цвет первого пространства. У остальных свои.", "The color of the first workspace. The others have their own.");
            ui.label(RichText::new(note).small().color(palette.muted));
        }
        egui::CollapsingHeader::new(tr("Остальные цвета", "Other colors")).id_salt("wooble_colors").show(ui, |ui| {
            egui::Grid::new("wooble_color_grid").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                for (label, color) in [
                    (tr("Фон", "Background"), &mut theme.bg),
                    (tr("Поля и карточки", "Fields and cards"), &mut theme.surface),
                    (tr("Текст", "Text"), &mut theme.fg),
                    (tr("Второстепенный текст", "Secondary text"), &mut theme.muted),
                    (tr("Линии", "Lines"), &mut theme.border),
                ] {
                    ui.label(label);
                    color_button(ui, color);
                    ui.end_row();
                }
            });
        });

        heading(ui, tr("Пространства", "Workspaces"), palette);
        self.workspace_rows(ui, core, script, palette);

        heading(ui, tr("Вкладки", "Tabs"), palette);
        ui.horizontal_wrapped(|ui| {
            let side = matches!(theme.tabs, TabLayout::Vertical { .. });
            if ui.selectable_label(side, tr("Сбоку", "On the side")).clicked() && !side {
                theme.tabs = TabLayout::Vertical { width: 224.0, autohide: false };
            }
            ui.selectable_value(&mut theme.tabs, TabLayout::Horizontal, tr("Сверху", "On top"));
            ui.selectable_value(&mut theme.tabs, TabLayout::Folders, tr("Папками", "As folders"));
        });
        if let TabLayout::Vertical { autohide, .. } = &mut theme.tabs {
            ui.checkbox(autohide, tr("Сворачивать панель, когда курсор не над ней", "Fold the sidebar while the pointer is elsewhere"));
        }

        heading(ui, tr("Адресная строка", "Address bar"), palette);
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut theme.topbar, TopbarStyle::Normal, tr("Обычная", "Normal"));
            ui.selectable_value(&mut theme.topbar, TopbarStyle::Compact, tr("Компактная", "Compact"));
            ui.selectable_value(&mut theme.topbar, TopbarStyle::Hidden, tr("Скрытая", "Hidden"))
                .on_hover_text(tr("Появляется по Ctrl+L", "Ctrl+L brings it up"));
        });
        let shown = script.status_bar();
        let mut bar = shown;
        ui.checkbox(&mut bar.memory, tr("Показывать память", "Show memory"));
        ui.checkbox(&mut bar.downloads, tr("Показывать загрузки", "Show downloads"));
        ui.checkbox(&mut bar.shield, tr("Показывать счётчик блокировки", "Show the blocking counter"));

        heading(ui, tr("Размеры", "Sizes"), palette);
        egui::Grid::new("wooble_size_grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            for (label, value, range) in [
                (tr("Текст", "Text"), &mut theme.font_size, 11.0..=20.0),
                (tr("Скругление", "Rounding"), &mut theme.radius, 0.0..=20.0),
            ] {
                ui.label(label);
                // A value from the file that is outside the range stays until the user moves the slider.
                ui.add(Slider::new(value, range).step_by(1.0).custom_formatter(|value, _| (value as f32).to_string()).clamping(SliderClamping::Edits));
                ui.end_row();
            }
        });

        heading(ui, tr("Клавиши", "Shortcuts"), palette);
        for chord in bad_chords(script) {
            ui.label(RichText::new(bad_chord_message(&chord)).color(palette.danger));
        }
        egui::CollapsingHeader::new(tr("Все сочетания", "All shortcuts")).id_salt("wooble_shortcuts").show(ui, |ui| {
            self.shortcuts.rows(ui, script, palette);
        });

        heading(ui, tr("Память", "Memory"), palette);
        let current = limits_of(script.memory_policy());
        let mut limits = self.limits.unwrap_or(current);
        egui::Grid::new("wooble_limits_grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| limit_fields(ui, &mut limits));

        self.limits = (limits != current).then_some(limits);
        if bar != shown {
            self.status_bar = Some(bar);
        }
        if theme != *script.theme() {
            self.theme_before.get_or_insert_with(|| script.theme().clone());
            script.preview_theme(theme);
        }
    }
}

impl SettingsState {
    fn workspace_rows(&mut self, ui: &mut Ui, core: &BrowserCore, script: &dyn ScriptEngine, palette: &UiPalette) {
        let public: Vec<_> = core.workspaces.iter().filter(|ws| !ws.private).collect();
        let current: Vec<_> = public.iter().map(|ws| WorkspaceConfig { name: ws.name.clone(), color: ws.color }).collect();
        let mut list = self.workspaces.clone().unwrap_or_else(|| current.clone());
        let mut removed = None;
        let several = list.len() > 1;
        for (index, workspace) in list.iter_mut().enumerate() {
            ui.push_id(("workspace_row", index), |ui| {
                ui.horizontal(|ui| {
                    let shown = public.get(index).map_or(script.theme().accent, |ws| workspace_accent(core, script.theme(), ws.id));
                    let mut color = workspace.color.unwrap_or(shown);
                    if color_button(ui, &mut color).on_hover_text(tr("Цвет пространства", "Workspace color")).changed() {
                        workspace.color = Some(color);
                    }
                    let name = ui.add(egui::TextEdit::singleline(&mut workspace.name).char_limit(40).desired_width(180.0));
                    name.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::TextInput, true, tr("Название пространства", "Workspace name")));
                    let hint = tr("Удалить. Вкладки перейдут в первое пространство", "Delete. The tabs go to the first workspace");
                    if several && icons::button(ui, Icon::Close, 26.0, true, false, palette, hint).clicked() {
                        removed = Some(index);
                    }
                });
            });
        }
        if let Some(index) = removed {
            list.remove(index);
        }
        if ui.button(tr("Добавить пространство", "Add a workspace")).clicked() {
            list.push(WorkspaceConfig { name: tr("Новое", "New").into(), color: Some(ACCENTS[list.len() % ACCENTS.len()]) });
        }
        self.workspaces = (list != current).then_some(list);
    }
}

fn set_by_import() -> &'static str {
    tr("Эту настройку задаёт файл, подключённый через import", "A file added with import sets this option")
}

/// Workspaces are told apart by name, so an empty or repeated one gets another.
fn with_unique_names(mut list: Vec<WorkspaceConfig>) -> Vec<WorkspaceConfig> {
    for index in 0..list.len() {
        let typed = list[index].name.trim();
        let base = if typed.is_empty() { tr("Пространство", "Workspace") } else { typed }.to_owned();
        let taken = |name: &str| list[..index].iter().any(|other| other.name.to_lowercase() == name.to_lowercase());
        let mut name = base.clone();
        for number in 2.. {
            if !taken(&name) {
                break;
            }
            name = format!("{base} {number}");
        }
        list[index].name = name;
    }
    list
}

pub(crate) fn limits_of(policy: &MemoryPolicy) -> Limits {
    let mins = if policy.hibernate_after_secs == 0 {
        0
    } else {
        (policy.hibernate_after_secs / 60).max(1)
    };
    (policy.ram_budget_mib, policy.max_active_tabs, mins)
}

/// Editors of the memory limits: a row in a horizontal layout, a table in a grid.
pub(crate) fn limit_fields(ui: &mut Ui, limits: &mut Limits) {
    let mut limited = limits.0.is_some();
    let toggle = ui
        .checkbox(&mut limited, tr("ограничить память", "limit memory"))
        .on_hover_text(tr("При превышении старые вкладки засыпают. Лимит памяти JavaScript меняется после перезапуска.", "Old tabs go to sleep above it. The JavaScript memory limit changes after a restart."));
    if toggle.changed() {
        limits.0 = limited.then_some(512);
    }
    // Existing values are not clamped: that would change the file without the user.
    match &mut limits.0 {
        Some(megabytes) => {
            ui.add(DragValue::new(megabytes).clamp_existing_to_range(false).range(256..=16384).speed(16).suffix(tr(" МБ", " MB")));
        }
        None => {
            ui.label(tr("без лимита", "no limit"));
        }
    }
    ui.end_row();
    ui.label(tr("вкладок в памяти", "tabs in memory"));
    ui.add(DragValue::new(&mut limits.1).clamp_existing_to_range(false).range(1..=50));
    ui.end_row();
    ui.label(tr("усыплять через", "sleep after"));
    ui.add(DragValue::new(&mut limits.2).clamp_existing_to_range(false).range(0..=240).suffix(tr(" мин", " min")))
        .on_hover_text(tr("0 — не усыплять по времени", "0 disables idle sleep"));
    ui.end_row();
}

fn heading(ui: &mut Ui, text: &str, palette: &UiPalette) {
    ui.add_space(14.0);
    ui.label(RichText::new(text).font(semibold(ui.ctx(), palette.font_size)).color(palette.fg));
    ui.add_space(2.0);
}

fn color_button(ui: &mut Ui, color: &mut Color) -> egui::Response {
    let mut picked = to_color32(*color);
    let response = color_edit_button_srgba(ui, &mut picked, Alpha::Opaque);
    if response.changed() {
        *color = Color::rgb(picked.r(), picked.g(), picked.b());
    }
    response
}

fn swatch(ui: &mut Ui, color: Color, selected: bool, palette: &UiPalette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    ui.painter().circle_filled(rect.center(), 10.0, to_color32(color));
    if selected || response.hovered() || response.has_focus() {
        ui.painter().circle_stroke(rect.center(), 12.0, Stroke::new(1.5, if selected { palette.fg } else { palette.muted }));
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, color.to_hex()));
    response
}

/// The built-in themes as small pictures of the window. Returns the source of a clicked one.
pub(crate) fn theme_cards(ui: &mut Ui, palette: &UiPalette, current: Option<usize>) -> Option<&'static str> {
    const GAP: f32 = 8.0;
    let mut chosen = None;
    let columns = ((ui.available_width() + GAP) / 170.0).floor().max(1.0);
    let width = ((ui.available_width() + GAP) / columns).floor() - GAP;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(GAP);
        for (index, (preset, theme)) in PRESETS.iter().zip(preset_themes()).enumerate() {
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 104.0), Sense::click());
            let selected = current == Some(index);
            let picture = rect.with_max_y(rect.bottom() - 26.0);
            paint_theme(ui, picture, theme);
            let stroke = if selected {
                Stroke::new(2.0, palette.accent)
            } else if response.hovered() || response.has_focus() {
                Stroke::new(1.0, palette.muted)
            } else {
                Stroke::new(1.0, palette.border)
            };
            ui.painter().rect_stroke(picture, palette.small_radius(), stroke, egui::StrokeKind::Outside);
            let name = Rect::from_min_max(egui::pos2(rect.left() + 2.0, picture.bottom() + 4.0), rect.right_bottom());
            let color = if selected { palette.fg } else { palette.muted };
            text_line(ui.painter(), name, Align::Min, preset.name, egui::FontId::proportional(palette.font_size - 1.0), color);
            response.widget_info(|| egui::WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, preset.name));
            if response.on_hover_text(tr(preset.subtitle_ru, preset.subtitle)).clicked() {
                chosen = Some(preset.source);
            }
        }
    });
    chosen
}

fn paint_theme(ui: &Ui, rect: Rect, theme: &ThemeConfig) {
    let colors = UiPalette::from_theme(theme);
    let painter = ui.painter();
    let line = |x: f32, y: f32, width: f32, height: f32, color: Color32| {
        painter.rect_filled(Rect::from_min_size(rect.min + Vec2::new(x, y), Vec2::new(width, height)), CornerRadius::same(2), color);
    };
    painter.rect_filled(rect, CornerRadius::same(5), colors.bg);
    let left = if let TabLayout::Vertical { .. } = theme.tabs {
        let side = rect.with_max_x(rect.left() + rect.width() * 0.3);
        painter.rect_filled(side, CornerRadius { nw: 5, sw: 5, ne: 0, se: 0 }, colors.bg_deep);
        line(6.0, 10.0, side.width() - 12.0, 9.0, colors.surface_active);
        for row in 0..3 {
            line(9.0, 26.0 + row as f32 * 11.0, side.width() - 20.0, 4.0, mix(colors.bg_deep, colors.muted, 0.6));
        }
        side.width()
    } else {
        let folders = theme.tabs == TabLayout::Folders;
        let top = rect.with_max_y(rect.top() + 18.0);
        painter.rect_filled(top, CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, if folders { colors.accent } else { colors.bg_deep });
        let tab = rect.width() * 0.26;
        line(8.0, 6.0, tab, 12.0, if folders { colors.bg } else { colors.surface_active });
        line(14.0 + tab, 7.0, tab, 9.0, if folders { colors.folder_frame().surface } else { colors.surface });
        0.0
    };
    let top = if left > 0.0 { 10.0 } else { 26.0 };
    let width = rect.width() - left - 20.0;
    line(left + 10.0, top, width, 9.0, colors.surface);
    line(left + 10.0, top + 17.0, width * 0.7, 4.0, colors.fg);
    line(left + 10.0, top + 26.0, width * 0.5, 4.0, colors.muted);
    line(left + 10.0, top + 37.0, width * 0.32, 9.0, colors.accent);
}

/// The two pages of the drawer. Returns true when the close button is clicked.
pub(crate) fn drawer_header(ui: &mut Ui, code: &mut bool, palette: &UiPalette) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Настройки", "Settings")).font(semibold(ui.ctx(), palette.font_size + 4.0)).color(palette.fg));
        ui.add_space(8.0);
        ui.selectable_value(code, false, tr("Внешний вид и память", "Look and memory"));
        ui.selectable_value(code, true, tr("Код", "Code")).on_hover_text(tr("Весь файл .wbl: правила, клавиши, сайты", "The whole .wbl file: rules, shortcuts, sites"));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            close = icons::button(ui, Icon::Close, 26.0, true, false, palette, tr("Закрыть (Ctrl+E)", "Close (Ctrl+E)")).clicked();
        });
    });
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settings_file_is_replaced_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wooble.wbl");
        for text in ["one", "a longer text", "2"] {
            write_file(&path, text).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        // A file that cannot be replaced is reported.
        assert!(write_file(dir.path(), "x").is_err());
    }

    struct Fixture {
        core: BrowserCore,
        script: wooble_lang::WoobleRuntime,
        state: SettingsState,
        path: std::path::PathBuf,
        text: String,
        diagnostics: Vec<LangDiagnostic>,
        mtime: Option<SystemTime>,
        ctx: egui::Context,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new(source: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("wooble.wbl");
            std::fs::write(&path, source).unwrap();
            Self {
                core: BrowserCore::new(Box::new(wooble_engine::StubEngine::new())),
                script: wooble_lang::WoobleRuntime::compile(source).unwrap(),
                state: SettingsState::default(),
                path,
                text: source.to_owned(),
                diagnostics: Vec::new(),
                mtime: None,
                ctx: egui::Context::default(),
                _dir: dir,
            }
        }

        /// One frame of the drawer page; `act` changes something in between.
        fn frame(&mut self, events: Vec<egui::Event>, act: impl FnOnce(&mut SettingsState, &mut BrowserCore, &mut dyn ScriptEngine, &mut Config)) {
            let ctx = self.ctx.clone();
            let input = egui::RawInput { events, ..Default::default() };
            let mut act = Some(act);
            let mut output = ctx.run_ui(input, |ui| {
                let mut config = Config { path: &self.path, text: &mut self.text, diagnostics: &mut self.diagnostics, mtime: &mut self.mtime };
                let palette = UiPalette::from_theme(self.script.theme());
                self.state.show(ui, &mut self.core, &mut self.script, &palette, &mut config);
                if let Some(act) = act.take() {
                    act(&mut self.state, &mut self.core, &mut self.script, &mut config);
                }
                let ctx = ui.ctx().clone();
                self.state.save_changes(&ctx, &mut self.core, &mut self.script, &mut config);
            });
            output.textures_delta.clear();
        }

        fn file(&self) -> String {
            std::fs::read_to_string(&self.path).unwrap()
        }
    }

    fn accent(color: Color) -> impl FnOnce(&mut SettingsState, &mut BrowserCore, &mut dyn ScriptEngine, &mut Config) {
        move |state, _, script, _| {
            state.theme_before.get_or_insert_with(|| script.theme().clone());
            script.preview_theme(ThemeConfig { accent: color, ..script.theme().clone() });
        }
    }

    fn button(pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos: egui::pos2(1.0, 1.0), button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
    }

    #[test]
    fn opening_the_settings_changes_nothing() {
        // Values outside the ranges of the controls, and no limit.
        let source = "theme \"t\" { radius: 31.5, font_size: 9 }\nmemory { max_active_tabs: 0, ram_budget: false, hibernate_after: 20s }\n";
        let mut app = Fixture::new(source);
        for _ in 0..3 {
            app.frame(Vec::new(), |_, _, _, _| {});
        }
        assert_eq!((app.file().as_str(), app.text.as_str()), (source, source));
        assert!(app.state.undo.is_empty() && app.state.limits.is_none() && app.state.theme_before.is_none());
    }

    #[test]
    fn a_drag_shows_at_once_is_written_at_its_end_and_can_be_undone() {
        let source = wooble_lang::DEFAULT_SCRIPT;
        let mut app = Fixture::new(source);
        app.frame(vec![egui::Event::PointerMoved(egui::pos2(1.0, 1.0)), button(true)], accent(ACCENTS[3]));
        app.frame(Vec::new(), accent(ACCENTS[4]));
        assert_eq!(app.script.theme().accent, ACCENTS[4]);
        assert_eq!(app.file(), source);
        app.frame(vec![button(false)], |_, _, _, _| {});
        assert_eq!(app.file(), source.replace("#2f5bd8", &ACCENTS[4].to_hex()));
        assert_eq!(app.state.undo.len(), 1);

        assert!(app.state.can_undo(&app.text));
        app.frame(Vec::new(), |state, core, script, config| state.undo(core, script, config));
        assert_eq!((app.file().as_str(), app.script.theme().accent), (source, ACCENTS[0]));
    }

    #[test]
    fn undo_never_drops_an_edit_made_in_the_code() {
        let mut app = Fixture::new(wooble_lang::DEFAULT_SCRIPT);
        app.frame(Vec::new(), accent(ACCENTS[3]));
        app.text.push_str("bind \"Ctrl+J\" => tabs.new()\n");
        assert!(!app.state.can_undo(&app.text));
        app.frame(Vec::new(), accent(ACCENTS[4]));
        assert!(app.file().contains("Ctrl+J"));
        app.frame(Vec::new(), |state, core, script, config| state.undo(core, script, config));
        assert!(app.file().contains("Ctrl+J") && !app.state.can_undo(&app.text));
    }

    #[test]
    fn broken_code_is_kept_and_the_preview_is_taken_back() {
        let mut app = Fixture::new(wooble_lang::DEFAULT_SCRIPT);
        app.text.push_str("theme {{{");
        let text = app.text.clone();
        app.frame(Vec::new(), accent(ACCENTS[3]));
        assert_eq!((app.text, app.script.theme().accent), (text, ACCENTS[0]));
        assert!(!app.diagnostics.is_empty());
        assert_eq!(std::fs::read_to_string(&app.path).unwrap(), wooble_lang::DEFAULT_SCRIPT);
    }

    #[test]
    fn a_ready_theme_keeps_the_rules_of_the_file() {
        let mut app = Fixture::new(wooble_lang::DEFAULT_SCRIPT);
        app.frame(Vec::new(), |state, core, script, config| state.choose_theme(core, script, config, PRESETS[2].source));
        assert!(app.file().contains("theme \"nord\"") && app.file().contains("block()"));
        assert_eq!(app.script.theme(), &preset_themes()[2]);
    }

    #[test]
    fn workspaces_are_written_once_the_name_is_ready() {
        let mut app = Fixture::new("memory { }\n");
        let tab = app.core.open_tab_in_workspace(1, "https://a.test/", true, &app.script);
        app.frame(Vec::new(), |state, _, _, _| {
            let named = |name: &str| WorkspaceConfig { name: name.into(), color: None };
            let red = WorkspaceConfig { name: "Работа".into(), color: Some(ACCENTS[4]) };
            state.workspaces = Some(vec![named("Main"), red, named(" main "), named("")]);
        });
        let names: Vec<_> = app.core.workspaces.iter().map(|ws| ws.name.as_str()).collect();
        assert_eq!(names, ["Main", "Работа", "main 2", tr("Пространство", "Workspace")]);
        assert!(app.file().contains("workspace \"Работа\" { color: #c93c2e }"));
        assert_eq!(app.core.tab(tab).unwrap().workspace_id, app.core.workspaces[1].id);
        app.frame(Vec::new(), |state, core, script, config| state.undo(core, script, config));
        assert_eq!((app.file().as_str(), app.core.workspaces[1].name.as_str()), ("memory { }\n", "Dev"));
    }

    #[test]
    fn a_theme_chosen_in_the_dark_leaves_the_day_colors() {
        let mut app = Fixture::new(wooble_lang::DEFAULT_SCRIPT);
        app.script.set_system_dark(true);
        app.frame(Vec::new(), |state, core, script, config| state.choose_theme(core, script, config, PRESETS[2].source));
        assert_eq!(preset_index(app.script.theme()), Some(2));
        app.script.set_system_dark(false);
        let (day, chosen) = (app.script.theme(), &preset_themes()[2]);
        assert_eq!((day.bg, &day.tabs), (Color::rgb(255, 255, 255), &chosen.tabs));
    }
}
