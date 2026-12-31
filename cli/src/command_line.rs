use clap::{Parser, ValueEnum};
use serde::Deserialize;
use std::fmt::Display;
use std::str::FromStr;

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None, name="satty")]
pub struct CommandLine {
    /// Show manpage. Pipe to `man -l -`. (Exclusive option)
    #[arg(long, exclusive = true)]
    pub man: bool,

    /// Show license. (Exclusive option)
    #[arg(long, exclusive = true)]
    pub license: bool,

    /// Path to the config file, if specified, this will be an exclusive config.
    /// Otherwise, config will be stacked from system and user config using XDG_CONFIG_DIRS/satty/config.toml and XDG_CONFIG_HOME/satty/config.toml.
    #[arg(short, long)]
    pub config: Option<String>,

    /// Set a config option, can be repeated (NEXTRELEASE).
    /// NAME is the name with its section as in the config file, `general.` can be omitted, e.g. `zoom-factor=1.2` or `style.line.size=4`.
    /// VALUE is a TOML value, quotes around strings can be omitted.
    /// Overrides the config files, but not the other command line options.
    #[arg(long, value_name = "NAME=VALUE")]
    pub set: Vec<String>,

    /// Path to input image or `-` to read from stdin.
    /// Required unless --from_clipboard is provided.
    #[arg(
        short,
        long,
        required_unless_present("from_clipboard"),
        conflicts_with("from_clipboard")
    )]
    pub filename: Option<String>,

    /// Configure CLIPBOARD_COMMAND to read clipboard at startup to use instead of filename. (0.23.0)
    /// If CLIPBOARD_COMMAND missing, uses wl-paste. Required unless --filename is provided.
    #[arg(long, required_unless_present("filename"), value_name="CLIPBOARD_COMMAND", conflicts_with("filename"), num_args = 0..=1, default_missing_value = "wl-paste -t image")]
    pub from_clipboard: Option<String>,

    /// set log level, note that this is not effective before config has been read (0.23.0)
    #[arg(long, value_enum)]
    pub log_level: Option<LogLevel>,

    /// Start Satty in fullscreen mode. Since 0.20.1, takes optional parameter.
    /// --fullscreen without parameter is equivalent to --fullscreen current.
    /// Mileage may vary depending on compositor.
    #[arg(long, num_args = 0..=1, default_missing_value = "current-screen", value_enum)]
    pub fullscreen: Option<Fullscreen>,

    /// Resize to coordinates or use smart mode (0.20.1).
    /// --resize without parameter is equivalent to --resize smart
    ///
    /// Possible values: `smart`, `WxH`
    #[arg(long, num_args=0..=1, value_name="MODE|WIDTHxHEIGHT", default_missing_value = "smart", value_parser = Resize::from_str)]
    pub resize: Option<Resize>,

    /// Try to enforce floating (0.20.1).
    /// Mileage may vary depending on compositor.
    #[arg(long)]
    pub floating_hack: bool,

    /// Filename to use for saving action or `-` to print to stdout. Omit to disable saving to file. Might contain format
    /// specifiers: <https://docs.rs/chrono/latest/chrono/format/strftime/index.html>.
    /// Since 0.20.0, can contain tilde (~) for home dir
    #[arg(short, long)]
    pub output_filename: Option<String>,

    /// Exit directly after save action. 0.21.0: changed to accommodate different triggers
    #[arg(long, value_delimiter = ',', num_args=0.., default_missing_value = "all")]
    pub early_exit: Option<Vec<EarlyExitTriggers>>,

    /// Radius of the rounded corners of rectangles in pixels
    /// (Defaults to 12) (0 disables rounded corners)
    /// (0.23.0: renamed from --corner-roundness, which is still accepted)
    #[arg(long, visible_alias = "corner-roundness")]
    pub corner_radius: Option<f32>,

    /// Select the tool on startup
    #[arg(long, value_name = "TOOL", visible_alias = "init-tool")]
    pub initial_tool: Option<Tools>,

    /// Configure the command to be called on copy, for example `wl-copy`
    #[arg(long)]
    pub copy_command: Option<String>,

    /// Scale style size of tools using line width
    #[arg(long)]
    pub annotation_size_factor: Option<f32>,

    /// After copying the screenshot, save it to a file as well
    #[arg(long)]
    pub save_after_copy: bool,

    /// Automatically copy to clipboard after every annotation change (0.21.0)
    #[arg(long)]
    pub auto_copy: bool,

    /// Actions to perform when pressing Enter
    #[arg(long, value_delimiter = ',')]
    pub actions_on_enter: Option<Vec<Action>>,

    /// Actions to perform when pressing Escape
    #[arg(long, value_delimiter = ',')]
    pub actions_on_escape: Option<Vec<Action>>,

    /// Actions to perform when hitting the copy Button.
    #[arg(long, value_delimiter = ',')]
    pub actions_on_right_click: Option<Vec<Action>>,

    /// Hide toolbars by default
    #[arg(short, long)]
    pub default_hide_toolbars: bool,

    /// Experimental (since 0.20.0): Whether to toggle toolbars based on focus. Doesn't affect initial state.
    #[arg(long)]
    pub focus_toggles_toolbars: bool,

    /// Experimental feature (since 0.20.0): Fill shapes by default
    #[arg(long)]
    pub default_fill_shapes: bool,

    /// Font family to use for text annotations
    #[arg(long)]
    pub font_family: Option<String>,

    /// Font style to use for text annotations
    #[arg(long)]
    pub font_style: Option<String>,

    /// Disable notifications
    #[arg(long)]
    pub disable_notifications: bool,

    /// Disable the window decoration (title bar, borders, etc.)
    /// Please note that the compositor has the final say in this.
    /// Requires xdg-decoration-unstable-v1
    #[arg(long)]
    pub no_window_decoration: bool,

    /// Experimental feature: How many points to use for the brush smoothing
    /// algorithm.
    /// 0 disables smoothing.
    /// The default value is 0 (disabled).
    #[arg(long)]
    pub brush_smooth_history_size: Option<usize>,

    /// Experimental feature (0.20.1): The zoom factor to use when zooming.
    /// 1.0 means no zoom.
    /// defaults to 1.1
    #[arg(long)]
    pub zoom_factor: Option<f32>,

    /// Experimental feature (0.20.1): The pan step size to use when panning with arrow keys.
    /// defaults to 50.0
    #[arg(long)]
    pub pan_step_size: Option<f32>,

    /// Experimental feature (0.20.1): The length to move the text when using the arrow keys.
    /// defaults to 50.0
    #[arg(long)]
    pub text_move_length: Option<f32>,

    /// Experimental feature (0.20.1): Scale the default window size to fit different displays. Note that before 0.21.0 this is ignored with explicit resize.
    #[arg(long)]
    pub input_scale: Option<f32>,

    /// Experimental feature (0.21.0): Set window title
    #[arg(long)]
    pub title: Option<String>,

    /// Experimental feature (0.21.0): Set toplevel app_id. Note that this has to match D-Bus well known name format, otherwise GTK does not accept it.
    #[arg(long)]
    pub app_id: Option<String>,

    /// Experimental feature (0.22.0): use preview thumbnail in notifications where available
    #[arg(long)]
    pub notification_thumbnail: Option<NotificationThumbnail>,

    // --- deprecated options ---
    /// Print profiling, deprecated since 0.23.0
    /// Preferably use `log-level` option with at least `debug` instead
    #[arg(long)]
    pub profile_startup: bool,

    /// The primary highlighter to use, secondary is accessible with CTRL, deprecated since 0.23.0
    #[arg(long)]
    pub primary_highlighter: Option<Highlighters>,

    /// Right click to copy, deprecated since 0.19.0
    /// Preferably use the `action_on_right_click` option instead.
    #[arg(long)]
    pub right_click_copy: bool,
    /// Action to perform when pressing Enter, deprecated since 0.19.0
    /// Preferably use the `actions_on_enter` option instead.
    #[arg(long, value_delimiter = ',')]
    pub action_on_enter: Option<Action>,
    // ---
}

