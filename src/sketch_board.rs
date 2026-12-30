use anyhow::anyhow;

use femtovg::imgref::Img;
use femtovg::rgb::{ComponentBytes, RGBA};
use relm4::gtk::gdk_pixbuf::Pixbuf;
use relm4::gtk::gdk_pixbuf::glib::Bytes;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::panic;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::{fs, io};

use gtk::prelude::*;

use relm4::gtk::gdk::{self, DisplayManager, Key, ModifierType, Texture};
use relm4::{Component, ComponentParts, ComponentSender, RelmWidgetExt, gtk};

use crate::configuration::{APP_CONFIG, Action};
use crate::femtovg_area::FemtoVGArea;
use crate::image_loading;
use crate::ime::pango_adapter::spans_from_pango_attrs;
use crate::keybindings::{self, ActionTrigger, ShortcutCommand, ShortcutRegistry};
use crate::logging::{LogLevel, LogSeverity, log, log_result_with_pixbuf, log_with_severity};
use crate::math::{Vec2D, crop_rect_in_bounds};
use crate::style::{Color, Gradient, Size, SizePreset, Style, StyleField, StyleFields, StyleScope};

use crate::tools::{
    ImagePlacement, PointerTool, RenderingMode, TextTool, Tool, ToolEvent, ToolUpdateResult, Tools,
    ToolsManager,
};
use crate::ui::toolbars::ToolbarEvent;
use xdg::BaseDirectories;

type RenderedImage = Img<Vec<RGBA<u8>>>;
const SAVE_AS_LAST_DIR_FILE: &str = "save_as_last_dir";
const SAVE_AS_LAST_DIR_MAX_BYTES: u64 = 10_000;

#[derive(Debug, Clone)]
pub enum SketchBoardInput {
    InputEvent(InputEvent),
    PinchStart,
    PinchScale(f32),
    PinchEnd,
    NudgeSelection(Vec2D),
    RefreshSelectionBounds(usize),
    RefreshMouseCursor(Vec2D),
    ToolbarEvent(ToolbarEvent),
    // the optional position is the insertion center in canvas coordinates
    ImageSelected(Pixbuf, Option<Vec2D>),
    // placed with the image tool, so already in image coordinates
    ImagePlaced(Pixbuf, ImagePlacement),
    PointerLeft,
    RenderResult(RenderedImage, Vec<Action>),
    RenderResultFollowup(Option<Pixbuf>, Vec<Action>, Option<String>),
    CommitEvent(TextEventMsg),
    Refresh,
    Exit,
    ScaleFactorChanged,
    ShapeDimensionsUpdate(Vec2D),
    /// show the size a save would produce again, e.g. after a shape was not created
    OutputDimensionsUpdate,
    /// delta from the start to the end of a line, shown as length and angle
    LineDimensionsUpdate(Vec2D),
    Output(SketchBoardOutput),
}

#[derive(Debug, Clone)]
pub enum SketchBoardOutput {
    ToggleToolbarsDisplay,
    ToolSwitchShortcut(Tools),
    ColorSwitchShortcut(u64),
    SetColor(Color),
    /// sent after the color
    SetGradient(Option<Gradient>),
    SetSize(Size),
    SetSizePresets([Size; 3]),
    /// the active tool and the style fields it has itself
    SetStyleScope(StyleScope),
    FocusSizeShortcut,
    SetFill(bool),
    SetRoundCaps(bool),
    DimensionsUpdate(Vec2D),
    LineDimensionsUpdate(Vec2D),
    ToolEditingChanged(bool),
    SelectWithAnyToolChanged(bool),
}

#[derive(Debug, Clone)]
pub enum InputEvent {
    Mouse(MouseEventMsg),
    Key(KeyEventMsg),
    KeyRelease(KeyEventMsg),
    Text(TextEventMsg),
}

// from https://flatuicolors.com/palette/au

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum MouseButton {
    Primary,
    Secondary,
    Middle,
    Other,
}

#[derive(Debug, Clone, Copy)]
pub struct KeyEventMsg {
    pub key: Key,
    pub code: u32,
    pub modifier: ModifierType,
    /// The unshifted key in the active layout
    pub shortcut_key: Key,
    /// The key to match shortcuts with when `shortcut_key` is a non-Latin letter
    pub fallback_key: Option<Key>,
}
#[derive(Debug, Clone)]
pub enum TextEventMsg {
    Commit(String),
    Preedit {
        text: String,
        cursor_chars: Option<usize>,
        spans: Vec<crate::ime::preedit::PreeditSpan>,
    },
    PreeditEnd,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MouseEventType {
    BeginDrag,
    EndDrag,
    UpdateDrag,
    Click,
    Scroll,
    PointerPos,
    Release,
    //Motion(Vec2D),
}

#[derive(Debug, Clone, Copy)]
pub struct MouseEventMsg {
    pub type_: MouseEventType,
    pub button: MouseButton,
    pub modifier: ModifierType,
    pub screen_pos: Vec2D,
    pub is_touchpad: bool,
    pub pos: Vec2D,
    pub n_pressed: i32,
    pub release: bool,
}

impl SketchBoardInput {
    pub fn new_mouse_event(
        event_type: MouseEventType,
        button: u32,
        n_pressed: i32,
        modifier: ModifierType,
        pos: Vec2D,
        release: bool,
    ) -> SketchBoardInput {
        SketchBoardInput::InputEvent(InputEvent::Mouse(MouseEventMsg {
            type_: event_type,
            button: button.into(),
            n_pressed,
            modifier,
            screen_pos: pos,
            pos,
            is_touchpad: false,
            release,
        }))
    }
    pub fn new_key_event(event: KeyEventMsg) -> SketchBoardInput {
        SketchBoardInput::InputEvent(InputEvent::Key(event))
    }

    pub fn new_key_release_event(event: KeyEventMsg) -> SketchBoardInput {
        SketchBoardInput::InputEvent(InputEvent::KeyRelease(event))
    }

    pub fn new_text_event(event: TextEventMsg) -> SketchBoardInput {
        SketchBoardInput::InputEvent(InputEvent::Text(event))
    }

    pub fn new_commit_event(event: TextEventMsg) -> SketchBoardInput {
        SketchBoardInput::CommitEvent(event)
    }

    pub fn new_scroll_event(
        delta_x: f64,
        delta_y: f64,
        modifier: ModifierType,
        is_touchpad: bool,
    ) -> SketchBoardInput {
        SketchBoardInput::InputEvent(InputEvent::Mouse(MouseEventMsg {
            type_: MouseEventType::Scroll,
            button: MouseButton::Middle,
            n_pressed: 0,
            modifier,
            screen_pos: Vec2D::new(delta_x as f32, delta_y as f32),
            pos: Vec2D::new(delta_x as f32, delta_y as f32),
            is_touchpad,
            release: false,
        }))
    }
}

impl From<u32> for MouseButton {
    fn from(value: u32) -> Self {
        match value {
            // motion events have no button and are sent with 0
            0 | gtk::gdk::BUTTON_PRIMARY => MouseButton::Primary,
            gtk::gdk::BUTTON_MIDDLE => MouseButton::Middle,
            gtk::gdk::BUTTON_SECONDARY => MouseButton::Secondary,
            // e.g. the back and forward buttons
            _ => MouseButton::Other,
        }
    }
}

impl InputEvent {
    fn handle_event_mouse_input(&mut self, renderer: &FemtoVGArea) -> Option<ToolUpdateResult> {
        if let InputEvent::Mouse(me) = self {
            match me.type_ {
                MouseEventType::Click => {
                    me.pos = renderer.abs_canvas_to_image_coordinates(me.pos);
                    None
                }
                MouseEventType::Release => {
                    me.pos = renderer.abs_canvas_to_image_coordinates(me.pos);
                    None
                }
                MouseEventType::BeginDrag => {
                    me.pos = renderer.abs_canvas_to_image_coordinates(me.pos);
                    None
                }
                MouseEventType::PointerPos => {
                    me.pos = renderer.abs_canvas_to_image_coordinates(me.pos);
                    None
                }
                MouseEventType::EndDrag | MouseEventType::UpdateDrag => {
                    me.pos = renderer.rel_canvas_to_image_coordinates(me.pos);
                    None
                }
                _ => None,
            }
        } else {
            None
        }
    }

    fn handle_mouse_event(&mut self, renderer: &FemtoVGArea) -> Option<ToolUpdateResult> {
        if let InputEvent::Mouse(me) = self {
            match me.type_ {
                MouseEventType::Click => {
                    if me.button == MouseButton::Secondary {
                        renderer.request_render(&APP_CONFIG.read().actions_on_right_click());
                        None
                    } else {
                        None
                    }
                }
                MouseEventType::EndDrag | MouseEventType::UpdateDrag => {
                    if me.button == MouseButton::Middle {
                        renderer.set_drag_offset(me.screen_pos);
                        renderer.set_is_drag(true);

                        if me.type_ == MouseEventType::EndDrag {
                            renderer.store_last_offset();
                            renderer.set_is_drag(false);
                        }
                        renderer.request_render(&[]);
                    }
                    None
                }

                MouseEventType::Scroll => {
                    if me.modifier.contains(ModifierType::CONTROL_MASK) {
                        let factor = if me.is_touchpad {
                            APP_CONFIG.read().zoom_touchpad_factor()
                        } else {
                            APP_CONFIG.read().zoom_factor()
                        };
                        match me.pos.y {
                            v if v < 0.0 => renderer.set_zoom_scale(factor),
                            v if v > 0.0 => renderer.set_zoom_scale(1f32 / factor),
                            _ => {}
                        }
                    } else {
                        let pan_step_size = if me.is_touchpad {
                            APP_CONFIG.read().pan_touchpad_step_size()
                        } else {
                            APP_CONFIG.read().pan_step_size()
                        };
                        renderer.set_drag_offset(me.screen_pos * pan_step_size);
                        renderer.store_last_offset();
                    }
                    renderer.request_render(&[]);
                    None
                }
                MouseEventType::PointerPos => {
                    renderer.set_pointer_offset(me.screen_pos);
                    None
                }
                _ => None,
            }
        } else {
            None
        }
    }
}

/// Converts dropped content into a pixbuf: either the first file of a
/// dropped uri list or raw image data dragged from another application.
pub fn pixbuf_from_drop_value(value: &gtk::glib::Value) -> Option<Pixbuf> {
    if let Ok(file_list) = value.get::<gdk::FileList>() {
        pixbuf_from_file_list(&file_list)
    } else {
        value
            .get::<Texture>()
            .ok()
            .and_then(|texture| gdk::pixbuf_get_from_texture(&texture))
    }
}

/// Loads the first file of a pasted or dropped uri list, notifying on failure.
fn pixbuf_from_file_list(file_list: &gdk::FileList) -> Option<Pixbuf> {
    let path = file_list.files().first().and_then(|file| file.path())?;
    match image_loading::pixbuf_from_file(&path) {
        Ok(pixbuf) => Some(pixbuf),
        Err(e) => {
            log_with_severity(
                &format!("Error loading image: {e}"),
                LogLevel::Error,
                LogSeverity::High,
            );
            None
        }
    }
}

pub struct SketchBoard {
    renderer: FemtoVGArea,
    // Mirrors the bounds render_native_resolution derives from the background
    // image, which is set once at init and never replaced.
    // (pos, size)
    image_bounds: (Vec2D, Vec2D),
    ime_enabled: Rc<Cell<bool>>,
    shortcut_registry: ShortcutRegistry,
    active_tool: Rc<RefCell<dyn Tool>>,
    tool_edit_mode: bool,
    tools: ToolsManager,
    pinch_last_scale: f32,
    pointer_tool: Rc<RefCell<PointerTool>>,
    text_tool: Rc<RefCell<TextTool>>,
    return_to_pointer_after_text_commit: bool,
    temporary_pointer_previous_tool: Option<Tools>,
    // starts with the value from the config, can be toggled at runtime
    select_with_any_tool: bool,
    // the style shown in the toolbar, of the active tool or the selected drawable
    style: Style,
    // shared by the tools for the fields they do not have themselves
    shared_style: Style,
    // what the style toolbar was last told its changes apply to
    style_scope: Option<StyleScope>,
    tool_styles: HashMap<Tools, ToolStyle>,
    pointer_layer_scroll_accumulator: f32,
    im_context: gtk::IMMulticontext,
    last_saved_filepath: RefCell<Option<String>>,
    // last pointer position in canvas coordinates, used to paste at the cursor
    last_pointer_pos: Option<Vec2D>,
}

/// The own fields of a tool, the others are taken from the shared style.
struct ToolStyle {
    style: Style,
    own: StyleFields,
}

impl SketchBoard {
    fn tool_style(&mut self, tool: Tools) -> &mut ToolStyle {
        self.tool_styles.entry(tool).or_insert_with(|| {
            let config = APP_CONFIG.read();
            ToolStyle {
                style: config.style_for(tool),
                own: config.own_style_fields(tool),
            }
        })
    }

