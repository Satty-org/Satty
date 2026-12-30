use relm4::gtk;
use relm4::gtk::gdk::{self, ModifierType};

use super::ShortcutCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerTrigger {
    Click { button: u32, count: i32 },
    Scroll(ScrollDirection),
    PinchIn,
    PinchOut,
}

impl PointerTrigger {
    fn from_binding_name(name: &str) -> Result<Option<Self>, String> {
        let trigger = match name {
            "scroll-up" => Self::Scroll(ScrollDirection::Up),
            "scroll-down" => Self::Scroll(ScrollDirection::Down),
            "scroll-left" => Self::Scroll(ScrollDirection::Left),
            "scroll-right" => Self::Scroll(ScrollDirection::Right),
            "pinch-in" => Self::PinchIn,
            "pinch-out" => Self::PinchOut,
            _ => {
                let (button_name, count) = name.split_once(':').unwrap_or((name, "1"));
                let button = match button_name {
                    "left-click" => gdk::BUTTON_PRIMARY,
                    "middle-click" => gdk::BUTTON_MIDDLE,
                    "right-click" => gdk::BUTTON_SECONDARY,
                    _ => return Ok(None),
                };
                let count = count
                    .parse::<i32>()
                    .ok()
                    .filter(|count| *count > 0)
                    .ok_or_else(|| {
                        format!("Invalid click count '{count}': expected a positive integer")
                    })?;
                Self::Click { button, count }
            }
        };
        Ok(Some(trigger))
    }

    pub fn wheel(dx: f32, dy: f32, is_touchpad: bool) -> Option<Self> {
        if is_touchpad || !dx.is_finite() || !dy.is_finite() {
            return None;
        }
        // Only one command can handle a diagonal wheel event. Prefer vertical on ties.
        let direction = if dx.abs() > dy.abs() {
            if dx < 0.0 {
                ScrollDirection::Left
            } else {
                ScrollDirection::Right
            }
        } else if dy < 0.0 {
            ScrollDirection::Up
        } else if dy > 0.0 {
            ScrollDirection::Down
        } else {
            return None;
        };
        Some(Self::Scroll(direction))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct PointerBinding {
    trigger: PointerTrigger,
    modifiers: ModifierType,
}

impl PointerBinding {
    pub(super) fn new(trigger: PointerTrigger, modifiers: ModifierType) -> Self {
        Self {
            trigger,
            modifiers: modifiers & gtk::accelerator_get_default_mod_mask(),
        }
    }

    pub(super) fn from_binding_str(binding: &str) -> Result<Option<Self>, String> {
        let (prefix, name) = binding.split_at(binding.rfind('>').map_or(0, |i| i + 1));
        let Some(trigger) = PointerTrigger::from_binding_name(name)? else {
            return Ok(None);
        };
        // GTK also accepts a modifier-only accelerator, so pointer bindings use
        // the same modifier syntax and aliases as keyboard bindings.
        let (_, modifiers) = gtk::accelerator_parse(prefix)
            .ok_or_else(|| format!("Invalid GTK modifiers '{prefix}'"))?;
        Ok(Some(Self::new(trigger, modifiers)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerAction {
    Command(ShortcutCommand),
    Disabled,
    /// Run a legacy action without consuming the input event.
    Passthrough(ShortcutCommand),
}

#[derive(Debug, PartialEq)]
pub enum PinchUpdate {
    Scale(f32),
    Shortcut(PointerAction),
}

pub enum PinchGesture {
    Native {
        last_scale: f32,
    },
    Pending {
        inward: Option<PointerAction>,
        outward: Option<PointerAction>,
    },
    Handled,
}

impl Default for PinchGesture {
    fn default() -> Self {
        Self::Native { last_scale: 1.0 }
    }
}

impl PinchGesture {
    pub fn begin(inward: Option<PointerAction>, outward: Option<PointerAction>) -> Self {
        if inward.is_some() || outward.is_some() {
            Self::Pending { inward, outward }
        } else {
            Self::default()
        }
    }

    pub fn update(&mut self, scale: f32) -> Option<PinchUpdate> {
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        match self {
            Self::Native { last_scale } => {
                let factor = scale / *last_scale;
                *self = Self::Native { last_scale: scale };
                (factor.is_finite() && factor > 0.0).then_some(PinchUpdate::Scale(factor))
            }
            Self::Pending { inward, outward } => {
                // Wait for a clear direction before consuming the gesture. A
                // bound pinch runs once, not on every scale-changed signal.
                const THRESHOLD: f32 = 1.1;
                let action = if scale <= 1.0 / THRESHOLD {
                    inward
                } else if scale >= THRESHOLD {
                    outward
                } else {
                    return None;
                };
                if let Some(action) = action.take() {
                    *self = Self::Handled;
                    Some(PinchUpdate::Shortcut(action))
                } else {
                    // The other direction keeps native zoom. Apply the scale
                    // accumulated while waiting before using relative changes.
                    *self = Self::Native { last_scale: scale };
                    Some(PinchUpdate::Scale(scale))
                }
            }
            Self::Handled => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_uses_the_dominant_axis_and_ignores_touchpad_and_empty_events() {
        use ScrollDirection::*;

        assert_eq!(
            PointerTrigger::wheel(-2.0, -1.0, false),
            Some(PointerTrigger::Scroll(Left))
        );
        assert_eq!(
            PointerTrigger::wheel(2.0, -1.0, false),
            Some(PointerTrigger::Scroll(Right))
        );
        assert_eq!(
            PointerTrigger::wheel(1.0, -1.0, false),
            Some(PointerTrigger::Scroll(Up))
        );
        assert_eq!(
            PointerTrigger::wheel(0.0, 1.0, false),
            Some(PointerTrigger::Scroll(Down))
        );
        assert_eq!(PointerTrigger::wheel(0.0, 0.0, false), None);
        assert_eq!(PointerTrigger::wheel(0.0, 1.0, true), None);
    }

    #[test]
    fn pinch_binding_runs_once_after_direction_is_clear() {
        let action = PointerAction::Command(ShortcutCommand::Undo);
        let mut pinch = PinchGesture::begin(Some(action.clone()), Some(PointerAction::Disabled));
        assert_eq!(pinch.update(f32::NAN), None);
        assert_eq!(pinch.update(1.05), None);
        assert_eq!(pinch.update(0.98), None);
        assert_eq!(pinch.update(0.9), Some(PinchUpdate::Shortcut(action)));
        assert_eq!(pinch.update(0.8), None);
        assert_eq!(pinch.update(1.3), None);

        let mut pinch = PinchGesture::begin(None, Some(PointerAction::Disabled));
        assert_eq!(
            pinch.update(1.2),
            Some(PinchUpdate::Shortcut(PointerAction::Disabled))
        );
        assert_eq!(pinch.update(1.25), None);
    }

    #[test]
    fn unbound_pinch_direction_keeps_native_zoom() {
        let mut pinch = PinchGesture::begin(Some(PointerAction::Disabled), None);
        assert_eq!(pinch.update(1.25), Some(PinchUpdate::Scale(1.25)));
        assert_eq!(pinch.update(1.5), Some(PinchUpdate::Scale(1.5 / 1.25)));

        let mut pinch = PinchGesture::begin(None, None);
        assert_eq!(pinch.update(1.02), Some(PinchUpdate::Scale(1.02)));
        assert_eq!(pinch.update(1.01), Some(PinchUpdate::Scale(1.01 / 1.02)));
    }
}
