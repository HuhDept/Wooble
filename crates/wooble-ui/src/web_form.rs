use std::path::PathBuf;

use egui::{Context, Popup, PopupCloseBehavior, Rect, ScrollArea};
use wooble_core::BrowserCore;
use wooble_engine::{PageFilePicker, PageSelect, PageSelectItem, PageSelectOption};
use wooble_types::tr;

pub(crate) fn pick_files(frame: &eframe::Frame, request: &PageFilePicker, host: &str) -> Option<Vec<PathBuf>> {
    let base = if request.directory {
        tr("Выбор папки", "Choose a folder")
    } else {
        tr("Выбор файла", "Choose a file")
    };
    let clean_host = crate::topbar::sanitize_display(host);
    let title = if clean_host.is_empty() {
        format!("{base} — {}", tr("Эта страница", "This page"))
    } else {
        format!("{base} — {clean_host}")
    };
    let mut dialog = rfd::FileDialog::new()
        .set_parent(frame)
        .set_title(title);
    if let Some(path) = request.current_paths.first() {
        if let Some(parent) = path.parent() {
            dialog = dialog.set_directory(parent);
        }
        if !request.directory
            && !request.multiple
            && let Some(name) = path.file_name()
        {
            dialog = dialog.set_file_name(name.to_string_lossy());
        }
    }
    if !request.directory && !request.extensions.is_empty() {
        dialog = dialog.add_filter(tr("Поддерживаемые файлы", "Supported files"), &request.extensions);
    }
    match (request.directory, request.multiple) {
        (false, false) => dialog.pick_file().map(|path| vec![path]),
        (false, true) => dialog.pick_files(),
        (true, false) => dialog.pick_folder().map(|path| vec![path]),
        (true, true) => dialog.pick_folders(),
    }
}

