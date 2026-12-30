# Whole-codebase review, round 4 (2026-12-30, main d114e6d)

Eight read-only reviewers, one per area, each with the reviewer brief
(`D:\projects\code-concerns\code-review-handover.md`) and the concern list
(`D:\projects\code-concerns\coding-concerns.md`). Each read rounds 1–3, the UI/UX review and
their rulings first and did not re-report fixed or accepted items. Area reports:
`.superpowers/reviews/2026-12-30-r4/*.md` (git-ignored working notes).

**Totals: 0 Critical, 4 Important, 33 Minor, 5 nits** (after merging duplicates found by two areas).

Areas: sync core SC (0/1/3/1), Android, root and security AS (0/1/1/1), formats, downloads
and supply chain FD (0/1/3/1), editor logic EL (0/0/4), the drawn map MP (0/0/3), UI, UX and
accessibility UI (0/0/7/1), performance and resources PR (0/1/2/1), structure, tests and DX
ST (0/1/8). The release environment's branch rule (asked by AS) was checked on GitHub: the
`release` environment only deploys from the `release` branch.

## Important

| id | finding | fix (batch) |
|---|---|---|
| I1 (FD-1 + AS-1) | The release build exports the Android keystore and its password while `cargo apk build` runs every dependency's build scripts and proc macros, and Dependabot auto-merges patch updates with no cooldown: one compromised crate release could take the key every installed phone trusts. | Build unsigned with no secrets, sign in a separate step that runs only `apksigner`; a 7-day Dependabot cooldown. (A) |
| I2 (SC-1) | A Highlights file named with a space (e.g. Explorer's "groups_hl - Copy.json") makes `synced-highlights.txt` unreadable for good: written as is, read as exactly three space-separated parts. | Parse each line from the right; a test with a spaced name. (B) |
| I3 (PR-1 + MP-3) | The drawn map tidies up only while on screen: after leaving it, queued fetches and draws run on and up to ~64 MB of textures and ~28 MB of decoded regions stay for the run; coming back redraws anyway. | Housekeeping when the map isn't shown (drop queued work, free textures/regions past a small budget). (C) |
| I4 (ST-1) | Highlights map tests time out on egui's simulated clock (0.1 s a step) while the map's workers run in real time: `loading_hands_over_to_offline_without_a_gap` failed on CI at fad5b2d, like two earlier flakes. | Wait on worker results in real time (`wait_until`), simulated time only for the app's own strip timing. (E) |

## Minor and nits, by batch

**A. Release, CI and supply chain:** FD-5 (nit) cargo deny on a schedule too; ST-4 the release
branch unprotected and three of four package jobs run no tests; ST-5 Android-only code never
linted (`cargo apk -- clippy`); ST-6 a green local strict run isn't the whole CI gate (notices
only in CI, CI tests without `--locked`).

**B. Sync, root and network clients:** SC-2 the "read once more after a pause" for a Highlights
file gone mid-read never reads again under `CachedFs`; SC-3 retention doesn't run after a
backup of only Highlights files; SC-4 backup dedupe reads each file with its own root command;
SC-5 (nit) unread settings.txt lines not kept byte for byte when not UTF-8; AS-2 root reads have
no size cap; AS-3 (nit) the updater's agent has no overall or lookup bound; FD-2 offline, each
uncached icon warns and retries every 30 s with no shared backoff; FD-3 the item/icon client has
no lookup timeout; FD-4 the User-Agent should name the public repo URL.

**C. The map:** MP-1 two workers fetching the same group collide on one temp file (a false
"couldn't save"); MP-2 a region that fails every time blocks the whole download there; PR-2
every Download tap decodes again every region on disk; PR-3 housekeeping once per region per
frame; PR-4 (nit) place search lowercases and sorts every label each frame; UI-2 the download
progress bar is nearly invisible (1.44:1); UI-3 "0 of 0 regions" and "Downloaded so far is kept"
before anything was planned; UI-4 the zoom buttons are 44 pt on the phone (rule 48 dp); MP's
open question: whether the 40 MB cap can delete regions of the drawn version after a game update
that follows a whole download (answer it, fix if so).

