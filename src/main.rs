use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;

use clap::{Parser, Subcommand};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::WindowBuilder,
};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

#[cfg(gtk)]
use gtk::prelude::*;

#[derive(Parser)]
#[command(name = "webviewrs", version)]
#[command(about = "Open a URL in a minimal native webview window")]
// A URL and a subcommand never mix, so `webviewrs <URL>` opens a window and `webviewrs paths` runs
// the subcommand. The URL is required only when no subcommand is given. `paths` and clap's
// generated `help` are the subcommands, so `webviewrs help paths` prints the help of `paths`. Any
// other first word is refused by `parse_url` before a profile is created for it, and no URL can be
// spelled `help`, because a URL carries a scheme. A bare `webviewrs` or `webviewrs paths` prints
// its help, because a missing argument leaves nothing to run and the help names what to pass.
#[command(
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    arg_required_else_help = true
)]
#[command(after_help = "\
Name every app you log in to with -n. The name holds its cookies and storage.
Without one the title or URL is the name, so a changed -t opens an empty
profile. Launching a name that is already open focuses its window and does
not open the URL.

Each name's profile is one directory, and webviewrs paths prints it on its
profile line. To reset an app, close its window and delete that directory.
The next launch starts empty.

A page closes its own window with window.ipc.postMessage('close'). Only a
page served over http or https can, because a file:// page's message is
dropped. window.close() closes it too, while the window's history holds
one page.

Examples:
  webviewrs -n rss -t RSS --dark https://rss.example.com
      a site you log in to, kept under the name rss
  webviewrs https://example.com
      a one-off window, named for its URL
  webviewrs -n panel -t Panel --close-on-blur http://127.0.0.1:8080/
      a popup panel that closes when another window takes focus
  webviewrs paths -n rss
      where the name rss keeps its profile, socket and cache")]
// A launch opens a URL, so its URL is required. `paths` takes any of the three instead.
#[command(mut_arg("url", |arg| arg.required(true)))]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    #[command(flatten)]
    app: AppNameArgs,

    /// Window width
    #[arg(long, default_value = "1200")]
    width: u32,

    /// Window height
    #[arg(long, default_value = "800")]
    height: u32,

    /// Ask for a dark theme; a page keeps any colors it sets itself
    #[arg(short, long)]
    dark: bool,

    /// Close the window when it loses focus, as a popup panel does
    #[arg(long)]
    close_on_blur: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Print where an app keeps its profile, socket and cache
    #[command(arg_required_else_help = true)]
    #[command(after_help = "\
Each line is a label, then a path: profile, socket and cache. The app is named
as a launch names it: -n, else -t, else the URL. Nothing is created.

Examples:
  webviewrs paths -n rss
      where the app named rss keeps its cookies and storage
  webviewrs paths https://example.com
      the paths of a window launched with only that URL")]
    Paths(PathsArgs),
}

#[derive(clap::Args)]
#[command(group = clap::ArgGroup::new("app").args(["url", "title", "name"]).required(true).multiple(true))]
struct PathsArgs {
    #[command(flatten)]
    app: AppNameArgs,
}

/// The arguments that name an app's profile. A launch and `paths` both take them, so both accept
/// the same values and resolve the same name.
#[derive(clap::Args)]
struct AppNameArgs {
    /// URL to open, with its scheme, such as https://example.com
    #[arg(value_parser = parse_url)]
    url: Option<String>,

    /// Window title, which names the app when -n is absent (defaults to the URL)
    #[arg(short, long)]
    title: Option<String>,

    /// App name for persistent storage (defaults to the title, else the URL)
    #[arg(short, long)]
    name: Option<String>,
}

impl AppNameArgs {
    /// The app name these arguments resolve to, and which argument it came from.
    fn app_name(&self) -> (String, &'static str) {
        resolve_app_name(self.name.as_deref(), self.title.as_deref(), self.url.as_deref().unwrap_or_default())
    }
}

