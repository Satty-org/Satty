use anyhow::Result;
use glow::HasContext;
use std::{
    cell::{RefCell, RefMut},
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
    num::NonZeroU32,
    path::PathBuf,
    rc::Rc,
};

use femtovg::{
    Canvas, FontId, ImageFlags, ImageSource, Paint, Path, PixelFormat, RenderTarget, Transform2D,
    imgref::{Img, ImgVec},
    renderer,
    rgb::RGBA8,
};
use fontconfig::Fontconfig;
use gtk::{glib, prelude::*, subclass::prelude::*};
use relm4::gtk::gdk_pixbuf::Pixbuf;
use relm4::{Sender, gtk};
use resource::resource;

use super::{font_stack, set_font_stack};
use crate::logging::{LogSeverity, log_with_severity};
use crate::{
    APP_CONFIG,
    configuration::Action,
    epoxy,
    logging::{LogLevel, log},
    math::Vec2D,
    sketch_board::SketchBoardInput,
    tools::{Drawable, RenderingMode, Tool, Tools, spotlight::render_spotlights},
};

const TRANSPARENCY_SQUARE_SIZE: usize = 64;

#[derive(Default)]
pub struct FemtoVGArea {
    canvas: RefCell<Option<femtovg::Canvas<femtovg::renderer::OpenGl>>>,
    font: RefCell<Option<FontId>>,
    inner: RefCell<Option<FemtoVgAreaMut>>,
    request_render: RefCell<Option<Vec<Action>>>,
    post_render_refresh_selection: RefCell<Option<usize>>,
    sender: RefCell<Option<Sender<SketchBoardInput>>>,
}

pub struct FemtoVgAreaMut {
    source_image: Option<Rc<ImgVec<RGBA8>>>,
    background_image: Pixbuf,
    background_image_id_aliased: Option<femtovg::ImageId>,
    background_image_id_noaliasing: Option<femtovg::ImageId>,
    transparent_background_id: Option<femtovg::ImageId>,
    // background with blur/pixelate applied, as source for the blur spotlight: (image, content key)
    spotlight_source: Option<(femtovg::ImageId, u64)>,
    active_tool: Rc<RefCell<dyn Tool>>,
    scale_factor: f32,
    offset: Vec2D,
    drawables: Vec<Box<dyn Drawable>>,
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    zoom_scale: f32,
    last_scale: f32,
    pointer_offset: Vec2D,
    last_offset: Vec2D,
    drag_offset: Vec2D,
    is_drag: bool,
    is_reset: bool,
    hidden_drawable_index: Option<usize>,
}

enum HistoryEntry {
    Drawable(Box<dyn Drawable>),
    ClearAll(Vec<Box<dyn Drawable>>),
    Replace {
        index: usize,
        old: Box<dyn Drawable>,
    },
    Remove {
        index: usize,
        old: Box<dyn Drawable>,
    },
    UpdateIndex {
        index: usize,
        new_index: usize,
    },
}

#[glib::object_subclass]
impl ObjectSubclass for FemtoVGArea {
    const NAME: &'static str = "FemtoVGArea";
    type Type = super::FemtoVGArea;
    type ParentType = gtk::GLArea;
}

impl ObjectImpl for FemtoVGArea {
    fn constructed(&self) {
        self.parent_constructed();
        let area = self.obj();
        area.set_has_stencil_buffer(true);
        area.queue_render();
    }
}

impl WidgetImpl for FemtoVGArea {
    fn realize(&self) {
        self.parent_realize();
    }
    fn unrealize(&self) {
        self.obj().make_current();
        self.canvas.borrow_mut().take();
        self.parent_unrealize();
    }
}

impl GLAreaImpl for FemtoVGArea {
    fn resize(&self, width: i32, height: i32) {
        self.ensure_canvas();

        let mut bc = self.canvas.borrow_mut();
        let canvas = bc.as_mut().unwrap(); // this unwrap is safe as long as we call "ensure_canvas" before

        let w = canvas.width();
        let h = canvas.height();

        canvas.set_size(
            if width == 0 { w } else { width as u32 },
            if height == 0 { h } else { height as u32 },
            self.obj().scale_factor() as f32,
        );

        // update scale factor
        self.inner()
            .as_mut()
            .expect("Did you call init before using FemtoVgArea?")
            .update_transformation(canvas);
    }

