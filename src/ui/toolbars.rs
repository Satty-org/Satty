use std::{borrow::Cow, cell::Cell, rc::Rc};

use crate::{
    configuration::{APP_CONFIG, Action},
    keybindings::{ShortcutCommand, ShortcutRegistry},
    math::{Vec2D, get_closest_aspect_ratio},
    style::{Color, Gradient, Size, SizePreset, StyleField, StyleScope},
    tools::Tools,
};

use crate::tools::GroupableTool;
use crate::ui::gradient_editor::GradientEditor;
use crate::ui::tool_group_button::{
    ToolGroupButton, ToolGroupButtonInput, ToolGroupInit, add_menu_indicator,
};
use relm4::gtk::{
    gdk::Key,
    gdk_pixbuf::{
        Pixbuf,
        gio::SimpleAction,
        glib::{Variant, VariantTy},
    },
};
use relm4::{
    actions::{ActionablePlus, RelmAction, RelmActionGroup},
    gtk::{Align, ColorChooserDialog, ResponseType, Window, gdk::RGBA, prelude::*},
    prelude::*,
};

pub struct ToolsToolbar {
    visible: bool,
    tool_buttons: FactoryVecDeque<ToolGroupButton>,
    tool_action: SimpleAction,
}

pub struct StyleToolbar {
    custom_color: RGBA,
    custom_color_pixbuf: Pixbuf,
    gradient_editor: GradientEditor,
    gradient_button: gtk::ToggleButton,
    color_action: SimpleAction,
    size: Size,
    size_presets: [Size; 3],
    size_hints: [String; 3],
    size_spin_button: gtk::SpinButton,
    // set while the size is set from outside, to not report it back as change
    size_spin_updating: Rc<Cell<bool>>,
    // the active tool and the style fields it has itself, for the tooltips
    scope: StyleScope,
    palette_buttons: Vec<(gtk::ToggleButton, String)>,
    // the triangles showing whether their field is the tool's own, see
    // update_own_indicators
    own_indicators: Vec<(OwnIndicator, gtk::Image)>,
    selected_color: ColorButtons,
    custom_color_hint: String,
    gradient_hint: String,
    size_spin_hint: String,
    fill_hint: String,
    round_caps_hint: String,
    fill_enabled: bool,
    round_caps_enabled: bool,
    visible: bool,
    output_dimensions: String,
    aspect_ratio: String,
    editing: bool,
}

#[derive(Debug, Copy, Clone)]
pub enum ToolbarEvent {
    FocusCanvas,
    ToolSelected(Tools),
    ColorSelected(Color),
    /// the gradient to paint with instead of the color, None for the color
    GradientSelected(Option<Gradient>),
    SetFill(bool),
    SizeSelected(Size),
    SizePresetSelected(SizePreset),
    Redo,
    Undo,
    SaveFile,
    CopyClipboard,
    ToggleFill,
    ToggleRoundCaps,
    ToggleSelectWithAnyTool,
    ClearAll,
    SaveFileAs,
    ScaleFitToWindow,
    ScaleOriginal,
}

#[derive(Debug, Copy, Clone)]
pub enum ToolsToolbarInput {
    SetVisibility(bool),
    ToggleVisibility,
    SwitchSelectedTool(Tools),
    SetToolEditing(bool),
    SetSelectWithAnyTool(bool),
}

#[derive(Debug, Copy, Clone)]
pub enum StyleToolbarInput {
    ColorButtonSelected(ColorButtons),
    /// the shortcut for the nth color
    ColorIndexSelected(u64),
    SetColor(Color),
    /// the gradient of the style, sent after its color
    SetGradient(Option<Gradient>),
    /// edited in the gradient editor
    GradientEdited(Gradient),
    SetFill(bool),
    SetRoundCaps(bool),
    SetSize(Size),
    /// edited in the size field, which already shows it
    SizeFieldChanged(Size),
    SetSizePresets([Size; 3]),
    SizePresetClicked(SizePreset),
    SetStyleScope(StyleScope),
    ShowColorDialog,
    ToggleGradientEditor,
    ColorDialogFinished(Option<RGBA>),
    SetVisibility(bool),
    ToggleVisibility,
    DimensionsChanged(Vec2D),
    LineDimensionsChanged(Vec2D),
    SetToolEditing(bool),
    FocusSize,
}

/// The style button a triangle in its top left corner is on. The triangle
/// shows whether the active tool has the field itself or uses the shared one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnIndicator {
    Color(ColorButtons),
    /// the size input field
    Size,
    Fill,
    RoundCaps,
}

impl OwnIndicator {
    fn field(self) -> StyleField {
        match self {
            OwnIndicator::Color(_) => StyleField::Color,
            OwnIndicator::Size => StyleField::Size,
            OwnIndicator::Fill => StyleField::Fill,
            OwnIndicator::RoundCaps => StyleField::RoundCaps,
        }
    }
}