    fn effective_style(&mut self, tool: Tools) -> Style {
        let shared = self.shared_style;
        let tool_style = self.tool_style(tool);
        let mut style = tool_style.style.merged_with(&shared, tool_style.own);
        if !tool.offers_gradient() {
            // the toolbar shows the color the tool paints with
            style.gradient = None;
        }
        style
    }

    /// Whether style changes go to the drawable selected with the pointer.
    fn styling_selection(&self) -> bool {
        self.active_tool_type() == Tools::Pointer
            && self.pointer_tool.borrow().selected_index().is_some()
    }

    /// Stores the changed `field` of the toolbar style for the active tool if
    /// it has the field itself, else in the shared style for all tools.
    fn store_style_field(&mut self, field: StyleField) {
        if self.styling_selection() {
            return;
        }
        let style = self.style;
        let tool_style = self.tool_style(self.active_tool_type());
        if tool_style.own.contains(field) {
            tool_style.style.copy_field(field, &style);
        } else {
            self.shared_style.copy_field(field, &style);
        }
    }

    /// Clears the pointer selection; with the pointer active the toolbar then
    /// shows the shared style again instead of the one of the drawable.
    fn deselect(&mut self, sender: &ComponentSender<Self>) {
        let had_selection = self.pointer_tool.borrow().selected_index().is_some();
        self.pointer_tool.borrow_mut().deselect();
        if had_selection && self.active_tool_type() == Tools::Pointer {
            self.style = self.effective_style(Tools::Pointer);
            self.emit_style_to_toolbar(sender);
            self.emit_style_scope(sender);
        }
    }

    /// The style of the drawable selected with the pointer, if it has one.
    fn selection_style(&self) -> Option<Style> {
        self.styled_selection()?.get_style().copied()
    }

    /// The drawable selected with the pointer, if it has a style.
    fn styled_selection(&self) -> Option<Box<dyn crate::tools::Drawable>> {
        if !self.styling_selection() {
            return None;
        }
        let index = self.pointer_tool.borrow().selected_index()?;
        let drawable = self.renderer.get_drawable_clone(index)?;
        drawable.get_style().is_some().then_some(drawable)
    }

    /// Tells the style toolbar what its changes apply to, if that changed; a
    /// new selection also brings its style to the toolbar.
    fn emit_style_scope(&mut self, sender: &ComponentSender<Self>) {
        let selection = self.styled_selection();
        let selection_style = selection.as_ref().and_then(|d| d.get_style().copied());
        let scope = if let Some(drawable) = &selection {
            StyleScope::Selection {
                supports_gradient: drawable.supports_gradient(),
            }
        } else {
            let tool = self.active_tool_type();
            StyleScope::Tool(tool, self.tool_style(tool).own)
        };
        if self.style_scope == Some(scope) {
            return;
        }
        if let Some(style) = selection_style
            && style != self.style
        {
            self.style = style;
            self.emit_style_to_toolbar(sender);
        }
        self.style_scope = Some(scope);
        sender
            .output_sender()
            .emit(SketchBoardOutput::SetStyleScope(scope));
    }

    fn sync_toolbar_style_from_drawable(
        &mut self,
        drawable: &dyn crate::tools::Drawable,
        sender: &ComponentSender<Self>,
    ) {
        let Some(style) = drawable.get_style() else {
            return;
        };

        let old_style = self.style;

        if old_style.color != style.color || old_style.gradient != style.gradient {
            sender
                .output_sender()
                .emit(SketchBoardOutput::SetColor(style.color));
            sender
                .output_sender()
                .emit(SketchBoardOutput::SetGradient(style.gradient));
        }
        if old_style.size != style.size {
            sender
                .output_sender()
                .emit(SketchBoardOutput::SetSize(style.size));
        }
        if old_style.presets != style.presets {
            sender
                .output_sender()
                .emit(SketchBoardOutput::SetSizePresets(style.presets));
        }
        if old_style.fill != style.fill {
            sender
                .output_sender()
                .emit(SketchBoardOutput::SetFill(style.fill));
        }
        if old_style.round_caps != style.round_caps {
            sender
                .output_sender()
                .emit(SketchBoardOutput::SetRoundCaps(style.round_caps));
        }
        self.style = *style;
    }

    fn emit_style_to_toolbar(&self, sender: &ComponentSender<Self>) {
        let output = sender.output_sender();
        output.emit(SketchBoardOutput::SetColor(self.style.color));
        output.emit(SketchBoardOutput::SetGradient(self.style.gradient));
        output.emit(SketchBoardOutput::SetSizePresets(self.style.presets));
        output.emit(SketchBoardOutput::SetSize(self.style.size));
        output.emit(SketchBoardOutput::SetFill(self.style.fill));
        output.emit(SketchBoardOutput::SetRoundCaps(self.style.round_caps));
    }

    fn set_drawable_style_from_toolbar_style(&mut self) -> ToolUpdateResult {
        if self.active_tool_type() == Tools::Pointer {
            let selected_index = self.pointer_tool.borrow().selected_index();
            if let Some(index) = selected_index
                && let Some(mut drawable) = self.renderer.get_drawable_clone(index)
                && drawable.get_style().is_some()
            {
                drawable.set_style(self.style);
                self.renderer.replace_drawable(index, drawable);
                self.update_pointer_tool_selection(index, true);
            }
        }
        self.active_tool
            .borrow_mut()
            .handle_event(ToolEvent::StyleChanged(self.style));
        ToolUpdateResult::Redraw
    }

    fn refresh_screen(&mut self) {
        self.renderer.queue_render();
    }

    fn image_to_pixbuf(image: RenderedImage) -> Pixbuf {
        let (buf, w, h) = image.into_contiguous_buf();

        Pixbuf::from_bytes(
            &Bytes::from(buf.as_bytes()),
            relm4::gtk::gdk_pixbuf::Colorspace::Rgb,
            true,
            8,
            w as i32,
            h as i32,
            w as i32 * 4,
        )
    }

    fn is_drawable_too_small(&self, drawable: &dyn crate::tools::Drawable) -> bool {
        if let Some((tl, br)) = drawable.anchors()
            && let size = br - tl
            && (size.x.abs() < 1.0 && size.y.abs() < 1.0)
        {
            log(
                &format!("Drawable size{:?} is too small, ignoring commit.", size),
                LogLevel::Debug,
            );
            return true;
        }
        false
    }

    fn deactivate_active_tool(&mut self) -> bool {
        if self.active_tool.borrow().active()
            && let ToolUpdateResult::Commit(drawable) =
                self.active_tool.borrow_mut().handle_deactivated()
        {
            if self.is_drawable_too_small(drawable.as_ref()) {
                return true;
            };
            self.renderer.commit(drawable);
            return true;
        }
        false
    }

    fn handle_action(&mut self, actions: &[Action]) -> ToolUpdateResult {
        let rv = if self.deactivate_active_tool() {
            ToolUpdateResult::Redraw
        } else {
            ToolUpdateResult::Unmodified
        };
        self.renderer.request_render(actions);
        rv
    }

    fn handle_render_result_with_pixbuf(
        &self,
        pix_buf: Option<Pixbuf>,
        actions: Vec<Action>,
        sender: ComponentSender<Self>,
    ) {
        let mut iter = actions.into_iter();
        let mut early_exit = false;
        while let Some(action) = iter.next() {
            match action {
                Action::CopyFilepathToClipboard => {
                    self.handle_copy_filepath();
                }
                Action::SaveToClipboard => {
                    if let Some(ref pix_buf) = pix_buf {
                        self.handle_copy_clipboard(pix_buf);
                        if !APP_CONFIG.read().auto_copy() {
                            early_exit = APP_CONFIG.read().early_exit_copy();
                        }
                    }
                }
                Action::SaveToFile => {
                    if let Some(ref pix_buf) = pix_buf {
                        self.handle_save(pix_buf);
                        early_exit = APP_CONFIG.read().early_exit_save();
                    }
                }
                /* SaveToFileAs runs through a callback, so any further actions need to be triggered
                from the callback rather than further iterating actions here */
                Action::SaveToFileAs => {
                    if let Some(pix_buf) = pix_buf {
                        let followup_actions: Vec<Action> = iter.collect();
                        let is_modal =
                            APP_CONFIG.read().early_exit_save_as() || !followup_actions.is_empty();
                        self.handle_save_as(is_modal, pix_buf, sender, followup_actions);
                    }
                    return;
                }
                _ => (),
            }

            if early_exit {
                log("Early exit, ignoring further actions.", LogLevel::Info);
                self.handle_exit();
                return;
            }
            if action == Action::Exit {
                log("Exit action, ignoring further actions.", LogLevel::Info);
                self.handle_exit();
                return;
            }
        }
    }