/// Accept a URL that opens with a scheme and a colon, as RFC 3986 spells one: a letter, then
/// letters, digits, `+`, `-` or `.`. A bare word such as `rss`, or a file path, would otherwise
/// name a profile and create its directory before the webview fails to load it. The hint sits on
/// a `tip:` line of its own, as clap prints its tips, because clap puts the refused value before
/// the message and the two would run past an 80-column terminal on one line.
///
/// A URL and a subcommand share the first word, so clap hands a mistyped subcommand such as `pths`
/// to this parser rather than suggesting the subcommand itself. A value near a subcommand's name
/// gets a tip naming that subcommand first, then the scheme tip, since it may still be a host
/// typed without its scheme.
fn parse_url(value: &str) -> Result<String, String> {
    const SCHEME_TIP: &str = "tip: add a scheme, such as https://example.com or file:///path";
    let scheme = value.split_once(':').map_or("", |(scheme, _)| scheme);
    let mut chars = scheme.chars();
    let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    if starts_with_letter && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        Ok(value.to_owned())
    } else if let Some(subcommand) = similar_subcommand(value) {
        Err(format!(
            "not a URL\n\n  tip: a similar subcommand exists: 'webviewrs {subcommand}'\n  {SCHEME_TIP}"
        ))
    } else {
        Err(format!("not a URL\n\n  {SCHEME_TIP}"))
    }
}

/// The subcommand whose name a refused URL most nearly spells, scored as clap scores its own
/// suggestions: Jaro similarity above 0.7. The names come from the assembled command tree, so a
/// renamed or added subcommand is suggested without a list to keep in step. A value with a colon
/// carries a scheme, so it is never read as a subcommand.
fn similar_subcommand(value: &str) -> Option<String> {
    use clap::CommandFactory;
    if value.contains(':') {
        return None;
    }
    Args::command()
        .get_subcommands()
        .map(|cmd| (strsim::jaro(value, cmd.get_name()), cmd.get_name().to_owned()))
        .filter(|(score, _)| *score > 0.7)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, name)| name)
}

/// The word clap's `help` subcommand was given that names no subcommand, as in `webviewrs help
/// pths`. A first word that is no subcommand is read as the URL, so only `help` reports one.
fn unknown_help_topic(err: &clap::Error) -> Option<String> {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    if err.kind() != ErrorKind::InvalidSubcommand {
        return None;
    }
    match err.get(ContextKind::InvalidSubcommand) {
        Some(ContextValue::String(word)) => Some(word.clone()),
        _ => None,
    }
}

/// Exit on a parse error as clap does, except for `help` given a word that names no subcommand.
/// clap reports that word with only its usage line, so this names the nearest subcommand and lists
/// them all, each read from the assembled command tree. The exit code is 2, clap's usage-error code.
fn exit_on_parse_error(err: clap::Error) -> ! {
    use clap::CommandFactory;
    let Some(word) = unknown_help_topic(&err) else { err.exit() };
    let names: Vec<String> = Args::command().get_subcommands().map(|cmd| cmd.get_name().to_owned()).collect();
    let listing = format!("the subcommands are {}; webviewrs --help says what each does", names.join(", "));
    let similar = similar_subcommand(&word).map(|name| format!("a similar subcommand exists: 'webviewrs help {name}'"));
    let tips: Vec<&str> = similar.iter().map(String::as_str).chain([listing.as_str()]).collect();
    print_error(&format!("help has no subcommand {word:?}"), &tips);
    std::process::exit(2);
}

/// The app name a profile is kept under: `-n`, else `-t`, else the URL. The second value names
/// which one it came from, for the error a name with nothing usable in it gets.
fn resolve_app_name(name: Option<&str>, title: Option<&str>, url: &str) -> (String, &'static str) {
    match (name, title) {
        (Some(name), _) => (name.to_owned(), "-n"),
        (None, Some(title)) => (title.to_owned(), "-t"),
        (None, None) => (url.to_owned(), "the URL"),
    }
}

/// Sanitize a string to be safe for use as a directory name
fn sanitize_name(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_lowercase()
}

/// The longest name one path component may hold on Linux, in bytes.
const NAME_MAX: usize = 255;

