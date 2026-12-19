# Astoria

Astoria is a lightweight desktop music player written in Rust. It combines a native pure-Rust Winamp 2.x Classic (`.wsz`) interface with Spotify Premium streaming and local audio playback, built without Electron, WebView, or Chromium.

## Download (Windows 10/11 x64)

Prebuilt Windows binaries are published on [GitHub Releases](https://github.com/skierrz/astoria/releases/latest):

- **`Astoria-Setup-x64.exe`** - Per-user Windows installer (Start Menu shortcut, optional Desktop shortcut, Add/Remove Programs uninstaller, no administrator elevation required by default).
- **`Astoria-Windows-x64.exe`** - Standalone portable executable. Statically linked against the Windows CRT, so it requires no Visual C++ Redistributable or installation; double-click to run.
- **`SHA256SUMS.txt`** - SHA-256 checksums for verifying downloaded binaries.

> **Unsigned binary notice:** Early releases are not yet Authenticode code-signed. Windows Defender SmartScreen may show "Windows protected your PC" on first run; choose **More info -> Run anyway** if you verified the download from GitHub Releases and `SHA256SUMS.txt`.

### Updating

Astoria includes a built-in GitHub Releases updater in **Preferences (`Ctrl+P`) -> `DISPLAY` -> `CHECK FOR UPDATES`** (and **Main Menu -> `Options` -> `Check for Updates...`**). Every update download is verified against `SHA256SUMS.txt` over GitHub HTTPS before replacing the portable binary or running the installer. Settings (`%APPDATA%\astoria\`) and cached `.wsz` skins and account data (`%LOCALAPPDATA%\astoria\`) are preserved across updates.

## Features

- **Native Winamp Classic Interface (`crates/astoria-engine`, `crates/astoria-wsz`):**
  - Five independently dockable Winamp windows (`Main`, `EQ`, `Playlist`, `Lyrics`, `Options`) with Winamp 2.91 magnetic docking (`Main` drags the docked cluster; hold `Shift` while dragging `Main` to detach or disable snapping; non-Main windows detach individually).
  - Per-window `[=]` WindowShade and `[X]` close controls, `REGION.TXT` shaped window cutouts on `Main` and `EQ`, `25x29px` tiled resizing on `Playlist`, `Lyrics`, and `Options`, Clutterbar `A` Always-on-Top pinning (`Ctrl+A`), and `50%` to `300%` granular scaling with Smooth (linear) or Crisp (nearest-neighbor) filtering.
  - Supports standard Winamp 2.x `.wsz` skins. Fetches `base-2.91.wsz` into local app data on first launch (with built-in `Astoria Slate` offline fallback), supports drag-and-drop `.wsz` loading, and includes an Archive.org Winamp Skin Museum browser inside **Preferences (`Ctrl+P`) -> `SKINS`**.
  - Context-aware `.wsz`-sampled right-click menus for each window and control region.
- **Spotify Premium (`crates/astoria-spotify`):**
  - OAuth 2.0 PKCE browser sign-in, live Queue (with previous, current, and upcoming tracks), Playlists, Liked Songs (batched metadata loading with local disk cache and virtualized scrolling for large libraries), Recently Played, global Spotify catalog Search (`SEARCH` / `Ctrl+K`), instant in-list Filter (`Ctrl+F` / `/`), dynamic personalized Song Radio (`RADIO`, seed track first, with Spotify steering pills), Likes and playlist add/remove writes with confirmation feedback, Shuffle and Repeat controls (reflecting active Smart Shuffle state from Spotify), Spotify Connect device switching (with active output labels and remote device volume controls), Spotify Jam sessions (start a Jam with clipboard invite link, join from an invite link or code, toggle guest playback control, remove listeners, end or leave a Jam), AI DJ (`DJ X`) with official Connect vibe-switch signals, and click-to-seek Synced Lyrics.
  - Four streaming quality tiers (`Highest`, `High`, `Medium`, `Data Saver`, defaulting to `Highest`): under Official Soloist these select 24-bit/44.1 kHz FLAC / `320k` / `160k` / `96k`; under `librespot` they map to `320k` / `160k` / `96k` / `96k`.
  - Supports **Official Spotify Soloist** (24-bit/44.1 kHz Lossless FLAC playback using your personal Soloist API key and the official `soloist.exe` binary, downloadable in-app from **Preferences -> `SPOTIFY`**) as well as built-in `librespot` playback (`320 kbps` Ogg Vorbis) and Connect receiver support.
- **Local Audio & DSP (`crates/astoria-audio`):**
  - Plays FLAC (`.flac`), MP3 (`.mp3`), Ogg Vorbis (`.ogg`, `.oga`), WAV (`.wav`), M4A (`.m4a`, including AAC and ALAC), AAC (`.aac`), ALAC (`.alac`), and AIFF (`.aif`, `.aiff`) files via drag-and-drop, file picker (`L`), menus, or command-line arguments (and folders via drag-and-drop, menus, or command-line arguments).
  - 10-band biquad Equalizer (`EQ`), balance, and mono downmix for local files and `librespot` playback; selectable local audio output device in **Preferences (`Ctrl+P`) -> `AUDIO`** for local files and `librespot` (Official Soloist uses the Windows default audio output); Auto-Level volume normalization (`EQ AUTO` / ReplayGain) across local, `librespot`, and Soloist playback; 2048-point FFT spectrum and oscilloscope visualizer (with Windows WASAPI Process Loopback capture during Soloist playback); Windows Taskbar hover transport buttons (`ITaskbarList3`); and OS media controls with album cover art (`souvlaki`).

## Everyday Controls

| Action | Shortcut / Interaction |
| --- | --- |
| Pause / Resume | `Space` or `C` |
| Previous / Play / Stop / Next | `Z` / `X` / `V` / `B` |
| Volume Up / Down | `Up` / `Down` or scroll wheel on Main |
| Shuffle / Repeat | `S` / `R` |
| Like / Unlike Now Playing | `H`, Playlist `ADD` / `REM` (`+` / `-` on some skins), or Windows taskbar Like button |
| Play Track in Playlist | Double-click row or press `Enter` (single-click selects) |
| Scroll Playlist Fast | Drag scrollbar thumb, scroll wheel, or press `PageUp` / `PageDown` / `Home` / `End` |
| Global Spotify Search | `Ctrl+K` (`SEARCH` tab) |
| Filter Current Playlist View | `Ctrl+F` or `/` |
| Open Preferences (`DISPLAY` / `AUDIO` / `SPOTIFY` / `SKINS`) | `Ctrl+P` or Clutterbar `O` |
| Spotify Connect & Jam | `Ctrl+Shift+D`, `MIS` -> `Connect & Jam...`, or **Preferences -> `SPOTIFY`** |
| Pin Always on Top | `Ctrl+A` or Clutterbar `A` |
| Toggle EQ / Playlist / Lyrics | `Alt+G` / `Alt+E` / `Alt+L` |
| Open Winamp Skin Museum | `Alt+S` |
| Open Local Audio Files | `L` or drag files/folders onto any window |
| Reload UI (Keep Soloist Audio) | `Ctrl+Shift+R` |
| Detach Main / Disable Snap | Hold `Shift` while dragging |
| Toggle WindowShade | Double-click any window titlebar or click `[=]` |
| Context Menus | Right-click Main, Now Playing, Vis, Clock, Transport, EQ, Playlist rows/buttons, Lyrics, or Options |

## Spotify Soloist Lossless Setup

Spotify Premium accounts with access to the official Spotify Soloist headless engine can enable 24-bit/44.1 kHz Lossless FLAC playback:

1. Open **Preferences (`Ctrl+P`) -> `SPOTIFY`**.
2. Click **`DOWNLOAD`** (or **`LOCATE EXE`** if you already have `soloist.exe`), paste your personal Soloist API key into the key field, and click **`SAVE`**.
3. Soloist starts automatically once both the binary and API key are configured (click **`START`** if stopped). Select **`Astoria`** in your Spotify Connect devices when prompted to pair.

API keys and tokens are stored locally in `%LOCALAPPDATA%\astoria\` and are never committed or transmitted anywhere outside Spotify.

## Building from Source

Requires a stable Rust toolchain.

### Windows (Static CRT Release Build)

```pwsh
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --locked --bin astoria
```

### Standard Build & Tests

```sh
cargo test --workspace --locked
cargo build --release --locked --bin astoria
```

### Linux Build Dependencies

On Debian/Ubuntu, install the audio and system development libraries before building or running tests:

```sh
sudo apt-get install -y pkg-config libasound2-dev libfontconfig1-dev \
  libwayland-dev libx11-dev libxcursor-dev libxi-dev libxkbcommon-dev libxrandr-dev
```

### Command-Line Options

```sh
astoria [--skin <path.wsz>] [--exit-after-ms <ms>] [skin.wsz | audio files or folders...]
```

Positional `.wsz` paths load the skin on startup; positional audio files or folders are added to the local playlist and started automatically.

## Workspace Layout

| Crate | Role |
| --- | --- |
| `crates/astoria-app` | Desktop binary (`astoria`), Winamp menus and Options drawer, settings, Skin Museum, Windows taskbar toolbar, and GitHub Releases updater |
| `crates/astoria-engine` | Pure-Rust dirty-rect compositor, fixed-point scaler, Winamp 2.91 5-window magnetic docking engine, and native Win32 host |
| `crates/astoria-wsz` | Winamp 2.x `.wsz` skin archive parser, pixel renderer, hit-tester, palette sampler, and built-in `Astoria Slate` skin |
| `crates/astoria-audio` | `symphonia` decoder, `cpal` output, 10-band EQ, ReplayGain, 2048-pt FFT visualizer, WASAPI loopback tap, and OS media controls |
| `crates/astoria-providers` | Shared track, quality tier, and local audio folder scanner types |
| `crates/astoria-spotify` | Spotify OAuth PKCE, native `spclient` / Web API library, Connect & Jam, synced lyrics, `librespot` playback, and official Soloist bridge |
| `crates/astoria-youtube` | Pure-Rust YouTube / YouTube Music audio extraction and TV Device OAuth library (UI integration planned) |

## Platform Status

- **Windows (`x86_64`):** Full native Win32 GUI (`astoria-engine`), standalone static-CRT executable, Inno Setup installer, and built-in updater.
- **macOS (`arm64`) & Linux (`x86_64`):** All workspace crates compile and pass tests in CI; native AppKit (`macOS`) and X11/Wayland (`Linux`) window hosts for `astoria-engine` are planned and not yet implemented.
- **YouTube / YouTube Music:** Core extraction and OAuth live in `crates/astoria-youtube`; wiring YouTube into the `astoria-engine` UI is planned next.

## License

Licensed under the [MIT License](LICENSE).

## Disclaimer

Astoria is an independent project and is not affiliated with, endorsed by, or connected to Spotify, YouTube, Google, Winamp, or any other streaming service or media player.
