# odj

Keyboard-driven DJ tools for the Linux terminal, built the Unix way: 
small utilities, each its own terminal app, doing one job well and
standing on its own. Run odj-player and odj-sampler alone and send their
output into a real, physical mixer, same as any other line source — or
add odj-mixer and they auto-route into it instead: same apps, same keys,
now mixed and MIDI-mappable in software, no cables to run.

- **odj-player**, a DJ player inspired by Pioneer CDJ decks.
- **odj-sampler**, which plays the cues stored by odj-player from 16 pads.
- **odj-crates**, which creates and manages crates: download tracks via
  YouTube search, sync YouTube or SoundCloud playlists, or add existing
  files, straight into one.
- **odj-mixer**, which finds every running deck and the sampler on its own
  and mixes them in, plus any sound-card input — a turntable, synth, drum
  machine or mic — with MIDI-mappable Volume, Trim, 3-band EQ and
  Filter, and a crossfader.
- **odj-librarian**, which keeps synths' presets on disk: an Arturia
  MicroFreak's, and an Elektron Model:Cycles' presets and projects,
  downloaded and uploaded over USB.

### Features

- **Cue like a CDJ** — set the cue while paused, jump back while playing,
  hold to preview; Auto Cue skips to the first sound.
- **Hot cues, loops and memory** — three hot cues, loop in/out/reloop and
  memory points, saved per track by audio fingerprint so they survive
  renaming and moving.
- **Tempo and Master Tempo** — a tempo fader with ±6, ±10, ±16 and WIDE
  ranges; Master Tempo keeps the key locked, powered by Rubber Band.
- **Sync across decks** — run up to 4 decks and they find each other; one
  key syncs tempo and beat phase to the master, with a phase meter showing
  how close you are.
- **Find the key** — detects each track's musical key as a Camelot code,
  and highlights the other decks' keys that mix well with it.
- **Jog and search** — hold to bend the pitch, step by frame or beat while
  paused, and search or super-search through the track.
- **Mixer with MIDI** — odj-mixer finds every running deck and the
  sampler on its own, each a channel with Volume, Trim, 3-band EQ and a
  one-knob filter, with a crossfader between the decks and a headphone
  cue on a DJ controller's sound card; add a
  turntable, synth, drum machine or mic input too, all mappable to MIDI.
- **Recorder** — one key in odj-mixer records the whole mix, exactly
  what the main output plays, to a WAV file.
- **Multi-track recorder** — 8 tracks inside odj-mixer, each freely
  assignable to any routed input and toggled Play/Mute/Record; Play
  tracks loop and overdub live against whatever you're recording next,
  and bounce down to one stereo WAV file whenever you're ready.
- **16-pad sampler** — plays your stored cues from 16 pads, organized into
  swappable kits, triggerable from the keyboard or MIDI.
- **Crates** — a curated, git-friendly set of tracks: create one and
  populate it from odj-crates, by downloading via YouTube search or a
  synced playlist, or adding existing files, then play MP3, FLAC, WAV, OGG/Vorbis, AAC/M4A
  and AIFF — with video, if the track has one and `ffmpeg` is installed.

```
cargo run --release -p odj-player                 # first run: pick & remember a music folder
cargo run --release -p odj-player -- ~/Music      # or browse this folder just this once
cargo run --release -p odj-player -- track.mp3    # load a track straight away
cargo run --release -p odj-player -- --deck 2     # forces deck 2 (defaults to whichever's free, usually 1)
cargo run --release -p odj-sampler                # 16 pads of stored cues
```

With no file or folder on the command line, odj-player opens straight into
Tab's own browse screen: the Crate contents tab (every active crate's
tracks, merged) or the Folder tab (asking which saved folder, if there's more
than one), whichever it defaults to. Ctrl+U there saves whatever folder
you're browsing for next time. Passing a folder on the command line just
browses there for that session, without changing what's remembered.
Manage saved folders any time from the Music folders tab.

Needs `librubberband` (for Master Tempo), ALSA and PipeWire; building also
needs libclang. Plays MP3, FLAC, WAV, OGG/Vorbis, AAC/M4A and AIFF. If a
track's file also has a video stream (as most downloaded music videos do),
odj-player shows it live next to the waveform via `ffmpeg` — entirely
optional, used only if it's installed.

If there is more than one stereo output (say, a USB audio interface next to
the built-in card), odj-player and odj-sampler ask at start which one to play
on (unless a mixer is running — see below): a stereo output, or one side of
it in mono. HDMI outputs are not listed. Audio goes
through PipeWire, so you can run one odj-player per output, e.g. two decks on
the two line outs of an interface. Without PipeWire, odj-player opens the card
directly and holds it while it runs.

Each running odj-player claims a deck number — shown as "DECK n" in the
header — defaulting to the first one free (1, unless another instance is
already running); pass `--deck 1`/`--deck 2` to force a specific one, e.g.
to start deck 2 before deck 1.

odj-player runs either standalone, playing straight to a real output with
no Volume or EQ control of its own, or routed through **odj-mixer**: if
one is already running when a deck starts, that deck routes its output
through it instead of a real device, and odj-mixer discovers it live, as
"Deck n", to apply Volume/EQ to (by hand or by MIDI knob) the same way it
does for any sound-card input — see below. Which one happens is checked
once, at startup, not re-checked if odj-mixer starts or quits mid-session.

A MIDI pad controller can call memory points too: each pad calls the
memory with its own number (pad 1 → memory 1, in track order), straight
there from wherever the playhead is, the same jump `J`/`K` make. A pad
with no memory behind it stores one, as a hot cue pad does: the loop
playing, or else where the playhead is. It becomes the next memory in
track order, so not necessarily that pad's. It's set
up exactly like odj-sampler's (below): `` ` `` opens Settings, `Tab` flips
from **General** to **MIDI**, `Enter` picks a device, `C` configures it pad
by pad. Each deck remembers its own device and its own learned pads, so two
decks can each have their own controller — or each their own half of one
two-deck controller — without both jumping on one press.