    fn handle_render_result(
        &self,
        image: RenderedImage,
        actions: Vec<Action>,
        sender: ComponentSender<Self>,
    ) {
        let needs_pixbuf = actions.iter().any(|action| {
            matches!(
                action,
                Action::SaveToClipboard | Action::SaveToFile | Action::SaveToFileAs
            )
        });

        let pix_buf = if needs_pixbuf {
            Some(Self::image_to_pixbuf(image))
        } else {
            None
        };

        self.handle_render_result_with_pixbuf(pix_buf, actions, sender);
    }

    fn handle_exit(&self) {
        relm4::main_application().quit();
    }

    fn resolve_output_filename(output_filename: &str) -> Option<String> {
        let delayed_format = chrono::Local::now().format(output_filename);
        let mut output_filename = if panic::catch_unwind(|| delayed_format.to_string()).is_ok() {
            delayed_format.to_string()
        } else {
            log(
                "Could not format filename {output_filename} due to chrono format error, falling back to literal filename.",
                LogLevel::Warn,
            );
            output_filename.to_owned()
        };

        if let Some(tilde_stripped) =
            output_filename.strip_prefix(&format!("~{}", std::path::MAIN_SEPARATOR_STR))
        {
            if let Some(mut home_dir) = std::env::home_dir() {
                home_dir.push(tilde_stripped);
                output_filename = home_dir.to_string_lossy().into_owned();
            } else {
                log("~ found but could not determine homedir", LogLevel::Warn);
                return None;
            }
        }

        Some(output_filename)
    }

    fn configured_output_path() -> Option<PathBuf> {
        APP_CONFIG
            .read()
            .output_filename()
            .and_then(|output_filename| {
                if output_filename == "-" {
                    None
                } else {
                    Self::resolve_output_filename(output_filename).map(PathBuf::from)
                }
            })
    }

    fn save_as_last_dir_file() -> Option<PathBuf> {
        let dirs = BaseDirectories::with_prefix(env!("CARGO_PKG_NAME"));
        dirs.get_state_file(SAVE_AS_LAST_DIR_FILE)
    }

    fn save_as_last_dir_file_for_write() -> Option<PathBuf> {
        let dirs = BaseDirectories::with_prefix(env!("CARGO_PKG_NAME"));
        dirs.place_state_file(SAVE_AS_LAST_DIR_FILE).ok()
    }

    fn save_as_initial_dir(
        last_dir_file: Option<&Path>,
        configured_output_path: Option<&Path>,
    ) -> Option<PathBuf> {
        if let Some(last_dir_file) = last_dir_file
            && fs::metadata(last_dir_file).is_ok_and(|metadata| {
                metadata.is_file() && metadata.len() <= SAVE_AS_LAST_DIR_MAX_BYTES
            })
            && let Ok(last_dir) = fs::read_to_string(last_dir_file)
        {
            let last_dir = PathBuf::from(last_dir);
            if last_dir.is_dir() {
                return Some(last_dir);
            }
        }

        configured_output_path
            .and_then(Path::parent)
            .filter(|parent| parent.is_dir())
            .map(Path::to_path_buf)
    }

    fn remember_save_as_dir(output_filename: &Path) {
        let Some(last_dir_file) = Self::save_as_last_dir_file_for_write() else {
            return;
        };
        Self::write_save_as_last_dir(&last_dir_file, output_filename);
    }

    fn write_save_as_last_dir(last_dir_file: &Path, output_filename: &Path) {
        let Some(parent) = output_filename.parent() else {
            return;
        };

        let _ = fs::write(last_dir_file, parent.to_string_lossy().as_bytes());
    }

