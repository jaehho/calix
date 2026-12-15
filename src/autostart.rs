//! XDG autostart integration for keeping sync and event alerts alive.

use std::path::PathBuf;

fn file_name() -> String {
    format!("{}.desktop", crate::APP_ID)
}

/// The switch the autostart entry passes so a login launch stays windowless.
///
/// GLib's own `--gapplication-service` cannot be used for this: for an
/// application that is not explicitly flagged as a service, the default
/// `local_command_line` handler intercepts that switch and *interrupts* normal
/// command-line processing, so the `command-line` handler — and with it the
/// decision to start without a window — never runs at all.
pub const BACKGROUND_FLAG: &str = "--background";

/// Whether `args` (as passed to the process, argv\[0\] included) asks Calix to
/// start as the background alert process rather than open a window.
pub fn is_background_launch(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| arg == BACKGROUND_FLAG)
}

/// Whether Calix should outlive its window. The alert process is meant to keep
/// running only when the user asked for it — a login launch, or the autostart
/// option left on — so an ordinary launch still exits with its window.
pub fn keeps_running_without_a_window(args: &[String], autostart_enabled: bool) -> bool {
    is_background_launch(args) || autostart_enabled
}

/// The login entry's name before Calix's app ID moved from com.ianswope to
/// com.smallswope, the domain that publishes it.
const LEGACY_FILE_NAME: &str = "com.ianswope.Calix.desktop";

pub fn path() -> PathBuf {
    crate::xdg::config_home()
        .join("autostart")
        .join(file_name())
}

/// Carries a login entry written under the old app ID over to the new name,
/// so background alerts stay on through the rename. Run before `enabled()`
/// is first read. In a sandbox the portal owns the entry, so there is nothing
/// here to move.
pub fn migrate_legacy_entry() {
    if sandboxed() {
        return;
    }
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let dir = crate::xdg::config_home().join("autostart");
    // Best effort: failing leaves the old entry, which still starts Calix.
    let _ = migrate_legacy_entry_in(&dir, &executable);
}

fn migrate_legacy_entry_in(
    dir: &std::path::Path,
    executable: &std::path::Path,
) -> std::io::Result<()> {
    let legacy = dir.join(LEGACY_FILE_NAME);
    if !legacy.is_file() {
        return Ok(());
    }
    // Written fresh rather than renamed, so its icon is the new ID's.
    let current = dir.join(file_name());
    if !current.exists() {
        std::fs::write(&current, entry(executable).map_err(std::io::Error::other)?)?;
    }
    std::fs::remove_file(legacy)
}

/// Compositor configs, under the host's config directory, that can start
/// programs at login. Hyprland, sway and niri run no XDG autostart entries
/// unless the session was started through systemd, so a line in one of these
/// is how Calix starts there. Omarchy's `autostart.conf` is sourced by its
/// `hyprland.conf`.
const COMPOSITOR_CONFIGS: [&str; 5] = [
    "hypr/hyprland.lua",
    "hypr/hyprland.conf",
    "hypr/autostart.conf",
    "sway/config",
    "niri/config.kdl",
];

/// What a compositor's config runs to start Calix the way a login entry
/// does.
pub const COMPOSITOR_COMMAND: &str = "calix --background";

/// The compositor config that starts Calix in the background, if one does.
/// It counts as starting Calix at login, and is the user's to remove.
pub fn started_by_compositor() -> Option<PathBuf> {
    started_by_compositor_in(&crate::xdg::host_config_home())
}

fn started_by_compositor_in(config_home: &std::path::Path) -> Option<PathBuf> {
    COMPOSITOR_CONFIGS
        .iter()
        .map(|relative| config_home.join(relative))
        .find(|path| {
            std::fs::read_to_string(path).is_ok_and(|text| starts_calix_in_background(&text))
        })
}

