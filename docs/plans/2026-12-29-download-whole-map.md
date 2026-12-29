# Plan: "Download the whole map" button

**Goal:** one tap in Settings fetches every map region of the current game version (about 12 MB), so the whole world draws offline and far-zoom views fill in at once.

## What you'll see
- Settings › a new **Map** section (beside Display), with a **Download the whole map** button and a short hint: "About 12 MB. Wi-Fi recommended."
- While it runs: a progress bar with "1,240 of 2,964 regions" and a **Stop** button; it keeps going while you use the rest of the app.
- When done: "The whole map is on this device (game version 2807)". If a newer game version arrives later, the line says "Some regions changed: download again" (only changed regions are fetched).
- Offline or a failure midway: "Stopped: offline. Downloaded so far is kept"; tapping again picks up where it stopped.

## How it works
- The list of regions comes from the good version's index-5 reference table (already in the store); each region goes through the store's existing checksum-addressed cache, so regions already on disk cost nothing.
- Downloads share the map's existing fetch workers and offline backoff (2 at a time, OpenRS2's checksum URL); map viewing goes first and the bulk download fills the gaps, so the visible map never waits behind it.
- Data only: nothing is drawn until you look at it, so memory doesn't grow.
- Progress is counted from what's on disk, so "how much is downloaded" is right after a restart too.

## Old game versions removed
- Files are stored by checksum, so a region unchanged between versions is one shared file.
- Once a new version's whole map is downloaded and every region in it reads, everything that version doesn't use is deleted: files whose checksum it no longer lists, and the old version's reference tables.
- If a few regions of the new version can't be read yet, the old version's files are kept for just those regions (they keep drawing with the "older game version" notice); the rest goes.
- The settings line then says "The whole map is on this device (game version N)"; disk use stays about one map, ~12 MB.

## Version-aware pruning
- The once-a-run prune first deletes files no version in use needs (neither the current nor the previous version), and only then the oldest by date.
- The 40 MB cap stays as a safety net; with the above it only ever removes stale files, so a downloaded map stays complete.

## Code (small)
- osrs-map `Store`: `regions(&Version) -> Vec<(rx, ry)>` and `has_region(&Version, rx, ry) -> bool` (on disk, CRC matching); `drop_old(&Versions)` after a full download (keeps previous-version files only for regions the new version refuses); `prune` takes the versions in use and deletes unneeded files first.
- bankstander `drawn_map`: `download_all()`, `stop_download()`, `download_progress() -> (done, total, state)`; low-priority jobs on the fetch pool.
- Settings › Map section with the button, progress and status line; the manual's map and network sections; a device checklist step.

## Tests
- Fake fetch: download fetches each missing region once, skips those on disk, resumes after Stop and after offline, never delays a region the map view asks for, counts progress right after a restart.
- Old versions: after a full download of version 8, files only version 7 used are gone, shared files stay, and a region version 8 refuses still draws from 7's kept file.
- Prune: unneeded files go before any needed one, even when the needed ones are older.
- kittest: the button, progress text, Stop, the done line.

## Phone check
- On Wi-Fi: download, then airplane mode, then pan anywhere in the world at any zoom: everything draws.