    fn render(&self, _context: &gtk::gdk::GLContext) -> glib::Propagation {
        self.ensure_canvas();

        let mut bc = self.canvas.borrow_mut();
        let canvas = bc.as_mut().unwrap(); // this unwrap is safe as long as we call "ensure_canvas" before
        let font = self.font.borrow().unwrap(); // this unwrap is safe as long as we call "ensure_canvas" before
        let mut actions = self.request_render.borrow_mut();

        // if we got requested to render a frame
        if let Some(a) = actions.take()
            // only render if there are actions (save, copy, etc.) to process
            && !a.is_empty()
        {
            log(
                &format!("Rendering requested for actions: {:?}", a),
                LogLevel::Debug,
            );
            // render image
            let image = match self
                .inner()
                .as_mut()
                .expect("Did you call init before using FemtoVgArea?")
                .render_native_resolution(canvas, font)
            {
                Ok(t) => t,
                Err(e) => {
                    log_with_severity(
                        &format!("Error while rendering image: {e}"),
                        LogLevel::Error,
                        LogSeverity::High,
                    );
                    return glib::Propagation::Stop;
                }
            };

            // send result
            self.sender
                .borrow()
                .as_ref()
                .expect("Did you call init before using FemtoVgArea?")
                .emit(SketchBoardInput::RenderResult(image, a));

            // reset request
            *actions = None;
        }
        if let Err(e) = self
            .inner()
            .as_mut()
            .expect("Did you call init before using FemtoVgArea?")
            .render_framebuffer(canvas, font)
        {
            log_with_severity(
                &format!("Error rendering to framebuffer: {e}"),
                LogLevel::Error,
                LogSeverity::High,
            );
        }

        if let Some(index) = self.post_render_refresh_selection.borrow_mut().take() {
            self.sender
                .borrow()
                .as_ref()
                .expect("Did you call init before using FemtoVgArea?")
                .emit(SketchBoardInput::RefreshSelectionBounds(index));
        }
        glib::Propagation::Stop
    }
}

impl FemtoVGArea {
    pub fn init(
        &self,
        sender: Sender<SketchBoardInput>,
        active_tool: Rc<RefCell<dyn Tool>>,
        background_image: Pixbuf,
    ) {
        let initial_scale = APP_CONFIG.read().input_scale().unwrap_or(0.0);
        self.inner().replace(FemtoVgAreaMut {
            source_image: None,
            background_image,
            background_image_id_noaliasing: None,
            background_image_id_aliased: None,
            transparent_background_id: None,
            spotlight_source: None,
            active_tool,
            scale_factor: 1.0,
            offset: Vec2D::zero(),
            drawables: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            zoom_scale: initial_scale,
            pointer_offset: Vec2D::zero(),
            last_offset: Vec2D::zero(),
            drag_offset: Vec2D::zero(),
            last_scale: initial_scale,
            is_drag: false,
            is_reset: false,
            hidden_drawable_index: None,
        });
        self.sender.borrow_mut().replace(sender);
    }

    fn ensure_canvas(&self) {
        if self.canvas.borrow().is_none() {
            let c = self
                .setup_canvas()
                .expect("Cannot setup renderer and canvas");
            self.canvas.borrow_mut().replace(c);
        }

        if self.font.borrow().is_none()
            && let Some(first) = font_stack().first()
        {
            self.font.borrow_mut().replace(*first);
        }
    }

    fn build_text_context(&self) -> Result<(femtovg::TextContext, Vec<FontId>)> {
        let text_context = femtovg::TextContext::default();
        let mut loaded_fonts = Vec::new();
        let mut loaded_paths = HashSet::<(PathBuf, u32)>::new();

        let app_config = APP_CONFIG.read();
        let fontconfig = Fontconfig::new();

        let mut load_font = |family: &str, style: Option<&str>| -> Result<FontId> {
            let fc = fontconfig
                .as_ref()
                .ok_or(anyhow::anyhow!("Could not initialize Fontconfig"))?;

            let font = fc
                .find(family, style)
                .map_err(|e| anyhow::anyhow!("Font family '{}' not found: {}", family, e))?;

            // font.index packs (instance_index << 16) | face_index; keep the face_index.
            let raw_index = font.index.unwrap_or(0).max(0) as u32;
            let face_index = raw_index & 0xffff;

            if raw_index >> 16 != 0 {
                log(
                    &format!(
                        "Font '{}': variable fonts are not fully supported, only the default variant will be used",
                        font.name,
                    ),
                    LogLevel::Info,
                );
            }

            if !loaded_paths.insert((font.path.clone(), face_index)) {
                return Err(anyhow::anyhow!("Font '{}' already loaded", family));
            }
            let data = std::fs::read(&font.path)
                .map_err(|e| anyhow::anyhow!("Failed to read font file: {}", e))?;

            text_context
                .add_shared_font_with_index(data, face_index)
                .map_err(|e| anyhow::anyhow!("Failed to load font: {}", e))
        };

        match load_font(
            app_config.font().family().unwrap_or(""),
            app_config.font().style(),
        ) {
            Ok(id) => {
                loaded_fonts.push(id);
            }
            Err(e) => {
                log(&format!("Primary font: {}", e), LogLevel::Error);
            }
        }

        if loaded_fonts.is_empty() {
            let fallback = text_context
                .add_font_mem(&resource!("src/assets/Roboto-Regular.ttf"))
                .expect("Cannot add font");
            loaded_fonts.push(fallback);
        }

        for family in app_config.font().fallback() {
            match load_font(family, None) {
                Ok(id) => {
                    loaded_fonts.push(id);
                }
                Err(e) => {
                    log(&format!("Fallback font: {}", e), LogLevel::Error);
                }
            }
        }

        // Append a color emoji font as the last fallback so emoji render out of the box
        // (femtovg's default image-loading feature draws their bitmap/COLR glyphs).
        // fontconfig resolves the generic "emoji" family to the installed color emoji
        // font, e.g. Noto Color Emoji. It is skipped if already loaded or unavailable.
        // reconsider with #309
        match load_font("emoji", None) {
            Ok(id) => {
                loaded_fonts.push(id);
            }
            Err(e) => {
                log(&format!("Emoji font: {}", e), LogLevel::Error);
            }
        }

        Ok((text_context, loaded_fonts))
    }

