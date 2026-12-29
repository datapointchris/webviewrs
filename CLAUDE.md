# webviewrs

A Rust CLI that opens one URL in a native window with no browser chrome. It keeps cookies and
local storage per app name. Launching a name that is already open focuses that window instead. It
is built on wry, for the webview, and tao, for the window and event loop.

## A build needs the WebKitGTK development packages

On Linux, wry and tao link against the system's WebKitGTK 4.1 and GTK 3. Without their development
headers, `cargo build` fails in a `-sys` crate's build script, such as `glib-sys`. The
`cargo-clippy` pre-commit hook builds the crate, so a commit fails the same way on a machine
missing them. On Arch, the README's `pacman` line is enough. On Debian and Ubuntu, the tested
package set is the `install system dependencies` step in `.github/workflows/validate.yml`.

That apt step is copied into every workflow job that compiles the crate.
`rg -n libwebkit2gtk .github/` lists every copy, and a change to the package set edits all of
them. The publish job needs the packages too, because `cargo publish` builds the packaged crate
before uploading it.

## Linux and the BSDs take GTK's path through `main`

wry builds its webview on GTK on Linux and the BSDs. The `gtk` dependency's target table in
`Cargo.toml` is the one list of those platforms, because Cargo resolves it before any build script
runs. `build.rs` evaluates that table's cfg against the target with `cfg-expr` and emits `gtk`,
which `main.rs` reads, so a BSD runs the Linux path whole.

- **`gtk::init` runs by hand, before `WebContext::new`.** tao initializes GTK when the event loop
  is built, and the web context is created before that. gtk-rs panics on a GTK call made before
  initialization, and the `--dark` settings lookup is one.
- **The webview goes into tao's default GTK box through `build_gtk`.** wry's `build`, which takes
  the window itself, supports only X11 on Linux. `build_gtk` works under Wayland as well.
- **The renderer watchdog in `keep_renderer_alive` calls WebKitGTK through the `webkit2gtk` crate.**
  wry's own `eval` drops its callback while a page is still loading, which would read as a hang.
  The crate has to stay the version that wry pins. With a second copy in the build, `webview()`
  returns a type from the other copy. The build then fails.
- **The watchdog leaves a page alone while it shows a script dialog.** An `alert` holds the
  renderer, so no probe answers until the user dismisses it. In a test run with the guard removed,
  the watchdog killed and reloaded a page after its dialog had been open for 30 seconds.
- **`--dark` sets GTK's dark-theme preference on the GTK platforms only.** On every platform it
  also injects a script setting the page's `color-scheme` to dark.
- **Only Linux is built.** CI runs on Ubuntu, and the release builds `x86_64-unknown-linux-gnu`
  alone, so no workflow compiles the `build` branch for macOS, iOS and Android, or the GTK branch
  for a BSD. Windows cannot compile at all, because the single-instance socket imports
  `std::os::unix` unconditionally.

## An app name is one profile and one window

The README's sections `An app name is one profile and one window` and `A name that is open takes
the launch, through its socket` hold the rules a user sees: how a name is chosen and sanitized,
the cut of a long name, where the socket lives, and what a stale socket or a failed bind does.
These are what a change to that code has to keep true:

- **An empty sanitized name is refused in `locate_profile`, before anything touches disk.** An
  empty directory name would make the profile the `webviewrs/` directory itself. The exit code is
  2, clap's usage-error code.
- **`webviewrs paths` prints the profile and the socket through the functions a launch uses**:
  `resolve_app_name`, `locate_profile` and `get_socket_path`. The README points at it rather than
  writing the paths out, so a moved location changes only the code. It creates nothing.
- **`webkit_cache_dir` repeats a location that wry and WebKit choose**, and no launch calls it.
  After a wry upgrade, launch a throwaway name and check that its `cache` line names a directory
  that exists.
- **`profile_dir_name` cuts a long name on a character boundary**, so a multi-byte character at
  the cut never splits.
- **Both hashes come from `fnv1a_hex`**, whose docstring says why it is not std's hasher. A changed
  hash moves every long-named profile and every socket, stranding their logins.
- **`get_socket_path`'s docstring says why the socket is named for a hash of the profile's path.**
  `main`'s comments say why the bind comes before the window and why only the instance that bound
  the socket removes it.

## A new-window request opens the system browser

A `target="_blank"` link or a `window.open` call goes to the default browser through the `open`
crate, and the handler refuses the window. wry drops these requests silently when no handler is
set. The app never opens a second webview window.

## A page's `close` message and a lost focus end the event loop

wry's IPC handler turns the page message `close` into `UserEvent::Close`. WebKit's `close` signal,
which a page's `window.close()` raises, does the same on GTK. wry's own handler of that signal
destroys only the webview, so without ours the window stays open, empty. With `--close-on-blur`,
tao's `WindowEvent::Focused(false)` does the same. Both exits share the `CloseRequested` path, so
each removes the socket the instance bound.

- **`close` is a contract with every page that posts it.** Renaming it strands their close.
- **wry drops a message from a page whose URL `http::Uri` refuses**, which covers every `file://`
  page. So a desk check of the close serves its page from `127.0.0.1`.
