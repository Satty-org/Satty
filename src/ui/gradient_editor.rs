//! Editor for the gradient of the style: a bar showing the gradient with a
//! handle per stop below it, as known from common graphics software.
//!
//! - click a handle to select its stop, drag it to move it
//! - click the bar to add a stop
//! - drag a handle away from the bar to remove its stop

use std::{cell::RefCell, f64::consts::PI, rc::Rc};

use relm4::gtk::{
    self, ColorChooserDialog, ResponseType,
    cairo::{self, LinearGradient},
    gdk::RGBA,
    prelude::*,
};

use crate::{
    configuration::APP_CONFIG,
    style::{Color, Gradient},
};

const WIDTH: i32 = 300;
const BAR_HEIGHT: f64 = 28.0;
const HANDLE_HEIGHT: f64 = 22.0;
const HANDLE_WIDTH: f64 = 14.0;
/// space left and right of the bar, so the handles of the outermost stops fit
const MARGIN: f64 = HANDLE_WIDTH / 2.0 + 2.0;
/// a handle dragged this far away from the bar removes its stop
const REMOVE_DISTANCE: f64 = 45.0;
const CHECKER_SIZE: f64 = 7.0;

struct State {
    gradient: Gradient,
    selected: usize,
    /// position of the dragged stop when the drag began
    drag_origin: Option<f32>,
    /// the dragged stop is far enough from the bar to be removed on release
    removing: bool,
    /// set while the widgets are updated from the state, their change
    /// handlers then do nothing
    syncing: bool,
}

#[derive(Clone)]
pub struct GradientEditor {
    state: Rc<RefCell<State>>,
    on_change: Rc<dyn Fn(Gradient)>,
    popover: gtk::Popover,
    area: gtk::DrawingArea,
    preview: gtk::DrawingArea,
    position_spin: gtk::SpinButton,
    remove_button: gtk::Button,
    stop_color: gtk::DrawingArea,
}

impl GradientEditor {
    /// `on_change` is called with the gradient whenever it is edited.
    pub fn new(gradient: Gradient, on_change: impl Fn(Gradient) + 'static) -> Self {
        let state = Rc::new(RefCell::new(State {
            gradient,
            selected: 0,
            drag_origin: None,
            removing: false,
            syncing: false,
        }));

        let area = gtk::DrawingArea::builder()
            .content_width(WIDTH)
            .content_height((BAR_HEIGHT + HANDLE_HEIGHT) as i32)
            .build();
        let preview = gtk::DrawingArea::builder()
            .content_width(16)
            .content_height(16)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let stop_color = gtk::DrawingArea::builder()
            .content_width(22)
            .content_height(22)
            .valign(gtk::Align::Center)
            .tooltip_text("Color of the selected stop")
            .build();
        let position_spin = gtk::SpinButton::with_range(0.0, 100.0, 1.0);
        position_spin.set_tooltip_text(Some("Position of the selected stop in percent"));
        let remove_button = gtk::Button::builder()
            .label("Remove")
            .tooltip_text("Remove the selected stop")
            .build();
        let popover = gtk::Popover::builder()
            // stays open while the color dialog is shown and while drawing,
            // so the gradient can be tried out and adjusted
            .autohide(false)
            .position(gtk::PositionType::Top)
            .build();

        let editor = Self {
            state,
            on_change: Rc::new(on_change),
            popover,
            area,
            preview,
            position_spin,
            remove_button,
            stop_color,
        };
        editor.build();
        editor.sync_widgets();
        editor
    }

    /// A small picture of the gradient for the toolbar button.
    pub fn preview(&self) -> &gtk::DrawingArea {
        &self.preview
    }

    pub fn gradient(&self) -> Gradient {
        self.state.borrow().gradient
    }

    /// Shows `gradient` without reporting a change.
    pub fn set_gradient(&self, gradient: Gradient) {
        {
            let mut state = self.state.borrow_mut();
            if state.gradient == gradient {
                return;
            }
            state.gradient = gradient;
            state.selected = state.selected.min(gradient.stops().len() - 1);
        }
        self.sync_widgets();
    }

