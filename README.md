<img src="assets/icon_256.png" alt="Sharpray" width="96" />

# Sharpray

[English](README.md) | [日本語](README.ja.md)

**Sharpray** is a local network (LAN) app for sharing your game screen, controllers, and mouse/keyboard across Windows, Linux, and macOS.

No account sign-up, no cloud servers, and no PIN codes—just open the app on two PCs on the same Wi-Fi/LAN and click **Connect**.

## What it does

- **Window or full-screen sharing**: Share just your game window (or your entire screen), and switch windows anytime without stopping the stream.
- **Game audio sharing**: Streams game audio alongside video (with a one-click mute toggle for guests).
- **Controller sharing (up to 4 players)**: Plug a controller into the client PC and play local co-op games together on the host PC.
- **Mouse & keyboard sharing**: Control the host PC remotely (`F9` to toggle on/off anytime).
- **Auto-discovery**: Automatically finds other PCs running Sharpray on your LAN.
- **No external FFmpeg required**: Automatically downloads and caches Cisco's official OpenH264 (`v2.6.0`) library on first run.
- **English & Japanese UI**: Switches automatically based on your OS language, or toggle anytime from the top-right button.

## OS Support

| Feature | Windows | Linux | macOS |
| :--- | :---: | :---: | :---: |
| **Join & play with controller / mouse / keyboard (Client)** | Yes | Yes | Yes |
| **Share your screen & receive mouse / keyboard (Host)** | Yes | Yes | Yes |
| **Receive shared controllers (Host)** | Yes (`ViGEmBus`) | Yes (`uinput`) | No* |

*\*Due to macOS driver restrictions, macOS hosts cannot create virtual controllers (screen + mouse/keyboard sharing still work). Connecting from a macOS client to a Windows or Linux host supports controllers normally.*

## Installation & Opening Unsigned Releases

Release builds are not signed with an Apple Developer ID or Windows code-signing certificate:

- **macOS (`Sharpray.app` / `.dmg`)**:
  1. Open the `.dmg` and drag `Sharpray.app` to `Applications`.
  2. If macOS blocks launch ("cannot be verified" or "is damaged"), run:
     ```bash
     xattr -cr /Applications/Sharpray.app
     ```
     (Or click **Open Anyway** in **System Settings → Privacy & Security**.)
- **Windows (`sharpray.exe` / `.zip`)**:
  - If Windows SmartScreen appears, click **More info** → **Run anyway**.

## How to Use

1. Open **Sharpray** on both PCs.
2. On the PC running the game, choose `720p 60fps` or `1080p 60fps` and click **Start Hosting**.
3. On the other PC, click **Connect** next to the host that appears (or enter its `IP:Port` directly).
4. Shortcuts during a stream:
   - `F9`: Toggle sending mouse & keyboard input
   - `F10`: Show or hide the status bar

### Extra setup for receiving controllers on the Host PC

- **Windows Host**: Install [ViGEmBus](https://github.com/nefarius/ViGEmBus/releases) so shared controllers appear as Xbox 360 pads.
- **Linux Host**: Make sure your user has permission to access `/dev/uinput` (usually by joining the `input` group or adding a `udev` rule).

## Development (`just` / `cargo`)

Requires Rust (`1.93+`) and `libclang` (for `bindgen`).

On Ubuntu / Debian Linux, install system libraries first:

```bash
sudo apt-get update
sudo apt-get install -y pkg-config clang libasound2-dev libclang-dev libdbus-1-dev \
  libegl-dev libgbm-dev libpipewire-0.3-dev libudev-dev libx11-dev libxcursor-dev \
  libxrandr-dev libxi-dev libxcb1-dev libxkbcommon-dev libwayland-dev libvulkan-dev
```

Common commands (with [`just`](https://github.com/casey/just) or `cargo`):

```bash
just dev      # Debug run (or: cargo run --bin sharpray)
just run      # Release run (or: cargo run --release --bin sharpray)
just pair     # Open 2 windows locally to test Host + Client on one PC
just test     # Run tests (or: cargo test --workspace)
```

## License

MIT OR Apache-2.0

*OpenH264 Video Codec provided by Cisco Systems, Inc.*