    fn setup_canvas(&self) -> Result<femtovg::Canvas<femtovg::renderer::OpenGl>> {
        let widget = self.obj();
        widget.attach_buffers();

        static LOAD_FN: fn(&str) -> *const std::ffi::c_void =
            |s| epoxy::get_proc_addr(s) as *const _;
        // SAFETY: Need to get the framebuffer id that gtk expects us to draw into, so
        // femtovg knows which framebuffer to bind. This is safe as long as we
        // call attach_buffers beforehand. Also unbind it here just in case,
        // since this can be called outside render.
        let (mut renderer, fbo) = unsafe {
            let renderer =
                renderer::OpenGl::new_from_function(LOAD_FN).expect("Cannot create renderer");
            let ctx = glow::Context::from_loader_function(LOAD_FN);
            let id = NonZeroU32::new(ctx.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING) as u32)
                .expect("No GTK provided framebuffer binding");
            ctx.bind_framebuffer(glow::FRAMEBUFFER, None);
            (renderer, glow::NativeFramebuffer(id))
        };
        renderer.set_screen_target(Some(fbo));

        let (text_context, loaded_fonts) = self.build_text_context()?;
        let canvas = Canvas::new_with_text_context(renderer, text_context)?;

        set_font_stack(loaded_fonts.clone());
        if let Some(first) = loaded_fonts.first() {
            self.font.borrow_mut().replace(*first);
        }

        Ok(canvas)
    }

    pub fn inner(&self) -> RefMut<'_, Option<FemtoVgAreaMut>> {
        self.inner.borrow_mut()
    }
    pub fn request_render(&self, actions: &[Action]) {
        self.request_render.borrow_mut().replace(actions.into());
        self.obj().queue_render();
    }

    pub fn schedule_refresh_selection_after_render(&self, index: usize) {
        self.post_render_refresh_selection
            .borrow_mut()
            .replace(index);
        self.obj().queue_render();
    }

    pub fn set_parent_sender(&self, sender: Sender<SketchBoardInput>) {
        self.sender.borrow_mut().replace(sender);
    }
}

impl FemtoVgAreaMut {
    pub fn commit(&mut self, drawable: Box<dyn Drawable>) {
        // Keep at most one crop drawable
        if drawable.get_rendering_mode() == RenderingMode::Crop {
            self.drawables
                .retain(|d| d.get_rendering_mode() != RenderingMode::Crop);
        }
        self.undo_stack
            .push(HistoryEntry::Drawable(drawable.clone_box()));
        self.drawables.push(drawable);
        self.redo_stack.clear();
    }

    fn ensure_source_image(&mut self) -> Rc<ImgVec<RGBA8>> {
        if self.source_image.is_none() {
            self.source_image = Some(Rc::new(Self::pixbuf_to_imgvec(&self.background_image)));
        }
        self.source_image.clone().unwrap()
    }

    fn pixbuf_to_imgvec(pixbuf: &Pixbuf) -> ImgVec<RGBA8> {
        let width = pixbuf.width() as usize;
        let height = pixbuf.height() as usize;
        let stride = pixbuf.rowstride() as usize;
        let has_alpha = pixbuf.has_alpha();

        let mut buf = Vec::<RGBA8>::with_capacity(width * height);
        let src = unsafe { pixbuf.pixels() };
        for row in 0..height {
            let base = row * stride;
            for col in 0..width {
                let p = base + col * if has_alpha { 4 } else { 3 };
                buf.push(RGBA8::new(
                    src[p],
                    src[p + 1],
                    src[p + 2],
                    if has_alpha { src[p + 3] } else { 255 },
                ));
            }
        }
        ImgVec::new(buf, width, height)
    }

    pub fn last_drawable_index(&self) -> Option<usize> {
        self.drawables.len().checked_sub(1)
    }