    /// Opens the editor above `parent`, or closes it if it is open.
    pub fn toggle(&self, parent: &impl IsA<gtk::Widget>) {
        if self.popover.is_visible() {
            self.popover.popdown();
            return;
        }
        if self.popover.parent().is_none() {
            self.popover.set_parent(parent);
        }
        self.popover.popup();
    }

    pub fn close(&self) {
        self.popover.popdown();
    }

    fn build(&self) {
        let state = self.state.clone();
        self.area
            .set_draw_func(move |_, cr, width, _| draw_editor(cr, width as f64, &state.borrow()));

        let state = self.state.clone();
        self.preview.set_draw_func(move |_, cr, width, height| {
            draw_gradient(
                cr,
                0.0,
                0.0,
                width as f64,
                height as f64,
                3.0,
                &state.borrow().gradient,
            );
        });

        let state = self.state.clone();
        self.stop_color.set_draw_func(move |_, cr, width, height| {
            let state = state.borrow();
            let color = state.gradient.stops()[state.selected].color;
            draw_checkerboard(cr, 0.0, 0.0, width as f64, height as f64, 4.0);
            set_source_color(cr, color);
            cr.paint().ok();
        });

        let drag = gtk::GestureDrag::new();
        let editor = self.clone();
        drag.connect_drag_begin(move |_, x, y| editor.drag_begin(x, y));
        let editor = self.clone();
        drag.connect_drag_update(move |_, dx, dy| editor.drag_update(dx, dy));
        let editor = self.clone();
        drag.connect_drag_end(move |_, _, _| editor.drag_end());
        self.area.add_controller(drag);

        let editor = self.clone();
        self.position_spin.connect_value_changed(move |spin| {
            if editor.state.borrow().syncing {
                return;
            }
            let position = spin.value() as f32 / 100.0;
            editor.change(|state| {
                (state.gradient, state.selected) =
                    state.gradient.with_stop_moved(state.selected, position);
            });
        });

        let editor = self.clone();
        self.remove_button.connect_clicked(move |_| {
            editor.change(|state| {
                if let Some(gradient) = state.gradient.with_stop_removed(state.selected) {
                    state.gradient = gradient;
                    state.selected = state.selected.min(gradient.stops().len() - 1);
                }
            });
        });

        let reverse_button = gtk::Button::builder()
            .label("Reverse")
            .tooltip_text("Reverse the direction of the gradient")
            .build();
        let editor = self.clone();
        reverse_button.connect_clicked(move |_| {
            editor.change(|state| {
                state.selected = state.gradient.stops().len() - 1 - state.selected;
                state.gradient = state.gradient.reversed();
            });
        });

        // colors for the selected stop: the palette and a dialog for any other
        let colors = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        colors.append(&self.stop_color);
        colors.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        let palette = APP_CONFIG.read().color_palette().palette().to_vec();
        for color in palette {
            let swatch = gtk::DrawingArea::builder()
                .content_width(16)
                .content_height(16)
                .build();
            swatch.set_draw_func(move |_, cr, _, _| {
                set_source_color(cr, color);
                cr.paint().ok();
            });
            let button = gtk::Button::builder()
                .child(&swatch)
                .has_frame(false)
                .build();
            let editor = self.clone();
            button.connect_clicked(move |_| editor.set_selected_color(color));
            colors.append(&button);
        }
        let custom_button = gtk::Button::builder()
            .icon_name("color-regular")
            .has_frame(false)
            .tooltip_text("Pick another color for the selected stop")
            .build();
        let editor = self.clone();
        custom_button.connect_clicked(move |button| editor.show_color_dialog(button));
        colors.append(&custom_button);

        let stop_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        stop_row.append(&gtk::Label::new(Some("Position")));
        stop_row.append(&self.position_spin);
        stop_row.append(&gtk::Label::new(Some("%")));
        let spacer = gtk::Box::builder().hexpand(true).build();
        stop_row.append(&spacer);
        stop_row.append(&self.remove_button);
        stop_row.append(&reverse_button);

        let hint = gtk::Label::builder()
            .label("Click the bar to add a stop, drag a stop away to remove it.")
            .xalign(0.0)
            .build();
        hint.add_css_class("dim-label");
        hint.add_css_class("caption");

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        content.append(&self.area);
        content.append(&hint);
        content.append(&colors);
        content.append(&stop_row);
        self.popover.set_child(Some(&content));
    }