/// Whether one of a compositor config's lines runs `calix --background`,
/// however the config spells its arguments (a shell line, a Lua call, niri's
/// quoted list) and wherever `calix` is.
fn starts_calix_in_background(config: &str) -> bool {
    config.lines().any(|line| {
        let line = line.trim_start();
        // Whole-line comments only: `--` also separates a launcher's own
        // options from the command it runs (`uwsm app -- calix`).
        if ["--", "#", "//"]
            .iter()
            .any(|marker| line.starts_with(marker))
        {
            return false;
        }
        let mut words = line
            .split(|c: char| c.is_whitespace() || "\"'(),;[]{}".contains(c))
            .filter(|word| !word.is_empty());
        words.any(|word| word.rsplit('/').next() == Some("calix"))
            && words.any(|word| word == BACKGROUND_FLAG)
    })
}

/// Where starting at login stands: the login entry Calix writes, and a
/// compositor line that starts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The login entry, when it is on and is a file here. In a sandbox the
    /// portal keeps the entry on the host, where it has no path to show.
    pub entry: Option<PathBuf>,
    /// Whether the login entry is on, which in a sandbox is the portal's
    /// last answer.
    pub entry_on: bool,
    pub compositor: Option<PathBuf>,
}

impl Status {
    pub fn on(&self) -> bool {
        self.entry_on || self.compositor.is_some()
    }
}

/// What `calix --autostart` was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    On,
    Off,
}

#[derive(Debug, PartialEq, Eq)]
struct CliRequest {
    change: Option<Change>,
    json: bool,
}

/// The `--autostart [on|off] [--json]` request in `args`, if there is one.
fn parse_cli(args: &[String]) -> Option<Result<CliRequest, String>> {
    let json = args.iter().skip(1).any(|arg| arg == "--json");
    let mut rest = args
        .iter()
        .skip(1)
        .filter(|arg| *arg != "--json")
        .skip_while(|arg| *arg != "--autostart");
    rest.next()?;
    let change = match rest.next().map(String::as_str) {
        None => None,
        Some("on") => Some(Change::On),
        Some("off") => Some(Change::Off),
        Some(other) => {
            return Some(Err(format!("--autostart takes on or off, not {other}")));
        }
    };
    Some(Ok(CliRequest { change, json }))
}

/// What `calix --autostart` prints without `--json`. `home` shortens paths
/// under it to `~/...`.
fn report(
    status: &Status,
    change: Option<Change>,
    session_reads_entries: bool,
    home: &std::path::Path,
) -> String {
    let mut text = format!(
        "Start at login: {}\n",
        if status.on() { "on" } else { "off" }
    );
    if let Some(entry) = &status.entry {
        text += &format!("Login entry: {}\n", tilde(entry, home));
    }
    match &status.compositor {
        Some(config) if change == Some(Change::Off) => {
            text += &format!(
                "Still started by {}; remove that line to stop it.\n",
                tilde(config, home)
            );
        }
        Some(config) => text += &format!("Started by {}\n", tilde(config, home)),
        None if status.entry_on && !session_reads_entries => {
            text += &format!(
                "This session may not run login entries: start `{COMPOSITOR_COMMAND}` from the compositor's config.\n"
            );
        }
        None => {}
    }
    text
}