/// Puts `button` into an overlay with the triangle of `indicator` in its top
/// left corner, shown when the active tool has the field itself.
fn add_own_indicator(button: &impl IsA<gtk::Widget>) -> gtk::Image {
    let button = button.upcast_ref::<gtk::Widget>();
    let parent = button
        .parent()
        .and_downcast::<gtk::Box>()
        .expect("style buttons are in a box");
    let previous = button.prev_sibling();
    parent.remove(button);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(button));
    parent.insert_child_after(&overlay, previous.as_ref());
    // hide the triangles with the button, e.g. the gradient is not offered for all tools
    button
        .bind_property("visible", &overlay, "visible")
        .sync_create()
        .build();

    let image = gtk::Image::builder()
        .icon_name("caret-down-right-filled")
        .pixel_size(8)
        .halign(Align::Start)
        .valign(Align::Start)
        .can_target(false)
        .build();
    image.add_css_class("own-style-indicator");
    overlay.add_overlay(&image);
    image
}

fn create_icon_pixbuf(color: Color) -> Pixbuf {
    let pixbuf = Pixbuf::new(relm4::gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 40, 40).unwrap();
    pixbuf.fill(color.to_rgba_u32());
    pixbuf
}

fn create_icon(color: Color) -> gtk::Image {
    gtk::Image::from_pixbuf(Some(&create_icon_pixbuf(color)))
}

/// Length and angle of a line from its start to its end. The angle is
/// counterclockwise from the right, from -180° to 180°.
fn format_line_dimensions(delta: Vec2D) -> (String, String) {
    let length = format!("{:.0}px", delta.norm());
    if delta.norm() < f32::EPSILON {
        return (length, String::new());
    }
    // y points down on screen; 0.0 - y instead of -y gives no negative zero,
    // which would turn 180° into -180°, and + 0.0 avoids showing -0
    let angle = (0.0 - delta.y).atan2(delta.x).to_degrees().round() + 0.0;
    (length, format!("{angle}°"))
}