    /// Applies `edit` to the state, updates the widgets and reports the
    /// gradient if it changed.
    fn change(&self, edit: impl FnOnce(&mut State)) {
        let (before, after) = {
            let mut state = self.state.borrow_mut();
            let before = state.gradient;
            edit(&mut state);
            (before, state.gradient)
        };
        self.sync_widgets();
        if before != after {
            (self.on_change)(after);
        }
    }

    fn sync_widgets(&self) {
        let (position, removable) = {
            let mut state = self.state.borrow_mut();
            state.syncing = true;
            let stops = state.gradient.stops();
            (stops[state.selected].position, stops.len() > 2)
        };
        self.position_spin.set_value((position * 100.0) as f64);
        self.remove_button.set_sensitive(removable);
        self.state.borrow_mut().syncing = false;

        self.area.queue_draw();
        self.preview.queue_draw();
        self.stop_color.queue_draw();
    }

    fn set_selected_color(&self, color: Color) {
        self.change(|state| {
            state.gradient = state.gradient.with_stop_color(state.selected, color);
        });
    }

    /// Width of the bar without the margins.
    fn track_width(&self) -> f64 {
        (self.area.width() as f64 - 2.0 * MARGIN).max(1.0)
    }

    fn drag_begin(&self, x: f64, y: f64) {
        let track_width = self.track_width();
        let position = (((x - MARGIN) / track_width) as f32).clamp(0.0, 1.0);
        self.change(|state| {
            let stops = state.gradient.stops();
            // the nearest handle; of stops at the same place the last one, it is drawn on top
            let nearest = stops
                .iter()
                .enumerate()
                .map(|(i, stop)| (i, (MARGIN + stop.position as f64 * track_width - x).abs()))
                .filter(|&(_, distance)| distance <= HANDLE_WIDTH / 2.0 + 2.0)
                .min_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));

            // a click on the bar adds a stop, unless it is on the top of a handle
            let on_bar = y < BAR_HEIGHT - 4.0;
            if let Some((index, _)) = nearest.filter(|_| !on_bar) {
                state.selected = index;
            } else if let Some((gradient, index)) = state.gradient.with_stop_added(position) {
                state.gradient = gradient;
                state.selected = index;
            } else if let Some((index, _)) = nearest {
                // the gradient is full
                state.selected = index;
            } else {
                return;
            }
            state.drag_origin = Some(state.gradient.stops()[state.selected].position);
            state.removing = false;
        });
    }

    fn drag_update(&self, dx: f64, dy: f64) {
        let track_width = self.track_width();
        self.change(|state| {
            let Some(origin) = state.drag_origin else {
                return;
            };
            state.removing = dy.abs() > REMOVE_DISTANCE && state.gradient.stops().len() > 2;
            let position = origin + (dx / track_width) as f32;
            (state.gradient, state.selected) =
                state.gradient.with_stop_moved(state.selected, position);
        });
    }

    fn drag_end(&self) {
        self.change(|state| {
            if state.drag_origin.take().is_some()
                && std::mem::take(&mut state.removing)
                && let Some(gradient) = state.gradient.with_stop_removed(state.selected)
            {
                state.gradient = gradient;
                state.selected = state.selected.min(gradient.stops().len() - 1);
            }
        });
    }

    fn show_color_dialog(&self, button: &gtk::Button) {
        let current: RGBA = {
            let state = self.state.borrow();
            state.gradient.stops()[state.selected].color.into()
        };
        let mut builder = ColorChooserDialog::builder()
            .modal(true)
            .title("Choose Color")
            .hide_on_close(true)
            .rgba(&current);
        if let Some(window) = button.root().and_downcast::<gtk::Window>() {
            builder = builder.transient_for(&window);
        }
        let dialog = builder.build();
        dialog.set_use_alpha(true);

        let editor = self.clone();
        dialog.connect_response(move |dialog, response| {
            if response == ResponseType::Ok {
                editor.set_selected_color(dialog.rgba().into());
            }
            dialog.hide();
        });
        dialog.show();
    }
}

