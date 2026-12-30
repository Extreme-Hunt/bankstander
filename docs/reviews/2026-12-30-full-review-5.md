# Whole-codebase review, round 5 (2026-12-30, main 45c1eff)

The same eight areas as round 4, with the same brief and concern list, reading rounds 1–4 and
their rulings first and looking hardest at what round 4 changed. Area reports:
`.superpowers/reviews/2026-12-30-r5/*.md` (git-ignored working notes).

**Totals: 0 Critical, 0 Important, 10 Minor, 8 nits.** Every round-4 fix was traced and holds;
no regressions or new races were found. CI has had no flaky failure since the round-4 test
fixes. Per area: SC 0/0/0/1, AS 0/0/1/1, FD 0/0/1/0, EL 0/0/0/1, MP 0/0/2/2, UI 0/0/2/0,
PR 0/0/2/1, ST 0/0/2/2.

## Minor
- AS-1: the release job strips CR/LF from the keystore password secret but not from the
  keystore secret before `base64 -d`; a trailing CR would stop the first real release at signing.
- FD-1: the weekly live test asks api.github.com without a token from shared runners and can
  fail on a rate-limit 403/429 that says nothing about the app.
- MP-1: the map view waiting on the download's fetch slot for the same region can hold both
  workers for up to ~30 s after a network switch ("Loading map…").
- MP-2: after a game update, "Download again" shows the full count as soon as the changed
  regions are in, then keeps running (Stop showing) while it reads the regions on disk.
- PR-1: the whole-map download repaints the whole app after every region on any screen.
- PR-2: the "already read" list of round 4 lives in memory only; after a restart the next
  Download reads and decodes every region on disk again first.
- UI-1: the open swap card's context text at Medium 840–1023 pt is MUTED on the selected fill
  (3.96:1).
- UI-2: the red "Delete…"/"Delete line" menu entries stay red on the hover fill (3.43:1).
- ST-1: round 4's new CI paths hadn't all run: the Release dry run never reached "Draft
  release" (no macOS runner), and live.yml and advisories.yml had never run.
- ST-2: a Dependabot auto-merge lands on main without CI on the merged result (no workflow for
  merges by the workflow token; main's ruleset doesn't require branches to be up to date).

## Nits
SC-1 the dedupe check still takes a name and bytes it no longer uses; AS-2 a PR touching only
`scripts/android-env.sh` or `crates/bankstander-android/**` starts no release dry run; EL-1 a
swap option of just "-" can be added and leaves an empty option in entryswaps; MP-3 a download's
own plan can be thrown away and redone once; MP-4 a doc comment in icons.rs says the opposite of
how RuneLite's error answers are handled; PR-3 each single root read starts two `stat`s;
ST-3 the log filter's test uses target `bankstander::…` though the library is `bankstander_app`;
ST-4 building.md's crate list leaves out osrs-mutate.

## Fixes
One batch, all minors and nits (below, once done). ST-1: the macOS job was rerun and live.yml
and advisories.yml dispatched on 2026-12-30. ST-2's ruleset change is a GitHub setting for the
maintainer.

Result (branch review-4, 2026-12-30), each with a test watched failing first unless said:
- AS-1 fixed: the keystore secret loses CRs, line ends and spaces before `base64 -d`, and a
  secret that isn't base64 says so (workflow only: no dry run takes the real-key path).
- AS-2 fixed: `scripts/android-env.sh` and `crates/bankstander-android/**` start a dry run.
- FD-1 fixed: the GitHub live test asks again once a minute after a 403/429, then passes
  with a warning annotation; any other failure still fails.
- MP-1 fixed: a caller waits at most `FETCH_PATIENCE` (4 s) for another's fetch of a file,
  then is offline without touching it (the map view asks again later); fetched once still.
- MP-2 fixed: a region on disk counts once read; a stopped run counts the rest on disk in.
- PR-1 fixed: the download's region jobs ask for no repaint (its plan's end still does);
  Settings asks every 250 ms while it shows a running download.
- PR-2 fixed: what a download read is kept in `map/read.txt` (per good version, appended a
  line a region), so a restart doesn't read and decode it again.
- UI-1 fixed: the open card's context is `muted_on(open)`.
- UI-2 fixed: a hovered danger menu verb is HEADING (`theme::danger_on`).
- ST-1, ST-2 ruled: handled on GitHub (above).
- SC-1 fixed (refactor, no test can fail first): the closure is gone, the batch's answers
  asked by path.
- EL-1 fixed: an option of nothing but dashes is refused, with `An option can't be just "-".`
- MP-3 fixed: the map taking the versions the download's own plan opened plans nothing again.
- MP-4 fixed (doc comment only).
- PR-3 fixed: one `stat -c '%F|%s'` per single root read.
- ST-3 fixed (test change; shown to fail against a filter narrowed to the names the old
  comment gave).
- ST-4 fixed (docs only).
