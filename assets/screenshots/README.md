# Screenshot checklist

Cropped, privacy-safe PNGs from live Project Zomboid Build `42.23.0 bda9fe80f6` sessions are displayed in [README.md](../../README.md#screenshots) and [README_RU.md](../../README_RU.md#скриншоты).

## Capture rules

- Crop every shot strictly to the game viewport or terminal pane. Exclude the Windows taskbar, title bars, browser tabs, IDE windows, Steam overlays, and desktop bleed.
- Never include personal drive paths, user profile directory paths, Windows usernames, or private IP addresses.
- Save as lossless PNG (`89 50 4E 47`).

## Included and optional shots

| Filename | Status | Scene |
| --- | --- | --- |
| `01-muldraugh-multiplayer.png` | Included | Two live `42.23.0` clients (`dev1`, `dev2`) outside the Muldraugh spawn house with an open shared door and live `Say` chat synced overhead. |
| `02-inventory-timed-transfer.png` | Included | Open kitchen cabinet (`0.2 / 50`) and player inventory showing the green timed transfer progress bar above `dev2` while moving vanilla loot. |
| `03-equip-and-inventories.png` | Included | Two live `42.23.0` clients outside the Muldraugh spawn house showing `dev2` holding an equipped Fire Axe synced on `dev1`'s screen with live worn inventories. |
| `04-server-footprint.png` | Optional (pending clean recapture) | Tight terminal crop of `knox-server --release` startup lines (`tilesets=516`, `sprites=60779`, `items=5093`, `listening on UDP`, clean ANSI) alongside `Get-Process` private memory (`~58 MiB`) with personal paths omitted. |
