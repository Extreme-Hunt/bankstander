# Bankstander

Edit Old School RuneScape's own settings files from your phone: menu entry swaps,
shift-click swaps, bank tags, hidden and highlighted ground items, NPC highlights and tile
markers, for every Jagex account on the phone.
The phone app is the main one (Android, with root: the game keeps these files in its
private folder). A desktop app does the same for the PC client on Windows, Linux and macOS.

https://github.com/user-attachments/assets/0906355d-f711-4341-8603-148bce764f4e

<table>
  <tr>
    <td><img src="docs/screenshots/accounts.png" width="260" alt="Accounts: the accounts on the phone, one open for editing with one unsaved change"></td>
    <td><img src="docs/screenshots/swaps.png" width="260" alt="Swaps: every menu entry swap of the open account, searchable, with its left-click option first"></td>
    <td><img src="docs/screenshots/swap-editor.png" width="260" alt="A swap open: the Banker's options in the order the game shows them, to drag, hide or remove"></td>
  </tr>
  <tr>
    <td align="center">Accounts</td>
    <td align="center">Swaps</td>
    <td align="center">Reordering a swap</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/bank.png" width="260" alt="Bank: a bank tag's tabs down the side and its layout as a grid"></td>
    <td><img src="docs/screenshots/ground.png" width="260" alt="Ground: the hidden ground items, searchable"></td>
    <td><img src="docs/screenshots/highlights.png" width="260" alt="Highlights: a tile marker open on the map of Lumbridge Castle, the account's other markers around it and its floors above"></td>
  </tr>
  <tr>
    <td align="center">Bank tags and layouts</td>
    <td align="center">Hidden ground items</td>
    <td align="center">Tile markers on the map</td>
  </tr>
</table>

What it does:

- **Swaps**: reorder, hide or add the options of any item, NPC or object menu (the first
  is the left-click), and the shift-click option of items.
- **Bank**: bank tags with their tab icons, and each tag's layout as the bank shows it;
  drag items around, add or remove them, and set an item's bank swaps.
- **Ground**: the lists of hidden and highlighted ground items.
- **Highlights**: NPC highlights and tile markers, the markers shown and placed on a world
  map the app draws from the game's own data (fetched from OpenRS2; Settings › Map can
  download all of it, about 12 MB, for use offline).
- **Accounts**: every account on the phone (or the PC), with an unsaved change shown as
  such; copy one account's settings to others.
- **Safe saves**: nothing is written until Save, and every save backs up the files it
  overwrites first (keep them all, or the last N, at least 5). An edit not saved yet
  survives closing the app as a draft.

The pictures and the video are drawn by the app itself, on made-up accounts.

## Install

Every package is on the [releases page](https://github.com/Extreme-Hunt/bankstander/releases/latest).

### Android

You need a rooted 64-bit ARM (arm64) phone with Android 8 or newer, and the official Old
School RuneScape app. Tested with KernelSU Next.

1. Download `bankstander-<version>-android-arm64.apk` on the phone and open it. Android asks
   once whether your browser or file manager may install apps.
2. Open Bankstander and grant it root when your root manager asks.
3. Close the game before you save: it overwrites these files when it exits, so the app
   refuses to save while the game runs.

To update, install the newer APK over the old one; your settings and backups stay.

### Desktop

- **Windows**: the `.msi` (for you only, no admin rights), or the portable `.zip`.
- **Linux**: the `.AppImage` (`chmod +x`, then run it), or the `.tar.gz`
  (`tar -xzf <file> -C ~/.local --strip-components=1`).
- **macOS**: the `.dmg`. It is not notarised, so allow it once in System Settings › Privacy &
  Security › Open Anyway.

Windows is the desktop the app is used and tested on. The Linux and macOS versions are only
built and tested automatically, and have not been run on a real Linux desktop or Mac yet.

## Good to know

- **Root is required on the phone**: the game keeps these files in a private folder that only
  the game itself or root can open. The PC client needs no root.
- **Backups stay on the device**, as plain files in `Documents/bankstander/` on the phone or
  the folder you choose on the PC. For a copy elsewhere, point a folder-sync app at it.
- **No screen reader on the phone** beyond the text fields and the add dialog.
- **The network is used for public files only**, never anything about you or your
  accounts: the item list from the OSRS Wiki, item icons from RuneLite, the game's menus,
  fonts and map from OpenRS2, and a daily update check on GitHub that Settings can turn
  off. Every request is in the manual's
  [network section](https://github.com/Extreme-Hunt/bankstander/blob/main/docs/manual.md#what-the-app-sends-over-the-network).

The rest is in the manual's [known limits](https://github.com/Extreme-Hunt/bankstander/blob/main/docs/manual.md#known-limits).

## More

- [Manual](https://github.com/Extreme-Hunt/bankstander/blob/main/docs/manual.md): how every screen works, where the app finds the game and where it
  keeps things.
- [Building](https://github.com/Extreme-Hunt/bankstander/blob/main/docs/building.md): building from source, the checks, packaging and releases.

## Licence and credits

Bankstander is a fan-made tool. It is not affiliated with or endorsed by Jagex; Old School
RuneScape is a trademark of Jagex Ltd.

Licence: GPL-3.0-only (see `LICENSE`), copyright © 2026 Extreme-Hunt. You may use, change
and share it; what you share that is built on it must stay GPL-3.0 with its source. The
fonts, the code derived from RuneLite and the crates keep their own licences:
`THIRD-PARTY-NOTICES.txt` holds them all, and the app shows it under **Licences** in Settings.

- Cache formats (`osrs-js5`, `osrs-menus`' archive and definition loaders,
  `osrs-fonts/src/sprite.rs`, `osrs-map/src/region.rs`): follow RuneLite's `cache` module,
  BSD-2-Clause, Copyright (c) 2016-2017 Adam. The notice is in `crates/osrs-js5/src/lib.rs`.
- Herb labels (`crates/bankstander/src/herb_labels.rs`): the herb and herb-seed label names are from
  RuneLite's Item Identification plugin (`ItemIdentification.java`), BSD-2-Clause,
  Copyright (c) 2019 Hydrox6. The licence notice is kept in that file.
- The bitmap-font writer (`crates/osrs-fonts/src/ttf.rs`) is ported from Scim.GG (MIT);
  the notice is kept in that file.
- `crates/osrs-items/tests/fixtures/wiki_page.json` is a page of the Old School
  RuneScape Wiki's item data (https://oldschool.runescape.wiki), licensed CC BY-NC-SA
  3.0. It is test data only and is not built into the app.