// FIXME: only for the workaround for https://gitlab.gnome.org/GNOME/gtk/-/work_items/8424
/// Depth-first search for the first widget of type `T` below `widget`.
fn find_descendant<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Option<T> {
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(found) = c.downcast_ref::<T>() {
            return Some(found.clone());
        }
        if let Some(found) = find_descendant::<T>(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn get_hint(shortcut_registry: &ShortcutRegistry, command: ShortcutCommand) -> String {
    let command_name = command.to_string();
    let shortcut_hint = shortcut_registry.get_binding_for_command(command);
    match shortcut_hint {
        Some(hint) => format!("{command_name} ({hint})"),
        None => command_name,
    }
}

fn update_hint(
    shortcut_registry: &ShortcutRegistry,
    widget: &impl IsA<gtk::Widget>,
    command: ShortcutCommand,
) {
    let new_hint = get_hint(shortcut_registry, command);
    widget.set_tooltip_text(Some(&new_hint));
}

#[relm4::component(pub)]
impl SimpleComponent for ToolsToolbar {
    type Init = ();
    type Input = ToolsToolbarInput;
    type Output = ToolbarEvent;

    view! {
        root = gtk::Box {
            set_orientation: gtk::Orientation::Horizontal,
            set_spacing: 2,
            set_valign: Align::Start,
            set_halign: Align::Center,
            add_css_class: "toolbar",
            add_css_class: "toolbar-top",

            #[watch]
            set_visible: model.visible,

            #[name(original_scale_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "resize-large-regular",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::ScaleOriginal);},
            },
            #[name(fit_to_window_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "page-fit-regular",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::ScaleFitToWindow);},
            },
            #[name(reset_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "recycling-bin",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::ClearAll);},
            },
            gtk::Separator {},
            #[name(undo_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "arrow-undo-filled",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::Undo);},
            },
            #[name(redo_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "arrow-redo-filled",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::Redo);},
            },
            gtk::Separator {},
            #[local_ref]
            tools_box -> gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 2,
            },
            gtk::Separator {},
            #[name(copy_to_clipboard_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "copy-regular",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::CopyClipboard);},
            },
            #[name(save_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "save-regular",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::SaveFile);},
                set_visible: APP_CONFIG.read().output_filename().is_some()
            },
            #[name(save_as_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                set_icon_name: "save-multiple-regular",
                connect_clicked[sender] => move |_| {sender.output_sender().emit(ToolbarEvent::SaveFileAs);},
            },
        },
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            ToolsToolbarInput::SetVisibility(visible) => self.visible = visible,
            ToolsToolbarInput::ToggleVisibility => {
                self.visible = !self.visible;
            }
            ToolsToolbarInput::SwitchSelectedTool(tool) => {
                // Change state of action, let GTK update the UI
                self.tool_action.change_state(&tool.to_variant());
                self.tool_buttons
                    .broadcast(ToolGroupButtonInput::SelectedToolChanged(tool));
            }
            ToolsToolbarInput::SetToolEditing(editing) => {
                self.tool_buttons
                    .broadcast(ToolGroupButtonInput::SetEditing(editing));
            }
            ToolsToolbarInput::SetSelectWithAnyTool(enabled) => {
                self.tool_buttons
                    .broadcast(ToolGroupButtonInput::SetSelectWithAnyTool(enabled));
            }
        }
    }

    fn init(
        _: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let sender_tmp: ComponentSender<ToolsToolbar> = sender.clone();
        let tool_action: RelmAction<ToolsAction> = RelmAction::new_stateful_with_target_value(
            &APP_CONFIG.read().initial_tool(),
            move |_, state, value| {
                *state = value;
                // notify parent of change
                sender_tmp
                    .output_sender()
                    .emit(ToolbarEvent::ToolSelected(*state));
                // also change tracked active button
                sender_tmp
                    .input_sender()
                    .emit(ToolsToolbarInput::SwitchSelectedTool(*state))
            },
        );

        let shortcut_registry = ShortcutRegistry::from_config();

        let tools = [
            vec![GroupableTool {
                tool: Tools::Pointer,
                icon_name: "cursor-regular".into(),
                tooltip: None,
                shortcut: None,
            }],
            vec![GroupableTool {
                tool: Tools::Crop,
                icon_name: "crop-filled".into(),
                tooltip: None,
                shortcut: None,
            }],
            vec![
                GroupableTool {
                    tool: Tools::Pen,
                    icon_name: "pen-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Highlighter,
                    icon_name: "format-ink-highlighter".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Brush,
                    icon_name: "brush-fill".into(),
                    tooltip: None,
                    shortcut: None,
                },
            ],
            vec![
                GroupableTool {
                    tool: Tools::Line,
                    icon_name: "minus-large".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Arrow,
                    icon_name: "arrow-up-right-filled".into(),
                    tooltip: None,
                    shortcut: None,
                },
            ],
            vec![
                GroupableTool {
                    tool: Tools::Rectangle,
                    icon_name: "checkbox-unchecked-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Ellipse,
                    icon_name: "circle-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
            ],
            vec![GroupableTool {
                tool: Tools::Text,
                icon_name: "text-case-title-regular".into(),
                tooltip: None,
                shortcut: None,
            }],
            vec![GroupableTool {
                tool: Tools::Marker,
                icon_name: "number-circle-1-regular".into(),
                tooltip: None,
                shortcut: None,
            }],
            vec![
                GroupableTool {
                    tool: Tools::FringePixelate,
                    icon_name: "eye-off-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Pixelate,
                    icon_name: "checkerboard".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Fringe,
                    icon_name: "tetris-app-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Blur,
                    icon_name: "drop-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Blackout,
                    icon_name: "rectangle-landscape-filled".into(),
                    tooltip: None,
                    shortcut: None,
                },
            ],
            vec![
                GroupableTool {
                    tool: Tools::BlockHighlighter,
                    icon_name: "highlight-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::HighlightSpotlight,
                    icon_name: "flashlight-regular".into(),
                    tooltip: None,
                    shortcut: None,
                },
                GroupableTool {
                    tool: Tools::Lensblur,
                    icon_name: "lens-blur".into(),
                    tooltip: None,
                    shortcut: None,
                },
            ],
            vec![GroupableTool {
                tool: Tools::Image,
                icon_name: "image-regular".into(),
                tooltip: None,
                shortcut: None,
            }],
        ];

        // Set initial active button correctly
        let initial_tool = APP_CONFIG.read().initial_tool();
        let mut tool_buttons = FactoryVecDeque::<ToolGroupButton>::builder()
            .launch(relm4::gtk::Box::default())
            .forward(sender.output_sender(), |event| event);

        let mut guard = tool_buttons.guard();
        for mut tg in tools {
            for g in &mut tg {
                let command = ShortcutCommand::SelectTool(g.tool);
                g.tooltip = Some(get_hint(&shortcut_registry, command));
                g.shortcut = shortcut_registry.get_binding_for_command(command);
            }
            let select_with_any_tool_hint = tg
                .iter()
                .any(|g| g.tool == Tools::Pointer)
                .then(|| get_hint(&shortcut_registry, ShortcutCommand::ToggleSelectWithAnyTool));
            let init = ToolGroupInit {
                group: tg,
                initial_tool,
                select_with_any_tool: APP_CONFIG.read().select_with_any_tool(),
                select_with_any_tool_hint,
            };
            guard.push_back(init);
        }
        drop(guard);

        let model = ToolsToolbar {
            visible: !APP_CONFIG.read().default_hide_toolbars(),
            tool_buttons,
            tool_action: tool_action.clone().into(),
        };

        let tools_box = model.tool_buttons.widget();
        let widgets = view_output!();

        type SC = ShortcutCommand;
        let other_commands = vec![
            (SC::Scale(100), &widgets.original_scale_button),
            (SC::Scale(0), &widgets.fit_to_window_button),
            (SC::ClearAll, &widgets.reset_button),
            (SC::Undo, &widgets.undo_button),
            (SC::Redo, &widgets.redo_button),
            // in between are the tools
            (
                SC::RunAction(Action::SaveToClipboard),
                &widgets.copy_to_clipboard_button,
            ),
            (SC::RunAction(Action::SaveToFile), &widgets.save_button),
            (SC::RunAction(Action::SaveToFileAs), &widgets.save_as_button),
        ];

        for (command, button) in other_commands {
            update_hint(&shortcut_registry, button, command);
        }

        let mut group = RelmActionGroup::<ToolsToolbarActionGroup>::new();
        group.add_action(tool_action);
        group.register_for_widget(&widgets.root);

        ComponentParts { model, widgets }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ColorButtons {
    Palette(u64),
    Custom,
    Gradient,
}

impl ColorButtons {
    /// The button for the 0-based `index` of a shortcut: the palette is followed by the
    /// custom color and the gradient, everything else is the custom color.
    fn from_index(index: u64, palette_len: u64, offers_gradient: bool) -> Self {
        if index < palette_len {
            Self::Palette(index)
        } else if index == palette_len + 1 && offers_gradient {
            Self::Gradient
        } else {
            Self::Custom
        }
    }
}

impl StyleToolbar {
    /// `hint` with whether `field` is the one of the active tool or the shared one.
    fn scope_tooltip(&self, hint: &str, field: StyleField) -> String {
        let name = field.name();
        match self.scope {
            StyleScope::Selection { .. } => format!("{hint}\nselected annotation"),
            // no own style hint if tool cannot have own style
            StyleScope::Tool(tool, _) if !tool.has_own_style() => hint.to_string(),
            StyleScope::Tool(_, own) if own.contains(field) => format!("{hint}\nown {name}"),
            StyleScope::Tool(..) => format!("{hint}\nshared {name}"),
        }
    }

    /// Shows the triangles of the fields the active tool has itself; for the
    /// color only on the selected button.
    fn update_own_indicators(&self) {
        for (indicator, image) in &self.own_indicators {
            let own = match self.scope {
                StyleScope::Tool(tool, own) => {
                    tool.has_own_style() && own.contains(indicator.field())
                }
                StyleScope::Selection { .. } => false,
            };
            image.set_visible(
                own && match indicator {
                    OwnIndicator::Color(button) => *button == self.selected_color,
                    OwnIndicator::Size | OwnIndicator::Fill | OwnIndicator::RoundCaps => true,
                },
            );
        }
    }

    fn update_palette_tooltips(&self) {
        for (button, hint) in &self.palette_buttons {
            button.set_tooltip_text(Some(&self.scope_tooltip(hint, StyleField::Color)));
        }
    }

    fn show_color_dialog(&self, sender: ComponentSender<StyleToolbar>, root: Option<Window>) {
        let current_color: RGBA = self.custom_color;
        relm4::spawn_local(async move {
            let mut builder = ColorChooserDialog::builder()
                .modal(true)
                .title("Choose Color")
                .hide_on_close(true)
                .rgba(&current_color);

            if let Some(w) = root {
                builder = builder.transient_for(&w);
            }

            // build dialog and configure further
            let dialog = builder.build();
            dialog.set_use_alpha(true);

            let custom_colors = APP_CONFIG
                .read()
                .color_palette()
                .custom()
                .iter()
                .copied()
                .map(RGBA::from)
                .collect::<Vec<_>>();

            if !custom_colors.is_empty() {
                dialog.add_palette(
                    gtk::Orientation::Horizontal,
                    8, // A more or less arbitrary, but reasonable value.
                    &custom_colors,
                );
            }

            // FIXME: workaround for https://gitlab.gnome.org/GNOME/gtk/-/work_items/8424,
            // fixed in GTK main, so expected in 4.26. Remove it when the affected
            // versions 4.20 to 4.25 are no longer in use.
            //
            // The window is sized for the palette when it is shown. The editor behind
            // "+" is larger, but GTK keeps the size of a shown window and the dialog's
            // scroller caps the content height, so the editor would be cut off.
            if (20..26).contains(&gtk::minor_version()) {
                let reshown = Rc::new(Cell::new(false));
                dialog.connect_show_editor_notify(move |dialog| {
                    if !dialog.shows_editor() || reshown.replace(true) {
                        return;
                    }
                    if let Some(scroller) =
                        find_descendant::<gtk::ScrolledWindow>(dialog.upcast_ref())
                    {
                        scroller.set_max_content_height(-1);
                    }
                    // -1 sizes the window to the natural size of its content
                    dialog.set_default_size(-1, -1);
                    // Compositors like Hyprland keep the size of a shown floating window,
                    // so show it again to get the new size. Hiding switches back to the
                    // palette, so open the editor again with its color, like "+" does,
                    // before showing it. Do it after the click on "+" has been handled.
                    let color = dialog.rgba();
                    let dialog = dialog.clone();
                    gtk::glib::idle_add_local_once(move || {
                        dialog.set_visible(false);
                        if let Some(chooser) =
                            find_descendant::<gtk::ColorChooserWidget>(dialog.upcast_ref())
                        {
                            let rgba = (
                                f64::from(color.red()),
                                f64::from(color.green()),
                                f64::from(color.blue()),
                                f64::from(color.alpha()),
                            );
                            let _ = chooser
                                .activate_action("color.customize", Some(&rgba.to_variant()));
                        }
                        dialog.present();
                    });
                });
            }

            // set callback for result
            let dialog_copy = dialog.clone();
            dialog.connect_response(move |_, r| {
                if r == ResponseType::Ok {
                    dialog_copy.hide();
                    let color = dialog_copy.rgba();
                    sender.input(StyleToolbarInput::ColorDialogFinished(Some(color)));
                } else if r == ResponseType::Cancel || r == ResponseType::Close {
                    dialog_copy.hide();
                }
            });

            dialog.show();
        });
    }

    fn map_button_to_color(&self, button: ColorButtons) -> Color {
        let config = APP_CONFIG.read();
        match button {
            ColorButtons::Palette(n) => config.color_palette().palette()[n as usize],
            ColorButtons::Custom | ColorButtons::Gradient => self.custom_color.into(),
        }
    }
}

#[relm4::component(pub)]
impl Component for StyleToolbar {
    type Init = ();
    type Input = StyleToolbarInput;
    type Output = ToolbarEvent;
    type CommandOutput = ();

    view! {
        root = gtk::Box {
            set_orientation: gtk::Orientation::Horizontal,
            set_spacing: 2,
            set_valign: Align::End,
            set_halign: Align::Center,
            add_css_class: "toolbar",
            add_css_class: "toolbar-bottom",
            // changes apply to the drawable selected with the pointer only
            #[watch]
            set_class_active: ("styling-selection", matches!(model.scope, StyleScope::Selection { .. })),

            #[watch]
            set_visible: model.visible,

            // the palette is prepended here
            #[name(custom_color_button)]
            gtk::ToggleButton {
                set_focusable: false,
                set_hexpand: false,

                gtk::Image::from_pixbuf(Some(&model.custom_color_pixbuf)) {
                    #[watch]
                    set_from_pixbuf: Some(&model.custom_color_pixbuf)
                },
                ActionablePlus::set_action::<ColorAction>: ColorButtons::Custom,
                #[watch]
                set_tooltip: &format!(
                    "{}\n\nclick long or click the triangle or right-click to pick it",
                    model.scope_tooltip(&model.custom_color_hint, StyleField::Color)
                ),
            },
            #[name(gradient_button)]
            gtk::ToggleButton {
                #[watch]
                set_visible: model.scope.offers_gradient(),
                set_focusable: false,
                set_hexpand: false,
                // flat like the other colors, which have it for their gtk::Image
                add_css_class: "image-button",

                set_child: Some(model.gradient_editor.preview()),
                ActionablePlus::set_action::<ColorAction>: ColorButtons::Gradient,
                #[watch]
                set_tooltip: &format!(
                    "{}\n\nclick long or click the triangle or right-click to edit it",
                    model.scope_tooltip(&model.gradient_hint, StyleField::Color)
                ),
            },
            gtk::Separator {},
            #[name(size_small_button)]
            gtk::ToggleButton {
                set_focusable: false,
                set_hexpand: false,
                add_css_class: "size-button",

                set_label: "S",
                #[watch]
                set_tooltip: &model.scope_tooltip(
                    &format!("{}: {}", model.size_hints[0], model.size_presets[0].value()),
                    StyleField::Size,
                ),
                #[watch]
                set_active: model.size == model.size_presets[0],
                // flat like the buttons with an icon, where the toolbar style does this
                set_has_frame: false,
                // via input, so the toggle state is restored when the size does not change
                connect_clicked => StyleToolbarInput::SizePresetClicked(SizePreset::Small),
            },
            #[name(size_medium_button)]
            gtk::ToggleButton {
                set_focusable: false,
                set_hexpand: false,
                add_css_class: "size-button",

                set_label: "M",
                #[watch]
                set_tooltip: &model.scope_tooltip(
                    &format!("{}: {}", model.size_hints[1], model.size_presets[1].value()),
                    StyleField::Size,
                ),
                #[watch]
                set_active: model.size == model.size_presets[1],
                // flat like the buttons with an icon, where the toolbar style does this
                set_has_frame: false,
                // via input, so the toggle state is restored when the size does not change
                connect_clicked => StyleToolbarInput::SizePresetClicked(SizePreset::Medium),
            },
            #[name(size_large_button)]
            gtk::ToggleButton {
                set_focusable: false,
                set_hexpand: false,
                add_css_class: "size-button",

                set_label: "L",
                #[watch]
                set_tooltip: &model.scope_tooltip(
                    &format!("{}: {}", model.size_hints[2], model.size_presets[2].value()),
                    StyleField::Size,
                ),
                #[watch]
                set_active: model.size == model.size_presets[2],
                // flat like the buttons with an icon, where the toolbar style does this
                set_has_frame: false,
                // via input, so the toggle state is restored when the size does not change
                connect_clicked => StyleToolbarInput::SizePresetClicked(SizePreset::Large),
            },
            #[name(size_spin_button)]
            gtk::SpinButton {
                add_css_class: "size-spin",
                set_focusable: true,
                set_hexpand: false,
                set_adjustment: &gtk::Adjustment::new(
                    model.size.value() as f64,
                    0.0, Size::MAX as f64, // min, max
                    1.0, 10.0, // step sizes
                    0.0),
                set_climb_rate: 1.0,
                set_numeric: true,
                set_digits: 1,
                set_width_chars: 5,
                set_alignment: 1.0,

                connect_value_changed[sender, updating = model.size_spin_updating.clone()] => move |spin_button| {
                    if updating.get() {
                        return;
                    }
                    let new_value = Size::new(spin_button.value() as f32);
                    sender.input(StyleToolbarInput::SizeFieldChanged(new_value));
                },

                add_controller = gtk::EventControllerKey {
                    set_propagation_phase: gtk::PropagationPhase::Capture,
                    connect_key_pressed[sender, size_spin_button] => move |_, keyval, _, _| {
                        if matches!(keyval, Key::Escape | Key::Return | Key::KP_Enter | Key::ISO_Enter) {
                            sender.output_sender().emit(ToolbarEvent::FocusCanvas);
                            return relm4::gtk::glib::Propagation::Stop;
                        }

                        if matches!(keyval, Key::Shift_L | Key::Shift_R) {
                            size_spin_button.adjustment().set_step_increment(0.1);
                        } else if matches!(keyval, Key::Control_L | Key::Control_R) {
                            size_spin_button.adjustment().set_step_increment(10.0);
                        }

                        relm4::gtk::glib::Propagation::Proceed
                    },

                    connect_key_released[size_spin_button] => move |_, keyval, _, _| {
                        if matches!(keyval, Key::Shift_L | Key::Shift_R| Key::Control_L | Key::Control_R) {
                            size_spin_button.adjustment().set_step_increment(1.0);
                        }
                    },
                },
            },
            gtk::Separator {},
            #[name(fill_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,

                #[watch]
                set_tooltip: &model.scope_tooltip(&model.fill_hint, StyleField::Fill),
                #[watch]
                set_icon_name: if model.fill_enabled {
                    "paint-bucket-filled"
                } else {
                    "paint-bucket-regular"
                },
                connect_clicked[sender] => move |_| {
                    sender.output_sender().emit(ToolbarEvent::ToggleFill);
                },
            },
            #[name(round_caps_button)]
            gtk::Button {
                set_focusable: false,
                set_hexpand: false,
                #[watch]
                set_tooltip: &model.scope_tooltip(&model.round_caps_hint, StyleField::RoundCaps),
                #[watch]
                set_icon_name: if model.round_caps_enabled {
                    "circle-line-filled"
                } else {
                    "square-filled"
                },
                connect_clicked[sender] => move |_| {
                    sender.output_sender().emit(ToolbarEvent::ToggleRoundCaps);
                },
            },
            gtk::Separator {},
            gtk::Label {
                set_focusable: false,
                set_hexpand: false,
                set_margin_start: 0,
                set_width_chars: 9,

                #[watch]
                set_text: &model.output_dimensions,
                set_tooltip: "Output dimensions (width x height)",
            },
            gtk::Label {
                set_focusable: false,
                set_hexpand: false,
                set_margin_start: 0,
                set_width_chars: 4,

                #[watch]
                set_text: &model.aspect_ratio,
                set_tooltip: "Aspect Ratio",
            },
        },
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            StyleToolbarInput::ShowColorDialog => {
                self.show_color_dialog(sender, root.toplevel_window());
            }
            StyleToolbarInput::ToggleGradientEditor => {
                self.gradient_editor.toggle(&self.gradient_button);
            }
            StyleToolbarInput::ColorDialogFinished(color) => {
                if let Some(color) = color {
                    self.custom_color = color;
                    self.custom_color_pixbuf = create_icon_pixbuf(color.into());

                    // set the custom button active
                    self.color_action
                        .change_state(&ColorButtons::Custom.to_variant());
                    self.selected_color = ColorButtons::Custom;
                    self.update_own_indicators();

                    // set new color
                    sender
                        .output_sender()
                        .emit(ToolbarEvent::ColorSelected(color.into()));
                }
            }
            StyleToolbarInput::ColorButtonSelected(button) => {
                self.color_action.change_state(&button.to_variant());
                self.selected_color = button;
                self.update_own_indicators();
                self.gradient_editor.close();
                let event = if button == ColorButtons::Gradient {
                    ToolbarEvent::GradientSelected(Some(self.gradient_editor.gradient()))
                } else {
                    ToolbarEvent::ColorSelected(self.map_button_to_color(button))
                };
                sender.output_sender().emit(event);
            }
            StyleToolbarInput::ColorIndexSelected(index) => {
                let palette_len = APP_CONFIG.read().color_palette().palette().len() as u64;
                let button =
                    ColorButtons::from_index(index, palette_len, self.scope.offers_gradient());
                sender.input(StyleToolbarInput::ColorButtonSelected(button));
            }
            StyleToolbarInput::SetGradient(gradient) => {
                // without a gradient the button of the color stays selected
                if let Some(gradient) = gradient {
                    self.gradient_editor.set_gradient(gradient);
                    self.color_action
                        .change_state(&ColorButtons::Gradient.to_variant());
                    self.selected_color = ColorButtons::Gradient;
                    self.update_own_indicators();
                }
            }
            StyleToolbarInput::GradientEdited(gradient) => {
                // editing selects the gradient, so the changes are seen on the canvas
                self.color_action
                    .change_state(&ColorButtons::Gradient.to_variant());
                self.selected_color = ColorButtons::Gradient;
                self.update_own_indicators();
                sender
                    .output_sender()
                    .emit(ToolbarEvent::GradientSelected(Some(gradient)));
            }
            StyleToolbarInput::SetColor(color) => {
                let palette_match = APP_CONFIG
                    .read()
                    .color_palette()
                    .palette()
                    .iter()
                    .position(|&p| p == color)
                    .map(|index| ColorButtons::Palette(index as u64))
                    .unwrap_or(ColorButtons::Custom);

                // Only update custom_color if this is not a palette color
                if matches!(palette_match, ColorButtons::Custom) {
                    self.custom_color = color.into();
                    self.custom_color_pixbuf = create_icon_pixbuf(color);
                }

                self.color_action.change_state(&palette_match.to_variant());
                self.selected_color = palette_match;
                self.update_own_indicators();
            }
            StyleToolbarInput::SetFill(fill_enabled) => {
                self.fill_enabled = fill_enabled;
            }
            StyleToolbarInput::SetRoundCaps(round_caps_enabled) => {
                self.round_caps_enabled = round_caps_enabled;
            }
            StyleToolbarInput::SetSize(size) => {
                self.size = size;
                self.size_spin_updating.set(true);
                self.size_spin_button.set_value(size.value() as f64);
                self.size_spin_updating.set(false);
            }
            StyleToolbarInput::SizeFieldChanged(size) => {
                self.size = size;
                sender
                    .output_sender()
                    .emit(ToolbarEvent::SizeSelected(size));
            }
            StyleToolbarInput::SetSizePresets(presets) => {
                self.size_presets = presets;
            }
            StyleToolbarInput::SetStyleScope(scope) => {
                self.scope = scope;
                if !scope.offers_gradient() {
                    self.gradient_editor.close();
                }
                self.size_spin_button.set_tooltip_text(Some(
                    &self.scope_tooltip(&self.size_spin_hint, StyleField::Size),
                ));
                self.update_palette_tooltips();
                self.update_own_indicators();
            }
            StyleToolbarInput::SizePresetClicked(preset) => {
                sender
                    .output_sender()
                    .emit(ToolbarEvent::SizePresetSelected(preset));
            }
            StyleToolbarInput::SetVisibility(visible) => self.visible = visible,
            StyleToolbarInput::ToggleVisibility => {
                self.visible = !self.visible;
            }
            StyleToolbarInput::DimensionsChanged(size) => {
                self.output_dimensions = format!("{}x{}", size.x as u32, size.y as u32);
                if size.x.abs() < f32::EPSILON || size.y.abs() < f32::EPSILON {
                    self.aspect_ratio = "".to_string();
                    return;
                }
                let aspect_ratio = size.x / size.y;
                let config = APP_CONFIG.read();
                let closest_ar = get_closest_aspect_ratio(aspect_ratio, config.aspect_ratios());
                let delta = (aspect_ratio - closest_ar.0 / closest_ar.1).abs();
                if delta > 0.1 {
                    self.aspect_ratio = "".to_string();
                } else {
                    self.aspect_ratio = format!(
                        "{}{}:{}",
                        if delta > 0.01 { "~" } else { "" },
                        closest_ar.0,
                        closest_ar.1
                    );
                }
            }
            StyleToolbarInput::LineDimensionsChanged(delta) => {
                (self.output_dimensions, self.aspect_ratio) = format_line_dimensions(delta);
            }
            StyleToolbarInput::SetToolEditing(editing) => {
                self.editing = editing;
            }
            StyleToolbarInput::FocusSize => {
                self.size_spin_button.grab_focus();
            }
        }
    }

    fn init(
        _: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let shortcut_registry = ShortcutRegistry::from_config();

        let color_hint = |name: &str, index: u64| match shortcut_registry
            .get_binding_for_command(ShortcutCommand::SelectColorIndex(index))
        {
            Some(hint) => format!("{name} ({hint})"),
            None => name.to_string(),
        };
        let palette_len = APP_CONFIG.read().color_palette().palette().len() as u64;

        let mut palette_buttons = Vec::new();
        let mut own_indicators = Vec::new();
        for (i, &color) in APP_CONFIG
            .read()
            .color_palette()
            .palette()
            .iter()
            .enumerate()
            .rev()
        {
            let btn = gtk::ToggleButton::builder()
                .focusable(false)
                .hexpand(false)
                .child(&create_icon(color))
                .build();
            btn.set_action::<ColorAction>(ColorButtons::Palette(i as u64));

            let color_tooltip = color_hint(&format!("color {}", i + 1), i as u64);
            root.prepend(&btn);
            let indicator = OwnIndicator::Color(ColorButtons::Palette(i as u64));
            own_indicators.push((indicator, add_own_indicator(&btn)));
            palette_buttons.push((btn, color_tooltip));
        }

        // Color Action for selecting colors
        let sender_tmp: ComponentSender<StyleToolbar> = sender.clone();
        let color_action: RelmAction<ColorAction> = RelmAction::new_stateful_with_target_value(
            &ColorButtons::Palette(0),
            move |_, state, value| {
                *state = value;
                sender_tmp.input(StyleToolbarInput::ColorButtonSelected(value));
            },
        );

        let (initial_tool, initial_style, initial_own) = {
            let config = APP_CONFIG.read();
            let tool = config.initial_tool();
            (tool, config.style_for(tool), config.own_style_fields(tool))
        };

        let custom_color = APP_CONFIG
            .read()
            .color_palette()
            .custom()
            .first()
            .copied()
            .unwrap_or(Color::red());
        let custom_color_pixbuf = create_icon_pixbuf(custom_color);

        // the gradient of the initial tool, or one that can be told from the first color
        let gradient = initial_style
            .gradient
            .unwrap_or_else(|| Gradient::two(Color::orange(), initial_style.color));
        let sender_tmp = sender.clone();
        let gradient_editor = GradientEditor::new(gradient, move |gradient| {
            sender_tmp.input(StyleToolbarInput::GradientEdited(gradient));
        });

        // create model
        let mut model = StyleToolbar {
            custom_color: custom_color.into(),
            custom_color_pixbuf,
            gradient_editor,
            gradient_button: gtk::ToggleButton::new(),
            color_action: SimpleAction::from(color_action.clone()),
            size: initial_style.size,
            size_presets: initial_style.presets,
            size_hints: SizePreset::ALL
                .map(|p| get_hint(&shortcut_registry, ShortcutCommand::SelectSize(p))),
            size_spin_button: gtk::SpinButton::new(None::<&gtk::Adjustment>, 1.0, 1),
            size_spin_updating: Rc::new(Cell::new(false)),
            scope: StyleScope::Tool(initial_tool, initial_own),
            palette_buttons,
            own_indicators,
            selected_color: ColorButtons::Palette(0),
            custom_color_hint: color_hint("custom color", palette_len),
            gradient_hint: color_hint("gradient", palette_len + 1),
            size_spin_hint: get_hint(&shortcut_registry, ShortcutCommand::FocusSize),
            fill_hint: get_hint(&shortcut_registry, ShortcutCommand::ToggleFill),
            round_caps_hint: get_hint(&shortcut_registry, ShortcutCommand::ToggleRoundCaps),
            fill_enabled: initial_style.fill,
            round_caps_enabled: initial_style.round_caps,
            visible: !APP_CONFIG.read().default_hide_toolbars(),
            output_dimensions: String::new(),
            aspect_ratio: String::new(),
            editing: false,
        };

        // create widgets
        let widgets = view_output!();
        model.size_spin_button = widgets.size_spin_button.clone();
        model.gradient_button = widgets.gradient_button.clone();

        model.update_palette_tooltips();
        widgets.size_spin_button.set_tooltip_text(Some(
            &model.scope_tooltip(&model.size_spin_hint, StyleField::Size),
        ));
        let buttons: [(&gtk::Widget, OwnIndicator); 5] = [
            (
                widgets.custom_color_button.upcast_ref(),
                OwnIndicator::Color(ColorButtons::Custom),
            ),
            (
                widgets.gradient_button.upcast_ref(),
                OwnIndicator::Color(ColorButtons::Gradient),
            ),
            (widgets.size_spin_button.upcast_ref(), OwnIndicator::Size),
            (widgets.fill_button.upcast_ref(), OwnIndicator::Fill),
            (
                widgets.round_caps_button.upcast_ref(),
                OwnIndicator::RoundCaps,
            ),
        ];
        for (button, indicator) in buttons {
            model
                .own_indicators
                .push((indicator, add_own_indicator(button)));
        }
        model.update_own_indicators();

        // the buttons that also open something to edit their color
        for (button, input) in [
            (
                &widgets.custom_color_button,
                StyleToolbarInput::ShowColorDialog,
            ),
            (
                &widgets.gradient_button,
                StyleToolbarInput::ToggleGradientEditor,
            ),
        ] {
            let overlay = button
                .parent()
                .and_downcast::<gtk::Overlay>()
                .expect("add_own_indicator puts the button into an overlay");
            let sender_tmp = sender.clone();
            add_menu_indicator(&overlay, button, move || sender_tmp.input(input));
        }

        let mut group = RelmActionGroup::<StyleToolbarActionGroup>::new();
        group.add_action(color_action);

        group.register_for_widget(&widgets.root);

        // select the button of the initial color, may be a custom one
        sender.input(StyleToolbarInput::SetColor(initial_style.color));
        sender.input(StyleToolbarInput::SetGradient(initial_style.gradient));

        ComponentParts { model, widgets }
    }
}
relm4::new_action_group!(pub ToolsToolbarActionGroup, "tools-toolbars");
relm4::new_stateful_action!(pub ToolsAction, ToolsToolbarActionGroup, "tools", Tools, Tools);

