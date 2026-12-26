# DJ controllers

A DJ controller odj knows needs no setup: it's recognized by name as soon as
it's plugged in. Each odj-player deck takes its own deck section of it,
odj-mixer its channel strips, and odj-sampler its sampler pads. Its mappings
are saved as if learned the first time it's used, so they show up in
Settings and can be changed there like any other. What a later version of
odj adds is given to it the next time it's seen, without touching any
mapping changed since.

Any other MIDI controller can still be used by learning its controls in
Settings (see the [README](README.md)): in odj-player, the memory pads
(`C`) and the deck controls (`D`: Play, Cue, Sync, the tempo fader, the
jog wheel, the loop and beatjump buttons, the browser); in odj-mixer, each
channel's knobs and faders and the crossfader. The headphone cue (PFL)
buttons can't be learned yet.

Supported so far:

- [Hercules DJControl Inpulse 500](#hercules-djcontrol-inpulse-500)
- [Novation Zero SL MkII](#novation-zero-sl-mkii)

## Hercules DJControl Inpulse 500

Two decks, a two-channel mixer, eight pads per deck and a built-in sound
card. Deck 1 is the left deck and deck 2 the right one.

### Supported

#### Decks (odj-player)

| Control | What it does | With `Shift` |
|---|---|---|
| **Play** | play / pause | stutter: play from the cue |
| **Cue** | cue; held, previews | play from the start of the track |
| **Sync** | sync to the master deck | become the master |
| **Loop In** | a beat loop of the loop size, as `L`; during a loop, out of it | the loop's start point, as `I`; during a loop, adjust it |
| **Loop Out** | out of the loop, or back into it, as `P` | the loop's end point, as `O`; during a loop, adjust it |
| **Loop encoder** | turn: halve / double the loop; push: as Loop Out | |
| **Slip** | slip mode | |
| **Q** | quantize | |
| **Tempo fader** | tempo: top slowest, bottom fastest. After the keys move the tempo, it takes over again once moved to where the tempo is | |
| **Jog wheel** | bends a playing deck, steps a paused one; while a loop's start or end is being adjusted, moves that | searches; loop adjust ×10 |
| **Load** | opens this deck's browse screen, or closes it, and closes the other deck's | |

#### Pads (odj-player and odj-sampler)

| Pad mode | What the pads do | With `Shift` |
|---|---|---|
| **Hot Cue** | call memories 1–8; an empty pad stores one: the loop playing, or the playhead | delete that memory |
| **Roll** | hold a loop roll of 1/8, 1/4, 1/2, 1, 2, 4, 8 or 16 beats | |
| **Slicer** | beatjump back and forward by 1, 2, 4 and 8 beats (as in Mixxx) | |
| **Sampler** | odj-sampler's pads: the left deck's as pads 1–8, the right deck's as 9–16 | |

#### Browser (odj-player)

| Control | What it does | With `Shift` |
|---|---|---|
| **Browse encoder** turn | moves through the open browse screen's list | moves through its tabs |
| **Browse encoder** push | loads the track picked, or opens the folder | |

Every deck hears the browse encoder, so a browse screen opened from the
keyboard moves along with it too. Load keeps only one open at a time.

#### Mixer (odj-mixer)

| Control | What it does |
|---|---|
| **Volume** faders | each deck's channel volume |
| **Gain** knobs | each deck's **Trim** |
| **EQ High / Mid / Low** | each deck's EQ: flat at the centre click, down to a kill on the left, +6 dB on the right |
| **Filter** knobs | each deck's **Φ** filter: low-pass left, high-pass right |
| **Crossfader** | the crossfader: odd decks on the left, even decks on the right |
| **PFL** (headphone cue) buttons | cue that deck on the headphones, or stop: before its Volume and the crossfader. Lit while cued |

odj-mixer picks the controller at startup without asking.

#### Sound card

- odj-mixer plays on the controller's master out whenever the saved main
  output isn't plugged in.
- With the controller's sound card as the output, in its 4-channel
  (Analog Surround 4.0) profile, the master plays on channels 1–2 and the
  headphone cue on 3–4. The cue/mix knob blending the master into the
  headphones is the controller's own.
- Its input is shown as **DJ Controller** in odj-mixer when it's the only
  controller plugged in. It isn't added to the mix on its own: the
  controller already mixes its mic and aux into its master out itself.

#### Lights

- **Buttons:** Play, Cue, Sync and master, Slip, Q, Loop In / Out while
  looping, and PFL while cued.
- **Pads:**
  - Hot Cue: which memories the track has.
  - Roll: which roll is held.
  - Slicer: lit in pairs.
  - Sampler: which pads hold a sample and which play.
- **Level meters:** the master's, and each deck's channel.
- **Beatmatch guide:** the tempo arrows show which way to move the tempo
  fader to match the deck being beatmatched against. Once it matches, the
  phase arrows show whether the beats are ahead or behind. Not while
  synced, since sync matches them itself.

#### Handled by the controller itself

Master volume, headphone volume, the headphone cue/mix knob and the mic
and aux levels act on the controller's own sound card, with nothing for
odj to do.

### Not supported yet

| Control | What it does on the controller | Why not yet |
|---|---|---|
| **Vinyl** button and jog wheel touch | scratch mode: touching the top of the wheel holds the track, turning it scratches | odj-player has no scratching. The touch is ignored, and the wheel bends or steps as usual |
| **Toneplay** pad mode | play the track's cue at different pitches | no pitch-shifted cue playback |
| **FX** pad mode | effects | odj has no effects besides the filter |
| **Slicer Loop** and **Beatjump** pad modes | slicer variants | not mapped |
| The button the Mixxx mapping uses for Auto DJ (note 3 on the mixer's channel) | turns Mixxx's Auto DJ on and off | odj has no Auto DJ |
| The button that sends note 11 on the deck's channel | not in the Mixxx mapping | not identified yet |

### Not verified on the hardware yet

These follow the Mixxx mapping or a guess, and haven't been checked on a
real controller:

- the beatmatch guide's lights (notes 0x1C–0x1F on each deck's channel);
- the PFL buttons and their lights (note 0x0C on each deck's channel),
  and the headphones being on channels 3–4;
- the pad colours;
- the level meters' scale;
- the jog wheel's search speed;
- `Shift` + browse encoder turn (assumed to be CC 1 on the Shift channel).

## Novation Zero SL MkII

Eight columns of controls, no jog wheel or sound card. Use it in **Automap
mode**: odj takes it over from Novation's Automap software, so the template
it's on doesn't matter. Columns 1–4 are deck 1 and columns 5–8 are deck 2,
both laid out the same way.

### Supported

| | Column 1 / 5 | Column 2 / 6 | Column 3 / 7 | Column 4 / 8 |
|---|---|---|---|---|
| **Top buttons** | Pads: hot cue | Pads: auto loop | Pads: roll | Pads: beatjump |
| **Encoders** | Jog: bend, or step when paused; spun fast, search | Loop size ½ / ×2 | Trim | Browse |
| **Buttons below the encoders** | Cue | Play / pause | Sync | Headphone cue (PFL) |
| **Pots** | Low | Mid | High | Filter |
| **Third button row** | Loop in | Loop out | Loop on / off | Slip |
| **Fourth button row** | Beatjump back | Beatjump forward | Play from cue (held: from the start) | Quantize |
| **Faders** | Volume | Tempo | Fine tempo | Sampler volume (1–4), master volume (5–8) |

- **Pads:** 1–4 are deck 1's and 5–8 deck 2's. What they do is set by
  the deck's top buttons, and the one lit shows which:
  - **Hot cue:** call memory 1–4, or store one on an empty pad. Hold the
    Hot cue button and press a pad to delete its memory.
  - **Auto loop:** a lasting loop of 1, 2, 4 or 8 beats; the same pad
    again leaves it.
  - **Roll:** a roll of ¼, ½, 1 or 2 beats while held.
  - **Beatjump:** −4, −1, +1 and +4 beats.
- **Second page of pads:** press the lit mode button twice quickly for
  the mode's other four pads, and twice again to come back. The button
  blinks while on the second page, and the display marks the mode with
  `*` instead of `>`:

  | Mode | First page | Second page |
  |---|---|---|
  | Hot cue | memories 1–4 | memories 5–8 |
  | Auto loop | 1, 2, 4, 8 beats | ¼, ½, 16, 32 beats |
  | Roll | ¼, ½, 1, 2 beats | ⅛, 4, 8, 16 beats |
  | Beatjump | −4, −1, +1, +4 | −8, −2, +2, +8 |

  Picking another mode starts it on its first page.
- **Sampler:** press Hot cue and Beatjump together (either first) and
  the deck's pads play odj-sampler's pads. Press the two together again
  for the second page, and once more to come back:

  | | First page | Second page |
  |---|---|---|
  | Deck 1's pads | sampler pads 1–4 | sampler pads 9–12 |
  | Deck 2's pads | sampler pads 5–8 | sampler pads 13–16 |

  Both buttons light on the first page and blink on the second, and the
  display shows `>SAMPLER` (or `*SAMPLER`) over them. Its legend shows
  what's on the four sampler pads, from the first one's number:
  `S1[oo-*]` is pads 1–4, `o` holding a sample, `*` playing, `-` empty
  (`SMP 1-4` while odj-sampler isn't running). Any one mode button goes
  back to that mode. odj-sampler has to be running, with the Zero as its
  pad controller; it picks the Zero up by itself.
- **Double press and hold:** two presses of a mode button within 0.4
  seconds count as a double press, so after picking Hot cue, wait a
  moment before holding it to delete a memory.
- **Sync:** a press turns sync on or off; held for half a second, it
  makes the deck master instead. Its light is steady while synced and
  blinks while the deck is master.
- **Fourth button row:** beatjump back and forward by the deck's beatjump
  size (as the keys do, in any pad mode), play from the cue point (back to
  it, and play), and Quantize on or off. Play from cue held for half a second and let
  go goes back to the start of the track and plays instead.
- **Jog search:** the Zero has no Shift, so spinning the jog fast
  searches through the track instead of bending it.
- **Loop on / off:** leaves the loop, or goes back into the last one; with
  no loop yet, starts a beat loop of the loop size.
- **Moving a loop's start or end:** while looping, press Loop in (the
  start) or Loop out (the end), turn the jog to move it, and press the
  same button again when done. Turned slowly, each step is 1/150 of a
  second; the faster it turns, the bigger the steps, up to about a second
  each turned fastest.
- **Browse encoder:** turning it opens the deck's browser, then moves
  through it. Turning one deck's closes the other deck's browser.
- **Transport buttons:** Rewind backs out of the browser (as `Esc`),
  Forward opens a folder or loads the track, Loop switches to the
  browser's next tab (with no browser open, it takes both decks out of
  any loop or roll instead), Stop pauses both
  decks, Play starts both, and Record starts and stops recording the mix
  (odj-mixer's `R`). It's lit while recording, and the display's
  top right shows for how long: `REC 12:34`.
- **Crossfader:** the crossfader. It's on the Zero's first port, which
  odj-mixer opens alongside the second.
- **Fine tempo fader** (3 / 7): nudges the tempo from wherever it is,
  by as much as the fader moves: from the middle, up to 1/16 of the
  tempo range either way (±0.375% on the ±6% range, ±0.625% on ±10%,
  ±1% on ±16%), in steps 16 times finer than the tempo fader's. It
  needs no picking up, so it works after sync or the keys moved the
  tempo too (not while the deck follows sync). The tempo fader keeps
  what it adds. The display's `FINE` shows what it adds, `TEMPO` the
  whole tempo. Both faders set the tempo exactly, not on the range's
  0.02% or 0.05% steps the keys move it by.
- **Fader 4** is odj-sampler's volume in odj-mixer, and **fader 8** the
  master volume: the whole mix, as heard, broadcast and recorded, but
  not the headphone cue. Moving either shows `SAMPLER` or `MASTER` and
  its value on the display. They're odj-mixer's ordinary mappings: change
  them in its Settings, and a fader already learned for something else
  there keeps it.
- **Lights:** the pad mode (blinking on the second page), Cue, Play,
  Sync (blinking for the master), PFL, Loop on / off, Slip, Quantize and
  Record. The pads have no lights.
- **Row LEDs** (beside the rows, five on the left and three on the
  right). The Zero shows only the side touched last, like the display
  (see below), so the same lights go on both sides, top down:
  - **Beat lights:** the top one is deck 1's, the second deck 2's. While
    playing they flash at the start of each beat, longer on the bar's
    first, so two decks in phase flash together; while paused they stay
    lit while the deck is on the bar's first beat. Dark with no beat
    grid.
  - **Master clip:** the third one, odj-mixer's: lit at −0.2 dB and up,
    held for a second.
  - The left side's bottom two (by the pots and pads) aren't used.
- **Display:** each half is its deck's. The top line, over the top
  buttons, marks the deck's pad mode with `>`. The bottom line shows the
  deck: playing (`>`) or paused (`||`), the BPM heard, the tempo, the time
  left, the loop length while looping, and `SYNC` or `MST`. Not synced, with another deck playing to match,
  the beatmatch guide takes the tempo's place: `FASTER` or `SLOWER` until
  the tempos match, then `BEHIND`, `AHEAD` or `LOCKED` for the beats. Its right end
  shows what the deck's four pads do: in Hot Cue mode, which hold a memory
  (`[12--]` for the first two); in Auto Loop mode, the loop lengths with
  the one playing in brackets (`1 2[4]8`); in Roll mode, the roll lengths
  with the one held in brackets (`/4 /2 1 2`, the first two being ¼ and ½
  beat); in Beatjump mode, the jumps (`-4-1+1+4`); on the second page,
  the second page's (`[56--]`, `-8-2+2+8`); in Sampler mode, the sampler
  pads (above). The tempo is left out
  when there isn't room. Turning a knob,
  encoder or fader shows its row's names and values instead, for 2
  seconds. odj-mixer writes the display, so it needs to be running; the
  players send it their halves.
- **Encoder rings:** the jog's fills as the track plays, the loop size's
  shows the size (a light per step, from 1/16 of a beat to 32 beats), and
  the Trim's lights out from the middle (0 dB), and the browse
  encoder's is the deck's level meter. The Trim encoder carries on from the trim as it is.
- **Display pages:** the page up and down buttons (by the display) switch
  what it shows: **Decks** (above), **Tracks** (each deck's artist on top,
  title below) and **Mixer** (each deck's Low, Mid, High and Filter on top;
  Volume, Trim and PFL below). The page names show for a moment when
  switching. A control moved shows its row on any page (moved, not
  touched: the Zero doesn't report a touch, see below).
- **EQ and Filter pots** are flat a step either side of the middle, since
  they have no centre click.

The Zero sometimes hands itself back to Novation's Automap software. odj
takes it back straight away. Each app taking it over clears all its lights; every
app sends its own again within a second.

The Zero keeps two copies of its display's two lines (and of the row
LEDs) and shows the one for the side touched last: one after a control on the left (top
buttons, encoders, button row B, pots), the other after one on the
right (faders, button rows C and D). odj writes both, so the display
stays the same whichever side is touched. Written to only one, it goes
blank as soon as a control on the other side is touched.

### Not available on the Zero

- **Touch:** touching an encoder, a pot or a fader sends nothing, so
  there's no jog touch for scratching or holding the track. Checked with
  the Zero online, by recording both its ports while touching and
  turning encoder 1 (December 2026): only the turns came through (CC 56).
  Novation's Automap software shows a touched control's name, so the
  Zero may report touches once some message turns that on, but it isn't
  documented and no known script sends one.
- **The side buttons** (the two rows of seven) other than page up and
  down, and the two unlabelled transport buttons: they send nothing in
  Automap mode. One of the side buttons hands the Zero back to Novation's
  Automap software.
- **Pad lights:** the pads have none; the display shows what they do.

### Not verified on the hardware yet

The layout, the display and handing the Zero over from Automap have been
tried. These haven't:

- the encoder rings, including the level meters' scale;
- the Trim encoder's speed, how fast the jog has to spin to search, and
  how fast the loop points move;
- the Record button and light, and the display pages;
- holding Sync for master, and play from cue held for the start;
- deleting a memory, the second page of pads and the sampler pad mode;
- the beatmatch guide on the display;
- the fine tempo fader, and the sampler and master faders;
- the beat lights and the master level lights.