/// `path` as `~/...` when it is under `home`.
fn tilde(path: &std::path::Path, home: &std::path::Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// The line under the window's switch when there is more to say than what
/// the switch does: where a compositor starts Calix, or that this session
/// may never run the entry the switch writes.
pub fn switch_note(
    status: &Status,
    session_reads_entries: bool,
    home: &std::path::Path,
) -> Option<String> {
    match &status.compositor {
        Some(config) => Some(format!(
            "Started by {}; remove that line to stop it",
            tilde(config, home)
        )),
        None if status.entry_on && !session_reads_entries => Some(format!(
            "This session may not run login entries: start `{COMPOSITOR_COMMAND}` from the compositor's config"
        )),
        None => None,
    }
}

/// Where starting at login stands now.
pub fn status() -> Status {
    let entry_on = enabled_from(sandboxed(), path().is_file(), read_recorded());
    Status {
        entry: (entry_on && !sandboxed()).then(path),
        entry_on,
        compositor: started_by_compositor(),
    }
}

/// Desktops whose session manager runs `~/.config/autostart` entries itself.
const READS_AUTOSTART: [&str; 12] = [
    "GNOME",
    "KDE",
    "XFCE",
    "X-Cinnamon",
    "MATE",
    "LXQt",
    "LXDE",
    "Budgie",
    "Pantheon",
    "Unity",
    "Deepin",
    "COSMIC",
];

/// Whether this session runs login entries. False means "not sure": a
/// compositor started without systemd's autostart target runs none.
pub fn session_reads_autostart() -> bool {
    if sandboxed() {
        // The portal writes the entry where the host's session reads it.
        return true;
    }
    let desktop_reads = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|desktop| READS_AUTOSTART.contains(&desktop));
    desktop_reads
        || std::process::Command::new("systemctl")
            .args([
                "--user",
                "is-active",
                "--quiet",
                "xdg-desktop-autostart.target",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|exit| exit.success())
}

/// Answers `calix --autostart [on|off] [--json]` before GTK starts, as the
/// agenda commands are. `None` if this wasn't one; otherwise the exit code,
/// 2 for a word it doesn't know.
/// A compositor line is reported and never edited, and `on` writes no entry
/// beside one.
pub fn handle_cli(args: &[String]) -> Option<u8> {
    let request = match parse_cli(args)? {
        Ok(request) => request,
        Err(complaint) => {
            eprintln!("calix: {complaint}");
            return Some(2);
        }
    };
    let compositor = started_by_compositor();
    let change = match request.change {
        Some(Change::On) if compositor.is_some() => None,
        other => other.map(|change| change == Change::On),
    };
    if let Some(on) = change
        && let Err(error) = set_enabled(on)
    {
        eprintln!("calix: could not change start at login: {error}");
        return Some(1);
    }
    let status = status();
    if request.json {
        let path = |path: &Option<PathBuf>| path.as_ref().map(|path| path.display().to_string());
        println!(
            "{}",
            serde_json::json!({
                "on": status.on(),
                "entry": path(&status.entry),
                "compositor": path(&status.compositor),
            })
        );
    } else {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        print!(
            "{}",
            report(&status, request.change, session_reads_autostart(), &home)
        );
    }
    Some(0)
}

/// Whether Calix starts at login, from its own entry or a compositor line.
pub fn enabled() -> bool {
    status().on()
}

/// A Flatpak sandbox is recognizable by this file. The host session does not
/// scan the autostart directory inside the sandbox, so the file Calix used to
/// write there never launched anything.
pub fn sandboxed() -> bool {
    crate::xdg::in_flatpak()
}

fn uses_portal(sandboxed: bool) -> bool {
    sandboxed
}

/// What `enabled()` reports. A sandbox must not treat its own autostart file as
/// proof: that file is invisible to the login session. The portal has no way
/// to ask again later, so the last answer it gave is what the switch shows.
fn enabled_from(sandboxed: bool, file_exists: bool, recorded: Option<bool>) -> bool {
    if sandboxed {
        recorded.unwrap_or(false)
    } else {
        file_exists
    }
}

/// The command the portal rewrites into `flatpak run --command=calix <app> …`.
fn portal_command() -> [&'static str; 2] {
    ["calix", BACKGROUND_FLAG]
}

/// `response` is the portal's Response code: 0 granted, 1 dismissed, 2 failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PortalReply {
    response: u32,
    /// `None` when the reply did not include the autostart bit.
    autostart: Option<bool>,
}

/// The autostart bit to store. A failed request does not carry a new answer,
/// and neither does a dismissal that left the bit out.
fn recorded_autostart(reply: PortalReply) -> Option<bool> {
    if reply.response > 1 {
        return None;
    }
    reply.autostart
}