#[derive(Debug, Deserialize, Clone, Copy, ValueEnum, PartialEq, Eq, PartialOrd, Ord)]
#[value(rename_all = "kebab-case")]
#[serde(rename_all = "kebab-case")]
pub enum LogLevel {
    Fatal,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Display for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogLevel::Fatal => write!(f, "FATAL ERROR"),
            LogLevel::Error => write!(f, "ERROR"),
            LogLevel::Warn => write!(f, "WARNING"),
            LogLevel::Info => write!(f, "INFO"),
            LogLevel::Debug => write!(f, "DEBUG"),
            LogLevel::Trace => write!(f, "TRACE"),
        }
    }
}

impl LogLevel {
    pub const ALL: [LogLevel; 6] = [
        LogLevel::Fatal,
        LogLevel::Error,
        LogLevel::Warn,
        LogLevel::Info,
        LogLevel::Debug,
        LogLevel::Trace,
    ];

    pub fn index(&self) -> u32 {
        Self::ALL.iter().position(|l| l == self).unwrap() as u32
    }

    pub fn from_index(i: u32) -> Option<Self> {
        Self::ALL.get(i as usize).copied()
    }
}

#[derive(Debug, Deserialize, Clone, Copy, ValueEnum, PartialEq)]
#[value(rename_all = "kebab-case")]
#[serde(rename_all = "kebab-case")]
pub enum Fullscreen {
    All,
    CurrentScreen,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case", tag = "mode")]
pub enum Resize {
    Size { width: i32, height: i32 },
    Smart,
}

impl FromStr for Resize {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim().to_lowercase();
        match s.as_str() {
            "smart" => Ok(Resize::Smart),
            _ => {
                let (w, h) = s
                    .split_once('x')
                    .ok_or("Expected `smart` or `WIDTHxHEIGHT`")?;
                let w: i32 = w.parse().map_err(|_| "Invalid width".to_string())?;
                let h: i32 = h.parse().map_err(|_| "Invalid height".to_string())?;
                Ok(Resize::Size {
                    width: w,
                    height: h,
                })
            }
        }
    }
}

