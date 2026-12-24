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