fn portal_failure(requested: bool, reply: PortalReply) -> Option<&'static str> {
    match recorded_autostart(reply) {
        Some(enabled) if enabled == requested => None,
        Some(_) if requested => Some("Calix was not allowed to start when you sign in"),
        Some(_) => Some("Calix is still set to start when you sign in"),
        None => Some("the system could not change background startup"),
    }
}

fn parse_recorded(text: &str) -> bool {
    text.trim() == "true"
}

fn recorded_path() -> PathBuf {
    crate::xdg::config_home()
        .join("calix")
        .join("flatpak-autostart")
}

fn read_recorded() -> Option<bool> {
    let text = std::fs::read_to_string(recorded_path()).ok()?;
    Some(parse_recorded(&text))
}

fn write_recorded(enabled: bool) -> Result<(), String> {
    let path = recorded_path();
    let parent = path
        .parent()
        .ok_or_else(|| "Invalid autostart state path".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let text = if enabled { "true\n" } else { "false\n" };
    std::fs::write(path, text).map_err(|error| error.to_string())
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if uses_portal(sandboxed()) {
        return set_enabled_via_portal(enabled);
    }
    set_enabled_via_file(enabled)
}

fn set_enabled_via_file(enabled: bool) -> Result<(), String> {
    let path = path();
    if !enabled {
        if path.exists() {
            std::fs::remove_file(path).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let parent = path
        .parent()
        .ok_or_else(|| "Invalid autostart path".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    std::fs::write(path, entry(&executable)?).map_err(|error| error.to_string())
}

/// Asks the Background portal and stores the autostart bit it answers with.
///
/// The portal writes the login entry on the host, outside the sandbox. It does
/// not offer a way to read that entry back, so the bit in its Response is the
/// answer `enabled()` keeps.
fn set_enabled_via_portal(enabled: bool) -> Result<(), String> {
    let reply = request_background(enabled)?;
    if let Some(recorded) = recorded_autostart(reply) {
        write_recorded(recorded)?;
        // An older build left a desktop file in the sandbox. The host never
        // read it, and it is not the switch's source any more.
        if path().exists() {
            std::fs::remove_file(path()).map_err(|error| error.to_string())?;
        }
    }
    match portal_failure(enabled, reply) {
        Some(message) => Err(message.to_string()),
        None => Ok(()),
    }
}

const PORTAL_REASON: &str = "Keep calendar sync and event alerts working after you sign in";

fn background_options<'a>(
    enabled: bool,
    token: &'a str,
) -> std::collections::HashMap<&'static str, zbus::zvariant::Value<'a>> {
    use zbus::zvariant::Value;

    let mut options = std::collections::HashMap::new();
    options.insert("handle_token", Value::from(token));
    options.insert("autostart", Value::from(enabled));
    options.insert("reason", Value::from(PORTAL_REASON));
    // `as`, a list of strings. A list of variants is a different type and the
    // portal ignores it, which leaves the host entry without `--background`.
    options.insert("commandline", Value::from(portal_command().to_vec()));
    options
}

fn request_background(enabled: bool) -> Result<PortalReply, String> {
    let connection = zbus::blocking::Connection::session().map_err(|error| error.to_string())?;
    let sender = connection
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .ok_or_else(|| "the session bus did not name this connection".to_string())?;
    let token = format!(
        "calix_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    );
    let request_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");

    let request = zbus::blocking::Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        request_path.as_str(),
        "org.freedesktop.portal.Request",
    )
    .map_err(|error| error.to_string())?;
    // Polled on another thread for the whole call. A reply that arrives before
    // RequestBackground returns has to be taken off the bus; an unpolled stream
    // can stall the connection.
    let mut signals = request
        .receive_signal("Response")
        .map_err(|error| error.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(signals.next());
    });

    let reply = receive_portal_reply(&connection, &request_path, &token, enabled, &rx);
    if reply.is_err() {
        // Close unblocks the waiter when the portal never answers. A request
        // that already finished ignores it.
        let _: Result<(), _> = request.call("Close", &());
        let _ = rx.recv_timeout(std::time::Duration::from_secs(1));
    }
    reply
}

fn receive_portal_reply(
    connection: &zbus::blocking::Connection,
    request_path: &str,
    token: &str,
    enabled: bool,
    rx: &std::sync::mpsc::Receiver<Option<zbus::Message>>,
) -> Result<PortalReply, String> {
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    let options = background_options(enabled, token);
    let background = zbus::blocking::Proxy::new(
        connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Background",
    )
    .map_err(|error| error.to_string())?;
    let returned: OwnedObjectPath = background
        .call("RequestBackground", &("", &options))
        .map_err(|error| format!("couldn't reach the background portal: {error}"))?;
    if returned.as_str() != request_path {
        if let Ok(other) = zbus::blocking::Proxy::new(
            connection,
            "org.freedesktop.portal.Desktop",
            returned.as_str(),
            "org.freedesktop.portal.Request",
        ) {
            let _: Result<(), _> = other.call("Close", &());
        }
        return Err("the background portal answered on an unexpected path".to_string());
    }

    let message = rx
        .recv_timeout(std::time::Duration::from_secs(120))
        .map_err(|_| "the background request was not answered".to_string())?
        .ok_or_else(|| "the background request ended without an answer".to_string())?;
    let (response, results): (u32, HashMap<String, OwnedValue>) = message
        .body()
        .deserialize()
        .map_err(|error| error.to_string())?;
    let autostart = results
        .get("autostart")
        .and_then(|value| bool::try_from(value).ok());
    Ok(PortalReply {
        response,
        autostart,
    })
}

/// The autostart desktop entry that launches `executable` in background mode.
fn entry(executable: &std::path::Path) -> Result<String, String> {
    let executable = executable
        .to_str()
        .ok_or("Calix's path is not valid UTF-8, so a login entry cannot name it")?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Calix Background Alerts\nExec={} {BACKGROUND_FLAG}\nIcon={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        exec_argument(executable)?,
        crate::APP_ID
    ))
}

/// One `Exec=` argument, quoted as the Desktop Entry spec asks: an argument
/// holding a reserved character goes in double quotes with `"`, `` ` ``, `$`
/// and `\` backslash-escaped, `%` doubles, and then the value's own string
/// escaping doubles every backslash again. A line break has no spelling there
/// at all, and would start a new key.
fn exec_argument(argument: &str) -> Result<String, String> {
    if argument.contains(['\n', '\r']) {
        return Err("Calix's path contains a line break, so a login entry cannot name it".into());
    }
    const RESERVED: &[char] = &[
        ' ', '\t', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`',
    ];
    let quoted = if argument.contains(RESERVED) {
        let mut quoted = String::from('"');
        for c in argument.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                quoted.push('\\');
            }
            quoted.push(c);
        }
        quoted.push('"');
        quoted
    } else {
        argument.to_string()
    };
    Ok(quoted.replace('%', "%%").replace('\\', "\\\\"))
}

/// The `Exec=` arguments of `entry`, as a launcher following the Desktop
/// Entry spec hands them to the process: the value's string escapes undone,
/// then split into arguments with their quoting and `%%` undone.
#[cfg(test)]
fn entry_launch_args(entry: &str) -> Vec<String> {
    let raw = entry
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))
        .expect("the entry has an Exec line");
    let mut value = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => value.push(' '),
                Some('n') => value.push('\n'),
                Some('t') => value.push('\t'),
                Some('r') => value.push('\r'),
                Some(other) => value.push(other),
                None => value.push('\\'),
            }
        } else {
            value.push(c);
        }
    }
    let mut args = Vec::new();
    let mut current: Option<String> = None;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                if let Some(arg) = current.take() {
                    args.push(arg);
                }
            }
            '"' => {
                let arg = current.get_or_insert_with(String::new);
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => arg.extend(chars.next()),
                        '%' => {
                            chars.next();
                            arg.push('%');
                        }
                        other => arg.push(other),
                    }
                }
            }
            '%' => {
                chars.next();
                current.get_or_insert_with(String::new).push('%');
            }
            other => current.get_or_insert_with(String::new).push(other),
        }
    }
    args.extend(current);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn autostart_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("calix-autostart-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_compositor_line_that_starts_calix_in_the_background_counts() {
        for line in [
            "hl.exec_cmd(\"calix --background\")  -- calendar",
            "exec-once = calix --background",
            "exec-once = ~/.local/bin/calix --background",
            "exec calix --background",
            "spawn-at-startup \"calix\" \"--background\"",
        ] {
            assert!(starts_calix_in_background(line), "{line}");
        }
    }

    #[test]
    fn a_commented_out_or_windowed_compositor_line_does_not_count() {
        for line in [
            "-- hl.exec_cmd(\"calix --background\")",
            "# exec-once = calix --background",
            "// spawn-at-startup \"calix\" \"--background\"",
            "exec-once = calix",
            "exec-once = calixd --background",
            "exec-once = other --background # calix",
        ] {
            assert!(!starts_calix_in_background(line), "{line}");
        }
    }

    #[test]
    fn the_compositor_config_that_starts_calix_is_found_among_the_known_ones() {
        let home = autostart_dir("compositor");
        std::fs::create_dir_all(home.join("hypr")).unwrap();
        std::fs::write(home.join("hypr/hyprland.lua"), "hl.exec_cmd(\"waybar\")\n").unwrap();
        let none = started_by_compositor_in(&home);
        std::fs::write(
            home.join("hypr/autostart.conf"),
            "exec-once = uwsm app -- calix --background\n",
        )
        .unwrap();
        let found = started_by_compositor_in(&home);
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(none, None);
        assert_eq!(found, Some(home.join("hypr/autostart.conf")));
    }

    fn args(list: &[&str]) -> Vec<String> {
        std::iter::once("calix")
            .chain(list.iter().copied())
            .map(str::to_string)
            .collect()
    }

    fn status(entry: Option<&str>, compositor: Option<&str>) -> Status {
        Status {
            entry: entry.map(PathBuf::from),
            entry_on: entry.is_some(),
            compositor: compositor.map(PathBuf::from),
        }
    }

    const HOME: &str = "/home/me";
    const HYPR: &str = "/home/me/.config/hypr/hyprland.lua";
    const ENTRY: &str = "/home/me/.config/autostart/dev.jaeho.Calix.desktop";

    #[test]
    fn the_autostart_command_line_reads_its_word_and_json() {
        assert_eq!(parse_cli(&args(&["2026-12-15"])), None);
        assert_eq!(
            parse_cli(&args(&["--autostart"])),
            Some(Ok(CliRequest {
                change: None,
                json: false
            }))
        );
        assert_eq!(
            parse_cli(&args(&["--autostart", "on", "--json"])),
            Some(Ok(CliRequest {
                change: Some(Change::On),
                json: true
            }))
        );
        assert_eq!(
            parse_cli(&args(&["--json", "--autostart", "off"])),
            Some(Ok(CliRequest {
                change: Some(Change::Off),
                json: true
            }))
        );
        assert!(matches!(
            parse_cli(&args(&["--autostart", "maybe"])),
            Some(Err(_))
        ));
    }

    #[test]
    fn a_compositor_line_turns_start_at_login_on_and_is_named() {
        let started = status(None, Some(HYPR));
        assert!(started.on());
        assert_eq!(
            report(&started, None, false, std::path::Path::new(HOME)),
            "Start at login: on\nStarted by ~/.config/hypr/hyprland.lua\n"
        );
        assert_eq!(
            switch_note(&started, false, std::path::Path::new(HOME)).as_deref(),
            Some("Started by ~/.config/hypr/hyprland.lua; remove that line to stop it")
        );
    }

    #[test]
    fn turning_it_off_leaves_the_compositor_line_and_says_so() {
        assert_eq!(
            report(
                &status(None, Some(HYPR)),
                Some(Change::Off),
                false,
                std::path::Path::new(HOME)
            ),
            "Start at login: on\nStill started by ~/.config/hypr/hyprland.lua; remove that line to stop it.\n"
        );
    }

    #[test]
    fn an_entry_this_session_never_runs_is_pointed_out() {
        let entry_only = status(Some(ENTRY), None);
        let home = std::path::Path::new(HOME);
        assert_eq!(
            report(&entry_only, Some(Change::On), false, home),
            "Start at login: on\nLogin entry: ~/.config/autostart/dev.jaeho.Calix.desktop\n\
             This session may not run login entries: start `calix --background` from the compositor's config.\n"
        );
        assert_eq!(
            report(&entry_only, None, true, home),
            "Start at login: on\nLogin entry: ~/.config/autostart/dev.jaeho.Calix.desktop\n"
        );
        assert!(switch_note(&entry_only, true, home).is_none());
        assert!(
            switch_note(&entry_only, false, home)
                .is_some_and(|note| note.contains("calix --background"))
        );
    }

    #[test]
    fn with_neither_start_at_login_is_off() {
        let off = status(None, None);
        assert!(!off.on());
        assert_eq!(
            report(&off, None, false, std::path::Path::new(HOME)),
            "Start at login: off\n"
        );
        assert!(switch_note(&off, false, std::path::Path::new(HOME)).is_none());
    }

    #[test]
    fn a_login_entry_under_the_old_app_id_moves_to_the_new_name() {
        let dir = autostart_dir("moves");
        std::fs::write(
            dir.join(LEGACY_FILE_NAME),
            "[Desktop Entry]\nIcon=com.ianswope.Calix\n",
        )
        .unwrap();

        migrate_legacy_entry_in(&dir, std::path::Path::new("/opt/calix/bin/calix")).unwrap();

        let moved = std::fs::read_to_string(dir.join(file_name())).unwrap_or_default();
        let legacy_left = dir.join(LEGACY_FILE_NAME).exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !legacy_left,
            "the old entry would start Calix a second time"
        );
        assert_eq!(
            moved,
            entry(std::path::Path::new("/opt/calix/bin/calix")).unwrap()
        );
    }

    #[test]
    fn without_an_old_login_entry_autostart_is_left_off() {
        let dir = autostart_dir("none");
        migrate_legacy_entry_in(&dir, std::path::Path::new("/usr/bin/calix")).unwrap();
        let created = dir.join(file_name()).exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!created);
    }

    #[test]
    fn an_entry_already_under_the_new_name_is_kept_and_the_old_one_dropped() {
        let dir = autostart_dir("both");
        std::fs::write(dir.join(LEGACY_FILE_NAME), "old").unwrap();
        std::fs::write(dir.join(file_name()), "new").unwrap();

        migrate_legacy_entry_in(&dir, std::path::Path::new("/usr/bin/calix")).unwrap();

        let kept = std::fs::read_to_string(dir.join(file_name())).unwrap_or_default();
        let legacy_left = dir.join(LEGACY_FILE_NAME).exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(kept, "new");
        assert!(!legacy_left);
    }

    #[test]
    fn the_autostart_entry_asks_for_a_background_launch() {
        let args = entry_launch_args(&entry(std::path::Path::new("/usr/bin/calix")).unwrap());
        assert!(
            is_background_launch(&args),
            "the entry Calix writes must be recognized by the flag it parses: {args:?}"
        );
    }

    #[test]
    fn an_executable_path_with_spaces_and_shell_characters_launches_as_one_argument() {
        for path in [
            "/home/me/My Apps/calix",
            "/opt/it's \"calix\"/$HOME/100%/back\\slash/calix",
        ] {
            let entry = entry(std::path::Path::new(path)).unwrap();
            assert_eq!(
                entry_launch_args(&entry),
                vec![path.to_string(), BACKGROUND_FLAG.to_string()],
                "{entry}"
            );
        }
    }

    #[test]
    fn an_executable_path_with_a_line_break_is_refused() {
        assert!(entry(std::path::Path::new("/tmp/evil\nTerminal=true/calix")).is_err());
    }

    #[test]
    fn an_ordinary_launch_is_not_a_background_launch() {
        let args = vec!["calix".to_string(), "2026-08-21".to_string()];
        assert!(!is_background_launch(&args));
    }

    #[test]
    fn glibs_service_switch_no_longer_stands_in_for_background_mode() {
        // GLib eats this one before the application ever sees it, so an entry
        // carrying it would start a process that does nothing.
        let args = vec!["calix".to_string(), "--gapplication-service".to_string()];
        assert!(!is_background_launch(&args));
    }

    #[test]
    fn an_ordinary_launch_with_the_option_off_exits_with_its_window() {
        let args = vec!["calix".to_string()];
        assert!(!keeps_running_without_a_window(&args, false));
    }

    #[test]
    fn a_login_launch_keeps_running_without_a_window() {
        let args = entry_launch_args(&entry(std::path::Path::new("/usr/bin/calix")).unwrap());
        assert!(keeps_running_without_a_window(&args, false));
    }

    #[test]
    fn with_the_option_on_an_ordinary_launch_also_keeps_running() {
        let args = vec!["calix".to_string()];
        assert!(keeps_running_without_a_window(&args, true));
    }

    #[test]
    fn autostart_file_has_the_standard_name() {
        assert_eq!(
            path().file_name().and_then(|name| name.to_str()),
            Some(file_name().as_str())
        );
    }

    #[test]
    fn a_sandbox_ignores_its_autostart_file_and_uses_the_portals_answer() {
        assert!(
            uses_portal(true),
            "a Flatpak install has to ask the background portal"
        );
        assert!(!uses_portal(false));
        assert!(
            !enabled_from(true, true, Some(false)),
            "a file inside the sandbox is not a login entry"
        );
        assert!(enabled_from(true, false, Some(true)));
        assert!(!enabled_from(true, true, None));
        assert!(enabled_from(false, true, None));
        assert!(
            !enabled_from(false, false, Some(true)),
            "outside the sandbox the desktop file is the entry"
        );
    }

    #[test]
    fn the_portal_launches_calix_in_the_background() {
        let command = portal_command();
        let args: Vec<String> = command.iter().map(|arg| (*arg).to_string()).collect();
        assert!(
            is_background_launch(&args),
            "login must start the alert process, not a window: {args:?}"
        );
    }

    #[test]
    fn the_switch_follows_the_portals_autostart_answer() {
        let granted = PortalReply {
            response: 0,
            autostart: Some(true),
        };
        assert_eq!(recorded_autostart(granted), Some(true));
        assert_eq!(portal_failure(true, granted), None);

        let refused = PortalReply {
            response: 1,
            autostart: Some(false),
        };
        assert_eq!(recorded_autostart(refused), Some(false));
        assert!(portal_failure(true, refused).is_some());

        let dismissed = PortalReply {
            response: 1,
            autostart: None,
        };
        assert_eq!(
            recorded_autostart(dismissed),
            None,
            "a dismissal that left the bit out is not a new answer"
        );
        assert!(portal_failure(false, dismissed).is_some());

        let broken = PortalReply {
            response: 2,
            autostart: Some(true),
        };
        assert_eq!(
            recorded_autostart(broken),
            None,
            "a failed request is not a new answer"
        );
        assert!(portal_failure(true, broken).is_some());
    }

    #[test]
    fn the_portal_command_is_a_list_of_strings() {
        let options = background_options(true, "calix_1_2");
        let command = options.get("commandline").expect("commandline option");
        assert_eq!(
            command.value_signature().to_string(),
            "as",
            "the portal reads commandline as an array of strings, not variants"
        );
    }

    #[test]
    fn a_recorded_portal_answer_is_only_the_word_true() {
        assert!(parse_recorded("true\n"));
        assert!(!parse_recorded("false\n"));
        assert!(!parse_recorded(""));
    }
}
