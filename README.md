# webviewrs

Opens one URL in a native window with no browser chrome: no address bar, no tabs, no toolbar. Each
app name keeps its own cookies and local storage, so a site you log into stays logged in. Launching
a name that is already open focuses that window instead of opening a second one.

It is a window around one site, never a browser. The page's own links navigate inside the window. A
link that asks for a new window opens in the default browser. The webview comes from wry and the
window from tao, and on Linux the engine underneath is WebKitGTK.

## Install

```bash
sudo pacman -S webkit2gtk-4.1 noto-fonts-emoji                       # Arch: WebKitGTK 4.1 brings GTK 3; the font draws emoji
sudo apt-get install libwebkit2gtk-4.1-0 fonts-noto-color-emoji      # Debian, Ubuntu: the runtime libraries the prebuilt binary loads
cargo binstall webviewrs                                             # the prebuilt binary attached to the GitHub release
cargo install webviewrs                                              # or build the crates.io release from source
```

The binary links WebKitGTK 4.1 and GTK 3 when it loads, so the system packages come before either
cargo command. Arch packages carry their headers, so the `pacman` line also covers a source build.
The `apt-get` line covers the prebuilt binary only. On Debian and Ubuntu, a source build also needs
the development packages CI installs, listed in the `install system dependencies` step of
[validate.yml](.github/workflows/validate.yml).

The release attaches one prebuilt binary, for `x86_64-unknown-linux-gnu`. `cargo binstall` is a
separate tool, installed with `cargo install cargo-binstall`.

Linux is the one platform CI builds, and the window runs under X11 or Wayland. Windows cannot
compile it, because the single-instance socket is a Unix socket.

## Starting from scratch

```bash
webviewrs --help                                       # loads WebKitGTK and GTK; a missing library fails here
webviewrs -n example -t Example https://example.com &  # a window on example.com, under the name "example"
webviewrs -n example https://example.com               # that name is open: its window comes forward
```

The third command opens nothing. A name that is already open takes the launch, so its window comes
forward, the process exits 0, and the URL on that command line is ignored. Close the window and the
same command opens it again, with the profile's cookies and storage intact.

`webviewrs --help` lists every option.

## An app name is one profile and one window

```bash
webviewrs -n rss -t RSS --dark https://rss.example.com    # a reader, dark, under the name "rss"
webviewrs -n youtube -t "New Music" --dark "https://www.youtube.com/playlist?list=ABC123"
webviewrs paths -n rss                                     # where "rss" keeps its profile, socket and cache
```

The name is `-n`, else the title `-t`, else the URL. It names the app's profile directory, which
holds the webview's cookies and local storage. `webviewrs paths` takes the same `-n`, `-t` or URL
and prints that directory on its `profile` line, opening nothing. Changing `-t` on an app launched
without `-n` starts an empty profile, and the old logins stay in the old directory. Pass `-n` for
anything you log into. To reset an app, close its window and delete its `profile` directory. The
next launch starts an empty profile.

The name is sanitized before it becomes a directory. Every character that is not alphanumeric, `-`
or `_` becomes `_`, outer underscores are trimmed, and the result is lowercased. Names that sanitize
alike, such as `RSS` and `rss`, share one profile and one window. A name with no letter, digit or
hyphen sanitizes to nothing, such as `-n "///"` or a title of only punctuation. webviewrs refuses
it before writing anything, with an error and a tip on stderr, and exits 2.

A sanitized name longer than 255 bytes, the most one path component holds, is cut to fit. It keeps
its start, then a hyphen and a 16-digit hash of the whole sanitized name. Two long URLs that share
a start still get two profiles.

Each profile directory also holds two stores that WebKit fills. Its HTTP cache is the `cache` line of
`webviewrs paths`. Its HSTS list is `hsts-storage.sqlite`. Deleting the directory clears both.

## A name that is open takes the launch, through its socket

A launch first connects to the profile's socket, the `socket` line of `webviewrs paths`. Its file
name is a 16-digit hash of the profile directory's path, so a long name never pushes it past the
107 bytes a Unix socket path can hold. A profile under another data directory has a socket of its
own.

A live instance takes the `focus` message and raises its window. The new process exits 0 without
opening its URL. On stderr it names the app that was open and the URL it did not open. When the connect fails, any socket file
there is stale, so the new instance deletes it and binds its own. A clean close removes the socket.

A bind that fails prints the socket's path and the error on stderr. That window still opens, and
the next launch of that name opens a second window.

## A new-window request opens the system browser

A `target="_blank"` link or a `window.open` call goes to the default browser through the `open`
crate, and the webview refuses the window. Without that handler, wry drops such a request silently
and the link does nothing. The app never opens a second webview window.

## A page closes its window by posting `close`

```js
window.ipc.postMessage('close');   // the page's own close, such as on Esc
```

The window then closes as it does when the window manager closes it, and its socket is removed.
webviewrs ignores any other message.

A page's `window.close()` closes the window the same way. WebKit honors that call only while the
window's history holds one page, so a page reached by navigating posts `close` instead.

Only a page served over `http` or `https` can close its window. wry drops a message from a page whose
address is not an HTTP URI, and every `file://` page is one. A local page closes its window when it
is served from `127.0.0.1`.

```bash
webviewrs -n panel -t Panel --close-on-blur http://127.0.0.1:8080/   # closes when another window takes focus
```

`--close-on-blur` closes the window when it loses focus, as a popup panel does. It is off by default,
so an app window stays open while you work in another.

A native `<select>` dropdown takes the window's focus when it opens. In a `--close-on-blur` window,
opening one closes the window. A page meant for the flag draws its own dropdowns.

## webviewrs reloads a page when its renderer crashes or hangs

WebKit runs each page in a web process of its own. When that process dies, the window keeps its
last frame and ignores input until it is closed. webviewrs reloads the page into a new process
instead. It prints the reason on stderr.

Every 10 seconds, webviewrs sends the page a trivial script. When the process has not answered for
30 seconds, webviewrs stops it. The page then reloads the same way. While the page shows an
`alert`, `confirm` or `prompt` dialog, webviewrs leaves it alone. The page is then waiting on the
user rather than stuck.

Reloading loses whatever the page held only in memory, such as a playing video's position. When the
renderer ends again within a minute of a reload, webviewrs leaves it down and says so on stderr.
Otherwise webviewrs would reload a page in a loop when the page crashes as it loads.

## `--dark` asks for dark, and the page decides how

On Linux, `--dark` sets GTK's dark-theme preference before the window opens. It also injects a
script that marks the page's `color-scheme` as dark, through a `<meta>` tag and the root element's
style. A page keeps any colors it sets itself.

## Working on it

```bash
cargo build                                   # needs the system packages under Install
cargo run -- -n scratch https://example.com   # a throwaway name, kept apart from real profiles
```

`cargo test` covers how an app name becomes a profile directory. It also runs the single-instance
handshake on a real Unix socket in a temporary directory. The window itself is checked by
launching it on a display. A name that is already open, such as an installed copy's, gets focused,
and the new build exits before drawing anything. A throwaway name also keeps the run out of a real
profile's cookies.

CI cuts a release from every push to `main` that carries a releasable conventional commit. The
release writes the version into `Cargo.toml`, so a change never edits it. The notes are each GitHub
release's body, and there is no changelog file.