/// FNV-1a over 64 bits, as 16 hex digits. The algorithm fixes its output, unlike std's hasher,
/// whose output may differ between Rust releases, so every build finds the same directory.
fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The profile directory's name. A sanitized name that fits in one path component is used whole.
/// A longer one, such as a long URL, keeps the start that fits beside a hyphen and the FNV-1a hash
/// of the whole sanitized name.
fn profile_dir_name(name: &str) -> String {
    let sanitized = sanitize_name(name);
    if sanitized.len() <= NAME_MAX {
        return sanitized;
    }
    let suffix = format!("-{}", fnv1a_hex(sanitized.as_bytes()));
    let mut end = NAME_MAX - suffix.len();
    while !sanitized.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &sanitized[..end])
}

/// The directory name webviewrs keeps its files under, inside the platform's data and runtime
/// directories. A changed name moves every profile and socket, stranding their logins, so
/// it is a literal rather than the package name.
const APP_DIR_NAME: &str = "webviewrs";

/// The directory holding every profile, under the platform's data directory. None where there is
/// no data directory, as on Linux with neither `XDG_DATA_HOME` nor a home directory.
fn profiles_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join(APP_DIR_NAME))
}

/// Print a failure on stderr under the program's name, then each next step on a `tip:` line of its
/// own, as clap prints its tips. A failure and its next step on one line would run past an
/// 80-column terminal.
fn print_error(message: &str, tips: &[&str]) {
    eprintln!("webviewrs: {message}");
    for tip in tips {
        eprintln!("  tip: {tip}");
    }
}

/// Print a failure and its next steps, as `print_error` does, and exit 1.
fn exit_with_error(message: &str, tips: &[&str]) -> ! {
    print_error(message, tips);
    std::process::exit(1);
}

/// The directory holding every profile, and this app's profile directory inside it. A name that
/// sanitizes to nothing exits 2, and a platform with no data directory exits 1, each with the line
/// saying how to launch again.
fn locate_profile(app_name: &str, name_source: &str) -> (PathBuf, PathBuf) {
    // An empty directory name would make this profile the directory that holds every profile.
    let dir_name = profile_dir_name(app_name);
    if dir_name.is_empty() {
        print_error(
            &format!("the app name {app_name:?}, from {name_source}, has no usable character"),
            &["pass -n with a letter, digit or hyphen to name the profile"],
        );
        std::process::exit(2);
    }
    let Some(profiles) = profiles_dir() else {
        exit_with_error(
            "cannot find a data directory to keep profiles in",
            &["set XDG_DATA_HOME or HOME and launch again"],
        );
    };
    let data_dir = profiles.join(dir_name);
    (profiles, data_dir)
}

/// A profile's HTTP cache: `WebKitCache` inside the profile directory, because wry gives WebKit that
/// directory as its base for caches as well as for data. WebKit names, creates and fills it, so this
/// only repeats where it is, and no launch calls it.
fn webkit_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("WebKitCache")
}

/// Print where an app keeps its profile, socket and cache, one labeled path a line. It resolves the
/// profile and the socket through the functions a launch uses, and creates nothing.
fn print_paths(args: &PathsArgs) {
    let (app_name, name_source) = args.app.app_name();
    let (profiles, data_dir) = locate_profile(&app_name, name_source);
    println!("profile  {}", data_dir.display());
    println!("socket   {}", get_socket_path(&profiles, &data_dir).display());
    println!("cache    {}", webkit_cache_dir(&data_dir).display());
}

/// Create a profile's directory, and the directory holding every profile, if missing.
fn create_profile_dir(data_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)
}

/// The socket a profile's window takes focus requests on, in `$XDG_RUNTIME_DIR/webviewrs/` or
/// beside the profiles where that is unset. A Unix socket path holds at most 107 bytes, so the file
/// is named for the FNV-1a hash of the profile directory's path rather than for the app name.
/// Hashing the whole path keeps a profile under another data directory from answering for this one.
fn get_socket_path(profiles: &Path, data_dir: &Path) -> PathBuf {
    let dir = dirs::runtime_dir().map_or_else(|| profiles.to_path_buf(), |runtime| runtime.join(APP_DIR_NAME));
    dir.join(format!("{}.sock", fnv1a_hex(data_dir.as_os_str().as_bytes())))
}

/// The message a page posts with `window.ipc.postMessage` to close its window.
const CLOSE_MESSAGE: &str = "close";

