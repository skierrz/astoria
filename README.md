# Astoria

Astoria is a lightweight desktop audio player written in Rust. It lets you sign into streaming services such as Spotify and YouTube and play audio at selectable quality (highest available by default) with a smaller CPU and memory footprint than the official desktop and browser clients.

## Features

- **Streaming services:**
  - **Spotify Premium:** OAuth 2.0 PKCE sign-in, native `librespot` playback and Spotify Connect receiver support, plus optional official Spotify Soloist integration (24-bit/44.1 kHz lossless FLAC with a user-supplied Soloist API key and binary).
  - **YouTube and YouTube Music:** Audio-only streaming (`Opus` and `AAC`) with Google TV Device OAuth (`google.com/device`), search, playlists, mixes, and direct URL playback.
- **Local audio files:** Decodes `flac`, `mp3`, `ogg`, `oga`, `wav`, `m4a`, `aac`, `alac`, `aif`, and `aiff` files and folders.
- **Selectable quality:** Four tiers (`Highest`, `High`, `Medium`, `Data Saver`), defaulting to `Highest`.
- **Audio DSP and visualizer:** Shared 10-band biquad equalizer, volume/balance/mono controls, ReplayGain normalization, and a 2048-point FFT spectrum and oscilloscope display.
- **Interface and skins:**
  - Classic Winamp `.wsz` skin renderer with a built-in procedural skin (`Astoria Slate`), drag-and-drop `.wsz` loading, and an Archive.org Winamp Skin Museum browser.
  - Modernized Winamp-proportioned (`275px` wide) stacked interface mode.
  - Granular scaling from `50%` to `300%` with Crisp (nearest-neighbor) or Smooth (linear) texture filtering.
- **OS integration:** System media keys (`souvlaki`), Windows taskbar thumbnail transport controls (`ITaskbarList3`), and native macOS top menu bar controls.

## Building and Running

Astoria builds on Windows, macOS, and Linux with a stable Rust toolchain.

### Linux Dependencies

On Debian/Ubuntu, install the audio and windowing development packages before building:

```sh
sudo apt-get install -y pkg-config libasound2-dev libfontconfig1-dev \
  libwayland-dev libx11-dev libxcursor-dev libxi-dev libxkbcommon-dev libxrandr-dev
```

### Build and Run

```sh
cargo run --release --bin astoria
```

### Command-Line Options

```sh
astoria [--classic | --modern] [--skin <path.wsz>] [--1x | --2x | --scale <50..300>] [--smooth | --crisp] [files...]
```

Passing `.wsz` or audio file paths directly as positional arguments loads the skin or queues the audio files on startup.

### Environment Overrides

- `ASTORIA_YT_CLIENT_ID` and `ASTORIA_YT_CLIENT_SECRET`: Optional YouTube TV Device OAuth client credentials (if unset, Astoria discovers the public YouTube TV client configuration at runtime).

## Workspace Layout

| Crate | Role |
| --- | --- |
| `crates/astoria-app` | Desktop GUI binary (`astoria`), settings, skin cache, and OS integrations |
| `crates/astoria-audio` | Audio decoding (`symphonia`), `cpal` output, 10-band EQ, FFT visualizer, and OS media controls |
| `crates/astoria-providers` | Shared track, quality tier, and local file scanning types |
| `crates/astoria-spotify` | Spotify OAuth PKCE, `librespot` playback/Connect, and Soloist integration |
| `crates/astoria-youtube` | YouTube / YouTube Music audio extraction, streaming, and TV Device OAuth |
| `crates/astoria-wsz` | Winamp 2.x `.wsz` skin parser, renderer, hit-tester, and built-in `Astoria Slate` skin |

## Status

Active development. Local playback, Spotify Premium, YouTube / YouTube Music, and `.wsz` skin rendering are implemented and tested on Windows, macOS, and Linux in CI. Additional streaming providers (Apple Music, Tidal, Amazon Music) are not yet implemented.

## Disclaimer

Astoria is an independent project and is not affiliated with, endorsed by, or connected to Spotify, YouTube, Google, Winamp, or any other streaming service or media player.
