# win-overview

Eine schnelle Fensterübersicht für Windows 11 nach dem Vorbild von KDE Plasma. Ein Tastenkürzel verteilt alle offenen Fenster als Live-Vorschauen auf dem Bildschirm. Geschrieben in Rust, nur mit Win32 und Direct2D.

[English version](README.md)

> Die Oberfläche der App ist auf Englisch.

## Funktionen

- Live-Vorschauen, die vom Desktop in die Übersicht gleiten und zurück
- Tippen, um ein Fenster zu suchen
- Wechseln wie mit Alt+Tab: Zusatztaste halten, Tab drücken, loslassen
- Fenster direkt in der Übersicht schließen
- Mehrere Monitore, jeder mit seinen eigenen Fenstern oder alle auf dem aktiven
- Einstellungen für Farben, Abstände, Animation und Tastenkürzel
- Merkt sich ein Bild offener Fenster, falls Windows für ein minimiertes keins hat
- Braucht im Leerlauf rund 11 MB Arbeitsspeicher (auf einem PC gemessen), der Grafikteil beendet sich nach einer Minute

## Installieren

Voraussetzung ist Windows 11 mit 64 Bit.

1. Die Zip-Datei von der Releases-Seite laden und entpacken.
2. In diesem Ordner PowerShell öffnen und ausführen:

   ```powershell
   powershell -ExecutionPolicy Bypass -File install.ps1
   ```

Das Skript kopiert das Programm nach `C:\Program Files\win-overview` und legt eine Aufgabe an, die es bei der Anmeldung startet. Es fragt nach Adminrechten, und **das Programm läuft danach mit Adminrechten**: Ohne sie lässt Windows es nicht auf Tastenkürzel reagieren und keine Fenster wechseln, solange ein Programm mit Adminrechten vorn ist.

Zum Ausprobieren ohne Installation einfach `win-overview.exe` starten. Das Programm ist nicht signiert, Windows zeigt deshalb eventuell eine Warnung.

Zum Deinstallieren denselben Befehl mit `-Uninstall` ausführen. Die Einstellungen in `%APPDATA%\win-overview` bleiben erhalten. Wer sie nicht mehr braucht, löscht den Ordner.

## Bedienung

| Eingabe | Wirkung |
|---|---|
| `Win+Tab` oder `Win+W` | Übersicht öffnen (beides änderbar) |
| `Tab`, `Umschalt+Tab`, Pfeiltasten | Fenster auswählen |
| `Enter`, Klick oder nach `Tab` die Zusatztaste loslassen | Zum Fenster wechseln |
| Tippen | Suchen |
| `Entf`, mittlere Maustaste oder das X der Kachel | Fenster schließen |
| Mausrad, `Strg` mit `+`, `-` oder `0` | Größe der Kacheln einer App ändern |
| `Esc` | Übersicht schließen |

Die Einstellungen stehen im Menü des Symbols im Infobereich, gespeichert werden sie in `%APPDATA%\win-overview\config.toml`. Die Übersicht kann auch `Alt+Tab` ersetzen.

## Bekannte Grenzen

- Spiele im exklusiven Vollbild minimieren sich beim Wechseln selbst. Im randlosen Vollbild sind sie live zu sehen.
- Gemerkte Bilder minimierter Fenster sind Standbilder vom letzten Benutzen der Übersicht.

## Datenschutz

win-overview enthält keinen Netzwerkcode und keine Telemetrie. Es erkennt seine Kürzel über einen Tastatur-Hook und zeichnet nichts Getipptes auf. Gemerkte Fensterbilder bleiben im Arbeitsspeicher und kommen nie auf die Festplatte. Abschalten: Settings > Advanced > Remember pictures.

## Selbst bauen

[Rust](https://rustup.rs) und die Visual Studio Build Tools mit C++ installieren, dann:

```powershell
cargo build --release
cargo test
powershell -ExecutionPolicy Bypass -File install.ps1
```

## Lizenz

[MIT](LICENSE). Die Lizenzen der verwendeten Bibliotheken stehen in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