**D. Editor:** EL-1 opening another account from Accounts keeps the old Bank state, and
Highlights is never reset on an account switch; EL-2 two tags with one name: after undo the open
tag and rename row are found by name and can land on the other; EL-3 control characters (line
breaks, tabs) aren't refused in swaps, tags and ground items (Highlights already refuses them).

**E. Tests:** ST-2 a wall-clock ratio assertion in the default run; ST-3 no live test runs
anywhere, the whole-map download shares the `live_` prefix, the docs list two.

**F. UI, docs and housekeeping:** UI-1 muted text on hover/selected fills below 4.5:1 in four
places; UI-5 the README doesn't mention Highlights, the map, highlighted ground items or the
network use; UI-6 the manual says the selected marker is gold (it is pale cream: the docs are
fixed, the colour stays) and reads as if the arrow keys zoom; UI-7 an open Settings header at
4.09:1 on hover; UI-8 (nit) "1 of 1 lines", missing full stops in the download messages; ST-7
log.txt takes other crates' Info lines (GPU model, driver) and full local paths with the user
name; ST-8 the dead `osrs-sync.sh` at the root; ST-9 `docs/todo.md`'s header and plan
bookkeeping out of date, building.md says CI tests macOS; EL-4 `app.rs` grew to 1,604
production lines, the screen list written four times (dedupe the list; the Highlights glue
gathered in one place).

## Rulings

- UI-6: the pale cream outline on the selected marker is the intended look (seen in the phone
  checks and the demo); the manual changes, not the colour.
- EL open question (game limits on duplicate tag names, name length, list sizes): no known
  limit beyond the 20 tags and 10×8 cells already enforced; not changed.
- MP open question (the 40 MB cap after a game update): a whole map is about 12 MB (2,964
  region groups of about 3.8 KB, and about 750 KB of tables and definitions a version); an
  update adds the regions it changed (at most all of them, about 12 MB more), so the good
  and previous versions together stay under about 25 MB. But the store holds more than two
  versions when the prune can't tell what is unneeded: with the newest version refused
  (the app's decoder behind a format change, when every region changes) each week's
  refused version keeps its regions for the next try, and by the third such week the
  store passes 40 MB. The cap then deleted the oldest files first, and those are the
  drawn version's unchanged regions. Fixed (batch C): the cap never deletes a file the good
  or previous version needs, only unneeded ones, and logs when the needed alone pass it.
- AS-2/M1 (a file over 16 MiB in a Highlights folder): it is never read, so it can't be
  carried like the 1–16 MiB files, and leaving it out of the folder's set could lose it in a
  Copy or exact restore. The strict refusal stays; the message names the file and says to
  move it out, and the manual says which operations it blocks.
- FD-2/M3 follow-up: a refused icon (403, 5xx, oversized) waits alone for 30 s; if RuneLite
  refused every icon, each shown icon is asked again every 30 s without a shared slowdown.
  Accepted: only the icons in view, a handful of small requests.
- SC-3 (an empty Highlights-only set) and EL-2 (the change sheet shows two same-named tags
  as one): accepted as Known notes in docs/todo.md.
- MP/M3 (the background trim on the phone): kept on the focus loss, since egui frees textures
  only when it paints and the activity's pause comes later; checked on the device (18d(i)).
- ST-7 follow-up: a home folder followed by a space or a dot, `{:?}` paths with doubled
  backslashes and 8.3 short names stay unmasked in log.txt. Accepted: rare in the app's lines.
- ST-4 and I1 follow-ups left to the maintainer: the ruleset on the `release` branch (a GitHub
  setting; both release jobs use the `release` environment, so a required reviewer would mean
  two approvals per release) and build-apk.sh signing after the build (docs/todo.md).

## Result

Every finding was fixed or ruled on, in batches C+E, B+D, A and F, each reviewed and its
follow-ups reviewed again (no Critical or Important left). The new release flow had its first
dry run on GitHub. Round 5 reviews the result.