    // Hit-test all drawables and return all indices whose bounds contain `pos`, in order from topmost to bottommost.
    pub fn hit_test(&self, pos: Vec2D) -> Vec<usize> {
        let mut results = Vec::new();
        let tolerance = crate::tools::HIT_BORDER_TOLERANCE / self.scale_factor;
        for (i, d) in self.drawables.iter().enumerate().rev() {
            if d.hit_test(pos, tolerance) {
                results.push(i);
            }
        }
        results
    }

    pub fn get_drawable_anchors(&self, index: usize) -> Option<(Vec2D, Vec2D)> {
        self.drawables.get(index).and_then(|d| d.anchors())
    }

    pub fn get_drawable_clone(&self, index: usize) -> Option<Box<dyn Drawable>> {
        self.drawables.get(index).map(|d| d.clone_box())
    }

    pub fn find_drawable_index_by_mode(&self, mode: RenderingMode) -> Option<usize> {
        self.drawables
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, drawable)| (drawable.get_rendering_mode() == mode).then_some(index))
    }

    pub fn replace_drawable(&mut self, index: usize, drawable: Box<dyn Drawable>) {
        if index >= self.drawables.len() {
            return;
        }
        self.undo_stack.push(HistoryEntry::Replace {
            index,
            old: self.drawables[index].clone_box(),
        });
        self.redo_stack.clear();
        self.drawables[index] = drawable;
    }

    pub fn move_drawable_index(&mut self, index: usize, offset: isize) -> Option<usize> {
        if index >= self.drawables.len() {
            return None;
        }
        let new_index =
            (index as isize + offset).clamp(0, self.drawables.len() as isize - 1) as usize;
        if index != new_index {
            let drawable = self.drawables.remove(index);
            self.drawables.insert(new_index, drawable);
            self.undo_stack
                .push(HistoryEntry::UpdateIndex { index, new_index });
        }
        Some(new_index)
    }

    pub fn remove_drawable(&mut self, index: usize) {
        if index >= self.drawables.len() {
            return;
        }
        let drawable = self.drawables.remove(index);
        self.undo_stack.push(HistoryEntry::Remove {
            index,
            old: drawable,
        });
        self.redo_stack.clear();
    }

    // Set (or clear) the drawable index to skip during rendering (used while drag-previewing).
    pub fn set_hidden_drawable_index(&mut self, index: Option<usize>) {
        self.hidden_drawable_index = index;
    }

    pub fn undo(&mut self) -> bool {
        match self.undo_stack.pop() {
            Some(HistoryEntry::Drawable(history_drawable)) => {
                let mut drawable = self.drawables.pop().unwrap_or(history_drawable);
                drawable.handle_undo();
                self.redo_stack.push(HistoryEntry::Drawable(drawable));
                true
            }
            Some(HistoryEntry::ClearAll(drawables)) => {
                self.restore_clear_all(drawables);
                true
            }
            Some(HistoryEntry::Replace { index, old }) => {
                // else shouldn't happen, but if it did, not much we could do
                if index < self.drawables.len() {
                    let redoable = std::mem::replace(&mut self.drawables[index], old);
                    self.redo_stack.push(HistoryEntry::Replace {
                        index,
                        old: redoable,
                    });
                }
                true
            }
            Some(HistoryEntry::Remove { index, old }) => {
                let index = index.min(self.drawables.len());
                self.redo_stack.push(HistoryEntry::Remove {
                    index,
                    old: old.clone_box(),
                });
                self.drawables.insert(index, old);
                true
            }
            Some(HistoryEntry::UpdateIndex { index, new_index }) => {
                if index < self.drawables.len() && new_index < self.drawables.len() {
                    let drawable = self.drawables.remove(new_index);
                    self.drawables.insert(index, drawable);
                    self.redo_stack.push(HistoryEntry::UpdateIndex {
                        index: new_index,
                        new_index: index,
                    });
                }
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo_stack.pop() {
            Some(HistoryEntry::Drawable(mut drawable)) => {
                drawable.handle_redo();

                // Keep at most one crop drawable
                if drawable.get_rendering_mode() == RenderingMode::Crop {
                    self.drawables
                        .retain(|d| d.get_rendering_mode() != RenderingMode::Crop);
                }

                self.undo_stack
                    .push(HistoryEntry::Drawable(drawable.clone_box()));
                self.drawables.push(drawable);
                true
            }
            Some(HistoryEntry::ClearAll(_)) => {
                self.apply_clear_all();
                true
            }
            Some(HistoryEntry::Replace { index, old }) => {
                if index < self.drawables.len() {
                    let undoable = std::mem::replace(&mut self.drawables[index], old);
                    self.undo_stack.push(HistoryEntry::Replace {
                        index,
                        old: undoable,
                    });
                }
                true
            }
            Some(HistoryEntry::Remove { index, .. }) => {
                if index < self.drawables.len() {
                    let drawable = self.drawables.remove(index);
                    self.undo_stack.push(HistoryEntry::Remove {
                        index,
                        old: drawable,
                    });
                }
                true
            }
            Some(HistoryEntry::UpdateIndex { index, new_index }) => {
                if index < self.drawables.len() && new_index < self.drawables.len() {
                    let drawable = self.drawables.remove(index);
                    self.drawables.insert(new_index, drawable);
                    self.undo_stack
                        .push(HistoryEntry::UpdateIndex { index, new_index });
                }
                true
            }
            None => false,
        }
    }

    pub fn clear_all(&mut self) -> bool {
        if self.drawables.is_empty() {
            return false;
        }

        self.apply_clear_all();
        self.redo_stack.clear();
        true
    }

    fn apply_clear_all(&mut self) {
        let mut drawables = std::mem::take(&mut self.drawables);
        Self::handle_drawables_undo(&mut drawables);
        self.undo_stack.push(HistoryEntry::ClearAll(drawables));
    }

    fn restore_clear_all(&mut self, mut drawables: Vec<Box<dyn Drawable>>) {
        Self::handle_drawables_redo(&mut drawables);
        self.redo_stack
            .push(HistoryEntry::ClearAll(Self::clone_drawables(&drawables)));
        self.drawables = drawables;
    }

    fn handle_drawables_undo(drawables: &mut [Box<dyn Drawable>]) {
        for d in drawables.iter_mut().rev() {
            d.handle_undo();
        }
    }

    fn handle_drawables_redo(drawables: &mut [Box<dyn Drawable>]) {
        for d in drawables.iter_mut() {
            d.handle_redo();
        }
    }

    fn clone_drawables(drawables: &[Box<dyn Drawable>]) -> Vec<Box<dyn Drawable>> {
        drawables.iter().map(|d| d.clone_box()).collect()
    }

    pub fn set_active_tool(&mut self, active_tool: Rc<RefCell<dyn Tool>>) {
        self.active_tool = active_tool;
    }

    pub fn render_native_resolution(
        &mut self,
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
        font: FontId,
    ) -> anyhow::Result<ImgVec<RGBA8>> {
        let bounds = (
            Vec2D::zero(),
            Vec2D::new(
                self.background_image.width() as f32,
                self.background_image.height() as f32,
            ),
        );

        // get offset and size of the crop if there is one
        let (pos, size) = match self
            .drawables
            .iter()
            .find(|d| d.get_rendering_mode() == RenderingMode::Crop)
        {
            Some(d) => d.anchors().map(|(tl, br)| (tl, br - tl)).unwrap_or(bounds),
            None => {
                // no crop: include all annotations, even outside the image
                let (mut tl, mut br) = bounds;
                for d in self
                    .drawables
                    .iter()
                    .filter(|d| d.get_rendering_mode() != RenderingMode::Crop)
                {
                    if let Some((a, b)) = d.get_bounding_box() {
                        tl = tl.min(a);
                        br = br.max(b);
                    }
                }
                let tl = Vec2D::new(tl.x.floor(), tl.y.floor());
                let br = Vec2D::new(br.x.ceil(), br.y.ceil());
                (tl, br - tl)
            }
        };

        if size.x <= 0.0 || size.y <= 0.0 {
            return Err(anyhow::anyhow!("Invalid crop"));
        }

        log(
            &format!("Rendering native resolution with size: {:?}", size),
            LogLevel::Debug,
        );

        // create render-target
        let image_id = canvas.create_image_empty(
            size.x as usize,
            size.y as usize,
            PixelFormat::Rgba8,
            ImageFlags::NEAREST, // No aliasing
        )?;
        canvas.set_render_target(femtovg::RenderTarget::Image(image_id));

        // apply offset
        let mut transform = Transform2D::identity();
        transform.translate(-pos.x, -pos.y);
        canvas.reset_transform();
        canvas.set_transform(&transform);

        self.render(
            canvas,
            font,
            femtovg::Color::rgbaf(0.0, 0.0, 0.0, 0.0),
            false,
            RenderTarget::Image(image_id),
        )?;

        // return screenshot
        let result = canvas.screenshot();

        // clean up
        canvas.set_render_target(femtovg::RenderTarget::Screen);
        canvas.delete_image(image_id);

        Ok(result?)
    }

    pub fn render_framebuffer(
        &mut self,
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
        font: FontId,
    ) -> Result<()> {
        canvas.set_render_target(femtovg::RenderTarget::Screen);

        // setup transform to image coordinates
        let mut transform = Transform2D::identity();
        transform.scale(self.scale_factor, self.scale_factor);
        transform.translate(self.offset.x, self.offset.y);

        canvas.reset_transform();
        canvas.set_transform(&transform);

        self.render(
            canvas,
            font,
            femtovg::Color::rgbaf(0.0, 0.0, 0.0, 0.0),
            true,
            RenderTarget::Screen,
        )?;

        Ok(())
    }

    // Returns the image the blur spotlight should blur: the plain background, or
    // a composite of background and blur/pixelate drawables if both are present.
    fn update_spotlight_source(
        &mut self,
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
        source_image: &ImgVec<RGBA8>,
        font: FontId,
        bounds: (Vec2D, Vec2D),
        background_image_id: femtovg::ImageId,
        output_target: RenderTarget,
    ) -> Result<femtovg::ImageId> {
        let active_tool = self.active_tool.clone();
        let active_tool = active_tool.borrow();
        let preview = active_tool.get_drawable();
        let is_baselayer =
            |d: &dyn Drawable| d.get_rendering_mode() == RenderingMode::BlurOrPixelate;
        let is_blur_spotlight =
            |d: &dyn Drawable| d.get_rendering_mode() == RenderingMode::SpotlightBlur;

        let has_blur_spotlight = preview.is_some_and(is_blur_spotlight)
            || self.drawables.iter().enumerate().any(|(i, d)| {
                self.hidden_drawable_index != Some(i) && is_blur_spotlight(d.as_ref())
            });

        let mut hasher = DefaultHasher::new();
        let mut layers = 0;
        for (i, d) in self.drawables.iter().enumerate() {
            if self.hidden_drawable_index != Some(i) && is_baselayer(d.as_ref()) {
                layers += 1;
                Self::hash_baselayer(&mut hasher, d.as_ref());
            }
        }
        if let Some(p) = preview
            && is_baselayer(p)
        {
            layers += 1;
            Self::hash_baselayer(&mut hasher, p);
        }

        if !has_blur_spotlight || layers == 0 {
            if let Some((id, _)) = self.spotlight_source.take() {
                canvas.delete_image(id);
            }
            return Ok(background_image_id);
        }

        let key = hasher.finish();
        if let Some((id, cached_key)) = self.spotlight_source
            && cached_key == key
        {
            return Ok(id);
        }
        if let Some((id, _)) = self.spotlight_source.take() {
            canvas.delete_image(id);
        }

        let size = bounds.1 - bounds.0;
        let id = canvas.create_image_empty(
            (size.x as usize).max(1),
            (size.y as usize).max(1),
            PixelFormat::Rgba8,
            ImageFlags::FLIP_Y,
        )?;

        canvas.save();
        canvas.set_render_target(RenderTarget::Image(id));
        canvas.reset_transform();
        canvas.clear_rect(
            0,
            0,
            size.x as u32,
            size.y as u32,
            femtovg::Color::rgbaf(0.0, 0.0, 0.0, 0.0),
        );
        let mut path = Path::new();
        path.rect(bounds.0.x, bounds.0.y, size.x, size.y);
        canvas.fill_path(
            &path,
            &Paint::image(
                background_image_id,
                bounds.0.x,
                bounds.0.y,
                size.x,
                size.y,
                0f32,
                1f32,
            ),
        );
        for (i, d) in self.drawables.iter().enumerate() {
            if self.hidden_drawable_index != Some(i) && is_baselayer(d.as_ref()) {
                d.draw_baselayer(canvas, source_image, background_image_id, font, bounds)?;
            }
        }
        if let Some(p) = preview
            && is_baselayer(p)
        {
            p.draw_baselayer(canvas, source_image, background_image_id, font, bounds)?;
        }
        canvas.set_render_target(output_target);
        canvas.restore();

        self.spotlight_source = Some((id, key));
        Ok(id)
    }

    fn hash_baselayer(hasher: &mut DefaultHasher, d: &dyn Drawable) {
        if let Some((tl, br)) = d.anchors() {
            [tl.x, tl.y, br.x, br.y].map(f32::to_bits).hash(hasher);
        }
        format!("{:?}", d.get_style()).hash(hasher);
    }

    fn render(
        &mut self,
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
        font: FontId,
        outside_bg_color: femtovg::Color,
        onscreen: bool,
        output_target: RenderTarget,
    ) -> Result<()> {
        let source_image = self.ensure_source_image();

        // clear canvas
        canvas.clear_rect(0, 0, canvas.width(), canvas.height(), outside_bg_color);

        // render background image (screenshot)
        self.render_background_image(canvas, onscreen)?;
        let background_image_id = self
            .background_image_id_aliased
            .or(self.background_image_id_noaliasing)
            .expect("background image is uploaded before drawing layers");

        let bounds = (
            Vec2D::zero(),
            Vec2D::new(
                self.background_image.width() as f32,
                self.background_image.height() as f32,
            ),
        );

        // draw blur first, so it is below everything else
        for (i, d) in self.drawables.iter().enumerate() {
            if self.hidden_drawable_index != Some(i)
                && d.get_rendering_mode() == RenderingMode::BlurOrPixelate
            {
                d.draw_baselayer(canvas, &source_image, background_image_id, font, bounds)?;
            }
        }

        // draw blur preview
        if let Some(preview) = self.active_tool.borrow().get_drawable()
            && preview.get_rendering_mode() == RenderingMode::BlurOrPixelate
        {
            preview.draw_baselayer(canvas, &source_image, background_image_id, font, bounds)?;
        }

        // let blur spotlights blur the blurred/pixelated content too
        let spotlight_source_id = self.update_spotlight_source(
            canvas,
            &source_image,
            font,
            bounds,
            background_image_id,
            output_target,
        )?;

        // render spotlights
        render_spotlights(
            canvas,
            &self.active_tool,
            &self.drawables,
            self.hidden_drawable_index,
            bounds,
            spotlight_source_id,
            output_target,
        );

        // render the whole stack of normal drawables
        let mut draw_active_tool = true;
        for (i, d) in self.drawables.iter().enumerate() {
            if d.get_rendering_mode() != RenderingMode::Default {
                continue;
            }

            if self.hidden_drawable_index == Some(i)
                && let Some(preview) = self.active_tool.borrow().get_drawable()
            {
                // draw the active tool preview in the original z position
                preview.draw(canvas, font, bounds)?;
                draw_active_tool = false;
            } else {
                d.draw(canvas, font, bounds)?;
            }
        }

        // draw normal active tool when not already drawn in stack order
        if draw_active_tool
            && let Some(preview) = self.active_tool.borrow().get_drawable()
            && matches!(
                preview.get_rendering_mode(),
                RenderingMode::Default | RenderingMode::Crop
            )
        {
            preview.draw(canvas, font, bounds)?;
        }

        // if not onscreen, flush and return early as the rest is not for export
        if !onscreen {
            canvas.flush();
            return Ok(());
        }

        // draw crop on top of everything but pointer tool selection overlay
        if self.active_tool.borrow().get_tool_type() == Tools::Crop
            && let Some(crop) = self.active_tool.borrow().get_drawable()
        {
            crop.draw(canvas, font, bounds)?;
        } else {
            for (i, d) in self.drawables.iter().enumerate() {
                if self.hidden_drawable_index != Some(i)
                    && d.get_rendering_mode() == RenderingMode::Crop
                {
                    d.draw(canvas, font, bounds)?;
                }
            }
        }

        // draw pointer tool selection overlay
        if let Some(d) = self.active_tool.borrow().get_drawable()
            && d.get_rendering_mode() == RenderingMode::SelectionOverlay
        {
            d.draw(canvas, font, bounds)?;
        }

        canvas.flush();
        Ok(())
    }

    fn render_background_image(
        &mut self,
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
        onscreen: bool,
    ) -> Result<()> {
        let scale = canvas.transform().average_scale().max(f32::EPSILON);

        // on screen use aliased background image unless zoomed in significantly
        let background_image_id = if onscreen && scale < 5.0 {
            match self.background_image_id_aliased {
                Some(id) => id,
                None => {
                    let id = super::create_image_from_pixbuf(
                        canvas,
                        &self.background_image,
                        ImageFlags::empty(),
                    )?;
                    self.background_image_id_aliased.replace(id);
                    id
                }
            }
        } else {
            // for export or when zoomed in significantly, use non-aliased background image
            match self.background_image_id_noaliasing {
                Some(id) => id,
                None => {
                    let id = super::create_image_from_pixbuf(
                        canvas,
                        &self.background_image,
                        ImageFlags::NEAREST | ImageFlags::GENERATE_MIPMAPS,
                    )?;
                    self.background_image_id_noaliasing.replace(id);
                    id
                }
            }
        };

        let transparency_bg_id = match self.transparent_background_id {
            Some(id) if onscreen => Some(id),
            None if onscreen => {
                if let Some(id) = Self::create_transparency_bg(canvas) {
                    self.transparent_background_id.replace(id);
                    Some(id)
                } else {
                    None
                }
            }
            _ => None,
        };

        // render the image
        let mut path = Path::new();

        let w = self.background_image.width() as f32;
        let h = self.background_image.height() as f32;

        path.rect(0.0, 0.0, w, h);

        if let Some(id) = transparency_bg_id {
            // fix the transparency grid in place
            let pos = self.abs_canvas_to_image_coordinates(Vec2D::zero(), 1.0);

            canvas.fill_path(
                &path,
                &Paint::image(
                    id,
                    pos.x,
                    pos.y,
                    TRANSPARENCY_SQUARE_SIZE as f32 / self.scale_factor,
                    TRANSPARENCY_SQUARE_SIZE as f32 / self.scale_factor,
                    0f32,
                    1f32,
                ),
            );
        }

        canvas.fill_path(
            &path,
            &Paint::image(background_image_id, 0f32, 0f32, w, h, 0f32, 1f32),
        );

        Ok(())
    }

    fn create_transparency_bg(
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
    ) -> Option<femtovg::ImageId> {
        let tile: usize = TRANSPARENCY_SQUARE_SIZE * 2;
        let mut pixels = vec![RGBA8::new(204, 204, 204, 255); tile * tile];

        for y in 0..tile {
            for x in 0..tile {
                if (x / TRANSPARENCY_SQUARE_SIZE + y / TRANSPARENCY_SQUARE_SIZE) % 2 == 1 {
                    pixels[y * tile + x] = RGBA8::new(153, 153, 153, 255);
                }
            }
        }
        let img = Img::new(pixels, tile, tile);

        match canvas.create_image(
            ImageSource::Rgba(img.as_ref()),
            ImageFlags::REPEAT_X | ImageFlags::REPEAT_Y,
        ) {
            Ok(id) => Some(id),
            Err(_) => {
                log(
                    "Could not create transparency background image",
                    LogLevel::Error,
                );
                None
            }
        }
    }

    pub fn update_transformation(
        &mut self,
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
    ) {
        let image_width = self.background_image.width() as f32;
        let image_height = self.background_image.height() as f32;
        let aspect_ratio = image_width / image_height;

        let canvas_width = canvas.width() as f32;
        let canvas_height = canvas.height() as f32;

        let prev_scale = self.scale_factor;
        let mut center_offset = Vec2D::zero();

        // update scale_factor
        if self.zoom_scale != 0.0 {
            if self.zoom_scale != self.last_scale {
                self.last_scale = self.zoom_scale;
                self.scale_factor = self.zoom_scale;

                if !self.is_reset {
                    // calculate offset from pointer
                    let pointer_offset = self.pointer_offset;
                    let zoom_offset = Vec2D::new(
                        (pointer_offset.x - self.offset.x) / prev_scale,
                        (pointer_offset.y - self.offset.y) / prev_scale,
                    );

                    let calculated_offset = pointer_offset - zoom_offset * self.scale_factor;

                    // update drag_offset
                    center_offset = Vec2D::new(
                        (canvas_width - image_width * self.scale_factor) / 2.0,
                        (canvas_height - image_height * self.scale_factor) / 2.0,
                    );

                    self.drag_offset = calculated_offset - center_offset;
                    self.store_last_offset();
                }
            } else {
                self.scale_factor = self.zoom_scale;
            }
        } else {
            self.scale_factor = if canvas_width / aspect_ratio <= canvas_height {
                canvas_width / aspect_ratio / image_height
            } else {
                canvas_height * aspect_ratio / image_width
            };
        }

        // final offset
        if center_offset.is_zero() {
            center_offset = Vec2D::new(
                (canvas_width - image_width * self.scale_factor) / 2.0,
                (canvas_height - image_height * self.scale_factor) / 2.0,
            );
        }

        if self.is_reset {
            // centered
            self.is_reset = false;
            self.offset = center_offset;
        } else {
            // dragged
            self.offset = center_offset + self.drag_offset;
        }
    }

    pub fn abs_canvas_to_image_coordinates(&self, input: Vec2D, dpi_scale_factor: f32) -> Vec2D {
        Vec2D::new(
            (input.x * dpi_scale_factor - self.offset.x) / self.scale_factor,
            (input.y * dpi_scale_factor - self.offset.y) / self.scale_factor,
        )
    }
    pub fn rel_canvas_to_image_coordinates(&self, input: Vec2D, dpi_scale_factor: f32) -> Vec2D {
        Vec2D::new(
            input.x * dpi_scale_factor / self.scale_factor,
            input.y * dpi_scale_factor / self.scale_factor,
        )
    }

    pub fn set_zoom_scale(&mut self, factor: f32, abs: bool) {
        if self.is_drag {
            return;
        }

        if abs {
            self.zoom_scale = factor;
        } else {
            if self.zoom_scale == 0.0 {
                self.zoom_scale = self.scale_factor;
            }

            self.zoom_scale *= factor;
            self.zoom_scale = self.zoom_scale.max(0.);
        }
    }

    pub fn set_pointer_offset(&mut self, offset: Vec2D) {
        self.pointer_offset = offset;
    }

    pub fn set_drag_offset(&mut self, offset: Vec2D) {
        self.drag_offset = self.last_offset + offset;
    }

    pub fn reset_drag_offset(&mut self) {
        self.drag_offset = Vec2D::zero();
        self.store_last_offset();
        self.is_reset = true;
    }

    pub fn store_last_offset(&mut self) {
        self.last_offset = self.drag_offset;
    }

    pub fn set_is_drag(&mut self, is_drag: bool) {
        self.is_drag = is_drag;
    }
}