/// The message a launch writes to an open instance's socket to raise its window.
const FOCUS_MESSAGE: &[u8] = b"focus";

/// Custom event for the event loop
#[derive(Debug, Clone)]
enum UserEvent {
    FocusWindow,
    Close,
}

/// Try to connect to an existing instance and request focus
fn try_focus_existing(socket_path: &Path) -> bool {
    if let Ok(mut stream) = UnixStream::connect(socket_path) {
        let _ = stream.write_all(FOCUS_MESSAGE);
        true
    } else {
        false
    }
}

/// Bind the profile's socket. Only a launch whose connect failed reaches this, so a socket file
/// already there is stale and is removed first.
fn bind_instance_socket(socket_path: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = socket_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    remove_instance_socket(socket_path);
    UnixListener::bind(socket_path)
}

/// Delete a profile's socket file. A missing file is the goal, so a failed removal is ignored.
fn remove_instance_socket(socket_path: &Path) {
    let _ = std::fs::remove_file(socket_path);
}

/// Hand a URL to the system's default browser. The launcher can run for as long as the browser does,
/// so it is waited for on a thread of its own, and the caller's window keeps answering. A failure
/// leaves the link doing nothing, which is what the webview would do without a handler.
fn open_in_system_browser(url: &str) {
    drop(open::that_in_background(url));
}

/// Whether a connection to the instance socket carries the focus message.
fn is_focus_request(stream: &mut impl Read) -> bool {
    let mut buf = [0u8; FOCUS_MESSAGE.len()];
    stream.read(&mut buf).is_ok() && buf == FOCUS_MESSAGE
}

/// Start listening for focus requests from other instances
fn start_instance_listener(listener: UnixListener, proxy: EventLoopProxy<UserEvent>) {
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            if is_focus_request(&mut stream) {
                let _ = proxy.send_event(UserEvent::FocusWindow);
            }
        }
    });
}

/// How often a window asks its page's renderer to run a trivial script.
#[cfg(gtk)]
const RENDERER_PROBE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a renderer may go without answering before it is stopped and the page reloaded. WebKit
/// marks a renderer unresponsive after 3 seconds. The longer wait leaves room for a page that is
/// busy on purpose.
#[cfg(gtk)]
const RENDERER_HANG_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// A renderer that ends again this soon after a reload stays down. Reloading it in a loop would spin,
/// and each crash can write a core dump of several hundred megabytes.
#[cfg(gtk)]
const RELOAD_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);

/// Reload the page when its renderer crashes or stops answering. WebKit runs the page in a web
/// process of its own. When that process ends, the window keeps its last frame and ignores input
/// until it is closed. A script sent every `RENDERER_PROBE_INTERVAL` finds a process that is alive
/// but stuck. One that has not answered for `RENDERER_HANG_LIMIT` is stopped, and the page reloads.
/// Each event is a line on stderr, so a launcher that keeps stderr keeps a record of it.
#[cfg(gtk)]
fn keep_renderer_alive(webview: &wry::WebView) {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Instant;
    use webkit2gtk::{WebProcessTerminationReason, WebViewExt};
    use wry::WebViewExtUnix;

    let view = webview.webview();
    let last_answer = Rc::new(Cell::new(Instant::now()));
    // A script dialog holds the renderer until the user dismisses it, so no probe answers meanwhile.
    // The next answer clears the flag, because one arrives only once the dialog is gone.
    let dialog_open = Rc::new(Cell::new(false));
    let last_reload: Cell<Option<Instant>> = Cell::new(None);

    view.connect_script_dialog({
        let dialog_open = dialog_open.clone();
        move |_, _| {
            dialog_open.set(true);
            false
        }
    });

    view.connect_web_process_terminated({
        let last_answer = last_answer.clone();
        move |view, reason| {
            let how = match reason {
                WebProcessTerminationReason::Crashed => "crashed",
                WebProcessTerminationReason::ExceededMemoryLimit => "passed WebKit's memory limit",
                WebProcessTerminationReason::TerminatedByApi => "was stopped",
                _ => "ended",
            };
            if last_reload.get().is_some_and(|at| at.elapsed() < RELOAD_COOLDOWN) {
                print_error(
                    &format!("the page's renderer {how} again within a minute of a reload, so it stays down"),
                    &["close the window and launch it again"],
                );
                return;
            }
            print_error(&format!("the page's renderer {how}; reloading the page"), &[]);
            last_reload.set(Some(Instant::now()));
            last_answer.set(Instant::now());
            view.reload();
        }
    });

    gtk::glib::timeout_add_local(RENDERER_PROBE_INTERVAL, move || {
        let silent = last_answer.get().elapsed();
        if silent >= RENDERER_HANG_LIMIT && !dialog_open.get() {
            print_error(
                &format!("the page's renderer has not answered for {} seconds; stopping it", silent.as_secs()),
                &[],
            );
            last_answer.set(Instant::now());
            view.terminate_web_process();
            return gtk::glib::ControlFlow::Continue;
        }
        let (last_answer, dialog_open) = (last_answer.clone(), dialog_open.clone());
        view.evaluate_javascript("0", None, None, None::<&webkit2gtk::gio::Cancellable>, move |_| {
            last_answer.set(Instant::now());
            dialog_open.set(false);
        });
        gtk::glib::ControlFlow::Continue
    });
}

