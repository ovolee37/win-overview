# win-overview

A fast window overview for Windows 11, inspired by KDE Plasma. Press a shortcut and all open windows spread out as live previews. Written in Rust with plain Win32 and Direct2D.

[Deutsche Fassung](README.de.md)

> The user interface is currently in German only.

## Features

- Live previews that glide from the desktop into the overview and back
- Type to search for a window
- Switch like Alt+Tab: hold the shortcut's modifier, press Tab, release
- Close windows from the overview
- Several monitors, each with its own windows or all on the active one
- Settings window with colors, spacing, animation and shortcuts
- Remembers a picture of open windows for when Windows has none for a minimized one
- Uses about 11 MB of memory while idle (measured on one PC); the graphics part ends itself after a minute

## Install

Requires 64-bit Windows 11.

1. Download the zip file from the Releases page and extract it.
2. Open PowerShell in that folder and run:

   ```powershell
   powershell -ExecutionPolicy Bypass -File install.ps1
   ```

The script copies the program to `C:\Program Files\win-overview` and creates a scheduled task that starts it at sign-in. It asks for administrator rights, and **the program then runs with administrator rights**: without them, Windows does not let it react to shortcuts or switch windows while a program running as administrator is in front.

To try it without installing, just start `win-overview.exe`. The program is not code-signed, so Windows may show a warning.

To uninstall, run the same command with `-Uninstall` added. Your settings in `%APPDATA%\win-overview` are kept; delete that folder to remove them too.

## Use

| Input | Effect |
|---|---|
| `Win+Tab` or `Win+W` | Open the overview (both can be changed) |
| `Tab`, `Shift+Tab`, arrow keys | Select a window |
| `Enter`, click, or releasing the modifier after `Tab` | Switch to the window |
| Typing | Search |
| `Del`, middle click, or the X on the tile | Close the window |
| Mouse wheel, `Ctrl` with `+`, `-` or `0` | Change the size of an app's tiles |
| `Esc` | Close the overview |

Settings are in the tray icon's menu. They are stored in `%APPDATA%\win-overview\config.toml`. The overview can also replace `Alt+Tab`.

## Known limits

- Games in exclusive fullscreen minimize themselves when you switch away. Use windowed fullscreen to see them live.
- Pictures of minimized windows are stills from the last time you used the overview.

## Privacy

win-overview has no network code and no telemetry. It uses a keyboard hook to detect its shortcuts and does not record what you type. Remembered window pictures stay in memory and are never written to disk; you can turn them off under Einstellungen > Erweitert > "Bilder merken".

## Build

Install [Rust](https://rustup.rs) and the Visual Studio Build Tools with the C++ workload, then:

```powershell
cargo build --release
cargo test
powershell -ExecutionPolicy Bypass -File install.ps1
```

## License

[MIT](LICENSE). The licenses of the libraries used are in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