The rest of a deck's controls can be learned on any MIDI controller too,
from the same tab: `D` on a device lists them — Play / pause, Cue, play
from the cue, Sync and Sync master, the tempo fader, the jog wheel (and
it with Shift, searching), loop on / off, reloop / exit, loop in and out,
loop ½ and ×2, a loop size encoder, beatjump back and forward (by the
deck's beatjump size), Slip, Quantize, Load and the browse encoder and its
push. `Enter` learns the one selected: press, turn or move it on the
controller, and the list moves on to the next. `X` clears one. A button
can send notes or Control Change (pressed above 0, released at 0). A tempo
fader or knob runs from slowest at 0 to fastest at 127, within the deck's
tempo range, and picks up before it moves the tempo, as a DJ controller's
does. A jog wheel or encoder must be relative, sending 1 and up one way
and 127 and down the other. Like the pads, they're learned per deck and
per device, so each deck takes its own half of one controller; on a DJ
controller odj knows, a learned control replaces the built-in one that
sends the same. A deck with no pad device uses a plugged-in one with
deck controls learned for it.

#### DJ controllers

A DJ controller odj knows needs no setup at all: it's recognized by name,
and each deck takes its own deck section of it, odj-mixer its channel
strips and odj-sampler its sampler pads, lights included. Known so far: the
**Hercules DJControl Inpulse 500**. See [CONTROLLERS.md](CONTROLLERS.md)
for what each one does in odj, and what isn't supported yet.

odj-sampler works the same way: standalone with a real output, or, if
odj-mixer is already running when it starts, routed through it instead
(no output picker in that case), discovered live as "Sampler" and given
the same Volume/EQ treatment.

Use a terminal with the kitty keyboard protocol (Ghostty, kitty, foot,
Alacritty, WezTerm) and run it outside tmux. Hold-to-preview cue, jog nudges
and search need key-release events; elsewhere those holds fall back to timers.

![Playing a track, with a loop and a hot cue set](https://raw.githubusercontent.com/ibz/odj/screenshots/performing.png)

![Browsing a folder of tracks](https://raw.githubusercontent.com/ibz/odj/screenshots/browser.png)

### Beat grid and quantize

odj-player finds where each track's beats and bars fall, not just its tempo,
and shows them on a ruler under the waveform, with bar numbers (in amber
where a 16-bar phrase starts), and a bar.beat counter. When the
grid is off, fix it: `D` makes the playhead beat 1 of a bar, `A` taps the
tempo (while playing the beats also move onto your taps), and `Y` enters grid
adjust, where `,` / `.` shift the beats by 1 ms and `↑` / `↓` change the BPM by
0.01. `Shift+A` goes back to the detected grid.

With quantize on (`Q`), cues, hot cues, loop in and out and auto loops go on
the nearest beat, the paused beat jog steps along the grid, and a hot cue or
reloop pressed while playing waits for the next beat, so the music stays in
phase. Quantize is set per track. It starts on for tracks whose beats keep
to the grid, such as most electronic music, and off for loosely played ones.

On the grid you can also beatjump (`-` / `=`, Shift to change the size from 1
to 64 beats; while looping, the loop moves along), make beat loops of 1/32 to
64 beats (`L`, with `[` / `]` setting the size), and hold `;` for a loop roll
of that size; tapping `[` / `]` while holding it halves or doubles the roll
for a stutter build-up. A roll stops when you let go, and the track goes
on from where it would have been had you never rolled. Slip mode (`Z`) does the same
for loops, reverse, held hot cues and pause: the track keeps going
underneath, shown as a purple line on the waveform, and comes back in time.

### Key

odj-player finds each track's musical key and shows it after the BPM, as its
Camelot code and name (`KEY 8A Am`). Without Master Tempo the pitch moves with
the tempo, so the key shown is the one you hear, with how many semitones it
has moved (`+1`). With other decks running, the sync row shows their keys too,
in green where they mix well with this one: the same number on the Camelot
wheel, or the same letter a step either way.

### Sync

Run one odj-player per deck and they find each other: each takes a deck
number (DECK 1 to 4, in the header) and shows the others' tempo. `F` syncs a
deck to the master: it takes the master's tempo, or half or double it,
whichever is nearer, and keeps its beats on the master's, correcting drift by
up to 0.3% of speed and jumping back in if it's far out. Play on a synced deck
waits for the master's next beat, and quantize stays on while synced. Decks
whose beats don't keep to the grid sync their tempo only (`SYNC BPM`).

The first synced deck to play becomes the master; when it stops, a synced deck
that's playing takes over, so loading your next track never moves the tempo
of what's playing. `Shift+F` makes a deck the master. The phase meter shows
how far a deck's beats are from the master's, or another playing deck's,
in ms, so it helps when beatmatching by ear too. Under the ruler, each other deck
gets a row showing its beats against this one's (the master's in yellow): in
phase, the rows line up. Sync allows for each sound
card's latency and Master Tempo's, so decks on different cards meet at the
mixer.

Press `?` in the app for all keys, or see [Keys](#keys). Memory points, hot cues, loops, beat grid
corrections and quantize are remembered per track, one JSON file each under
`~/.local/share/odj/tracks/`. Files are named by a fingerprint of the audio, so
cues survive renaming, moving and retagging. The path saved alongside them is
relative to whichever music folder the track was under, not absolute — so a
drive moving to a different mount point, or a crate's roster opened on a
different machine, still finds every track as long as a music folder with the
same layout underneath is added back (Ctrl+U in the browser); a path outside
every music folder is kept absolute, as before. Settings such as Auto Cue live
in `~/.config/odj/settings.json`.

### Crates

A crate is a directory holding a curated set's track memory and
odj-sampler kits (including their `.wav` files), so the whole thing can be
versioned and backed up as a git repo you manage by hand; odj never
touches git itself. Track audio is never copied into it: a row shows
missing if the file isn't where it was, or if its sound no longer matches.

Create one from odj-crates (below) — `N`, just a name, and it's created
under `~/.local/share/odj/crates/` — fixed, not something you pick
yourself. (A crate directory placed there by hand ahead of time, e.g.
`git clone`d in, is adopted under its existing name rather than
overwritten if you type a matching one.)

Any number of crates can be *active* at once in odj-player and
odj-sampler — a shared setting, toggled with `Space` on either app's
`Tab` → Crates screen. Active crates are a pure, merged, read-only
browsing set: `Tab`'s Crate contents tab (odj-player) and kit picker
(odj-sampler) show every active crate's tracks/kits together, tagged by
which crate(s) they're in, but neither app ever *writes* into a crate —
a new cue/loop/grid save, or a new kit, always lands in the global
library under `~/.local/share/odj`, regardless of which crates are
active. Starting odj-player with no active crates (or all of them
empty) lands on the Folder tab instead, since there's nothing to browse
yet, but `Tab` itself always shows the Crate contents tab when asked,
empty or not.

Populating a crate (downloading tracks into it, or adding existing
files) is odj-crates' job — see below; what gets added there shows up in
odj-player's and odj-sampler's merged views as soon as that crate is
active.

## odj-sampler

![Sixteen pads loaded with a kit, one playing](https://raw.githubusercontent.com/ibz/odj/screenshots/sampler-pads.png)

Sixteen pads on the keys `1234 / QWER / ASDF / ZXCV`. Press Enter to browse
samples for the selected pad: the active kit's own samples first, `Up` to
browse any other kit's (the embedded "Acoustic (Embedded)" kit is always
there too, even before you've ever picked it — see Kits below), or jump
straight to a shortcut that browses your stored odj-player cues (hot cues,
memory points, last loops) instead. A
loop from a cue goes on as it is; a cue without an end opens the sample
editor, which starts at 4 bars and lets you move the start and the end
along the beat grid by beats or bars, or by milliseconds, and preview it;
`T` brings a pad back into it. Each pad can be one-shot, gate (plays while
held) or toggle, loop or not, and has its own gain.

A pad holds its own copy of the audio, cut out and converted to the output
rate, so the track file isn't read again while you play. The first time a
cue is put on a pad, it's cut from the original track and saved as its own
`.wav` inside the kit — from then on that kit owns the sample outright,
even if you later clear the pad; picking it again (or giving it to another
kit via the sample browser's `Up`) just reuses that file. The header and
the memory panel show how much memory the pads take.

![Switching kits, or creating a new one](https://raw.githubusercontent.com/ibz/odj/screenshots/sampler-kit-browser.png)

**Kits.** Everything above belongs to one kit at a time — pad assignments,
properties, and the samples themselves — each its own self-contained
folder under `~/.local/share/odj/kits/<name>/` (a `kit.json` plus its
`samples/`). Press `Tab` any time to switch kits — merged with every
active crate's own kits, tagged by crate — or create a new, empty one
(always created in the global folder above, regardless of which crates
are active); the same screen's other tab picks which crates are active,
shared with odj-player. odj-sampler remembers the last kit used (in the
settings file shared with odj-player, `~/.config/odj/settings.json`) and
loads it directly next time — including the built-in kit below. On first
run, with no kit yet, the same browser offers "Acoustic (Embedded)", a
small kit built into the binary (works offline, no setup) — picking it
doesn't create a kit folder either,
until it's actually changed, same as above — fuller kits downloaded from
the companion [odj-kits](https://github.com/ibz/odj-kits) repo (currently
Acoustic and Latin percussion, both CC0), or creating a new, empty kit of
your own. Deleting the kit you're on falls back to another one if you have
one, or to a fresh, unnamed kit otherwise — nothing's written to disk for
*that* until you actually change something, at which point you're asked to
name it, which creates its folder.

Pads can also be triggered over MIDI — Note On/Off from an external
sequencer (hardware or software) works exactly like a key press, including
one-shot/gate/toggle behaviour. There's no MIDI picker at startup: a device
you've already learned reconnects automatically when it's plugged in, and
plain keyboard use continues if there's nothing to restore. Press `` ` ``
to open Settings — one **MIDI** tab, the same device list as odj-mixer's
own Settings — where `↑`/`↓` picks a device and `Enter` switches to it.
The first time you pick a given device, you're walked through pressing each
of the 16 pads in order so its notes are learned rather than assumed
(controllers don't agree on how they number pads); after that it's
remembered — a device with any pads learned is never walked through again.
`C` configures the selected device pad by pad instead: every pad with its
learned note or `—`; `Enter` learns the selected pad (press it on the
device), carrying straight on to the next pad while that one's unmapped too
(`Esc` stops), and `X` clears one. `X`/`Delete` on the device list forgets
the selected device's learned pads altogether (`●` marks the one connected
now, `○` another one that's plugged in, `✕` one known only from its saved
mappings). The device and each device's learned notes are kept in the same
shared settings file.

## odj-crates

![A crate's tracks, with a search and a few downloads queued](https://raw.githubusercontent.com/ibz/odj/screenshots/crates-download.png)

Creates and manages crates (see "Crates" above). Starts on the list of
crates that already exist — `↑`/`↓` to pick one, `Enter` opens it, `N`
names and creates a new one, `X`/`Delete` deletes it — press again to
confirm, since unlike removing a single track's metadata, this deletes
the whole directory: track memory, kits, everything (never the audio
files its tracks pointed at, which live elsewhere), and there's no
trash to recover it from. Also drops it from odj-player's/odj-sampler's
active-crates setting if it was there.

Inside a crate: `↑`/`↓` selects a track, `X`/`Delete` removes it — just
its metadata, press again to confirm; the audio file is never touched,
there's no path to one reachable from a crate alone. `D` opens a
search/download screen (`Tab` moves focus between the search box,
results and queue; `Enter` runs a search, or on a result, queues it;
`x`/`Delete` removes a queued item) — downloads still land in
`~/Downloads` via `yt-dlp`, one at a time, same as always, but the
finished file is now also registered into the crate, with a note of
which YouTube URL it came from. A result already in this crate is
marked (`✓ … (in crate)`) and queuing it again is a no-op; one that
isn't in the crate but was already downloaded before (this session, an
earlier one, or for a different crate) is marked too
(`⬇ … (already downloaded)`) and queuing it just registers that
existing file straight away, no re-download.

`W` downloads MP3s from a website instead. It first offers the sites it
knows, so far **orientarepanoramica.ro** (its "Sunet" music), then
**Another website…**, which opens the same screen with an empty URL box:
type a page's address and press `Enter`. A preset's page is read straight
away. Every MP3 the page links to (or lists, for a page whose player loads
its tracks from a JSON list, as the preset's does) shows as a result, with
its category if the page groups them. `Enter` queues one, `D` queues
everything not already in the crate. They download one at a time into
`~/Downloads`, as `Title [id].mp3`, and are registered into the crate,
marked in the results the same way as YouTube's. Only the one page is
read: links to other pages aren't followed.

`P` syncs a YouTube or SoundCloud playlist (or anything else `yt-dlp`
lists, such as a channel or an artist's tracks) into the crate. It
first offers the playlists this crate has synced before, then **Another
playlist…**: paste its URL and press `Enter`. The playlist is listed
(flat, so a few seconds even for hundreds of tracks) and remembered by
the crate, in its `playlists.json`, under the playlist's own name. The
status line says how many of its tracks aren't in the crate yet, and
`D` gets just those: a track already in the crate is skipped, one
already in `~/Downloads` is registered without downloading it again, and
the rest download one at a time as with `D`. Syncing again later picks
up only what was added since. It's one way: nothing is ever removed from
the crate or from disk, even when it's gone from the playlist. A track
counts as in the crate by its YouTube URL, or by the id `yt-dlp` puts in
brackets in the file's name, so a file moved out of `~/Downloads` is
still recognized if it keeps its name. `X`/`Delete` on a saved playlist
forgets it, leaving its tracks in the crate. SoundCloud tracks come as
`yt-dlp` gets them without an account: a Go+ track is only its 30-second
preview. A flat SoundCloud listing has no titles (past the first few,
not even a readable link), so each track first shows a stand-in, dimmed,
while its real title, artist and length are looked up in the background,
four `yt-dlp`s at a time: about 15 seconds for 50 tracks.

`A` instead browses your
configured
music folders (same drill-down browser as odj-player's own Folder tab,
contained the same way — `Esc`/`Left` goes back up a level, to the
"which folder" picker, and back to the crate at the root) to add a file
already on disk; `Enter` is pure navigation there — it only drills into
a folder, never adds anything. `Space` marks any number of entries
(files and/or folders); `a` adds them — or, with nothing marked, just
the highlighted entry — showing a progress window while it decodes and
registers each one in the background (a folder's own files, found
recursively). `Esc` backs out of either screen to the crate's track
list, `Esc` again to the crate list. `Ctrl+C` quits.

## odj-mixer

Continuously detects running odj-player decks and a running
odj-sampler, and connects every one of them to the main output
automatically, live — each is already part of the session, so it just
plays, no extra step needed (none of them send their audio anywhere
special for this: with PipeWire running, each plays into its own
virtual sink instead of a real device and odj-mixer captures it from
there; without PipeWire, each connects to odj-mixer directly instead,
over a plain Unix socket — see "Without PipeWire" below). A sound-card
input (a turntable's line-in, a mixer channel, a synth or drum machine,
a mic) is different: there's usually several, not all of them meant to
be mixed in, so each one instead waits until it's added from Settings
(`` ` ``, see below) — once added, every Volume/EQ control works
identically whether a strip is a turntable, a synth, a deck or the
sampler.

**Without PipeWire**: routing between two different real sound cards
relies on PipeWire's shared graph clock, which plain ALSA has no way to
provide, so a hardware input can't be added this way without it. A
deck or odj-sampler still works, though — each connects straight to
odj-mixer over a Unix socket instead of a virtual sink, shown in the
channel list with a "(no PipeWire)" tag, so Volume/EQ keep working
without any hardware-input mixing. (This, plus cfg-gating the raw
`pipewire` crate out of the build and a `pkg-config`-based build script
for `librubberband`, is what makes the workspace *compile* on a
platform with no PipeWire at all, such as macOS — but audio device
enumeration there still falls back to generic cpal calls with no
CoreAudio-specific device-id parsing written yet, so it builds and runs
but currently lists no audio devices at all on macOS; that part's
untested and unwritten, waiting on someone who can actually run it on a
Mac.)

The live screen looks like a real mixer: one channel strip per running
deck (or the sampler) plus every input that's been added, side by side, laid
out as a two-deck controller is: deck 1 against the screen's left edge, deck 2
against its right edge (decks 3 and 4 next to them on their side), and the
sampler and inputs centred between them. Each has
Trim, High, Mid, Low, Φ, the filter (low-pass turned left, high-pass right, off
in the middle) and a vertical Volume fader. Under them, the crossfader:
odd-numbered decks on its left, even ones on its right, anything else
(the sampler, an input) never faded; `[`/`]` move it (`Shift`: ×4) and `\`
centres it. Beside it, the master volume: the whole mix as heard,
broadcast and recorded, but not the headphone cue; `,`/`.` turn it down and
up (`Shift`: ×4). It is kept between sessions, and is amber below 100%. A MIDI knob with a centre detent leaves EQ, Trim and Filter
flat at its centre. `H` cues the selected channel on the headphones, or stops
(a `CUE` badge over its fader shows it): what the headphones hear is the
channel after its Trim, EQ and Filter but before its Volume and the
crossfader, as a mixer's PFL is, so a deck can be lined up with its fader
down. There are headphones to cue on when the output is a DJ controller's
own sound card with headphone channels: the Hercules DJControl Inpulse 500's,
in its 4-channel (Analog Surround 4.0) profile, cueing on channels 3–4 while
the master plays on 1–2. Its PFL buttons cue their decks too, and light
while they do; its cue/mix knob blends the master in, on the controller. A hardware input's title is
cut down to whatever's actually different about it compared to every
other one currently shown — just "2" among several inputs on the same
interface, "UMC404HD 192k" if what's different is which interface, and
so on — so two inputs never read the same just because a long shared
name pushed the part that differs off the edge. A lone input, with
nothing to compare it against, is named by its device ("Scarlett 2i2
USB", or "UMC404HD 192k In 2" on a device with more channels). A DJ
controller's own input is just "DJ Controller", as long as only one
controller is plugged in. `←`/`→` picks the
channel and `↑`/`↓` picks which control is active (Trim, High, Mid,
Low, Filter, Volume, wrapping top to bottom and back) — that's all either does,
never changing a value, so they're always safe to tap. `+`/`-` adjusts
the selected control instead (`Shift`: ×4 steps, a no-op until the
channel's actually connected). Nothing on the live screen changes a
MIDI mapping any more — that only happens from Settings. As on
odj-player's own live screen, the footer's contextual keys sit on the
left and the globals (`` ` `` settings, `?` help, `Ctrl+C` quit) stay
pinned to the right.

`R` starts recording the mix: exactly what the main output plays,
faders, EQ and crossfader included, streamed to a new stereo WAV file
as `~/.local/share/odj/recordings/mix-<date>-<time>.wav`. `R` again
stops it and says where it went; while it runs, the footer shows
`● REC` and how long. It carries on alongside a broadcast or the
multi-track recorder, and stops on its own if the main output is
reopened at another sample rate, since a file's rate can't change
halfway.

`M` opens the multi-track recorder: 8 tracks, each recording one of
the channels being mixed, played back together against one shared
playhead, then bounced down to a single stereo WAV file.

- `↑`/`↓` picks a track, and `Enter` assigns it a channel from those
  being mixed (`X` there clears it).
- `S` cycles the track between **Play**, **Mute** and **Record**
  (`Shift+S` backwards). A Play track mixes its earlier take back in, in
  time with the others.
- `Space` plays or pauses the shared transport, which starts over from
  0 once it reaches the end of the longest Play track. `R` starts or
  stops capturing every Record-armed track. `X` stops, and once stopped,
  rewinds to 0. Holding `←`/`→` scrubs the playhead, audibly, at 4×
  (`Shift`: 20×).
- `B` bounces every Play-armed track down to one new stereo WAV file.
- `M` goes back to the mixer.

While the recorder is open, a channel assigned to a Muted or Play track
isn't heard live, so it doesn't double its own take; leaving it brings
every channel back. A capture keeps going on the mixer screen too, with
`● REC` in the footer. Each take is streamed to disk as it records,
not held in memory, as
`~/.local/share/odj/multitrack-recorder/track-<n>.wav`; recording a track
again replaces its take. Bounces land alongside, timestamped as
`bounce-<date>-<time>.wav`. The tracks, their channels and the playhead
are kept across a restart, but recording never resumes on its own.
Switching the main output or the buffer size in Settings stops the
recorder first, since that reconnects every channel.

`B` broadcasts the mix live to an Icecast or SHOUTcast server, as MP3:
exactly what the main output plays, faders, EQ and crossfader included.
Where to is set in Settings' **Broadcast** tab: the kind of server, its
host and port, the mount point and source user (Icecast only; `source`
is almost always right), the password, the stream's name, description
and genre as listeners see them, the bitrate (96 to 320 kbit/s) and
whether the server may list it publicly. `Enter` edits a field, `←`/`→`
changes a choice, and `B` starts or stops it from there too. For
SHOUTcast, give the listeners' port: the source connects to the one
after it, as v1 does and v2 (DNAS) takes. While it's on, the footer
shows `● ON AIR` and for how long, and the Broadcast tab how much has
been sent. A connection that drops, or a server that refuses it, is
tried again every 5 seconds until it's stopped, and the reason shows
once in the status line. The mix in the meantime is dropped, not held
back, so it comes back live. The MP3 is encoded by `ffmpeg` (with LAME,
as the usual builds have), so it must be installed. The password is
saved in plain text in odj's settings file, like everything else there.

Picking a MIDI controller at startup needs no picker either, the same
way the main output doesn't: every controller odj-mixer's ever learned
knob mappings for is remembered (`Settings.mixer_midi_controllers`, by
its own stable name — not its connection-order port id, which can
change across a replug), so if exactly one known one is plugged in, it's
used automatically; if more than one is, the last-used one is
(`Settings.mixer_midi_last`), or whichever sorts first by name if that
one isn't among them. A DJ controller odj knows (see **DJ controllers**) counts as known
from the start, its decks' knobs already mapped. Only when every
currently plugged-in controller is unknown does it fall back to asking (`Esc`/`N` skips it) — picking
one there makes it known from then on, with an empty map to start.
If that controller has no mappings at all yet, it then briefly looks for
decks (and the sampler) already running, then walks you through turning a
knob for each one's Volume, Low, Mid and High (so 8 knobs total for two decks, 12 with the sampler too) —
`Esc` at any point stops the walkthrough, leaving the rest for later. Once
a controller has *any* mapping, startup never asks again: anything left
unmapped is mapped from Settings (**MIDI**, `C`) instead.
Inputs are left out of this walkthrough (most already have a physical
knob on their own hardware); map one on demand from Settings instead.
Any knob mapped this way, for an input, a deck or the sampler, is
remembered under that controller's own entry in the settings file
shared with the other apps — switching controllers (see **MIDI**
below) never mixes up what's mapped on one with another.

`` ` `` ("settings", on the right of the live screen's hint line) opens
Settings, 3 tabs — `Tab`/`Shift+Tab` cycles through them either way,
the current one highlighted the same way the help overlay's own tabs
are (black on amber). Its own border bottom matches the help
overlay's too, exactly: `Esc` ("Back" while drilled into a row's own
settings, "Close" otherwise) on the left in amber, `Tab` ("Next tab")
on the right in the help overlay's own distinct light blue, both in
the same highlighted-badge style — with whatever's specific to the
current tab in plain text between them — `Tab` is left off entirely
while drilled in, since it doesn't do anything there.

**Inputs** (the tab it opens to) is one list, one row per detected
input, deck and the sampler —
plus one more for any device that's no longer detected but still has
a MIDI mapping, so that mapping stays visible (and clearable) instead
of quietly surviving, unseen, in the settings file — with a
right-aligned indicator for whether it's currently mixed in: `●`/`○`
for an input (`Space` toggles it — adding one connects it to the main
output right away, removing one disconnects it; this is also
remembered in the shared settings file, so an added input is still
there, reconnected automatically, next time odj-mixer runs — same as
a deck or the sampler already is), `◆`/`◇` for a deck or the sampler
— a different shape, not just a different state, since either is
always connected automatically and `Space` can't change that — or
`✕` for one of those mapped-but-undetected rows, just as
non-interactive as a deck's for the opposite reason: there's nothing
there to connect. Each row is 2 lines tall, the 2nd showing its own
MIDI mapping summary — `MIDI  T:n  H:n  M:n  L:n  F:n  V:n` (Trim,
High, Mid, Low, Filter, Volume), "—" for whichever isn't mapped, and the
MIDI channel up front (`MIDI ch2  T:5  H:4 …`)
when all its knobs share one — so a mapping can be seen without drilling in
to check one at a time. `↑`/`↓` picks a row; `Enter`, on any of the
3 kinds, drills into its own settings — for now just its Volume, Low, Mid, High, Trim and Filter, each showing
whatever CC it's bound to, or "—" if none. `↑`/`↓` picks one there,
`Enter` maps (or remaps) a knob to it, `X`/`Delete` clears it, `Esc`
goes back to the channel list. `Esc`/`` ` `` from there closes
Settings back to the live screen.

**Outputs** is one list, one row per detected output, `●`/`○` marking
which one is currently the main output — `↑`/`↓` picks a row, `Enter`
makes it the main output instead (a no-op on one that isn't currently
available, shown in red). This is what used to be a mandatory pick
before the live screen could even start; now it's remembered the same
way an added input is (`Settings.mixer_output`), restored
automatically next run — or, the very first time, or whenever the saved
one isn't plugged in, the master out of a connected DJ controller with a
sound card of its own (see **DJ controllers** above), else the internal
speakers (whichever output looks like fixed, onboard audio rather than
something plugged in) rather than nothing at all; a saved output stood in
for like that stays saved, and is used again next run it's plugged in —
and can
be changed again any time from here — switching tears down every
channel's route and lets the same auto-connect that handles a newly
detected one put them all back on the new output. `Esc`/`` ` `` closes
Settings back to the live screen here too.

**MIDI** is one list, one row per controller odj-mixer has at least
one saved knob mapping for, plus one more for each currently plugged
in that has none yet — so a controller with mappings still shows up
even unplugged, and a brand new one can be picked the moment it's
seen, not only once it's been used before. Each row names how many
mappings it has, right-aligned ahead of the marker (0 for one that's
merely plugged in), right there instead of drilling in to check. The
marker is the same 3-icon convention Inputs uses for its own
not-currently-detected rows: `✕` for a controller that's unplugged
(known only from its saved mappings — not something `Enter` can do
anything with), `●` for whichever one is actually connected, `○` for
any other one that's plugged in but not the active one. `↑`/`↓`
picks a row, `Enter` switches to it live if it's plugged in (tearing
down whatever was connected before and loading that controller's own
saved mappings, or an empty one if it has none), `X`/`Delete` forgets
its mappings instead — a no-op if it has none to forget, same as
`Enter` is on one that isn't plugged in. `C` configures the selected
controller: every possible mapping (the crossfader, and each channel's
Trim, High, Mid, Low, Filter and Volume) with the knob bound to it or `—`; `Enter` maps the selected one
(turn a knob — only on the controller in use, since that's the one being
listened to), `X` clears it, `Esc` backs out. `Esc`/`` ` `` closes Settings
back to the live screen here too.

`?`/`/` opens the full key list from the live screen (Settings has
no help of its own — every key's already spelled out in its own hint
line), taking over until `Esc`/`?`/`/` closes it again. `Ctrl+C` quits
(at the top level) — `q`/`Esc` don't; `Esc` is reserved for backing out
of whatever's open instead.

Every error odj-mixer shows on screen (as a red "Status" popup) is also
appended, with when it happened, to `~/.local/share/odj/mixer.log` — the
popup itself clears on the next keypress, so this is the place to look
for one that's already gone.

## odj-librarian

```
cargo run --release -p odj-librarian
```

Keeps synths' presets on disk: an Arturia MicroFreak's, and an Elektron
Model:Cycles' (see [below](#elektron-modelcycles)). One shows at a time —
the one plugged in last — with the other named on the line at the top, a
dot saying whether it's connected; `F2` switches.

### Arturia MicroFreak

Keeps the MicroFreak's presets in
`~/.local/share/odj/presets/microfreak/` (next to the crates, in
`~/.local/share/odj/crates/`). On the left, the presets there;
on the right, the MicroFreak's 512 — or, until one's plugged in over USB, a
note saying so. It's picked up within a second of being plugged in, its
presets listed (a few seconds for all 512), and unplugging it is noticed just
as quickly.

On the MicroFreak side, `Enter` (or `d`) downloads the selected preset to
disk and `D` every one that isn't empty (an Init preset), after asking; `Esc`
stops a download after the preset it's on. Each takes about a second, so all
512 take several minutes. A preset is saved as `<name>.mfp`: MIDI Control
Center's preset format, as plain text rather than zipped (its `.mfpz`
exports), so the folder diffs well under git. `.mfpz` files put there are
read too. A preset already on disk, exactly as it is, isn't saved again; a
different preset with the same name gets `<name> (2).mfp`.

When presets on the MicroFreak have names that files on disk have too, `D`
asks whether to replace those files: `y` replaces them, so the folder ends up
matching the MicroFreak — a changed preset changes `<name>.mfp` in place (a
change, not a delete and an add, to git) and any copies of it (`<name>
(2).mfp`, …) go; `n` skips those presets, downloading only the ones whose
names aren't on disk yet; `Esc` downloads nothing. Each file is replaced only once its preset has arrived, so
stopping or unplugging midway loses nothing, and files of presets that aren't
on the MicroFreak are left alone. Two presets with the same name on the
MicroFreak are both kept, the second as a copy. Downloading one preset asks
the same, if there's a file on disk holding a preset of its name.

Uploading goes the other way: select the slot on the MicroFreak side, then
the file on the disk side, and `Enter` (or `u`) writes it there. While you're
on the disk side, `▶` marks that slot and the footer names it (`Enter upload
to 042`). An empty
(Init) slot is written straight away; one with a preset in it asks first
(`y`, any other key doesn't), and that preset is saved to disk before it's
replaced, like a download (so nothing on the MicroFreak is ever lost). The
slot is read back afterwards, and the footer says if that doesn't match what
was written. A name with characters the MicroFreak can't show gets `.` in
their place.

On the disk side, `x` (or `Delete`) deletes the selected file, after asking
(`y` deletes, `Esc` doesn't); it needn't be connected. The MicroFreak itself
can't delete: its 512 slots always hold a preset, so one is only ever
replaced.

The footer under the two panes shows the keys for the side in use, as in the
other apps: what `Enter` does there highlighted on the left, `Ctrl+C` on the
right. `Tab` (or `←`/`→`) switches sides, `↑`/`↓`/`PgUp`/`PgDn`/`Home`/`End`
move, `R` (refresh) reads the folder and the MicroFreak's list again, and `Ctrl+C`
quits.

It needs firmware 5. The protocol isn't documented by Arturia; odj-librarian
follows [Elektroid](https://github.com/dagargo/elektroid)'s
reverse-engineered one.

### Elektron Model:Cycles

Mirrors the Model:Cycles in `~/.local/share/odj/presets/model-cycles/`:
`presets/` holds its preset folders just as they are on the Cycles, each
preset `<name>.mcpst`; `projects/` its projects, `<slot> <name>.mcprj`
(`007 JAM.mcprj`). Both are packages as Elektroid makes them — a zip of a
`manifest.json` and the preset or project — so they go back and forth
between the two. A package is written the same way each time, so an
unchanged preset is an unchanged file under git.

Both sides show the same place: at the top, the Cycles' presets and its
projects; then a folder on the Cycles on the right, and on the left the
folder on disk that mirrors it. `Enter` (or `→`) on a folder, on either
side, opens it on both; `←` (or `Backspace`) goes back up. The projects
folder lists all 128 slots, empty ones as `—`.

On the Cycles side, `Enter` (or `d`) downloads the selected preset or
project to its file in the mirror — asking first if that file is there
already (`y` replaces it, if what's on the Cycles differs). `D` downloads
everything where you are, and in the folders in it: at the top, every preset
and project. It asks what to do with files on disk that hold something
else: `y` replaces them, `n` keeps them (the footer counts them after), `Esc`
downloads nothing. A file that already holds just what's on the Cycles is
left alone. A project renamed on the Cycles has its old file (same slot,
old name) replaced by the new one. `Esc` stops a download after the one
it's on. If the Cycles goes away midway (unplugged, or a flaky USB
connection), the download waits, and carries on from where it was once the
Cycles is back, without fetching again what it already saved; `Esc` stops
it while it waits. An upload never carries on by itself.

On the disk side, `Enter` (or `u`) uploads the selected file: a preset into
the folder you're in on the Cycles (made if it isn't there) under the name
in its package; a project into the slot selected on the Cycles side (`▶`
marks it, and the footer names it). Replacing a preset or project asks
first, and what's replaced is saved to disk before — in the mirror's folder
under its name, or `<name> (2)` and so on if that's taken by something
else; nothing on disk is overwritten for it, and nothing's saved if it's on
disk already. It's read back after writing, and the footer says if that
doesn't match.

`x` (or `Delete`) deletes what's selected on either side, after asking (`y`
deletes, `Esc` doesn't). On the Cycles side, a preset, a project (emptying its
slot), or a folder with everything in it — each saved to disk first, the same
way as for an upload, unless it's on disk already. On the disk side, a file,
or a folder with everything in it; `presets/` and `projects/` themselves stay.
If the Cycles goes away midway through deleting a folder, some of it may be
left: what's gone is on disk.

Only presets you've saved to the +Drive show up: the factory presets are
part of the Cycles' firmware, and it doesn't list them or let them be
copied off (Elektron Transfer can't either). Presets and projects only: the
Cycles' samples, and moving or renaming on it, are left to Elektroid or
Elektron Transfer. The protocol is
Elektron's, undocumented; odj-librarian follows Elektroid's.

## odj

`odj` (see [`odj.sh`](odj.sh), what it actually runs — installed as
`/usr/bin/odj.sh`, with `odj` a symlink to it) is nothing more than a tmux
session with odj-mixer and two odj-player decks (`--deck 1`/`--deck 2`)
already running side by side: mixer on the left, the two decks stacked on
the right. Running already? `odj` just reattaches to it instead of
starting another one.

It's plain tmux underneath, so plain tmux keys move around in it — nothing
odj itself defines. The two to know:

- `Ctrl+B` then an arrow key — move between the mixer and either deck.
- `Ctrl+B` then `k` — kill the window, ending the session (quits all three
  at once).

See [tmux's own manual](https://man.openbsd.org/tmux) (the "DEFAULT KEY
BINDINGS" section) for the rest.

Because it's running inside tmux, key-release events aren't available (see
above), so hold-to-preview, jog nudges and search fall back to timers for
all three.

## Keys

Press `?` in either app for these keys, on the same pages as here: `Tab` and
`Shift+Tab` (or `→` and `←`) turn the pages, `↑` and `↓` scroll, and `Esc`
closes the help. The last page, About, shows the version, the author and the
license. `Ctrl+C` quits either app; the player saves its cue memory first, and
the sampler saves its kit as you go. The file browser and the cue picker show their keys
along their bottom edge, as does the output picker at start.

### odj-player

#### Basics

| Key | Does |
| --- | --- |
| `Space` | Play / Pause |
| `C` | Cue |
| `1 2 3` | Hot cue A/B/C |
| `L` | Auto loop / exit the loop |
| `← / →` | Search (Shift: super fast) |
| `↑ / ↓` | Tempo (Shift: ×10) |
| `, / .` | Jog: hold to slow down / speed up 3% (Shift: 12%) |
| `R` | Reverse |
| `F` | Sync to the master deck |
| `B / N` | Previous / next track in folder |
| `Tab` | Browse: recent, known tracks, crate contents, folders, active crates, music folders |
| `` ` `` | Settings: auto-cue |

#### Cues

| Key | Does |
| --- | --- |
| `C` | Cue — playing: back to cue & pause · paused: set cue · hold on cue: preview |
| `Space while holding C` | Keep playing after releasing Cue |
| `1 2 3` | Hot cue A/B/C: jump & play (on the next beat when quantizing) · REC mode: store the cue, or the loop while looping |
| `1 2 3 held in slip` | Play the hot cue while held, then back to where the track would be |
| `E` | Hot cue REC / PLAY mode |
| `Shift+1 2 3` | Clear hot cue (REC mode only) |
| `W / J / K / X` | Memory: store cue or loop / jump to the nearest one left / right / delete |
| `X X on a loop memory` | A loop needs a second X within 2s to confirm the delete |
| `T` | Elapsed / remaining time |
| `Shift+T` | Auto Cue on/off |

#### Loops

| Key | Does |
| --- | --- |
| `I / O / P` | Loop in / Loop out / Reloop-Exit (back into whatever loop you're at or just left) |
| `I / O while looping` | Loop in / out adjust: , / . or the jog wheel move that point (Shift: ×10), I / O again to finish |
| `R while looping` | Play the loop backwards, R again for forwards |
| `L` | Auto loop of the loop size / exit the loop |
| `Shift+P` | Jump to the start of the loop you're in — or, not looping, back to the auto loop (I/O/L), even after visiting another memory |
| `Shift+L` | Promote the auto loop to a real memory |
| `[ / ]` | Halve / double the roll or loop, else the next beat loop's size |
| `Shift+[ / ]` | Same, but from the in point: extends or shrinks the loop to the left |
| `; (hold)` | Loop roll of the loop size, [ / ] change it; back to where the track would be |
| `- / =` | Beatjump back / forward (moves the loop while looping) |
| `Shift+- / =` | Beatjump size 1 … 64 beats |
| `Z` | Slip: loops, reverse, held hot cues and pause carry on underneath |

#### Tempo

| Key | Does |
| --- | --- |
| `↑ / ↓` | Tempo fader (Shift: ×10) |
| `0 / G` | Reset tempo / cycle range ±6 ±10 ±16 WIDE |
| `H` | Master Tempo (key lock) |
| `F` | Sync to the master deck's tempo and beats |
| `Shift+F` | Make this deck the master |
| `, / .` | Jog: hold to slow down / speed up 3% (Shift: 12%) · paused: 1 frame (Shift: 1 beat, 1 s without a BPM) |
| `S / V` | Cycle start / brake time |

#### Beat grid

| Key | Does |
| --- | --- |
| `Q` | Quantize this track: cues, loops and jumps go on the beat (always on while synced) |
| `A` | Tap BPM (playing: the beats go on the taps) |
| `Shift+A` | Back to the detected grid |
| `D` | Make the playhead beat 1 of a bar |
| `Y` | Grid adjust: , / . shift the beats 1 ms (Shift: 10 ms) · ↑/↓ BPM ±0.01 (Shift: ±0.1) · Y or Esc to finish |

### odj-sampler

#### Basics

| Key | Does |
| --- | --- |
| `1 2 3 4 / Q W E R` | Pads 1–8 (press to play, also selects) |
| `A S D F / Z X C V` | Pads 9–16 |
| `Shift+pad` | Stop that pad |
| `Space` | Stop all pads |
| `← → ↑ ↓` | Select a pad |
| `Enter` | Browse samples to assign to the selected pad |
| `Tab` | Browse kits (merged across active crates), or switch which crates are active |

#### Pads

| Key | Does |
| --- | --- |
| `Enter` | Browse samples to assign to the selected pad |
| `Tab` | Browse kits (merged across active crates), or switch which crates are active |
| `T` | Trim: open the selected pad in the sample editor |
| `M` | Mode: one-shot · gate (plays while held) · toggle |
| `L` | Loop on/off |
| `G` | Retrigger: a one-shot press while playing restarts or is ignored |
| `- / = / 0` | Gain down / up / 0 dB |
| `Delete / Backspace` | Clear the selected pad |

#### Sample browser

| Key | Does |
| --- | --- |
| `↑ ↓` | Select a row |
| `Enter` | Assign the sample, open the kit, or browse odj-player's cues |
| `Esc` | Close without assigning |

#### Kit browser

| Key | Does |
| --- | --- |
| `↑ ↓` | Select a row |
| `Enter` | Switch to that kit, or start naming a new one |
| `Delete` | Delete the selected kit (asks to confirm first, in red) |
| `(typing)` | Name a new kit; Enter creates it, Esc cancels |
| `Esc` | Close without switching |

#### Name this kit

| Key | Does |
| --- | --- |
| `(typing)` | A kit changed for the first time has no name yet |
| `Enter` | Save it under this name, creating its folder |
| `Esc` | Leave it unsaved for now; asked again next change |

#### Sample editor

| Key | Does |
| --- | --- |
| `Tab` | Switch between moving the start and the end |
| `← / →` | Move it a beat along the grid (Shift: a bar); without a grid 0.1 s (Shift: 1 s) |
| `, / .` | Move it ±10 ms (Shift: ±1 ms) |
| `[ / ]` | Halve / double the length |
| `Space` | Preview (loops) |
| `Enter / Esc` | Put it on the pad / cancel |

## Layout

A Cargo workspace: `crates/odj-core` holds what the apps share (decoding and
fingerprinting, the cue library, audio input/output, the file browser, the
link between decks);
`crates/odj-player`, `crates/odj-sampler`, `crates/odj-crates` and
`crates/odj-mixer` are the four binaries.

## Install on Omarchy / Arch

```
git clone https://github.com/ibz/odj && cd odj/packaging/arch
makepkg -si
```

This builds the latest `master`, pulls in `rubberband`, `alsa-lib`, `libpipewire`,
`yt-dlp` and `tmux`, and installs all four binaries (`odj-player`, `odj-sampler`,
`odj-crates`, `odj-mixer`), `odj` (see [above](#odj)), and a launcher
entry (Super+Space → "odj player"), which opens in your default terminal. Run
`makepkg -si` again to update; `sudo pacman -R odj-git` removes it. Once it's
on the AUR: `yay -S odj-git`.

## Install on Debian / Ubuntu

```
git clone https://github.com/ibz/odj && cd odj
packaging/debian/build.sh              # or: packaging/debian/build.sh ubuntu:24.04
sudo apt install ./packaging/debian/dist/debian-trixie/odj_*.deb
```

This builds the package in a Docker container of the release you name (Debian
trixie by default), so it matches that release's libraries. It installs all
five binaries, `odj` (see [above](#odj)) and the launcher entry, and
pulls in rubberband, ALSA, PipeWire, `yt-dlp` and `tmux`. `sudo apt remove odj`
removes it.

## License

MIT, see [LICENSE](LICENSE).