#[derive(Debug, Deserialize, Clone, Copy, ValueEnum, PartialEq)]
#[value(rename_all = "kebab-case")]
#[serde(rename_all = "kebab-case")]
pub enum EarlyExitTriggers {
    All,
    Copy,
    Save,
    SaveAs,
}

// notifications can use image-path or image-data, see https://specifications.freedesktop.org/notification/latest-single/#icons-and-images
// But gtk does not support it https://gitlab.gnome.org/GNOME/glib/-/work_items/1457 at this point.
// an image lib dependency in glib is not wanted so options for an implementation there are
// very limited.
// options are: use different notification library or implement manually. For now, we
// just offer image-path (which uses a temporary file).
#[derive(Debug, Clone, Copy, Default, ValueEnum, Deserialize, PartialEq, Eq)]
#[value(rename_all = "kebab-case")]
#[serde(rename_all = "kebab-case")]
pub enum NotificationThumbnail {
    #[default]
    Screenshot,
    AppIcon,
    //ScreenshotData
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum Tools {
    #[default]
    Pointer,
    Crop,
    Pen,
    Highlighter,
    Brush,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Text,
    Marker,
    FringePixelate,
    Pixelate,
    Fringe,
    Blur,
    Blackout,
    Highlight,
    Spotlight,
    Lensblur,
    Image,
}

// DEPRECATED, kept for compatibility with old command lines and config files
#[derive(Debug, Deserialize, Clone, Copy, Default, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Highlighters {
    #[default]
    Block,
    Freehand,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Action {
    SaveToClipboard,
    SaveToFile,
    SaveToFileAs,
    CopyFilepathToClipboard,
    Exit,
}

impl std::fmt::Display for Tools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use Tools::*;
        let s = match self {
            Pointer => "pointer",
            Crop => "crop",
            Pen => "pen",
            Highlighter => "highlighter",
            Brush => "brush",
            Line => "line",
            Arrow => "arrow",
            Rectangle => "rectangle",
            Ellipse => "ellipse",
            Text => "text",
            Marker => "marker",
            FringePixelate => "fringe-pixelate",
            Pixelate => "pixelate",
            Fringe => "fringe",
            Blur => "blur",
            Blackout => "blackout",
            Highlight => "highlight",
            Spotlight => "spotlight",
            Lensblur => "lensblur",
            Image => "image",
        };
        f.write_str(s)
    }
}
