# Screenshot checklist

Drop 4 cropped PNGs into this directory, then uncomment the screenshot table in [README.md](../../README.md#screenshots) and [README_RU.md](../../README_RU.md#скриншоты).

## Capture rules

- Crop every shot to the game window or terminal pane only. Do not include the Windows taskbar, browser tabs, IDE windows, Steam overlays, or desktop icons.
- Hide or crop out personal drive paths, Windows usernames, and local IP addresses if visible in title bars.
- Save as lossless PNG at 1280x720 or 1920x1080 (keep individual files under 1.5 MiB).

## Required 4 shots

| Filename | Exact scene to capture |
| --- | --- |
| `01-muldraugh-multiplayer.png` | Two clothed players standing in or right outside the furnished Muldraugh spawn house (`10695, 9383, 0`) with an open shared door visible. |
| `02-inventory-timed-transfer.png` | Open container inventory (nightstand or fridge with vanilla room loot) showing the green timed transfer progress bar above the character while moving an item. |
| `03-stove-equip-chat.png` | Character holding the equipped Fire Axe inside the spawn kitchen next to the empty toggled stove, with a live `Say` / `General` chat message visible both in the chat box and floating overhead. |
| `04-server-footprint.png` | Tight crop of a Windows Terminal / PowerShell pane showing `knox-server --release` startup lines (`tilesets=516`, `sprites=60779`, `items=5093`, `listening on UDP`) alongside Task Manager or `Get-Process` private memory (`~58 MiB`) with personal paths redacted or cropped out. |