relm4::new_action_group!(StyleToolbarActionGroup, "style-toolbars");
relm4::new_stateful_action!(
    ColorAction,
    StyleToolbarActionGroup,
    "colors",
    ColorButtons,
    ColorButtons
);

impl Clone for ColorAction {
    fn clone(&self) -> Self {
        Self {}
    }
}

impl StaticVariantType for ColorButtons {
    fn static_variant_type() -> Cow<'static, VariantTy> {
        Cow::Borrowed(VariantTy::UINT64)
    }
}

impl ToVariant for ColorButtons {
    fn to_variant(&self) -> Variant {
        Variant::from(match *self {
            Self::Palette(i) => i,
            Self::Custom => u64::MAX,
            Self::Gradient => u64::MAX - 1,
        })
    }
}

impl FromVariant for ColorButtons {
    fn from_variant(variant: &Variant) -> Option<Self> {
        <u64>::from_variant(variant).map(|v| match v {
            u64::MAX => Self::Custom,
            v if v == u64::MAX - 1 => Self::Gradient,
            _ => Self::Palette(v),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_index_continues_after_the_palette() {
        let buttons = |offers_gradient| {
            [0, 4, 5, 6, 7].map(|index| ColorButtons::from_index(index, 5, offers_gradient))
        };
        use ColorButtons::*;
        assert_eq!(
            buttons(true),
            [Palette(0), Palette(4), Custom, Gradient, Custom]
        );
        assert_eq!(
            buttons(false),
            [Palette(0), Palette(4), Custom, Custom, Custom]
        );
    }
}