#[cfg(test)]
pub(crate) fn verify_forms_on_servo(
    core: &mut BrowserCore,
    script: &dyn wooble_types::ScriptEngine,
) {
    use std::time::{Duration, Instant};
    use wooble_engine::{EngineInput, EngineModifiers, EngineMouseButton};

    let url = concat!(
        "data:text/html,<style>body{margin:0}select,input{display:block;",
        "width:160px;height:36px;margin:0 0 20px}</style>",
        "<select id='choices'><option value='first'>First</option>",
        "<optgroup label='Group'><option disabled value='disabled'>Disabled</option>",
        "<option value='second'>Second</option></optgroup></select>",
        "<input id='files' type='file' accept='.txt' multiple>",
        "<script>const choices=document.getElementById('choices');",
        "choices.onchange=()=>document.title='select:'+choices.value;",
        "const files=document.getElementById('files');",
        "files.onchange=async()=>{const results=await Promise.all(Array.from(files.files,",
        "async file=>file.name+':'+await file.text()));",
        "document.title=results.sort().join(',');};",
        "document.title='forms-ready';</script>",
    );
    let tab = core.open_url_in_workspace(core.active_workspace, url.into(), true, script);
    let wait = |core: &mut BrowserCore, label: &str, ready: &dyn Fn(&BrowserCore) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            core.tick(script);
            if ready(core) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {label}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(core, "the form to render", &|core| {
        core.tab(tab).unwrap().title == "forms-ready"
            && core.engine.view_info(tab).is_some_and(|view| view.loaded)
            && core.engine.frame_buffer(tab).is_some()
    });
    let click_field = |core: &mut BrowserCore, y, ready: &dyn Fn(&BrowserCore) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut next_click = Instant::now();
        loop {
            core.tick(script);
            if ready(core) {
                return;
            }
            assert!(Instant::now() < deadline, "no Servo form control at y={y}");
            if Instant::now() >= next_click {
                core.send_input(tab, EngineInput::MouseMove { x: 20.0, y });
                for input in [
                    EngineInput::MouseDown {
                        x: 20.0,
                        y,
                        button: EngineMouseButton::Left,
                        modifiers: EngineModifiers::default(),
                    },
                    EngineInput::MouseUp {
                        x: 20.0,
                        y,
                        button: EngineMouseButton::Left,
                        modifiers: EngineModifiers::default(),
                    },
                ] {
                    core.send_input(tab, input);
                }
                next_click = Instant::now() + Duration::from_millis(250);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let open_select = |core: &mut BrowserCore| {
        click_field(core, 16.0, &|core| core.engine.page_select().is_some());
        core.engine.page_select().unwrap()
    };
    let open_files = |core: &mut BrowserCore| {
        click_field(core, 70.0, &|core| core.engine.page_file_picker().is_some());
        core.engine.page_file_picker().unwrap()
    };

    let select = open_select(core);
    assert_eq!(select.tab_id, tab);
    assert_eq!(select.selected, [0]);
    assert!(!select.multiple);
    assert!(
        matches!(&select.items[1], PageSelectItem::Group { label, options }
        if label == "Group" && options[0].disabled && options[1].id == 2)
    );
    let ctx = Context::default();
    let mut popup = SelectPopup::default();
    let mut frame = |core: &mut BrowserCore, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 500.0),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ui| {
                let (_, rect) = ui.allocate_space(egui::vec2(640.0, 400.0));
                ui.interact(
                    rect,
                    crate::page_menu::surface_id(tab),
                    egui::Sense::click(),
                );
                popup.render(&ctx, core);
            },
        );
        output.textures_delta.clear();
        output
    };
    frame(core, vec![]);
    let output = frame(core, vec![]);
    let second = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == "Second" => {
                Some(text.pos + text.galley.rect.center().to_vec2())
            }
            _ => None,
        })
        .expect("the select popup should render the grouped option");
    for pressed in [true, false] {
        frame(
            core,
            vec![
                egui::Event::PointerMoved(second),
                egui::Event::PointerButton {
                    pos: second,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert!(core.engine.page_select().is_none());
    wait(core, "the select change event", &|core| {
        core.tab(tab).unwrap().title == "select:second"
    });

    let select = open_select(core);
    assert_eq!(select.selected, [2]);
    core.engine.respond_to_page_select(select.id, None);

    let request = open_files(core);
    assert_eq!(request.tab_id, tab);
    assert_eq!(request.extensions, ["txt"]);
    assert!(request.multiple);
    assert!(!request.directory);
    core.engine.respond_to_file_picker(request.id, None);
    assert!(core.engine.page_file_picker().is_none());

    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.txt");
    let second = dir.path().join("second.txt");
    std::fs::write(&first, "one").unwrap();
    std::fs::write(&second, "two").unwrap();
    let request = open_files(core);
    core.engine
        .respond_to_file_picker(request.id, Some(vec![first, second]));
    wait(core, "the selected file names and content", &|core| {
        core.tab(tab).unwrap().title == "first.txt:one,second.txt:two"
    });
}

#[derive(Default)]
pub(crate) struct SelectPopup {
    id: Option<u64>,
    selection: Vec<usize>,
}

impl SelectPopup {
    pub(crate) fn render(&mut self, ctx: &Context, core: &mut BrowserCore) {
        let Some(select) = core.engine.page_select() else {
            self.id = None;
            self.selection.clear();
            return;
        };
        let visible = [core.active_tab_id, core.split_tab_id].contains(&Some(select.tab_id));
        let Some((surface, frame)) = ctx
            .read_response(crate::page_menu::surface_id(select.tab_id))
            .zip(core.engine.frame_buffer(select.tab_id))
            .filter(|(_, frame)| frame.width > 0 && frame.height > 0)
            .filter(|_| visible && !core.palette_open && ctx.input(|input| input.focused))
        else {
            core.engine.respond_to_page_select(select.id, None);
            return;
        };
        let opening = self.id != Some(select.id);
        if opening {
            self.id = Some(select.id);
            self.selection.clone_from(&select.selected);
        }
        let scale = crate::viewport::surface_points_per_pixel(surface.rect, frame);
        let anchor = Rect::from_min_size(
            surface.rect.min + egui::vec2(select.x as f32, select.y as f32) * scale,
            egui::vec2(select.width as f32, select.height as f32) * scale,
        )
        .intersect(surface.rect);
        if anchor.is_negative() {
            core.engine.respond_to_page_select(select.id, None);
            return;
        }
        let menu_width = anchor.width().clamp(180.0, 380.0);
        let popup = Popup::menu(&surface)
            .id(surface.id.with(("select", select.id)))
            .open(true)
            .anchor(anchor)
            .width(menu_width)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(menu_width);
                let accepted = ScrollArea::vertical()
                    .max_height(260.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for item in &select.items {
                            match item {
                                PageSelectItem::Option(option) => {
                                    if self.option(ui, &select, option, opening) {
                                        return true;
                                    }
                                }
                                PageSelectItem::Group { label, options } => {
                                    ui.label(egui::RichText::new(label).strong());
                                    let accepted = ui
                                        .indent(ui.next_auto_id().with("optgroup"), |ui| {
                                            options.iter().any(|option| {
                                                self.option(ui, &select, option, opening)
                                            })
                                        })
                                        .inner;
                                    if accepted {
                                        return true;
                                    }
                                }
                            }
                        }
                        false
                    })
                    .inner;
                if accepted {
                    Some(true)
                } else if select.multiple {
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            Some(true)
                        } else if ui.button(tr("Отмена", "Cancel")).clicked() {
                            Some(false)
                        } else {
                            None
                        }
                    })
                    .inner
                } else {
                    None
                }
            });
        if let Some(popup) = popup {
            if let Some(accepted) = popup.inner {
                let selection = accepted.then(|| std::mem::take(&mut self.selection));
                core.engine.respond_to_page_select(select.id, selection);
            } else if popup.response.should_close() {
                core.engine.respond_to_page_select(select.id, None);
            }
        }
    }

    fn option(
        &mut self,
        ui: &mut egui::Ui,
        select: &PageSelect,
        option: &PageSelectOption,
        opening: bool,
    ) -> bool {
        let mut selected = self.selection.contains(&option.id);
        if select.multiple {
            if ui
                .add_enabled(
                    !option.disabled,
                    egui::Checkbox::new(&mut selected, &option.label),
                )
                .changed()
            {
                if selected {
                    self.selection.push(option.id);
                } else {
                    self.selection.retain(|&id| id != option.id);
                }
            }
            false
        } else {
            let row = ui.add_enabled(
                !option.disabled,
                egui::Button::selectable(selected, &option.label),
            );
            if opening && selected && !option.disabled {
                row.request_focus();
                row.scroll_to_me(Some(egui::Align::Center));
            }
            if row.clicked() {
                self.selection.clear();
                self.selection.push(option.id);
                return true;
            }
            false
        }
    }
}
