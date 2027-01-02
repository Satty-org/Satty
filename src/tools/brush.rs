use super::SelectionType;
use femtovg::{FontId, LineJoin, Paint, Path};
use perfect_freehand::{InputPoint, StrokeOptions, get_stroke};
use serde::Deserialize;

use crate::{
    configuration::APP_CONFIG,
    math::Vec2D,
    sketch_board::{KeyEventMsg, MouseEventMsg, MouseEventType, SketchBoardInput},
    style::Style,
};

use super::{Drawable, DrawableClone, Straight, Tool, ToolUpdateResult, Tools};
use relm4::Sender;
use relm4::gtk::gdk::Key;

#[derive(Default, Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrushMode {
    #[default]
    Pen,
    Highlighter,
    Brush,
}

#[derive(Default)]
pub struct BrushTool {
    mode: BrushMode,
    drawable: Option<BrushDrawable>,
    style: Style,
    input_enabled: bool,
    sender: Option<Sender<SketchBoardInput>>,
}

impl BrushTool {
    pub fn with_mode(mode: BrushMode) -> Self {
        Self {
            mode,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct BrushDrawable {
    mode: BrushMode,
    // The start point of the brush stroke this is relative to canvas
    // after this the points are relative to the start point
    start_point: Vec2D,
    points: Vec<Vec2D>,
    smoother: Smoother,
    // the last point is the end of a straight segment, which still follows the pointer
    drawing_straight: bool,
    style: Style,
}

impl BrushDrawable {
    fn add_point(&mut self, point: Vec2D, straight: Option<Straight>) {
        let Some(straight) = straight else {
            self.end_straight();
            self.smoother.push(&mut self.points, point);
            return;
        };
        if self.drawing_straight {
            // the straight segment replaces its end point while it is drawn
            self.points.pop();
        } else {
            self.drawing_straight = true;
            if self.points.len() == 1 {
                // only the first small move, make the whole stroke straight
                self.points.clear();
            } else {
                self.mark_corner();
            }
        }
        let anchor = self.points.last().copied().unwrap_or_else(Vec2D::zero);
        self.points.push(anchor + straight.snap(point - anchor));
    }

    /// Keeps the current straight segment, the next point starts a new one.
    fn end_straight(&mut self) {
        if self.drawing_straight {
            self.drawing_straight = false;
            self.mark_corner();
            self.smoother.restart(&self.points);
        }
    }

    /// Doubles the last point, so draw() doesn't round the stroke there.
    fn mark_corner(&mut self) {
        if let [.., before, last] = self.points[..]
            && before == last
        {
            return;
        }
        if let Some(&last) = self.points.last() {
            self.points.push(last);
        }
    }

    /// The brush gets thinner the faster it is moved, so it is drawn as filled outline.
    fn draw_brush(&self, canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>) {
        let outline = brush_outline(&self.points, self.style.line_width());
        let Some(&last) = outline.last() else {
            return;
        };
        // curves from middle to middle, closed
        let mut path = Path::new();
        let mut previous = self.start_point + last;
        let first = self.start_point + outline[0];
        let middle = (previous + first) * 0.5;
        path.move_to(middle.x, middle.y);
        previous = first;
        for &p in outline[1..].iter().chain([&outline[0]]) {
            let p = self.start_point + p;
            let middle = (previous + p) * 0.5;
            path.quad_to(previous.x, previous.y, middle.x, middle.y);
            previous = p;
        }
        path.close();

        // soft edge: blurred shadow in the stroke color under the stroke;
        // femtovg's blur is exact only up to 16, larger values get clamped
        let mut color = self.style.paint_color();
        canvas.save();
        canvas.set_shadow_color(color);
        canvas.set_shadow_blur(self.style.line_width().min(16.0));
        canvas.set_shadow_offset(0.0, 0.0);
        color.a *= 0.8;
        canvas.fill_path(&path, &Paint::color(color));
        canvas.restore();
    }

    // a single segment is handled like a line: its bounds are start and end
    fn is_line(&self) -> bool {
        self.points.len() == 1
    }
}

impl Drawable for BrushDrawable {
    fn anchors(&self) -> Option<(Vec2D, Vec2D)> {
        if self.is_line() {
            return Some((self.start_point, self.start_point + self.points[0]));
        }
        Some(super::calculate_line_bounds(self.start_point, &self.points))
    }

    fn get_bounding_box(&self) -> Option<(Vec2D, Vec2D)> {
        let (tl, br) = super::calculate_line_bounds(self.start_point, &self.points);
        let line_width = self.style.line_width();
        let mut margin = line_width / 2.0;
        if self.mode == BrushMode::Brush {
            margin *= BRUSH_MAX_WIDTH;
            // the soft edge, see draw()
            margin += line_width.min(16.0);
        }
        Some(super::bounding_box_with_margin(tl, br, margin))
    }

    fn get_selection_type(&self) -> SelectionType {
        if self.is_line() {
            SelectionType::Line
        } else {
            SelectionType::BoundingBoxAllHandles
        }
    }

    fn hit_test(&self, pos: Vec2D, tolerance: f32) -> bool {
        let tolerance = tolerance + self.style.line_width() / 2.0;
        super::hit_test_line(pos, self.start_point, &self.points, tolerance)
    }

    fn translate(&mut self, delta: Vec2D) {
        self.start_point += delta;
    }

    fn resize(&mut self, tl: Vec2D, br: Vec2D, _keep_aspect: bool) {
        if self.is_line() {
            // points are relative to the start point
            self.start_point = tl;
            self.points[0] = br - tl;
            return;
        }
        super::resize_line_bounds(tl, br, &mut self.start_point, &mut self.points);
    }

    fn get_style(&self) -> Option<&Style> {
        Some(&self.style)
    }

    fn set_style(&mut self, style: Style) {
        self.style = style;
    }

    fn draw(
        &self,
        canvas: &mut femtovg::Canvas<femtovg::renderer::OpenGl>,
        _font: FontId,
        _bounds: (Vec2D, Vec2D),
    ) -> anyhow::Result<()> {
        if self.mode == BrushMode::Brush {
            self.draw_brush(canvas);
            return Ok(());
        }

        let mut path = Path::new();
        let start_point = self.start_point;
        path.move_to(start_point.x, start_point.y);
        if self.points.iter().all(|p| *p == Vec2D::zero()) {
            // also before the first move, when there are no points yet
            // draw a point at start - a little bit hacky :-)
            path.line_to(start_point.x + 0.01, start_point.y);
        } else {
            add_curve(&mut path, start_point, &self.points);
        }

        let paint = Paint::from(self.style).with_line_join(LineJoin::Round);
        canvas.stroke_path(&path, &paint);

        Ok(())
    }
}

impl Tool for BrushTool {
    fn input_enabled(&self) -> bool {
        self.input_enabled
    }

    fn set_input_enabled(&mut self, value: bool) {
        self.input_enabled = value;
    }

    fn get_tool_type(&self) -> super::Tools {
        match self.mode {
            BrushMode::Pen => Tools::Pen,
            BrushMode::Highlighter => Tools::Highlighter,
            BrushMode::Brush => Tools::Brush,
        }
    }

    fn handle_mouse_event(&mut self, event: MouseEventMsg) -> ToolUpdateResult {
        match event.type_ {
            MouseEventType::BeginDrag => {
                let Some(brush) = &mut self.drawable else {
                    return ToolUpdateResult::Unmodified;
                };
                brush.start_point = event.pos;
                ToolUpdateResult::Redraw
            }
            MouseEventType::UpdateDrag | MouseEventType::EndDrag => {
                let Some(brush) = &mut self.drawable else {
                    return ToolUpdateResult::Unmodified;
                };

                let straight = Straight::from_modifier(event.modifier);
                brush.add_point(event.pos, straight);

                // with Shift or Ctrl the last segment is straight, show its dimensions;
                // points are relative to the start point
                if straight.is_some()
                    && let Some(sender) = &self.sender
                    && let Some(&last) = brush.points.last()
                {
                    let previous = match brush.points.len() {
                        1 => Vec2D::zero(),
                        n => brush.points[n - 2],
                    };
                    sender
                        .send(SketchBoardInput::LineDimensionsUpdate(last - previous))
                        .ok();
                }

                if event.type_ == MouseEventType::UpdateDrag {
                    return ToolUpdateResult::Redraw;
                }
                // commit
                let result = brush.clone_box();
                self.drawable = None;

                ToolUpdateResult::Commit(result)
            }
            MouseEventType::Click => {
                self.drawable = Some(BrushDrawable {
                    mode: self.mode,
                    start_point: event.pos,
                    smoother: Smoother::new(match self.mode {
                        // has its own smoothing, see brush_outline()
                        BrushMode::Brush => 0,
                        _ => APP_CONFIG.read().brush_smooth_history_size(),
                    }),
                    points: vec![],
                    drawing_straight: false,
                    style: self.style,
                });
                ToolUpdateResult::Unmodified
            }
            _ => ToolUpdateResult::Unmodified,
        }
    }

    fn get_drawable(&self) -> Option<&dyn Drawable> {
        match &self.drawable {
            Some(d) => Some(d),
            None => None,
        }
    }

    fn handle_key_release_event(&mut self, event: KeyEventMsg) -> ToolUpdateResult {
        if matches!(
            event.key,
            Key::Shift_L | Key::Shift_R | Key::Control_L | Key::Control_R
        ) && let Some(brush) = &mut self.drawable
        {
            brush.end_straight();
        }
        ToolUpdateResult::Unmodified
    }

    fn handle_style_event(&mut self, style: Style) -> ToolUpdateResult {
        self.style = style;
        ToolUpdateResult::Unmodified
    }

    fn active(&self) -> bool {
        self.drawable.is_some()
    }

    fn set_sender(&mut self, sender: Sender<SketchBoardInput>) {
        self.sender = Some(sender);
    }
}

/// The widest the brush gets, relative to the line width.
const BRUSH_MAX_WIDTH: f32 = 1.91;

/// The outline of a brush stroke from zero through `points`. Depending on the speed it is
/// between 0.6 and 1.9 times the `line_width` wide. Uses the same library and values as
/// the variable width of Excalidraw.
fn brush_outline(points: &[Vec2D], line_width: f32) -> Vec<Vec2D> {
    // the distance of points, relative to the line width, that gives the line width
    const STRAIGHT_STEP: f32 = 0.78;

    let options = StrokeOptions {
        size: Some(line_width.into()),
        thinning: Some(0.6),
        smoothing: Some(0.5),
        streamline: Some(0.5),
        easing: Some(|t| (t * std::f64::consts::FRAC_PI_2).sin()),
        simulate_pressure: Some(true),
        last: Some(true),
        ..Default::default()
    };

    let input = |p: Vec2D| InputPoint::Array([p.x.into(), p.y.into()], None);
    let mut inputs = vec![input(Vec2D::zero())];
    let mut previous = Vec2D::zero();
    for (i, &p) in points.iter().enumerate() {
        // A straight segment is between corners, see mark_corner(). It is as
        // wide as the line width, a single long step would be drawn thin.
        let from_corner = i == 0 || (i >= 2 && points[i - 1] == points[i - 2]);
        let to_corner = points.get(i + 1).is_none_or(|&next| next == p);
        if from_corner && to_corner {
            let steps = (p.distance_to(previous) / (line_width * STRAIGHT_STEP))
                .round()
                .max(1.0) as usize;
            for n in 1..steps {
                inputs.push(input(previous + (p - previous) * (n as f32 / steps as f32)));
            }
        }
        inputs.push(input(p));
        previous = p;
    }

    get_stroke(&inputs, &options)
        .iter()
        .map(|&[x, y]| Vec2D::new(x as f32, y as f32))
        .collect()
}

/// Whether the direction changes by more than the angle with the cosine `min_cos`
/// from `a` to `b`. Without a direction there is no turn.
fn is_turn(a: Vec2D, b: Vec2D, min_cos: f32) -> bool {
    a.dot(b) < min_cos * a.norm() * b.norm()
}

/// Adds the stroke through `points`, relative to `start`, to `path`, which is at `start`.
/// Bends are rounded with a curve from the middle of a segment to the middle of the
/// next one, sharp turns and doubled points stay corners.
fn add_curve(path: &mut Path, start: Vec2D, points: &[Vec2D]) {
    const MIN_COS: f32 = 0.5; // 60°

    let mut previous = Vec2D::zero();
    for (i, &point) in points.iter().enumerate() {
        let p = start + point;
        let Some(&next) = points.get(i + 1) else {
            path.line_to(p.x, p.y);
            break;
        };
        let middle = start + (point + next) * 0.5;
        if point == previous || point == next || is_turn(point - previous, next - point, MIN_COS) {
            path.line_to(p.x, p.y);
            path.line_to(middle.x, middle.y);
        } else {
            path.quad_to(p.x, p.y, middle.x, middle.y);
        }
        previous = point;
    }
}

/// Smooths a stroke while it is drawn. Every point is averaged with the same number of
/// points before and after it, so the stroke doesn't lag behind: it always ends at the
/// pointer, and its last points are smoothed further as more points follow.
#[derive(Debug, Clone)]
struct Smoother {
    /// how many points to use at most on each side
    size: usize,
    /// the unsmoothed points, starting with the one the smoothed part begins at
    raw: Vec<Vec2D>,
    /// see limit(), for each of the unsmoothed points
    limits: Vec<usize>,
}

impl Smoother {
    /// Averaging over a turn of more than this angle would cut it off.
    const MIN_COS: f32 = 0.7; // 45°
    /// Turns within this distance are jitter.
    const JITTER: f32 = 8.0;
    /// Only points within this distance are used, so that just the very end of the stroke
    /// changes while drawing. Fast strokes, with points further apart, have little jitter
    /// and are not smoothed.
    const REACH: f32 = 12.0;

    fn new(size: usize) -> Self {
        Self {
            size,
            raw: vec![Vec2D::zero()],
            limits: vec![],
        }
    }

    /// Begins a new smoothed part at the end of `points`.
    fn restart(&mut self, points: &[Vec2D]) {
        self.raw.clear();
        self.limits.clear();
        self.raw
            .push(points.last().copied().unwrap_or_else(Vec2D::zero));
    }

    /// Adds `point` to `points` and updates the points before, which depend on it.
    fn push(&mut self, points: &mut Vec<Vec2D>, point: Vec2D) {
        self.raw.push(point);
        points.push(point);

        // the new point changes the limits of `size` points, and each of them
        // the points up to `size` before it
        let end = self.raw.len() - 1;
        self.limits.truncate(end.saturating_sub(self.size));
        for i in self.limits.len()..=end {
            self.limits.push(self.limit(i));
        }
        let start = end.saturating_sub(2 * self.size).max(1);
        // both end with the new point, but `points` may begin with other parts
        let last = points.len() - 1;
        for i in start..end {
            points[last - (end - i)] = self.smoothed(i);
        }
    }

    /// How many points on each side of point `i` can be used: up to the first turn and not
    /// too far away.
    fn limit(&self, i: usize) -> usize {
        let p = self.raw[i];
        let max = self.size.min(i).min(self.raw.len() - 1 - i);
        (1..=max)
            .find(|&n| {
                let before = p - self.raw[i - n];
                let after = self.raw[i + n] - p;
                let (before_len, after_len) = (before.norm(), after.norm());
                let too_far = before_len.max(after_len) > Self::REACH;
                let turn = before_len.min(after_len) > Self::JITTER
                    && is_turn(before, after, Self::MIN_COS);
                too_far || turn
            })
            .map_or(max, |n| n - 1)
    }

    fn smoothed(&self, i: usize) -> Vec2D {
        let p = self.raw[i];
        // Use fewer points the closer a turn is, so that they don't reach over it and
        // neighbors are smoothed alike.
        let size = (1..=self.limits[i])
            .map(|n| self.limits[i - n].min(self.limits[i + n]) + n)
            .fold(self.limits[i], usize::min);

        // the weight decreases with the distance
        let mut sum = p * (size + 1) as f32;
        let mut weights = (size + 1) as f32;
        for n in 1..=size {
            let weight = (size + 1 - n) as f32;
            sum += (self.raw[i - n] + self.raw[i + n]) * weight;
            weights += 2.0 * weight;
        }
        sum * (1.0 / weights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smooth(size: usize, raw: &[Vec2D]) -> Vec<Vec2D> {
        let mut smoother = Smoother::new(size);
        let mut points = vec![];
        for &p in raw {
            smoother.push(&mut points, p);
            assert_eq!(points.last(), Some(&p), "the stroke ends at the pointer");
        }
        points
    }

    #[test]
    fn smoothing_reduces_jitter() {
        let raw: Vec<_> = (1..=40)
            .map(|i| Vec2D::new(i as f32 * 5.0, if i % 2 == 0 { 1.0 } else { -1.0 }))
            .collect();
        let smoothed = smooth(10, &raw);
        assert!(smoothed[10..30].iter().all(|p| p.y.abs() < 0.2));
        assert_eq!(smooth(0, &raw), raw);
    }

    #[test]
    fn smoothing_keeps_sharp_corners() {
        // a zigzag, every 10th point is a corner
        let raw: Vec<_> = (1..=60)
            .map(|i: i32| Vec2D::new(i as f32 * 4.0, ((i % 20) - 10).abs() as f32 * 7.0))
            .collect();
        for size in [5, 10, 30] {
            let smoothed = smooth(size, &raw);
            for i in (9..60).step_by(10) {
                assert!(smoothed[i].distance_to(raw[i]) < 0.01, "size {size}");
            }
        }
    }

    #[test]
    fn straight_segments_are_not_smoothed() {
        let mut brush = BrushDrawable {
            mode: BrushMode::Pen,
            start_point: Vec2D::zero(),
            points: vec![],
            smoother: Smoother::new(10),
            drawing_straight: false,
            style: Style::default(),
        };
        let straight = Straight::from_modifier(relm4::gtk::gdk::ModifierType::SHIFT_MASK);
        brush.add_point(Vec2D::new(1.0, 0.0), None);
        brush.add_point(Vec2D::new(50.0, 0.0), straight);
        brush.add_point(Vec2D::new(100.0, 0.0), straight);
        assert!(brush.is_line());
        brush.end_straight();
        for i in 1..=20 {
            brush.add_point(Vec2D::new(100.0 + i as f32, i as f32), None);
        }
        // doubled, so it is drawn as corner
        assert_eq!(brush.points[..2], [Vec2D::new(100.0, 0.0); 2]);
    }

    #[test]
    fn brush_width_depends_on_speed() {
        let width = |points: &[Vec2D]| {
            // in the middle, without the ends
            let ys = brush_outline(points, 10.0)
                .into_iter()
                .filter(|p| (80.0..120.0).contains(&p.x))
                .map(|p| p.y.abs());
            2.0 * ys.fold(0.0, f32::max)
        };
        let stroke = |step: usize| -> Vec<_> {
            (1..=200 / step)
                .map(|i| Vec2D::new((i * step) as f32, 0.0))
                .collect()
        };
        let (slow, fast) = (width(&stroke(1)), width(&stroke(20)));
        let straight = width(&[Vec2D::new(200.0, 0.0)]);
        assert!(slow > 15.0 && slow <= 10.0 * BRUSH_MAX_WIDTH, "{slow}");
        assert!(fast < 7.0, "{fast}");
        assert!((straight - 10.0).abs() < 1.0, "{straight}");
    }
}