fn set_source_color(cr: &cairo::Context, color: Color) {
    let (r, g, b, a) = color.to_rgba_f64();
    cr.set_source_rgba(r, g, b, a);
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -PI / 2.0, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        PI / 2.0,
    );
    cr.arc(x + radius, y + height - radius, radius, PI / 2.0, PI);
    cr.arc(x + radius, y + radius, radius, PI, 1.5 * PI);
    cr.close_path();
}

/// The pattern behind transparent colors.
fn draw_checkerboard(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, size: f64) {
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.rectangle(x, y, width, height);
    cr.fill().ok();
    cr.set_source_rgb(0.75, 0.75, 0.75);
    let (columns, rows) = ((width / size).ceil() as i32, (height / size).ceil() as i32);
    for row in 0..rows {
        for column in (row % 2..columns).step_by(2) {
            let (cx, cy) = (x + column as f64 * size, y + row as f64 * size);
            cr.rectangle(cx, cy, size.min(x + width - cx), size.min(y + height - cy));
        }
    }
    cr.fill().ok();
}

fn draw_gradient(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
    gradient: &Gradient,
) {
    cr.save().ok();
    rounded_rect(cr, x, y, width, height, radius);
    cr.clip();
    draw_checkerboard(cr, x, y, width, height, CHECKER_SIZE);
    let pattern = LinearGradient::new(x, 0.0, x + width, 0.0);
    for stop in gradient.stops() {
        let (r, g, b, a) = stop.color.to_rgba_f64();
        pattern.add_color_stop_rgba(stop.position as f64, r, g, b, a);
    }
    cr.set_source(&pattern).ok();
    cr.paint().ok();
    cr.restore().ok();
}

fn draw_editor(cr: &cairo::Context, width: f64, state: &State) {
    let track_width = (width - 2.0 * MARGIN).max(1.0);
    draw_gradient(
        cr,
        MARGIN,
        0.0,
        track_width,
        BAR_HEIGHT - 4.0,
        4.0,
        &state.gradient,
    );

    // the selected handle last, so it is on top of the others
    let stops = state.gradient.stops();
    let order = (0..stops.len())
        .filter(|&i| i != state.selected)
        .chain([state.selected]);
    for index in order {
        let stop = stops[index];
        let selected = index == state.selected;
        let x = MARGIN + stop.position as f64 * track_width;
        let top = BAR_HEIGHT - 4.0;
        let box_top = top + 6.0;
        let half = HANDLE_WIDTH / 2.0;

        // a pointer to the bar on a box in the color of the stop
        cr.new_path();
        cr.move_to(x, top);
        cr.line_to(x + half, box_top);
        cr.line_to(x + half, box_top + HANDLE_WIDTH);
        cr.line_to(x - half, box_top + HANDLE_WIDTH);
        cr.line_to(x - half, box_top);
        cr.close_path();

        let alpha = if selected && state.removing { 0.3 } else { 1.0 };
        cr.set_source_rgba(1.0, 1.0, 1.0, alpha);
        cr.fill_preserve().ok();
        let (r, g, b, a) = stop.color.to_rgba_f64();
        cr.set_source_rgba(r, g, b, a * alpha);
        cr.fill_preserve().ok();

        // visible on dark and on light themes: a light ring in a dark one
        cr.set_line_width(if selected { 4.0 } else { 3.0 });
        cr.set_source_rgba(0.1, 0.1, 0.1, alpha);
        cr.stroke_preserve().ok();
        cr.set_line_width(if selected { 2.0 } else { 1.0 });
        if selected {
            cr.set_source_rgba(1.0, 1.0, 1.0, alpha);
        } else {
            cr.set_source_rgba(0.6, 0.6, 0.6, alpha);
        }
        cr.stroke().ok();
    }
}