- **wry stays at 0.56.1 or later.** An earlier wry aborts the process on such a message rather
  than dropping it, so any `file://` page that posts would abort the app.

## Every external effect has one door

Anything that leaves the process goes through one named function in `src/main.rs`, and every
caller uses it.

- **The profile directory** is created only by `create_profile_dir`. WebKit then writes the
  profile's cookies and storage into it, through the `WebContext` built on that path.
- **The single-instance socket** is reached only through its helpers. `try_focus_existing`
  connects and sends `focus`. `bind_instance_socket` creates the socket's directory and binds.
  `remove_instance_socket` deletes the file, both for a stale socket before a bind and on a clean
  close. `start_instance_listener` reads requests on the bound socket, each checked by
  `is_focus_request`.
- **The system browser** is started only by `open_in_system_browser`, from the new-window handler.

The code makes no network call of its own and runs no subprocess beyond the browser hand-off. The
webview's own page loads are WebKit's.

## A change is checked by running it

`task --list` shows the developer commands: `setup`, `build`, `test`, `lint`, `format` and
`install`. `task lint` runs clippy with the commit hook's flags. Its `cargo fmt --check` writes no
file, while the commit hook runs `cargo fmt` and rewrites the sources. When the hook rewrites a
file, the commit fails, and that file needs staging again.

`cargo test` runs the unit tests at the foot of `src/main.rs`. They pin the profile name: its
sanitizing, its cut at 255 bytes, and the FNV-1a hash behind long names and sockets. One test runs
the single-instance handshake on a real Unix socket in a temporary directory: a stale socket file,
the bind that replaces it, a second launch's `focus` message and the socket's removal. Everything
that needs a display is checked by launching the binary under a throwaway name:
`cargo run -- -n scratch https://example.com`. A name
that is already open, such as an installed copy's, gets focused, and the new build exits before
drawing anything. A throwaway name also keeps the run out of a real profile's cookies.

## A release is cut from a push to `main` that carries a releasable commit

- **`release.yml` calls `validate.yml` first**, so a commit that fails validation is never
  released.
- **The version in `Cargo.toml` belongs to the release.** semantic-release picks it from the
  conventional commits, and `cargo set-version` from cargo-edit writes it into `Cargo.toml` and
  `Cargo.lock`. The release then pushes a `chore(release)` commit to `main`, so a local `main` is
  behind after every release.
- **There is no changelog file.** The notes go in the GitHub release body.
- **The archive name is a contract with cargo-binstall.** The build job tars the binary at the
  archive root as `webviewrs-<version>-<target>.tar.gz`, beside a `.sha256`.
  `[package.metadata.binstall]` in `Cargo.toml` describes that name and layout. Changing one
  without the other breaks `cargo binstall webviewrs`.
- **The publish job runs `cargo publish` to crates.io** after the build. `Cargo.lock` is committed
  so the release build runs with `--locked`.

## A config file with a stamp on its first line is generated

Those files are generated outside this repo, and a hand edit to one is lost at the next
regeneration. A block opened by a `# > custom:` comment is kept, and both WebKitGTK steps in
`validate.yml` are such blocks. `release.yml`, `.releaserc.json` and `Cargo.toml` are written by
hand. `rust-toolchain.toml` is generated, and rustup reads it on every cargo call, so no workflow
installs a toolchain.