fn main() {
    let args = Args::try_parse().unwrap_or_else(|err| exit_on_parse_error(err));

    if let Some(Command::Paths(paths)) = &args.command {
        print_paths(paths);
        return;
    }
    let (app_name, name_source) = args.app.app_name();
    let url = args.app.url.expect("clap requires the URL when no subcommand is given");
    let title = args.app.title.unwrap_or_else(|| url.clone());
    let (profiles, data_dir) = locate_profile(&app_name, name_source);

    if let Err(err) = create_profile_dir(&data_dir) {
        exit_with_error(
            &format!("cannot create the profile directory {}: {err}", data_dir.display()),
            &["make its parent writable, or set XDG_DATA_HOME to a writable directory"],
        );
    }

    let socket_path = get_socket_path(&profiles, &data_dir);

    // Check if another instance is running. The line is a status message, so it goes to stderr.
    if try_focus_existing(&socket_path) {
        eprintln!("webviewrs: {app_name:?} is already open, so its window was focused and {url} was not opened");
        return;
    }

    // Bound before the window is built, so a launch racing this one queues on the socket rather
    // than opening a second window.
    let listener = match bind_instance_socket(&socket_path) {
        Ok(listener) => Some(listener),
        Err(err) => {
            print_error(
                &format!("cannot listen for focus requests on {}: {err}", socket_path.display()),
                &["close this window before relaunching this name, or a second one opens"],
            );
            None
        }
    };
    // A launch whose bind failed leaves the socket alone on close, because another instance may be
    // listening on it.
    let owned_socket = listener.as_ref().map(|_| socket_path.clone());

    // tao initializes GTK only when the event loop is built, and gtk-rs panics on a GTK call
    // before that: WebContext::new and the --dark settings lookup both are.
    #[cfg(gtk)]
    {
        if let Err(err) = gtk::init() {
            exit_with_error(
                &format!("cannot start GTK: {err}"),
                &["launch from a graphical session where DISPLAY or WAYLAND_DISPLAY is set"],
            );
        }

        // Set dark mode preference if requested
        if args.dark {
            if let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_application_prefer_dark_theme(true);
            }
        }
    }

    // Create web context with persistent data directory
    let mut web_context = WebContext::new(Some(data_dir));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let close_proxy = event_loop.create_proxy();

    // Start listening for other instances
    if let Some(listener) = listener {
        start_instance_listener(listener, proxy);
    }

    // This failure and the webview's below print the toolkit's error with no tip. On GTK the
    // display already opened in gtk::init, and a missing WebKitGTK stops the binary at load,
    // before main runs. So neither failure can be a missing display or library.
    let window = WindowBuilder::new()
        .with_title(&title)
        .with_inner_size(tao::dpi::LogicalSize::new(args.width, args.height))
        .build(&event_loop)
        .unwrap_or_else(|err| exit_with_error(&format!("cannot create the window: {err}"), &[]));

    let mut builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(&url)
        .with_new_window_req_handler(|url, _features| {
            open_in_system_browser(&url);
            NewWindowResponse::Deny
        })
        .with_ipc_handler(move |request| {
            if request.body() == CLOSE_MESSAGE {
                let _ = close_proxy.send_event(UserEvent::Close);
            }
        });

    // Ask the page for a dark color scheme if requested. The script runs at document start, when the
    // root element exists and `document.head` is still null, so the meta tag waits for the parsed page.
    if args.dark {
        builder = builder.with_initialization_script(
            r#"
            // Mark the root element's color-scheme dark
            document.documentElement.style.colorScheme = 'dark';
            // Set the color-scheme meta tag as well
            document.addEventListener('DOMContentLoaded', () => {
                let meta = document.querySelector('meta[name="color-scheme"]');
                if (!meta) {
                    meta = document.createElement('meta');
                    meta.name = 'color-scheme';
                    document.head.appendChild(meta);
                }
                meta.content = 'dark';
            });
            "#,
        );
    }

    #[cfg(not(gtk))]
    let webview = builder.build(&window);

    #[cfg(gtk)]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().expect("tao builds each window with a default GTK box");
        builder.build_gtk(vbox)
    };

    let _webview = webview.unwrap_or_else(|err| exit_with_error(&format!("cannot build the webview: {err}"), &[]));

    #[cfg(gtk)]
    {
        keep_renderer_alive(&_webview);

        // A page's `window.close()` reaches WebKit's close signal, and wry answers it by destroying
        // the webview alone. Ending the event loop here closes the window and removes the socket, as
        // a posted `close` message does, rather than leaving an empty window that holds the name.
        use webkit2gtk::WebViewExt;
        use wry::WebViewExtUnix;
        let page_close_proxy = event_loop.create_proxy();
        _webview.webview().connect_close(move |_| {
            let _ = page_close_proxy.send_event(UserEvent::Close);
        });
    }

    let close_on_blur = args.close_on_blur;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        let close = match event {
            Event::UserEvent(UserEvent::FocusWindow) => {
                window.set_focus();
                false
            }
            Event::UserEvent(UserEvent::Close)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => true,
            Event::WindowEvent {
                event: WindowEvent::Focused(false),
                ..
            } => close_on_blur,
            _ => false,
        };
        if close {
            if let Some(path) = &owned_socket {
                remove_instance_socket(path);
            }
            *control_flow = ControlFlow::Exit;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // A reader who reaches a command through its help needs a command to copy, so every node in
    // the tree carries an Examples block in its after_help, and a new subcommand without one fails.
    #[test]
    fn every_command_in_the_tree_carries_examples() {
        use clap::CommandFactory;
        fn walk(cmd: &clap::Command, path: &str, missing: &mut Vec<String>) {
            let path = format!("{path} {}", cmd.get_name()).trim().to_owned();
            let after_help = cmd.get_after_help().map(ToString::to_string).unwrap_or_default();
            if !after_help.contains("Examples:\n  webviewrs ") {
                missing.push(path.clone());
            }
            for sub in cmd.get_subcommands() {
                walk(sub, &path, missing);
            }
        }
        let mut missing = Vec::new();
        walk(&Args::command(), "", &mut missing);
        assert!(missing.is_empty(), "commands with no Examples block: {missing:?}");
    }

    #[test]
    fn a_url_opens_a_window_and_paths_runs_the_subcommand() {
        let open = Args::try_parse_from(["webviewrs", "https://example.com"]).unwrap();
        assert!(open.command.is_none());
        assert_eq!(open.app.url.as_deref(), Some("https://example.com"));

        let paths = Args::try_parse_from(["webviewrs", "paths", "-n", "rss"]).unwrap();
        let Some(Command::Paths(paths)) = paths.command else {
            panic!("paths parsed as a URL")
        };
        assert_eq!(paths.app.name.as_deref(), Some("rss"));

        for bare in [&["webviewrs"][..], &["webviewrs", "paths"]] {
            let err = Args::try_parse_from(bare).err().expect("a bare command parsed");
            assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand);
        }
        // `help` is clap's help subcommand, never a URL, and a word after it that names no
        // subcommand is the one its refusal names.
        for help in [&["webviewrs", "help"][..], &["webviewrs", "help", "paths"]] {
            let err = Args::try_parse_from(help).err().expect("help parsed as a launch");
            assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp);
        }
        let err = Args::try_parse_from(["webviewrs", "help", "pths"]).err().expect("help pths parsed");
        assert_eq!(unknown_help_topic(&err).as_deref(), Some("pths"));
        assert!(Args::try_parse_from(["webviewrs", "./page.html"]).is_err());

        // A mistyped subcommand reaches the URL parser, which names the subcommand it was near.
        assert_eq!(similar_subcommand("pths").as_deref(), Some("paths"));
        assert_eq!(similar_subcommand("help"), None);
    }

    #[test]
    fn resolve_app_name_takes_the_name_then_the_title_then_the_url() {
        assert_eq!(
            resolve_app_name(Some("rss"), Some("RSS"), "https://a.example"),
            ("rss".to_owned(), "-n")
        );
        assert_eq!(resolve_app_name(None, Some("RSS"), "https://a.example"), ("RSS".to_owned(), "-t"));
        assert_eq!(
            resolve_app_name(None, None, "https://a.example"),
            ("https://a.example".to_owned(), "the URL")
        );
    }

    // The handshake runs on a real Unix socket in a private directory, through the functions a
    // launch and the listener thread call, so it needs no display.
    #[test]
    fn a_second_launch_focuses_the_instance_bound_on_a_real_socket() {
        let dir = std::env::temp_dir().join(format!("webviewrs-socket-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket_path = dir.join("instance.sock");

        // A socket file whose listener is gone, as a crashed instance leaves it.
        drop(UnixListener::bind(&socket_path).unwrap());
        assert!(socket_path.exists());
        assert!(!try_focus_existing(&socket_path));

        let listener = bind_instance_socket(&socket_path).unwrap();
        assert!(try_focus_existing(&socket_path));
        let (mut stream, _) = listener.accept().unwrap();
        assert!(is_focus_request(&mut stream));

        remove_instance_socket(&socket_path);
        assert!(!socket_path.exists());
        assert!(!try_focus_existing(&socket_path));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sanitize_name_keeps_word_characters_and_folds_the_rest() {
        assert_eq!(sanitize_name("RSS"), "rss");
        assert_eq!(sanitize_name("New Music"), "new_music");
        assert_eq!(sanitize_name(" my-app_1 "), "my-app_1");
        assert_eq!(sanitize_name("https://example.com"), "https___example_com");
        assert_eq!(sanitize_name("///"), "");
    }

    // A changed hash moves every long-named profile and every socket, so the published FNV-1a
    // 64-bit vectors pin it.
    #[test]
    fn fnv1a_hex_matches_the_published_vectors() {
        assert_eq!(fnv1a_hex(b""), "cbf29ce484222325");
        assert_eq!(fnv1a_hex(b"a"), "af63dc4c8601ec8c");
        assert_eq!(fnv1a_hex(b"foobar"), "85944171f73967e8");
    }

    #[test]
    fn profile_dir_name_keeps_a_name_that_fits_whole() {
        let name = "a".repeat(NAME_MAX);
        assert_eq!(profile_dir_name(&name), name);
    }

    #[test]
    fn profile_dir_name_cuts_a_long_name_and_appends_its_hash() {
        let name = "a".repeat(300);
        let dir = profile_dir_name(&name);
        assert_eq!(dir.len(), NAME_MAX);
        assert_eq!(dir, format!("{}-{}", "a".repeat(238), fnv1a_hex(name.as_bytes())));

        let other = format!("{}b", "a".repeat(299));
        assert_ne!(profile_dir_name(&other), dir);
    }

    #[test]
    fn profile_dir_name_cuts_on_a_character_boundary() {
        // Three bytes each, so byte 238 falls inside a character and the cut steps back to 237.
        let name = "日".repeat(100);
        let dir = profile_dir_name(&name);
        assert_eq!(dir, format!("{}-{}", "日".repeat(79), fnv1a_hex(name.as_bytes())));
    }
}
