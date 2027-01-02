<!-- --8<-- [start:cli] -->

# CLI Options

Modern Screenshot Annotation.

**Usage:** `satty [OPTIONS]`

## Options

`--man`
:   Show manpage. Pipe to `man -l -`. (Exclusive option)

`--license`
:   Show license. (Exclusive option)

`-c`, `--config <CONFIG>`
:   Path to the config file, if specified, this will be an exclusive config. Otherwise, config will be stacked from system and user config using XDG_CONFIG_DIRS/satty/config.toml and XDG_CONFIG_HOME/satty/config.toml

`--set <NAME=VALUE>`
:   Set a config option, can be repeated (NEXTRELEASE). NAME is the name with its section as in the config file, `general.` can be omitted, e.g. `zoom-factor=1.2` or `style.line.size=4`. VALUE is a TOML value, quotes around strings can be omitted. Overrides the config files, but not the other command line options

`-f`, `--filename <FILENAME>`
:   Path to input image or `-` to read from stdin. Required unless --from_clipboard is provided

`--from-clipboard <CLIPBOARD_COMMAND>`
:   Configure CLIPBOARD_COMMAND to read clipboard at startup to use instead of filename. (0.23.0) If CLIPBOARD_COMMAND missing, uses wl-paste. Required unless --filename is provided

`--log-level <LOG_LEVEL>`
:   set log level, note that this is not effective before config has been read (0.23.0)

    Possible values: `fatal`, `error`, `warn`, `info`, `debug`, `trace`

`-o`, `--output-filename <OUTPUT_FILENAME>`
:   Filename to use for saving action or `-` to print to stdout. Omit to disable saving to file. Might contain format specifiers: <https://docs.rs/chrono/latest/chrono/format/strftime/index.html>. Since 0.20.0, can contain tilde (~) for home dir

`--help-all`
:   Print help including the deprecated options (NEXTRELEASE)

Options that duplicate a config option are deprecated and hidden, but still work. Use --set instead, --help-all shows them.
<!-- --8<-- [end:cli] -->