    fn write_image_file(path: &Path, data: &[u8]) -> io::Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, data)
    }

    fn handle_save(&self, image: &Pixbuf) {
        let output_filename = match APP_CONFIG.read().output_filename() {
            None => {
                log_with_severity(
                    "No Output filename specified!",
                    LogLevel::Error,
                    LogSeverity::High,
                );
                return;
            }
            Some(o) => o.clone(),
        };

        let Some(output_filename) = Self::resolve_output_filename(&output_filename) else {
            return;
        };

        // TODO: we could support more data types
        if output_filename != "-" && !output_filename.ends_with(".png") {
            log_with_severity(
                "The only supported format is png, but the filename does not end in png",
                LogLevel::Error,
                LogSeverity::High,
            );
            return;
        }

        let data = match image.save_to_bufferv("png", &Vec::new()) {
            Ok(d) => d,
            Err(e) => {
                log_with_severity(
                    &format!("Error serializing image: {e}"),
                    LogLevel::Error,
                    LogSeverity::High,
                );
                return;
            }
        };

        if output_filename == "-" {
            // "-" means stdout
            let stdout = io::stdout();
            let mut handle = stdout.lock();
            if let Err(e) = handle.write_all(&data) {
                log_with_severity(
                    &format!("Error writing image to stdout: {e}"),
                    LogLevel::Error,
                    LogSeverity::High,
                );
            }
            return;
        }
        match Self::write_image_file(Path::new(&output_filename), &data) {
            Err(e) => log_with_severity(
                &format!("Error while saving file '{output_filename}': {e}"),
                LogLevel::Error,
                LogSeverity::High,
            ),
            Ok(_) => {
                // Store the filepath for copy-filepath action
                *self.last_saved_filepath.borrow_mut() = Some(output_filename.clone());
                log_result_with_pixbuf(
                    &format!("File saved to '{}'.", output_filename),
                    image.clone(),
                )
            }
        };
    }

    fn handle_save_as(
        &self,
        is_modal: bool,
        pixbuf: Pixbuf,
        sender: ComponentSender<Self>,
        followup_actions: Vec<Action>,
    ) {
        let configured_output_path = Self::configured_output_path();
        let initial_dir = Self::save_as_initial_dir(
            Self::save_as_last_dir_file().as_deref(),
            configured_output_path.as_deref(),
        );
        let suggested_filename = configured_output_path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());

        let data = match pixbuf.save_to_bufferv("png", &Vec::new()) {
            Ok(d) => d,
            Err(e) => {
                log_with_severity(
                    &format!("Error serializing image: {e}"),
                    LogLevel::Error,
                    LogSeverity::High,
                );
                return;
            }
        };

        let root = self.renderer.toplevel_window();

        relm4::spawn_local(async move {
            let builder = gtk::FileChooserNative::builder()
                .modal(is_modal)
                .title("Save Image As")
                .action(gtk::FileChooserAction::Save)
                .accept_label("Save")
                .cancel_label("Cancel");

            let dialog = match root {
                Some(w) => builder.transient_for(&w),
                None => builder,
            }
            .build();

            if let Some(initial_dir) = initial_dir {
                let initial_dir = gtk::gio::File::for_path(initial_dir);
                if let Err(e) = dialog.set_current_folder(Some(&initial_dir)) {
                    log_with_severity(
                        &format!("Error setting Save As folder: {e}"),
                        LogLevel::Error,
                        LogSeverity::High,
                    );
                }
            }

            if let Some(filename) = suggested_filename {
                dialog.set_current_name(&filename);
            }

            dialog.connect_response(move |dialog, response| {
                let mut exit_app = false;
                let mut filename: Option<String> = None;
                if response == gtk::ResponseType::Accept
                    && let Some(file) = dialog.file()
                {
                    let output_filename = match file.path() {
                        Some(path) => path.to_string_lossy().into_owned(),
                        None => return,
                    };

                    match Self::write_image_file(Path::new(&output_filename), &data) {
                        Err(e) => log_with_severity(
                            &format!("Error while saving file '{output_filename}': {e}"),
                            LogLevel::Error,
                            LogSeverity::High,
                        ),
                        Ok(_) => {
                            exit_app = APP_CONFIG.read().early_exit_save_as();
                            filename = Some(output_filename.clone());
                            Self::remember_save_as_dir(Path::new(&output_filename));
                            log_result_with_pixbuf(
                                &format!("File saved to '{}'.", output_filename),
                                pixbuf.clone(),
                            )
                        }
                    };
                }
                if exit_app {
                    log(
                        "early exit after save as, ignoring further actions.",
                        LogLevel::Info,
                    );
                    sender.input(SketchBoardInput::Exit);
                } else if filename.is_some() || !followup_actions.is_empty() {
                    let followup_actions_clone = followup_actions.clone();
                    let pixbuf_clone = Some(pixbuf.clone());
                    sender.input(SketchBoardInput::RenderResultFollowup(
                        pixbuf_clone,
                        followup_actions_clone,
                        filename,
                    ));
                }
            });

            dialog.show();
        });
    }

    fn save_texture_to_clipboard(&self, texture: &impl IsA<Texture>) -> anyhow::Result<()> {
        let display = DisplayManager::get()
            .default_display()
            .ok_or(anyhow!("Cannot open default display for clipboard."))?;
        display.clipboard().set_texture(texture);

        Ok(())
    }

    fn save_bytes_to_external_process(&self, bytes: &[u8], command: &str) -> anyhow::Result<()> {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;

        let child_stdin = child.stdin.as_mut().unwrap();
        child_stdin.write_all(bytes)?;

        if !child.wait()?.success() {
            return Err(anyhow!("Writing to process '{command}' failed."));
        }

        Ok(())
    }

    fn save_texture_to_external_process(
        &self,
        texture: &impl IsA<Texture>,
        command: &str,
    ) -> anyhow::Result<()> {
        self.save_bytes_to_external_process(texture.save_to_png_bytes().as_ref(), command)
    }

    fn handle_copy_clipboard(&self, image: &Pixbuf) {
        let texture = Texture::for_pixbuf(image);

        let result = if let Some(command) = APP_CONFIG.read().copy_command() {
            self.save_texture_to_external_process(&texture, command)
        } else {
            self.save_texture_to_clipboard(&texture)
        };

        match result {
            Err(e) => log_with_severity(
                &format!("Error saving {e}"),
                LogLevel::Error,
                LogSeverity::High,
            ),
            Ok(()) => {
                log_result_with_pixbuf("Copied to clipboard.", image.clone());

                // TODO: rethink order and messaging patterns
                if APP_CONFIG.read().save_after_copy() {
                    self.handle_save(image);
                };
            }
        }
    }

    fn copy_text_to_clipboard(&self, text: &str) -> anyhow::Result<()> {
        let display = DisplayManager::get()
            .default_display()
            .ok_or(anyhow!("Cannot open default display for clipboard."))?;
        display.clipboard().set_text(text);
        Ok(())
    }

    fn copy_text_to_external_process(&self, text: &str, command: &str) -> anyhow::Result<()> {
        self.save_bytes_to_external_process(text.as_bytes(), command)
    }

    fn handle_copy_filepath(&self) {
        let filepath = match self.last_saved_filepath.borrow().clone() {
            Some(path) => path,
            None => return,
        };

        // Copy the filepath to clipboard
        let result = if let Some(command) = APP_CONFIG.read().copy_command() {
            self.copy_text_to_external_process(&filepath, command)
        } else {
            self.copy_text_to_clipboard(&filepath)
        };

        match result {
            Err(e) => log_with_severity(
                &format!("Error copying filepath: {e}"),
                LogLevel::Error,
                LogSeverity::High,
            ),
            Ok(()) => log(
                &format!("Filepath copied to clipboard: {}", filepath),
                LogLevel::Info,
            ),
        }
    }

    fn handle_undo(&mut self, sender: &ComponentSender<Self>) -> ToolUpdateResult {
        if self.active_tool.borrow().active() {
            self.active_tool.borrow_mut().handle_undo()
        } else if self.renderer.undo() {
            self.renderer.set_hidden_drawable_index(None);
            self.deselect(sender);
            self.emit_shape_dimensions(sender, self.current_output_dimensions());
            ToolUpdateResult::Redraw
        } else {
            ToolUpdateResult::Unmodified
        }
    }

    fn handle_redo(&mut self, sender: &ComponentSender<Self>) -> ToolUpdateResult {
        if self.active_tool.borrow().active() {
            self.active_tool.borrow_mut().handle_redo()
        } else if self.renderer.redo() {
            self.renderer.set_hidden_drawable_index(None);
            self.deselect(sender);
            self.emit_shape_dimensions(sender, self.current_output_dimensions());
            ToolUpdateResult::Redraw
        } else {
            ToolUpdateResult::Unmodified
        }
    }

    fn handle_clear_all(&mut self, sender: &ComponentSender<Self>) -> ToolUpdateResult {
        // can't use lazy || here
        let did_reset = self.deactivate_active_tool() | self.renderer.clear_all();

        self.renderer.set_hidden_drawable_index(None);
        self.deselect(sender);
        self.emit_shape_dimensions(sender, self.current_output_dimensions());

        // Reset marker numbering after drawable undo hooks ran.
        self.tools.get(&Tools::Marker).borrow_mut().handle_reset();

        if did_reset {
            ToolUpdateResult::Redraw
        } else {
            ToolUpdateResult::Unmodified
        }
    }

    fn handle_scale(&mut self, scale: u16) -> ToolUpdateResult {
        let scale = ((scale as f32 / 100.0) * 100.0).round() / 100.0;
        self.renderer.reset_size(scale);
        self.renderer.request_render(&[]);
        ToolUpdateResult::Unmodified
    }

    // An existing selection is kept, this only affects the next clicks.
    fn handle_toggle_select_with_any_tool(
        &mut self,
        sender: &ComponentSender<Self>,
    ) -> ToolUpdateResult {
        self.select_with_any_tool = !self.select_with_any_tool;

        // the pointer tool selects either way and has its own cursors
        if self.active_tool_type() != Tools::Pointer
            && let Some(pos) = self.last_pointer_pos
        {
            self.update_mouse_cursor(self.renderer.abs_canvas_to_image_coordinates(pos));
        }

        sender
            .output_sender()
            .emit(SketchBoardOutput::SelectWithAnyToolChanged(
                self.select_with_any_tool,
            ));
        ToolUpdateResult::Unmodified
    }

    // Toolbars = Tools Toolbar + Style Toolbar
    fn handle_toggle_toolbars_display(
        &mut self,
        sender: ComponentSender<Self>,
    ) -> ToolUpdateResult {
        sender
            .output_sender()
            .emit(SketchBoardOutput::ToggleToolbarsDisplay);
        ToolUpdateResult::Unmodified
    }

    // accumulates deltas for easier touchpad use
    fn pointer_layer_scroll_offset(&mut self, me: &MouseEventMsg) -> isize {
        let delta = me.pos.y;

        if !me.is_touchpad {
            return if delta > 0.0 {
                -1
            } else if delta < 0.0 {
                1
            } else {
                0
            };
        }

        // reset on direction changes so the response feels "immediate".
        let mut delta_acumulated = self.pointer_layer_scroll_accumulator;
        if delta_acumulated != 0.0 && delta_acumulated.signum() != delta.signum() {
            delta_acumulated = 0.0;
        }

        delta_acumulated += delta;

        const MAX_DELTA: f32 = 7.0;
        if delta_acumulated >= MAX_DELTA {
            self.pointer_layer_scroll_accumulator = 0.0;
            1
        } else if delta_acumulated <= -MAX_DELTA {
            self.pointer_layer_scroll_accumulator = 0.0;
            -1
        } else {
            self.pointer_layer_scroll_accumulator = delta_acumulated;
            0
        }
    }

    // moves the selected drawable `offset` layers up (positive) or down
    fn move_selection_layer(&mut self, offset: isize) -> ToolUpdateResult {
        let selected_idx = self.pointer_tool.borrow().selected_index();
        if offset != 0
            && let Some(selected_idx) = selected_idx
            && let Some(new_idx) = self.renderer.move_drawable_index(selected_idx, offset)
        {
            self.update_pointer_tool_selection(new_idx, false);
            return ToolUpdateResult::Redraw;
        }
        ToolUpdateResult::Unmodified
    }

    /// Leaves the temporary pointer tool and shows the previous tool in the toolbar.
    fn switch_back_to_tool(&mut self, previous_tool: Tools, sender: &ComponentSender<Self>) {
        self.handle_toolbar_event(ToolbarEvent::ToolSelected(previous_tool), sender.clone());
        sender
            .output_sender()
            .emit(SketchBoardOutput::ToolSwitchShortcut(previous_tool));
    }

    fn handle_pointer_tool_click(
        &mut self,
        me: &MouseEventMsg,
        sender: &ComponentSender<Self>,
    ) -> ToolUpdateResult {
        if matches!(me.type_, MouseEventType::Click | MouseEventType::BeginDrag) {
            // text input requires focus, so we grab it on click or drag begin
            self.renderer.grab_focus();
        }

        // Tools only get the left button: the right one runs its configured actions
        // and the middle one pans. Scroll events are also marked as middle button.
        if me.type_ != MouseEventType::Scroll {
            match me.button {
                MouseButton::Primary => {}
                // the text tool pastes the primary selection
                MouseButton::Middle if self.active_tool_type() == Tools::Text => {
                    return self
                        .active_tool
                        .borrow_mut()
                        .handle_event(ToolEvent::Input(InputEvent::Mouse(*me)));
                }
                _ => return ToolUpdateResult::Unmodified,
            }
        }

        if self.active_tool_type() == Tools::Pointer {
            if me.type_ == MouseEventType::Scroll && me.modifier.contains(ModifierType::ALT_MASK) {
                let offset = self.pointer_layer_scroll_offset(me);
                return self.move_selection_layer(offset);
            }

            if me.type_ == MouseEventType::Click && me.n_pressed == 2 {
                self.handle_pointer_tool_double_click(me.pos, sender)
                    .unwrap_or_else(|| ToolUpdateResult::Unmodified)
            } else if me.type_ == MouseEventType::Click
                && me.n_pressed == 1
                && let Some(previous_tool) = self.temporary_pointer_previous_tool
                && previous_tool != Tools::Pointer
                && self.renderer.hit_test(me.pos).is_empty()
                && self
                    .pointer_tool
                    .borrow()
                    .hit_test_handles(me.pos)
                    .is_none()
            {
                self.emit_shape_dimensions(sender, self.current_output_dimensions());

                self.switch_back_to_tool(previous_tool, sender);
                self.active_tool
                    .borrow_mut()
                    .handle_event(ToolEvent::Input(InputEvent::Mouse(*me)))
            } else {
                let result = if me.type_ == MouseEventType::BeginDrag {
                    self.handle_pointer_tool_begin_drag(me, sender)
                        .unwrap_or(ToolUpdateResult::Unmodified)
                } else if !matches!(
                    me.type_,
                    MouseEventType::PointerPos | MouseEventType::UpdateDrag
                ) {
                    self.renderer.set_hidden_drawable_index(None);
                    ToolUpdateResult::Redraw
                } else {
                    ToolUpdateResult::Unmodified
                };
                let tool_result = self
                    .active_tool
                    .borrow_mut()
                    .handle_event(ToolEvent::Input(InputEvent::Mouse(*me)));
                match tool_result {
                    ToolUpdateResult::Unmodified => result,
                    _ => tool_result,
                }
            }
        } else if me.type_ == MouseEventType::Click && me.n_pressed == 1 {
            if self.click_selects() && !self.renderer.hit_test(me.pos).is_empty() {
                // temporarily switch to pointer tool
                let previous_tool = self.active_tool_type();
                self.handle_toolbar_event(
                    ToolbarEvent::ToolSelected(Tools::Pointer),
                    sender.clone(),
                );
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::ToolSwitchShortcut(Tools::Pointer));
                self.temporary_pointer_previous_tool = Some(previous_tool);
                ToolUpdateResult::Redraw
            } else {
                // otherwise pass to tool
                self.active_tool
                    .borrow_mut()
                    .handle_event(ToolEvent::Input(InputEvent::Mouse(*me)))
            }
        } else {
            // otherwise pass to tool
            self.active_tool
                .borrow_mut()
                .handle_event(ToolEvent::Input(InputEvent::Mouse(*me)))
        }
    }

    // Pre-processes `BeginDrag` events when the Pointer tool is active.
    // Returns `Some(result)` to short-circuit normal tool dispatch, or `None` to fall through.
    fn handle_pointer_tool_begin_drag(
        &mut self,
        me: &crate::sketch_board::MouseEventMsg,
        sender: &ComponentSender<Self>,
    ) -> Option<ToolUpdateResult> {
        // Check resize handle first (only when something is already selected)
        let handle_hit = self.pointer_tool.borrow().hit_test_handles(me.pos);
        if let Some(handle) = handle_hit {
            let sel_idx = self.pointer_tool.borrow().selected_index();
            if let Some(idx) = sel_idx
                && let (Some(drawable), Some(anchors)) = (
                    self.renderer.get_drawable_clone(idx),
                    self.renderer.get_drawable_anchors(idx),
                )
            {
                self.sync_toolbar_style_from_drawable(drawable.as_ref(), sender);
                self.renderer.set_hidden_drawable_index(Some(idx));
                self.pointer_tool
                    .borrow_mut()
                    .begin_resize(idx, drawable, handle, anchors, me.pos);
                // after the selection is set
                self.emit_style_scope(sender);
                return Some(ToolUpdateResult::Redraw);
            }
        }

        let is_alt_click = me.modifier.contains(ModifierType::ALT_MASK);
        let selected_idx = self.pointer_tool.borrow().selected_index();
        // If a drawable is already selected and the click still hits it, use it
        if !is_alt_click
            && let Some(selected_idx) = selected_idx
            && let Some(drawable) = self.renderer.get_drawable_clone(selected_idx)
            && drawable.hit_test(me.pos, crate::tools::HIT_BORDER_TOLERANCE)
            && let Some((tl, br)) = self.renderer.get_drawable_anchors(selected_idx)
        {
            self.renderer.set_hidden_drawable_index(Some(selected_idx));
            self.pointer_tool
                .borrow_mut()
                .begin_move(selected_idx, drawable, (tl, br), me.pos);
            return Some(ToolUpdateResult::Redraw);
        }

        // Check for another body hit when alt is pressed, otherwise just select topmost hit
        let idx_to_select = if is_alt_click {
            // Alt+Click: cycle through all overlapping objects
            let all_hits = self.renderer.hit_test(me.pos);
            if !all_hits.is_empty() {
                // Get the next index in the cycle
                self.pointer_tool
                    .borrow_mut()
                    .cycle_to_next_object(me.pos, all_hits)
            } else {
                None
            }
        } else {
            // Normal click: select topmost object
            self.renderer.hit_test(me.pos).first().copied()
        };

        if let Some(sel_idx) = idx_to_select
            && let (Some(drawable), Some(anchors)) = (
                self.renderer.get_drawable_clone(sel_idx),
                self.renderer.get_drawable_anchors(sel_idx),
            )
        {
            self.sync_toolbar_style_from_drawable(drawable.as_ref(), sender);
            self.renderer.set_hidden_drawable_index(Some(sel_idx));
            self.pointer_tool
                .borrow_mut()
                .begin_move(sel_idx, drawable, anchors, me.pos);
            // after the selection is set
            self.emit_style_scope(sender);
            return Some(ToolUpdateResult::Redraw);
        }

        // Clicked on empty space: deselect
        self.renderer.set_hidden_drawable_index(None);
        self.deselect(sender);
        self.emit_shape_dimensions(sender, self.current_output_dimensions());
        Some(ToolUpdateResult::Redraw)
    }

    // If the hit drawable is a Text, removes it from the canvas and re-opens it in the text tool.
    fn handle_pointer_tool_double_click(
        &mut self,
        pos: Vec2D,
        sender: &ComponentSender<Self>,
    ) -> Option<ToolUpdateResult> {
        let idx = self.renderer.hit_test(pos).first().copied()?;
        let drawable = self.renderer.get_drawable_clone(idx)?;
        let text = drawable
            .as_any()
            .downcast_ref::<crate::tools::Text>()?
            .clone();

        // Remove the committed drawable and clear selection
        self.deselect(sender);
        self.renderer.set_hidden_drawable_index(None);
        self.renderer.remove_drawable(idx);

        // Pre-populate the text tool and switch to it
        self.text_tool.borrow_mut().load_for_editing(text);

        sender
            .output_sender()
            .emit(SketchBoardOutput::ToolSwitchShortcut(Tools::Text));

        let result = self.handle_toolbar_event(
            crate::ui::toolbars::ToolbarEvent::ToolSelected(Tools::Text),
            sender.clone(),
        );
        // Set after the switch, because every tool selection clears it.
        self.return_to_pointer_after_text_commit = true;
        Some(result)
    }

    fn handle_toolbar_event(
        &mut self,
        toolbar_event: ToolbarEvent,
        sender: ComponentSender<Self>,
    ) -> ToolUpdateResult {
        match toolbar_event {
            ToolbarEvent::FocusCanvas => {
                self.renderer.grab_focus();
                ToolUpdateResult::Unmodified
            }
            ToolbarEvent::ToolSelected(tool) => {
                // with a crop the output is smaller than the image
                self.emit_shape_dimensions(&sender, self.current_output_dimensions());

                self.return_to_pointer_after_text_commit = false;

                let mut target_tool = tool;

                if tool == Tools::Crop
                    && self.temporary_pointer_previous_tool != Some(Tools::Crop)
                    && let Some(index) = self
                        .renderer
                        .find_drawable_index_by_mode(RenderingMode::Crop)
                {
                    self.temporary_pointer_previous_tool = Some(Tools::Crop);
                    target_tool = Tools::Pointer;
                    self.update_pointer_tool_selection(index, false);
                } else {
                    self.temporary_pointer_previous_tool = None;
                }

                // deactivate old tool and save drawable, if any
                let old_tool = self.active_tool.clone();

                old_tool.borrow_mut().set_im_context(None);

                // If we were in the pointer tool, ensure the hidden drawable is restored
                self.renderer.set_hidden_drawable_index(None);

                // handles also commit
                self.deactivate_active_tool();

                if APP_CONFIG.read().auto_copy() {
                    self.renderer.request_render(&[Action::SaveToClipboard]);
                }

                // change active tool
                self.active_tool = self.tools.get(&target_tool);
                self.renderer.set_active_tool(self.active_tool.clone());
                let widget_ref: gtk::Widget = self.renderer.clone().upcast();
                self.active_tool
                    .borrow_mut()
                    .set_im_context(Some(crate::tools::InputContext {
                        im_context: self.im_context.clone(),
                        widget: widget_ref,
                    }));

                if target_tool == Tools::Crop {
                    self.active_tool
                        .borrow_mut()
                        .set_image_size(self.image_bounds.1);
                }

                // set sender for tool
                self.active_tool
                    .borrow_mut()
                    .set_sender(sender.input_sender().clone());

                // switch to the style of the new tool, or of the drawable that
                // stays selected with the pointer, e.g. after an auto select
                self.style = self
                    .selection_style()
                    .unwrap_or_else(|| self.effective_style(target_tool));
                self.emit_style_to_toolbar(&sender);
                self.emit_style_scope(&sender);
                self.active_tool
                    .borrow_mut()
                    .handle_event(ToolEvent::StyleChanged(self.style));

                sender
                    .output_sender()
                    .emit(SketchBoardOutput::ToolSwitchShortcut(target_tool));

                ToolUpdateResult::RedrawAndStopPropagation
            }
            ToolbarEvent::ColorSelected(color) => {
                self.style.color = color;
                self.style.gradient = None;
                self.store_style_field(StyleField::Color);
                self.set_drawable_style_from_toolbar_style()
            }
            ToolbarEvent::GradientSelected(gradient) => {
                self.style.gradient = gradient;
                self.store_style_field(StyleField::Color);
                self.set_drawable_style_from_toolbar_style()
            }
            // from the size field, which already shows it: sending it back could
            // arrive after further changes and set the field back to an old value
            ToolbarEvent::SizeSelected(size) => {
                if self.style.size == size {
                    return ToolUpdateResult::Unmodified;
                }
                self.style.size = size;
                self.store_style_field(StyleField::Size);
                self.set_drawable_style_from_toolbar_style()
            }
            ToolbarEvent::SaveFile => self.handle_action(&[Action::SaveToFile]),
            ToolbarEvent::CopyClipboard => self.handle_action(&[Action::SaveToClipboard]),
            ToolbarEvent::Undo => self.handle_undo(&sender),
            ToolbarEvent::Redo => self.handle_redo(&sender),
            ToolbarEvent::ClearAll => self.handle_clear_all(&sender),
            ToolbarEvent::ToggleFill => {
                self.style.fill = !self.style.fill;
                self.store_style_field(StyleField::Fill);
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::SetFill(self.style.fill));
                self.set_drawable_style_from_toolbar_style()
            }
            ToolbarEvent::ToggleRoundCaps => {
                self.style.round_caps = !self.style.round_caps;
                self.store_style_field(StyleField::RoundCaps);
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::SetRoundCaps(self.style.round_caps));
                self.set_drawable_style_from_toolbar_style()
            }
            ToolbarEvent::SizePresetSelected(preset) => {
                let size = self.style.preset(preset);
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::SetSize(size));
                self.handle_toolbar_event(ToolbarEvent::SizeSelected(size), sender)
            }
            ToolbarEvent::SetFill(fill_enabled) => {
                self.style.fill = fill_enabled;
                self.store_style_field(StyleField::Fill);
                self.set_drawable_style_from_toolbar_style()
            }
            ToolbarEvent::ToggleSelectWithAnyTool => {
                self.handle_toggle_select_with_any_tool(&sender)
            }
            ToolbarEvent::SaveFileAs => self.handle_action(&[Action::SaveToFileAs]),
            ToolbarEvent::ScaleFitToWindow => self.handle_scale(0),
            ToolbarEvent::ScaleOriginal => self.handle_scale(100),
        }
    }

    fn handle_text_commit(
        &self,
        event: TextEventMsg,
        sender: ComponentSender<Self>,
    ) -> ToolUpdateResult {
        match event {
            TextEventMsg::Commit(txt) => {
                // NOTE:
                // If there's an IMContext binded to the controller, single letter-key events will
                // always go through it first, denying a bypass, so the only way we can do single-key
                // bindings is to act upon the IMMulticontext's commit event itself.
                // NOTE:
                // Here we're basically bypassing the IMMulticontext. If the text tool is active
                // and wants text inputs, we're interested in the single-letter keypress as a text character.
                // If not, we parse it as a shortcut event.
                if self.active_tool_type() == Tools::Text
                    && self.active_tool.borrow().input_enabled()
                {
                    sender.input(SketchBoardInput::new_text_event(TextEventMsg::Commit(
                        txt.to_string(),
                    )));
                }
            }
            TextEventMsg::Preedit {
                text,
                cursor_chars,
                spans,
            } => {
                if self.active_tool_type() == Tools::Text
                    && self.active_tool.borrow().input_enabled()
                {
                    sender.input(SketchBoardInput::new_text_event(TextEventMsg::Preedit {
                        text,
                        cursor_chars,
                        spans,
                    }));
                }
            }
            TextEventMsg::PreeditEnd => {
                if self.active_tool_type() == Tools::Text
                    && self.active_tool.borrow().input_enabled()
                {
                    sender.input(SketchBoardInput::new_text_event(TextEventMsg::PreeditEnd));
                }
            }
        }
        ToolUpdateResult::Unmodified
    }

    pub fn active_tool_type(&self) -> Tools {
        self.active_tool.borrow().get_tool_type()
    }

    fn handle_paste_image(&self, sender: ComponentSender<Self>) -> ToolUpdateResult {
        let Some(display) = DisplayManager::get().default_display() else {
            log_with_severity(
                "Cannot open default display for clipboard.",
                LogLevel::Error,
                LogSeverity::High,
            );
            return ToolUpdateResult::Unmodified;
        };
        let clipboard = display.clipboard();
        let position = self.last_pointer_pos;

        relm4::spawn_local(async move {
            // read errors simply mean the clipboard holds no such content
            let pixbuf = if let Ok(Some(texture)) = clipboard.read_texture_future().await {
                gdk::pixbuf_get_from_texture(&texture)
            } else if let Ok(value) = clipboard
                .read_value_future(gdk::FileList::static_type(), gtk::glib::Priority::DEFAULT)
                .await
            {
                // files copied in a file manager arrive as a uri list
                value
                    .get::<gdk::FileList>()
                    .ok()
                    .as_ref()
                    .and_then(pixbuf_from_file_list)
            } else {
                None
            };

            if let Some(pixbuf) = pixbuf {
                sender.input(SketchBoardInput::ImageSelected(pixbuf, position));
            }
        });
        ToolUpdateResult::Unmodified
    }

    fn handle_image_selected(
        &mut self,
        pixbuf: Pixbuf,
        placement: Option<ImagePlacement>,
    ) -> ToolUpdateResult {
        let (top_left, bottom_right) = self.image_bounds;

        // the image tool commits the image right away, so it does not need to
        // be the active one: pasting keeps the current tool selected
        self.tools
            .get(&Tools::Image)
            .borrow_mut()
            .handle_event(ToolEvent::ImageSelected(
                pixbuf,
                bottom_right - top_left,
                placement,
            ))
    }

    fn dispatch_key_shortcut_command(
        &mut self,
        command: ShortcutCommand,
        sender: ComponentSender<Self>,
        active_tool_result: ToolUpdateResult,
    ) -> ToolUpdateResult {
        match command {
            ShortcutCommand::SelectTool(tool) => {
                sender.input(SketchBoardInput::ToolbarEvent(ToolbarEvent::ToolSelected(
                    tool,
                )));
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::ToolSwitchShortcut(tool));
                ToolUpdateResult::RedrawAndStopPropagation
            }
            ShortcutCommand::SelectColorIndex(index) => {
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::ColorSwitchShortcut(index));
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::SelectSize(preset) => {
                sender.input(SketchBoardInput::ToolbarEvent(
                    ToolbarEvent::SizePresetSelected(preset),
                ));
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::CycleSize => {
                let preset = self
                    .style
                    .matching_preset()
                    .unwrap_or(SizePreset::Medium)
                    .cycled();
                sender.input(SketchBoardInput::ToolbarEvent(
                    ToolbarEvent::SizePresetSelected(preset),
                ));
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::FocusSize => {
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::FocusSizeShortcut);
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::ToggleFill => {
                sender.input(SketchBoardInput::ToolbarEvent(ToolbarEvent::ToggleFill));
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::ToggleRoundCaps => {
                sender.input(SketchBoardInput::ToolbarEvent(
                    ToolbarEvent::ToggleRoundCaps,
                ));
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::Undo => self.handle_undo(&sender),
            ShortcutCommand::Redo => self.handle_redo(&sender),
            ShortcutCommand::ToggleToolbars => self.handle_toggle_toolbars_display(sender),
            ShortcutCommand::ToggleSelectWithAnyTool => {
                self.handle_toggle_select_with_any_tool(&sender)
            }
            ShortcutCommand::RunAction(action) => {
                self.renderer.request_render(&[action]);
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::PasteImage => self.handle_paste_image(sender),
            ShortcutCommand::OpenGtkInspector => {
                gtk::Window::set_interactive_debugging(true);
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::ShowLog => {
                crate::ui::log_dialog::show_log_window();
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::PanLeft
            | ShortcutCommand::PanRight
            | ShortcutCommand::PanUp
            | ShortcutCommand::PanDown => {
                let pan_step_size = APP_CONFIG.read().pan_step_size();
                let (x, y) = match command {
                    ShortcutCommand::PanLeft => (-pan_step_size, 0.),
                    ShortcutCommand::PanRight => (pan_step_size, 0.),
                    ShortcutCommand::PanUp => (0., -pan_step_size),
                    ShortcutCommand::PanDown => (0., pan_step_size),
                    _ => (0., 0.),
                };
                self.renderer.set_drag_offset(Vec2D::new(x, y));
                self.renderer.store_last_offset();
                self.renderer.request_render(&[]);
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::Zoom(step_count) => {
                if step_count != 0 {
                    let zoom_factor = APP_CONFIG.read().zoom_factor();
                    let scale = if step_count > 0 {
                        zoom_factor.powi(step_count as i32)
                    } else {
                        (1.0 / zoom_factor).powi((-step_count) as i32)
                    };
                    self.renderer.set_pointer_offset_center();
                    self.renderer.set_zoom_scale(scale);
                    self.renderer.request_render(&[]);
                }
                ToolUpdateResult::Unmodified
            }
            ShortcutCommand::Scale(scale) => self.handle_scale(scale),
            ShortcutCommand::DeleteSelection => {
                let pointer_selection = self.pointer_tool.borrow().selected_index();
                if let Some(idx) = pointer_selection {
                    self.deselect(&sender);
                    self.renderer.set_hidden_drawable_index(None);
                    self.renderer.remove_drawable(idx);
                    // without the drawable, also without a deleted crop
                    self.emit_shape_dimensions(&sender, self.current_output_dimensions());
                    if let Some(previous_tool) = self.temporary_pointer_previous_tool {
                        self.switch_back_to_tool(previous_tool, &sender);
                    }
                    ToolUpdateResult::Redraw
                } else {
                    ToolUpdateResult::Unmodified
                }
            }
            ShortcutCommand::RaiseSelection => self.move_selection_layer(1),
            ShortcutCommand::LowerSelection => self.move_selection_layer(-1),
            ShortcutCommand::ClearAll => self.handle_clear_all(&sender),
            ShortcutCommand::RunConfiguredActions(trigger) => {
                if let ToolUpdateResult::Unmodified = active_tool_result {
                    let actions = match trigger {
                        ActionTrigger::Escape => APP_CONFIG.read().actions_on_escape(),
                        ActionTrigger::Enter => APP_CONFIG.read().actions_on_enter(),
                    };
                    self.renderer.request_render(&actions);
                }
                active_tool_result
            }
        }
    }

    fn update_pointer_tool_selection(&mut self, index: usize, refresh: bool) -> ToolUpdateResult {
        let Some(drawable) = self.renderer.get_drawable_clone(index) else {
            return ToolUpdateResult::Unmodified;
        };

        // Text/Marker anchors can depend on the latest draw pass. Schedule a post-render refresh
        // so the pointer selection can snap to the final geometry.
        if refresh && drawable.anchors_only_valid_after_redraw() {
            self.renderer.schedule_refresh_selection_after_render(index);
            return ToolUpdateResult::Unmodified;
        }

        self.pointer_tool
            .borrow_mut()
            .set_selection(index, drawable.as_ref());
        ToolUpdateResult::Redraw
    }

    fn emit_shape_dimensions(&self, sender: &ComponentSender<Self>, size: Vec2D) {
        sender
            .output_sender()
            .emit(SketchBoardOutput::DimensionsUpdate(size));
    }

    // Report what a save would produce, not the crop rectangle the same clip
    // render_native_resolution applies before it sizes the render target, so
    // the label and the file cannot disagree.
    fn current_output_dimensions(&self) -> Vec2D {
        self.renderer
            .find_drawable_index_by_mode(RenderingMode::Crop)
            .and_then(|index| self.renderer.get_drawable_anchors(index))
            .map(|(tl, br)| crop_rect_in_bounds((tl, br - tl), self.image_bounds).1)
            .unwrap_or(self.image_bounds.1)
    }

    // whether a click on an annotation selects it instead of starting to draw
    fn click_selects(&self) -> bool {
        self.active_tool_type() == Tools::Pointer || self.select_with_any_tool
    }

    fn update_mouse_cursor(&self, pos: Vec2D) {
        if self.click_selects() && !self.renderer.hit_test(pos).is_empty() {
            let cursor = self.pointer_tool.borrow().get_cursor("grab");
            self.renderer.set_cursor(cursor.as_ref());
        } else {
            self.renderer.set_cursor(None);
        }
    }
}

#[relm4::component(pub)]
impl Component for SketchBoard {
    type CommandOutput = ();
    type Input = SketchBoardInput;
    type Output = SketchBoardOutput;
    type Init = Pixbuf;

    view! {
        gtk::Box {
            add_css_class: "inner_box",
            #[local_ref]
            area -> FemtoVGArea {
                set_vexpand: true,
                set_hexpand: true,
                set_can_focus: true,
                set_focusable: true,

                add_controller = gtk::GestureDrag {
                        set_button: 0,
                        connect_drag_begin[sender] => move |controller, x, y| {
                            sender.input(SketchBoardInput::new_mouse_event(
                                MouseEventType::BeginDrag,
                                controller.current_button(),
                                1,
                                controller.current_event_state(),
                                Vec2D::new(x as f32, y as f32),
                                false,
                            ));

                        },
                        connect_drag_update[sender] => move |controller, x, y| {
                            sender.input(SketchBoardInput::new_mouse_event(
                                MouseEventType::UpdateDrag,
                                controller.current_button(),
                                1,
                                controller.current_event_state(),
                                Vec2D::new(x as f32, y as f32),
                                false,
                            ));
                        },
                        connect_drag_end[sender] => move |controller, x, y| {
                            sender.input(SketchBoardInput::new_mouse_event(
                                MouseEventType::EndDrag,
                                controller.current_button(),
                                1,
                                controller.current_event_state(),
                                Vec2D::new(x as f32, y as f32),
                                false
                            ));
                        }
                },

                add_controller = gtk::GestureClick {
                    set_button: 0,
                    connect_pressed[sender] => move |controller, n_pressed, x, y| {
                        sender.input(SketchBoardInput::new_mouse_event(
                            MouseEventType::Click,
                            controller.current_button(),
                            n_pressed,
                            controller.current_event_state(),
                            Vec2D::new(x as f32, y as f32),
                            false,
                        ));
                    },
                    connect_released[sender] => move |controller, n_released, x, y| {
                        sender.input(SketchBoardInput::new_mouse_event(
                            MouseEventType::Release,
                            controller.current_button(),
                            n_released,
                            controller.current_event_state(),
                            Vec2D::new(x as f32, y as f32),
                            true,
                        ));
                    }
                },

                add_controller = gtk::EventControllerScroll{
                    set_flags: gtk::EventControllerScrollFlags::VERTICAL
                        | gtk::EventControllerScrollFlags::HORIZONTAL,
                    connect_scroll[sender] => move |controller, dx, dy| {
                        let is_touchpad = controller
                            .current_event()
                            .and_then(|event| event.device())
                            .is_some_and(|device| {
                                matches!(device.source(), gtk::gdk::InputSource::Touchpad)
                            });

                        sender.input(SketchBoardInput::new_scroll_event(
                            dx,
                            dy,
                            controller.current_event_state(),
                            is_touchpad,
                        ));
                        relm4::gtk::glib::Propagation::Stop
                    },
                },

                add_controller = gtk::GestureZoom {
                    connect_begin[sender] => move |_, _| {
                        sender.input(SketchBoardInput::PinchStart);
                    },
                    connect_scale_changed[sender] => move |_, scale| {
                        sender.input(SketchBoardInput::PinchScale(scale as f32));
                    },
                    connect_end[sender] => move |_, _| {
                        sender.input(SketchBoardInput::PinchEnd);
                    },
                },

                add_controller = gtk::EventControllerKey {
                    connect_key_pressed[
                        sender,
                        im_context = model.im_context.clone(),
                        ime_enabled = model.ime_enabled.clone()] => move |controller, key, code, modifier | {
                        // for text tool we propagate to IME
                        if ime_enabled.get() {
                            im_context.focus_in();
                            if !im_context.filter_keypress(controller.current_event().unwrap()) {
                                sender.input(SketchBoardInput::new_key_event(KeyEventMsg::new(key, code, modifier, controller.group())));
                            }
                        } else {
                            sender.input(SketchBoardInput::new_key_event(KeyEventMsg::new(key, code, modifier, controller.group())));
                        }
                        relm4::gtk::glib::Propagation::Stop
                    },

                    connect_key_released[
                        sender,
                        im_context = model.im_context.clone(),
                        ime_enabled = model.ime_enabled.clone()] => move |controller, key, code, modifier | {
                        if ime_enabled.get() {
                            im_context.focus_in();
                            if !im_context.filter_keypress(controller.current_event().unwrap()) {
                                sender.input(SketchBoardInput::new_key_release_event(KeyEventMsg::new(key, code, modifier, controller.group())));
                            }
                        } else {
                            sender.input(SketchBoardInput::new_key_release_event(KeyEventMsg::new(key, code, modifier, controller.group())));
                        }
                    },
                },

                add_controller = gtk::EventControllerMotion {
                    connect_motion[sender] => move |controller, x, y| {
                        sender.input(SketchBoardInput::new_mouse_event(
                            MouseEventType::PointerPos,
                            0,
                            0,
                            controller.current_event_state(),
                            Vec2D::new(x as f32, y as f32),
                            false
                        ));
                    },
                    connect_leave[sender] => move |_| {
                        sender.input(SketchBoardInput::PointerLeft);
                    }
                }
            }
        },
    }

    fn update(&mut self, msg: SketchBoardInput, sender: ComponentSender<Self>, _root: &Self::Root) {
        let ime_should_be_enabled =
            self.active_tool_type() == Tools::Text && self.active_tool.borrow().input_enabled();

        if !self.ime_enabled.get() && ime_should_be_enabled {
            self.ime_enabled.set(true);
        } else if self.ime_enabled.get() && !ime_should_be_enabled {
            self.ime_enabled.set(false);
            self.im_context.focus_out();
        }

        let sender_for_post_commit = sender.clone();

        // handle resize ourselves, pass everything else to tool
        let sender_clone = sender.clone();
        let result = match msg {
            SketchBoardInput::InputEvent(mut ie) => {
                if let InputEvent::Mouse(me) = &ie
                    && me.type_ == MouseEventType::PointerPos
                {
                    // before handle_event_mouse_input rewrites pos to image coordinates
                    self.last_pointer_pos = Some(me.screen_pos);
                }
                if matches!(ie, InputEvent::Mouse(_)) {
                    // changes pos to local coords
                    ie.handle_event_mouse_input(&self.renderer);

                    let skip_default_mouse_handling = if let InputEvent::Mouse(me) = &ie {
                        // Alt+Scroll changes the layer of the selection instead of panning
                        me.type_ == MouseEventType::Scroll
                            && self.active_tool_type() == Tools::Pointer
                            && me.modifier.contains(ModifierType::ALT_MASK)
                    } else {
                        false
                    };

                    // handle right click and other things
                    if !skip_default_mouse_handling {
                        ie.handle_mouse_event(&self.renderer);
                    }
                    // change cursor if we are hovering over a drawable
                    if let InputEvent::Mouse(me) = ie
                        && let MouseEventType::PointerPos = me.type_
                        && me.modifier == ModifierType::empty()
                    {
                        self.update_mouse_cursor(me.pos);
                    }
                }

                if let InputEvent::Key(ke) = ie {
                    let active_tool_result = if ke.key == Key::Escape
                        && self.active_tool_type() == Tools::Pointer
                        && self.pointer_tool.borrow().selected_index().is_some()
                    {
                        self.deselect(&sender);
                        self.renderer.set_hidden_drawable_index(None);
                        self.emit_shape_dimensions(&sender, self.current_output_dimensions());
                        ToolUpdateResult::Redraw
                    } else {
                        self.active_tool
                            .borrow_mut()
                            .handle_event(ToolEvent::Input(ie.clone()))
                    };

                    match active_tool_result {
                        ToolUpdateResult::StopPropagation
                        | ToolUpdateResult::RedrawAndStopPropagation => active_tool_result,
                        ToolUpdateResult::Unmodified => {
                            if let Some(command) =
                                self.shortcut_registry.get_command_for_key_event(&ke)
                            {
                                self.dispatch_key_shortcut_command(
                                    command,
                                    sender,
                                    active_tool_result,
                                )
                            } else {
                                active_tool_result
                            }
                        }
                        _ => active_tool_result,
                    }
                } else if let InputEvent::Mouse(me) = ie {
                    self.handle_pointer_tool_click(&me, &sender.clone())
                } else {
                    if let InputEvent::Mouse(me) = &ie
                        && matches!(me.type_, MouseEventType::Click | MouseEventType::BeginDrag)
                    {
                        self.renderer.grab_focus();
                    }

                    ie.handle_event_mouse_input(&self.renderer);

                    // other things like input for text tool
                    self.active_tool
                        .borrow_mut()
                        .handle_event(ToolEvent::Input(ie.clone()))
                }
            }
            SketchBoardInput::PinchStart => {
                self.pinch_last_scale = 1.0;
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::PinchScale(scale) => {
                if scale.is_finite() && scale > 0.0 && self.pinch_last_scale > 0.0 {
                    let factor = scale / self.pinch_last_scale;
                    if factor.is_finite() && factor > 0.0 {
                        self.renderer.set_pointer_offset_center();
                        self.renderer.set_zoom_scale(factor);
                        self.renderer.request_render(&[]);
                    }
                    self.pinch_last_scale = scale;
                }
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::PinchEnd => {
                self.pinch_last_scale = 1.0;
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::NudgeSelection(delta) => {
                let selected_index = self.pointer_tool.borrow().selected_index();
                if let Some(index) = selected_index {
                    if let Some(mut drawable) = self.renderer.get_drawable_clone(index) {
                        drawable.translate(delta);
                        let is_crop =
                            drawable.get_rendering_mode() == crate::tools::RenderingMode::Crop;
                        self.renderer.replace_drawable(index, drawable);
                        if is_crop {
                            self.emit_shape_dimensions(&sender, self.current_output_dimensions());
                        }
                        self.update_pointer_tool_selection(index, false);
                        ToolUpdateResult::Redraw
                    } else {
                        ToolUpdateResult::Unmodified
                    }
                } else {
                    ToolUpdateResult::Unmodified
                }
            }
            SketchBoardInput::RefreshSelectionBounds(index) => {
                self.update_pointer_tool_selection(index, false)
            }
            SketchBoardInput::RefreshMouseCursor(pos) => {
                self.update_mouse_cursor(pos);
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::ToolbarEvent(toolbar_event) => {
                self.handle_toolbar_event(toolbar_event, sender)
            }
            SketchBoardInput::ImageSelected(pixbuf, pos) => {
                let placement = pos.map(|pos| {
                    ImagePlacement::Center(self.renderer.abs_canvas_to_image_coordinates(pos))
                });
                self.handle_image_selected(pixbuf, placement)
            }
            SketchBoardInput::ImagePlaced(pixbuf, placement) => {
                self.handle_image_selected(pixbuf, Some(placement))
            }
            SketchBoardInput::PointerLeft => {
                self.last_pointer_pos = None;
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::RenderResult(img, action) => {
                self.handle_render_result(img, action, sender);
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::RenderResultFollowup(pix_buf, action, filename) => {
                if filename.is_some() {
                    *self.last_saved_filepath.borrow_mut() = filename;
                }
                self.handle_render_result_with_pixbuf(pix_buf, action, sender);
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::CommitEvent(txt) => {
                self.handle_text_commit(txt, sender);
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::Refresh => ToolUpdateResult::Redraw,
            SketchBoardInput::Exit => {
                self.handle_exit();
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::ScaleFactorChanged => {
                self.renderer.resize(0, 0);
                ToolUpdateResult::Redraw
            }
            SketchBoardInput::ShapeDimensionsUpdate(size) => {
                self.emit_shape_dimensions(&sender, size);
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::OutputDimensionsUpdate => {
                self.emit_shape_dimensions(&sender, self.current_output_dimensions());
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::LineDimensionsUpdate(delta) => {
                sender
                    .output_sender()
                    .emit(SketchBoardOutput::LineDimensionsUpdate(delta));
                ToolUpdateResult::Unmodified
            }
            SketchBoardInput::Output(output) => {
                sender.output_sender().emit(output);
                ToolUpdateResult::Unmodified
            }
        };

        let editing = self.active_tool.borrow().active();
        if editing != self.tool_edit_mode {
            self.tool_edit_mode = editing;
            // An edit that ends without a commit, such as an emptied text, also returns to
            // the pointer. The commit case is handled below, after the drawable is committed.
            if !editing
                && self.return_to_pointer_after_text_commit
                && !matches!(result, ToolUpdateResult::Commit(_))
            {
                self.return_to_pointer_after_text_commit = false;
                let _ = self.handle_toolbar_event(
                    ToolbarEvent::ToolSelected(Tools::Pointer),
                    sender_clone.clone(),
                );
            }
            sender_clone
                .output_sender()
                .emit(SketchBoardOutput::ToolEditingChanged(editing));
        }

        match result {
            ToolUpdateResult::Commit(drawable) => {
                if self.is_drawable_too_small(drawable.as_ref()) {
                    self.refresh_screen();
                    return;
                };
                let auto_select = APP_CONFIG.read().auto_select();

                // commit first, so the index of the new drawable is the last one
                let selection = auto_select.then(|| drawable.clone_box());
                self.renderer.commit(drawable);

                // after the commit, so a new crop is included; queued after any
                // live drag update so the final display is authoritative
                sender_clone.input(SketchBoardInput::ShapeDimensionsUpdate(
                    self.current_output_dimensions(),
                ));

                if let Some(selection) = selection {
                    if let Some(index) = self.renderer.last_drawable_index() {
                        self.pointer_tool
                            .borrow_mut()
                            .set_selection(index, selection.as_ref());
                    }

                    if self.active_tool_type() != Tools::Pointer {
                        let previous_tool = self.active_tool_type();
                        let _ = self.handle_toolbar_event(
                            ToolbarEvent::ToolSelected(Tools::Pointer),
                            sender_for_post_commit.clone(),
                        );
                        sender_for_post_commit
                            .output_sender()
                            .emit(SketchBoardOutput::ToolSwitchShortcut(Tools::Pointer));
                        self.temporary_pointer_previous_tool = Some(previous_tool);
                    }
                } else {
                    self.deselect(&sender_for_post_commit);
                }

                if APP_CONFIG.read().auto_copy() {
                    self.renderer.request_render(&[Action::SaveToClipboard]);
                }

                if self.return_to_pointer_after_text_commit
                    && self.active_tool_type() == Tools::Text
                {
                    self.return_to_pointer_after_text_commit = false;
                    let _ = self.handle_toolbar_event(
                        ToolbarEvent::ToolSelected(Tools::Pointer),
                        sender_for_post_commit,
                    );
                    if let Some(index) = self.renderer.last_drawable_index() {
                        self.update_pointer_tool_selection(index, true);
                    }
                }

                self.refresh_screen();
            }
            ToolUpdateResult::ReplaceDrawable(index, drawable) => {
                let is_crop = drawable.get_rendering_mode() == RenderingMode::Crop;
                self.renderer.replace_drawable(index, drawable);
                if is_crop {
                    sender_clone.input(SketchBoardInput::ShapeDimensionsUpdate(
                        self.current_output_dimensions(),
                    ));
                }
                self.update_pointer_tool_selection(index, true);
                self.refresh_screen();
            }
            ToolUpdateResult::Unmodified | ToolUpdateResult::StopPropagation => (),
            ToolUpdateResult::Redraw | ToolUpdateResult::RedrawAndStopPropagation => {
                self.refresh_screen()
            }
        };

        // a selection can start or end in many ways, e.g. by an auto select
        self.emit_style_scope(&sender_clone);
    }

    fn init(
        image: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = APP_CONFIG.read();
        let tools = ToolsManager::new();

        let image_bounds = (
            Vec2D::zero(),
            Vec2D::new(image.width() as f32, image.height() as f32),
        );

        let im_context = gtk::IMMulticontext::new();

        let text_tool = tools.get_text_tool();

        let initial_ime_enabled =
            config.initial_tool() == Tools::Text && text_tool.borrow().input_enabled();

        let pointer_tool = tools.get_pointer_tool();

        let text_tool = tools.get_text_tool();

        let mut model = Self {
            renderer: FemtoVGArea::default(),
            image_bounds,
            ime_enabled: Rc::new(Cell::new(initial_ime_enabled)),
            shortcut_registry: ShortcutRegistry::from_config(),
            active_tool: tools.get(&config.initial_tool()),
            tool_edit_mode: false,
            style: config.style_for(config.initial_tool()),
            shared_style: config.style(),
            style_scope: None,
            tool_styles: HashMap::new(),
            pointer_layer_scroll_accumulator: 0.0,
            pinch_last_scale: 1.0,
            pointer_tool,
            text_tool,
            return_to_pointer_after_text_commit: false,
            temporary_pointer_previous_tool: None,
            select_with_any_tool: config.select_with_any_tool(),
            tools,
            im_context,
            last_saved_filepath: RefCell::new(None),
            last_pointer_pos: None,
        };

        // the other tools get their style when switching to them
        model
            .active_tool
            .borrow_mut()
            .handle_event(ToolEvent::StyleChanged(model.style));

        let area = &mut model.renderer;
        area.init(
            sender.input_sender().clone(),
            model.active_tool.clone(),
            image,
        );

        let widgets = view_output!();

        model.im_context.set_client_widget(Some(&model.renderer));
        model.im_context.set_use_preedit(true);

        if let Ok(module) = std::env::var("GTK_IM_MODULE")
            && (module.eq_ignore_ascii_case("fcitx") || module.eq_ignore_ascii_case("fcitx5"))
        {
            model.im_context.set_context_id(Some("fcitx"));
        }

        {
            let sender = sender.input_sender().clone();
            model.im_context.connect_commit(move |_cx, txt| {
                sender.emit(SketchBoardInput::new_commit_event(TextEventMsg::Commit(
                    txt.to_string(),
                )));
            });
        }

        {
            let sender = sender.input_sender().clone();
            model.im_context.connect_preedit_changed(move |cx| {
                let (text, attrs, cursor) = cx.preedit_string();
                let cursor_chars = if cursor >= 0 {
                    Some(cursor as usize)
                } else {
                    None
                };
                let spans = spans_from_pango_attrs(text.as_str(), Some(attrs));
                sender.emit(SketchBoardInput::new_commit_event(TextEventMsg::Preedit {
                    text: text.to_string(),
                    cursor_chars,
                    spans,
                }));
            });
        }

        {
            let sender = sender.input_sender().clone();
            model.im_context.connect_preedit_end(move |_cx| {
                sender.emit(SketchBoardInput::new_commit_event(TextEventMsg::PreeditEnd));
            });
        }

        let focus_controller = gtk::EventControllerFocus::new();
        {
            let im_context = model.im_context.clone();
            focus_controller.connect_enter(move |_| {
                im_context.focus_in();
            });
        }
        {
            let im_context = model.im_context.clone();
            focus_controller.connect_leave(move |_| {
                im_context.focus_out();
            });
        }
        model.renderer.add_controller(focus_controller);

        let widget_ref: gtk::Widget = model.renderer.clone().upcast();
        let mut tool = model.active_tool.borrow_mut();

        tool.set_im_context(Some(crate::tools::InputContext {
            im_context: model.im_context.clone(),
            widget: widget_ref,
        }));
        tool.set_sender(sender.input_sender().clone());

        if tool.get_tool_type() == Tools::Crop {
            tool.set_image_size(image_bounds.1);
        }

        drop(tool);

        let error_count = crate::configuration::config_error_count();
        if error_count > 0 {
            let sc = if let Some(s) = keybindings::ShortcutRegistry::from_config()
                .get_binding_for_command(ShortcutCommand::ShowLog)
            {
                format!(" ({})", s)
            } else {
                "".into()
            };
            log_with_severity(
            format!(
                "{} error{} occurred during configuration loading, please start from terminal or use log viewer{} to retrieve error messages.",
                error_count,
                if error_count == 1 { "" } else { "s" },
                sc
            ).as_str(), LogLevel::Warn, LogSeverity::High);
        }
        ComponentParts { model, widgets }
    }
}

impl KeyEventMsg {
    pub fn new(key: Key, code: u32, modifier: ModifierType, layout: u32) -> Self {
        let (shortcut_key, fallback_key) = keybindings::shortcut_keys(key, code, layout);
        Self {
            key,
            code,
            modifier,
            shortcut_key,
            fallback_key,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MouseButton, SketchBoard};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock before Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!("satty-{name}-{nanos}"));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn extra_mouse_buttons_are_not_the_left_button() {
        assert_eq!(MouseButton::from(0), MouseButton::Primary);
        assert_eq!(MouseButton::from(1), MouseButton::Primary);
        assert_eq!(MouseButton::from(2), MouseButton::Middle);
        assert_eq!(MouseButton::from(3), MouseButton::Secondary);
        for button in [8, 9] {
            assert_eq!(MouseButton::from(button), MouseButton::Other);
        }
    }

    #[test]
    fn save_as_initial_dir_uses_remembered_existing_directory() {
        let temp = TempDir::new("remembered-dir");
        let remembered_dir = temp.path().join("remembered");
        let fallback_dir = temp.path().join("fallback");
        fs::create_dir_all(&remembered_dir).expect("create remembered dir");
        fs::create_dir_all(&fallback_dir).expect("create fallback dir");

        let state_file = temp.path().join("state").join("save_as_last_dir");
        fs::create_dir_all(state_file.parent().expect("state parent")).expect("create state dir");
        fs::write(&state_file, remembered_dir.to_string_lossy().as_bytes())
            .expect("write state file");

        let initial_dir = SketchBoard::save_as_initial_dir(
            Some(&state_file),
            Some(&fallback_dir.join("screenshot.png")),
        );

        assert_eq!(initial_dir, Some(remembered_dir));
    }

    #[test]
    fn save_as_initial_dir_falls_back_when_remembered_directory_is_invalid() {
        let temp = TempDir::new("invalid-remembered-dir");
        let fallback_dir = temp.path().join("fallback");
        fs::create_dir_all(&fallback_dir).expect("create fallback dir");

        let state_file = temp.path().join("save_as_last_dir");
        fs::write(
            &state_file,
            temp.path().join("missing").to_string_lossy().as_bytes(),
        )
        .expect("write invalid state file");

        let initial_dir = SketchBoard::save_as_initial_dir(
            Some(&state_file),
            Some(&fallback_dir.join("screenshot.png")),
        );

        assert_eq!(initial_dir, Some(fallback_dir));
    }

    #[test]
    fn save_as_initial_dir_handles_missing_state_and_output_path() {
        let initial_dir = SketchBoard::save_as_initial_dir(None, None);

        assert_eq!(initial_dir, None);
    }

    #[test]
    fn remember_save_as_dir_creates_state_file() {
        let temp = TempDir::new("remember-save-as-dir");
        let saved_dir = temp.path().join("saved");
        fs::create_dir_all(&saved_dir).expect("create saved dir");
        let state_dir = temp.path().join("state");
        fs::create_dir_all(&state_dir).expect("create state dir");
        let state_file = state_dir.join("save_as_last_dir");

        SketchBoard::write_save_as_last_dir(&state_file, &saved_dir.join("image.png"));

        let remembered_dir = fs::read_to_string(state_file).expect("read state file");
        assert_eq!(remembered_dir, saved_dir.to_string_lossy());
    }

    #[test]
    fn write_save_as_last_dir_ignores_unwritable_state_path() {
        let temp = TempDir::new("unwritable-state-path");
        let saved_dir = temp.path().join("saved");
        fs::create_dir_all(&saved_dir).expect("create saved dir");

        SketchBoard::write_save_as_last_dir(temp.path(), &saved_dir.join("image.png"));
    }
}
