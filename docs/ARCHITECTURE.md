# ShackHub – Architecture

Status: draft for review (step 1 of the project plan).

ShackHub is a standalone bridge that maps physical MIDI controllers to
radios (SDR software and real transceivers) and to other station equipment
(MQTT, HTTP/REST). It runs as a headless service on a host computer
(macOS, Windows, Linux, Raspberry Pi) and is configured through a web
frontend.

## 1. Goals and non-goals

Goals

- Map *any* MIDI input to *any* radio/MQTT/REST action, and *any* state
  back to MIDI output (LEDs, LED rings and bars, motor faders, scribble strips,
  7-segment displays).
- Network CAT first (TCI, rigctld, Kenwood/Thetis-style TCP CAT), serial
  CAT (USB/RS232) as a second transport.
- Real-time feel: input-to-command latency well below what a human notices
  (target < 5 ms inside the bridge), and no command backlog when a jog
  wheel is spun quickly.
- Two-way state: the controller always shows what the radio actually does,
  even when a setting is changed in the SDR software.
- Generic enough that a new controller or radio needs only configuration,
  not code.

Non-goals (for now)

- A logbook of its own, and general audio routing. ShackHub hands QSOs to
  Wavelog or another logging program and keeps only those not sent yet. It controls and reflects state;
  the only signals it carries are a radio's spectrum, receive and transmit
  audio, for web panels.
- Running on a microcontroller. A small embedded box can be a later target
  for the core crate, which stays free of OS-specific I/O.

## 2. Big picture

```
 MIDI devices                  Engine (single task)                 Endpoints
 ┌──────────┐  events   ┌───────────────────────────────┐  cmds  ┌──────────────┐
 │ X-Touch  │──────────▶│ Input matcher                 │───────▶│ TCI (WS)     │
 │ One      │           │   → control interpreter       │        │ rigctld (TCP)│
 │          │◀──────────│   → action                    │        │ Kenwood/ZZ   │
 └──────────┘  MIDI out │                               │        │  TCP/serial  │
 ┌──────────┐           │ State store (key → value)     │◀───────│ MQTT         │
 │ X-Touch  │◀─────────▶│                               │ state  │ HTTP/REST    │
 │ Universal│ (USB or   │ Feedback renderer             │        │ Script (Rhai)│
 └──────────┘  Xctl UDP)│   state change → MIDI out     │        └──────────────┘
                        └───────────────┬───────────────┘
                                        │ REST + WebSocket
                                 ┌──────┴──────┐
                                 │ Web frontend│  config, MIDI-learn,
                                 └─────────────┘  live monitor
```

Everything is an **event** flowing through one engine task. The engine owns
the state store and the mapping tables, so no locking is needed and the
order of events is deterministic. I/O lives in separate tasks (one per MIDI
device, one per endpoint, one for the web server) that talk to the engine
through channels.

## 3. Core concepts

### 3.1 Surfaces (controllers)

A *surface* is a controller the bridge talks to.

- `midi`: a MIDI input/output port pair, matched by a name pattern so that
  hot-plugging and changing port numbers work (e.g. `"X-Touch One"`).
- `xctl`: Behringer X-Touch (Universal / Extender) over Ethernet in Xctl
  mode, which the bridge translates into the same MIDI message model, so
  mappings are identical for USB and Ethernet. *(Protocol details to be
  verified on the real device.)*
- `streamdeck`: Elgato Stream Deck over USB HID. Keys, dials and touch
  strip become notes and CCs on channel 1; LED feedback colours a key and
  `display: keyN` / `dialN` draws text into the key or touch-strip images
  (private sysex between engine and adapter, see `streamdeck.rs`).
- Later: RTP-MIDI, OSC, virtual controller in the browser.

### 3.2 Endpoints

An *endpoint* is anything that receives commands and/or provides state.

| Kind         | Transport              | State updates           | Notes |
|--------------|------------------------|-------------------------|-------|
| `tci`        | WebSocket              | pushed by the server    | ExpertSDR, Thetis and other TCI servers |
| `rigctld`    | TCP                    | polled (adaptive rate)  | Hamlib covers most real transceivers |
| `kenwood`    | TCP or serial          | polled, plus AI mode where available | Thetis `ZZ` CAT, Kenwood-style rigs |
| `serial_raw` | serial                 | polled                  | template-based, also for binary protocols (Icom CI-V) |
| `mqtt`       | MQTT 3.1.1/5           | subscriptions           | antenna switch, rotator, amp, power |
| `antenna_switch` | MQTT or HTTP(S)    | topic or polled path    | any antenna switch, by templates for topic, path and payload |
| `http`       | HTTP(S)                | optional polling, JSON pointer | REST devices and services |
| `dx_cluster` | TCP (telnet)           | pushed by the cluster   | spots for the spectrum, and new ones from a page |
| `internal`   | –                      | –                       | variables, layers, timers |

Each radio endpoint translates between the **canonical radio parameters**
(below) and its protocol. For everything the canonical model does not cover,
mappings can send **raw templated commands** (e.g. `"ZZFA{freq:011}"`) and
parse raw replies with a pattern, so "any CAT command" stays possible.

### 3.3 State store and canonical parameters

All state lives in one key/value store. Keys are dotted paths; values are
`number`, `bool`, `text` or `none`.

```
radio.<id>.rx<n>.vfo.<a|b>.freq      Hz (integer)
radio.<id>.rx<n>.mode                 text: LSB, USB, CW, AM, FM, DIGU, …
radio.<id>.rx<n>.filter.low|high      Hz
radio.<id>.rx<n>.volume               0.0 … 1.0
radio.<id>.rx<n>.mute                 bool
radio.<id>.rx<n>.agc / nr / nb / anf  …
radio.<id>.tx.ptt | tune | power | drive
radio.<id>.meter.s | swr | alc | power
mqtt.<endpoint>.<topic path>          whatever the topic carries
http.<endpoint>.<name>                polled values
var.<name>                            internal variables (layers, latches, target selection)
```

The `<id>`, receiver and VFO parts can be *indirect*: a mapping targets
`radio.$radio.$rx.vfo.a.freq`, where `$radio` and `$rx` stand for the
values of the selectors `var.radio` and `var.rx` that "target select"
buttons change. That is how one jog wheel can tune RX1, RX2 or another
radio (see 3.8).

Every change produces a `StateChanged` event that drives feedback.

### 3.4 Mappings

A mapping is: **input matcher → control interpreter → action(s)**, with an
optional **condition**.

**Input matcher**: surface, MIDI message type (note, CC, pitch bend,
program change, sysex prefix), channel, number. MIDI-learn fills this in.

**Control interpreters**

- `button`: `momentary` or `latching` (toggle). Press types: `press`,
  `release`, `short`, `long` (configurable time), `double`. A latching
  button's state comes *from the state store*, so it never goes out of sync
  with the radio.
- `absolute` (faders, knobs, pitch-bend faders): input range → output range,
  `curve` (`linear`, `log`/audio taper with configurable dB range,
  `exp`, or a custom point table), `invert`, `deadzone`, and `takeover`
  (`jump`, `pickup`, `scale`) for knobs without motors.
- `relative` (encoders, jog wheels), see 3.5.

**Actions**

- `set` a key to a value (with templates: `{value}`, arithmetic).
- `step` a numeric key by a (possibly accelerated) amount, with snapping.
- `toggle` a bool key, `cycle` through a list (modes, filters, antennas).
- `raw`: send a raw templated command to a radio endpoint.
- `mqtt_publish`, `http_request` (method, URL path and body templates; e.g. `path: "/set?value={var.light:bool}"`, where `:bool` writes `true`/`false`).
- `macro`: a list of actions, optionally with delays.
- `script`: call a Rhai function (sandboxed, time-limited).
- `layer`: set, toggle or hold (shift) a layer variable.

**Conditions** are simple expressions over state
(`var.layer == "shift"`, `radio.main.rx1.mode in [CW, CWR]`), which gives
layers, mode-dependent behaviour and press-and-turn combinations. Mappings
and feedback rules both take `when:`: two feedback rules with opposite
conditions can share one LED or display, e.g. the LCD shows the drive while
SHIFT is held and the filter width otherwise.

### 3.5 Jog wheels and encoders

Controllers encode relative movement in different ways; the decoder is a
per-mapping setting:

| `encoding`        | Meaning | Example |
|-------------------|---------|---------|
| `twos_complement` | 1…63 = +1…+63, 127…65 = −1…−63 | many DAW controllers |
| `sign_magnitude`  | 1…63 = +n, 65…127 = −(n−64) | Mackie Control, X-Touch jog (CC 60) |
| `binary_offset`   | 64 = 0, 65 = +1, 63 = −1 | Behringer "relative 2" |
| `inc_dec`         | one value (or note) = +1, another = −1 | simple jog shuttles |
| `absolute_delta`  | absolute 0…127; the bridge computes the difference, with wrap-around | knobs in absolute mode |

**Step sizes and acceleration**: every mode has a step range
`{ min, max, snap }`. The engine measures the tick rate (exponentially
smoothed ticks per second) and turns it into a speed level between 0
(at or below `slow`) and 1 (at or above `fast`). The step grows
geometrically from `min` to `max` with that level and is rounded to a
multiple of `min`; the result is snapped to the `snap` grid (default
`min`), e.g. the 12.5 kHz FM channel grid. Mode names match exactly or by
family (`CW` covers CWL/CWU). A pause or a change of direction starts again
at the minimum step.

```yaml
base:
  default: { min: 10,    max: 5000 }
  CW:      { min: 1,     max: 500 }
  FM:      { min: 12500, max: 100000 }
acceleration: { slow: 4, fast: 16, curve: 1.5 }
```

All fields of a `step` action:

| Field | Meaning |
|---|---|
| `key` | the value that changes, e.g. `radio.thetis.rx1.vfo.a.freq` |
| `base` | the step: a number (`base: 10`), or step ranges per mode as above. `min`, `max` and `snap` inside `base` are **numbers only** |
| `mode_key` | where the mode for the per-mode ranges is read, e.g. `radio.thetis.rx1.mode` |
| `min_from` | a state key whose value raises the smallest step, e.g. `radio.thetis_cat.tune_step` (Thetis's own tune step over ZZ CAT). It sits **next to** `base`, not inside it |
| `snap` | `true`: round the value to the step grid |
| `acceleration` | `{ slow, fast, curve }`; `{}` takes the defaults |
| `min`, `max` | limits of the **value** (e.g. `min: 0` for a frequency), not of the step |

A state key inside `base` (`base: { default: { min: radio.x.tune_step } }`)
is refused with "data did not match any variant of untagged enum StepBase";
use `min_from` instead:

```yaml
action: { step: { key: radio.thetis.rx1.vfo.a.freq, mode_key: radio.thetis.rx1.mode,
                  min_from: radio.thetis_cat.tune_step,
                  base: { default: { min: 500, max: 5000 }, CW: { min: 1, max: 500 } } } }
```

### 3.6 Feedback (state → MIDI)

A feedback rule binds a state key (or expression) to a MIDI output:

- `led`: on/off/blink from a bool or a comparison (`swr > 2.0` → blink).
  `on_value`, `off_value`, `blink_value` and `blink_channel` set the values
  sent, for colour pads (Launchpad, APC mini) and devices with other LED
  values (X-Touch Mini: 1 on, 2 blink).
- `bar`: a number mapped onto an LED ring/bar or a meter value
  (Mackie channel meter, X-Touch LED rings with their ring modes);
  `out_range` sets the raw values, e.g. `[1, 13]` for 13-LED rings.
- `fader`: motor fader position (with the inverse of the input curve,
  so a log fader moves to the right place).
- `text`: a template such as `"{freq:MHz.3} {mode}"`, rendered to a
  device-specific sysex (scribble strip, with colour where supported).
- `segments`: the 7-segment "timecode" display of the X-Touch, e.g. for
  the frequency.

The renderer keeps the last value it sent per output address and only
sends changes. Motor faders are not moved back while the user touches them
(touch sense notes), so a fader never fights the hand.

Device specifics (sysex headers, LED ring encodings, display layouts) live in
**surface profiles** (data files), not in code. Profiles for the X-Touch One
and the X-Touch Universal ship with the bridge, plus untested profiles for
more controllers (see [CONTROLLERS.md](CONTROLLERS.md)). `profile: mackie`
gives any Mackie Control surface the X-Touch Universal's Mackie behaviour.

**Web panels** (`kind: web`) are surfaces in the browser, shown in the
Panels tab. Their controls have names instead of MIDI
numbers, and mappings and feedback use them with `control:`:

```yaml
surfaces:
  shack:
    kind: web
    title: HF station
    grid: { columns: 12 }                 # default
    controls:                             # at: [column, row], size: [width, height]
      freq:  { type: frequency, at: [0, 0], size: [6, 2] }
      drive: { type: fader, at: [6, 0], size: [1, 3], label: Drive, range: [0, 100] }
      ptt:   { type: button, at: [10, 0], size: [2, 2], label: PTT, color: red }
mappings:
  - name: Panel tuning
    input: { surface: shack, control: freq }
    control: { kind: relative }           # no encoding needed
    action: { step: { key: "radio.$radio.rx1.vfo.a.freq", base: 10 } }
  - name: Panel PTT
    input: { surface: shack, control: ptt }
    control: { kind: button }
    action: { set: { key: "radio.$radio.tx.ptt", value: "{pressed}" } }
feedback:
  - { key: "radio.$radio.rx1.vfo.a.freq", output: { surface: shack, control: freq } }
  - { key: "radio.$radio.tx.ptt", output: { surface: shack, control: ptt } }
```

Types: `button`, `switch`, `knob`, `fader`, `frequency`, `selector`, `band_map`, `memories`, `rotator`, `antenna_switch`, `spectrum`, `log_qso`, `send_spot` (can be operated), `audio`, `microphone`,
`display`, `led`, `meter` (bar), `analog_meter` (needle) (show only). Feedback sends the value and its text;
`led: { on_when, blink_when }` and `fader: { curve, range }` work as on other
surfaces. `unit: W` is shown after the number; a meter with `unit: dBm` shows
S units, and `warn: 2` makes the scale red from there on (S9 by default for
dBm). A `frequency` with a `step` action also tunes digit by digit, past
`base` and `snap`; `min` and `max` still count. Changing a panel does not restart any connection.

A `selector` offers several values, as buttons or, where they do not fit, as a
list. Its mapping has `control: { kind: choice }`, and `{value}` in the action
is what was chosen (`set` needs no `value` then):

```yaml
      mode: { type: selector, at: [0, 3], size: [6, 1], choices: [LSB, USB, CWU], names: [LSB, USB, CW] }
  # ...
  - input: { surface: shack, control: mode }
    control: { kind: choice }
    action: { set: { key: "radio.$radio.rx1.mode" } }
```

A `log_qso` is a form and has no mapping; like a microphone's, the key of its
feedback says which radio it is for. The page talks to the `wavelog` endpoint: `GET
/api/qsos/{endpoint}/stations` and `/lookup`, `POST /api/qsos/{endpoint}` to log
(operators and admins). `GET /api/qsos` lists what waits, `POST` and `DELETE
/api/qsos/waiting/{id}` retry and delete. A QSO is written to
`<profile>.qsos.json` before it is sent and removed when Wavelog has taken it or
has it already, so neither a crash nor an outage loses one. Each account sends
one at a time and pauses 10 s, doubling to 5 min, while Wavelog does not
answer. A QSO that Wavelog refuses stays in the list with the reason.

`GET /api/callbook?call=` (operators and admins) asks QRZ.com's XML interface with
the login in `qrz:`. The session key is kept until QRZ.com ends it, answers stay
in memory, and a refused login is not tried again for 10 minutes. The password
is never sent to a page. `PUT /api/qrz` tests a login before it saves it.

`POST /api/qsos/{endpoint}` on a `logger` endpoint with `send_to` sends the QSO
as one UDP datagram (N1MM's `<command:3>Log<parameters:n>` around ADIF, or the
ADIF alone). There is no answer to wait for, so nothing is stored; only "no
program listens there" comes back as an error. The page sends to these first
and to Wavelog last, so a failure leaves the form filled in.

`select: { name: radio, to: "{value}" }` switches a selector of the profile.
`hotkey: space` (or `f1`, `a`, …) lets a key on the keyboard work a button or
switch, held like the button itself. A frequency, knob, fader or selector has
two: `key_up` and `key_down` (`arrowup`, `pagedown`, `+`, …). They repeat while
held; a selector goes to the next or previous choice and round at the end.
They do nothing on a control that keys the transmitter. Each key belongs to
one control of a panel.

Setting `radio.<name>.rx1.band` (e.g. `20m`), from a panel or any other
control, tunes to the frequency and mode last used on that band since
ShackHub started, or to a usual voice frequency. It is refused while that
radio transmits.

Memories belong to the profile and work with every radio:

```yaml
iaru_region: 1                            # 1 (default), 2 or 3
memories:
  FT8 20 m: { freq: 14074000, mode: DIGU, filter: 3000 }   # mode and filter are optional
```

`radio.<name>.rx1.memory` is the memory the receiver is on, or empty. Setting
it, from a panel, a MIDI button or a formula, recalls that memory: first the
frequency and mode, then, once the radio had time to change its mode, the
filter width. It is refused while that radio transmits. A `memories` control
lists them; its mapping has `control: { kind: choice }` and sets that key.
`PUT` and `DELETE /api/memories/{name}` store and remove one (operators and
admins, not while transmitting, since saving reloads the profile).

A `band_map` shows the band plan of the region (`web/bandplan.json`,
simplified from the IARU documents) around the value of its feedback key, a
frequency. Its mapping is a `choice` too: `{value}` is the frequency in Hz
that was clicked.

A `rotator` is a compass for a rotctld endpoint: its feedback key is
`radio.<name>.rot.heading`, its `choice` mapping sets
`radio.<name>.rot.target.heading`. `{value}` is a heading, 0..360, or `stop`.
The endpoint picks the azimuth within the rotator's limits.

A `spectrum` shows a TCI radio's spectrum and waterfall around the value of
its feedback key, `radio.<name>.rx<n>.vfo.a.freq`; its `choice` mapping tunes
like a band map. While a page shows one, the bridge opens a second TCI
connection to the radio, asks for the IQ stream (`iq_start`) at the sample
rate the radio is set to, and computes 12 rows per second
(`shackhub-core/src/spectrum.rs`). The page gets them as binary messages from
`/api/spectrum/{endpoint}/{receiver}` (any logged-in user), only the part and
the resolution it shows; a slow page skips rows. `mirror: true` swaps left and
right for a radio that sends I and Q the other way round.
Where the signal data belongs (`dds`) comes from the connection for the
controls too, as Thetis sends signal data ahead of messages. If there is no
`dds` after a change of frequency, the radio is asked for it.

Spots from `dx_cluster` endpoints are not state: the hub keeps the latest one
per cluster, call and band (at most 2000) and sends them to pages as `spots`
events, all of them in `hello`. The page draws those in view and drops them
after the cluster's `max_age_min`. `hide_spots: true` leaves them out of a
spectrum.

A `send_spot` is a form without a mapping, like `log_qso`. The page posts
`{call, hz, comment}` to `/api/spots/{cluster}` (operators and admins with an
account), once per cluster. The endpoint sends it only with `send_spots: true`
and while connected; nothing is queued. The answer says whether the cluster
showed the spot within 6 s, or what it said. Mappings can't reach this path.

An `audio` control plays the receive audio of the receiver in its feedback
key (`radio.<name>.rx<n>.…`) in the browser; it needs no mapping. A TCI radio
sends it over a connection of its own (`audio_start`), like the spectrum. For
`rigctld`, `kenwood` and `icom` endpoints, `audio` names the sound device on
the bridge's computer that belongs to the radio, usually its USB port:

```yaml
endpoints:
  ftx1: { kind: kenwood, dialect: yaesu, serial: { port: /dev/ttyUSB0, baud: 38400 }, audio: USB Audio CODEC }
```

The name may be a part of the device's name if only one fits, or the ID that
`/api/sound-devices` (admins) lists. The bridge opens the source only while a
page listens, and once for all pages. It mixes to mono at 24 kHz or a little
more, 16 bit, about 0.4 Mbit/s (`shackhub-core/src/audio.rs`); pages get it as
binary messages from `/api/audio/{endpoint}/{receiver}` (any logged-in user).
The browser keeps about 0.1 to 0.2 s in hand, more on a bad Wi-Fi, and is
silent while the radio transmits. Its volume is stored in the browser, 50 % is
the level as received. The sound goes on while another tab is open, and stops
when another panel is chosen.

A `microphone` control sends the browser's microphone to the radio in its
feedback key (`radio.<name>.…`); it needs no mapping. TCI radios take it on the
connection that keys them (`trx:0,true,tci;`): the radio asks for each block
of samples, and the bridge answers. For `rigctld`, `kenwood` and `icom`
endpoints, `audio_out` names the sound device it is played to, like `audio`.
The page sends `{"t":"mic","radio":"<name>"}` on its live connection (without
`radio`: off) and gets `{"t":"mic","radio","on","live","message"}`. While
`live` it sends binary messages of 20 ms: the sample rate as a little-endian
u32, then 16 bit samples; otherwise empty ones as a sign of life. The rules
(`shackhub/src/mic.rs`):

- It goes on air only with PTT from the same page or from a controller, never
  with PTT from another page, a CAT proxy, MQTT or the API, and never into a
  transmission that is already running.
- PTT goes through the same checks as always (TX right, interlock, antenna
  lock, timeout).
- If the page goes away, or sends no sound for 1.5 s on air, the microphone is
  off and PTT is released.
- What was said before PTT is not transmitted. The bridge keeps 80 ms in
  hand, up to 300 ms on a bad network.

The page shapes the sound before it sends it (`shaper` in `web/panels.js`): the
browser's noise reduction, level, low cut, three bands, compressor and limiter,
all WebAudio. The settings are in the browser's storage, as they belong to the
microphone and not to the panel. A test recording stays in the page, and ends
when PTT is pressed.

Both kinds of audio can be Opus (`shackhub/src/opus.rs`, mono, 20 ms,
24 kbit/s): `/api/audio/…?codec=opus`, and for the microphone whatever the page
sends. An Opus message has a zero where the others have the sample rate. Pages
use the browser's WebCodecs if there is one, which needs a secure context, and
uncompressed sound on the bridge's own computer; `codec: opus` or
`codec: full` on the control decides instead. The bridge encodes with
`ropus`, a Rust port of the reference codec that needs no C compiler.

An `antenna_switch` needs no mapping or feedback (`antenna_switch.rs`).
`choices` (with `names`) are the antennas, `rows` the radio ports:
`{ name, key, shows, radio }`. `key` takes the antenna, `shows` is where the
switch reports it (default: `key`), `radio` is the endpoint or `$selector`
that must not be transmitting. `off` is the value for no antenna,
`shared: true` lets several radios use one antenna. The page sends
`"choose": "<row>:<antenna>"`; the rules are checked in the bridge, for all
pages. That an antenna goes to one radio only holds for the panel: other
mappings that set the same keys are not checked. The lock against PTT holds
everywhere, see [Safety](#5-safety).

A profile with a radio but no web panel gets a built-in transceiver panel
(`shackhub-core/src/default_panel.rs`): frequency, band, mode, PTT, meters, volume
and drive. It exists in memory only. With several radios it uses the `radio`
selector, or a selector of its own (`var.panel_radio`) to
switch. The first `kind: web` surface in the profile replaces it.
`/api/profile` lists it apart from the file's content, as `builtin_panel`.

`layouts` arranges the same controls differently on small screens (a window up
to 600 px wide counts as a phone, other touch screens up to 1100 px as a
tablet). Controls that are not listed do not appear there; without a layout
the screen gets the normal grid:

```yaml
    layouts:
      phone:
        columns: 6
        controls:
          ptt: { at: [0, 0], size: [6, 4] }
```

`/panel/<name>` serves the same page with a `<base>`, and `panels.js` then
shows that panel alone.

The panel editor (`web/panel-editor.js`) works on one panel at a time: its
surface plus the mappings and feedback rules that belong to it alone. A rule
shared with another surface stays as it is. Editing the built-in panel
starts from `GET /api/panel-template` and saves it as a panel of your own.
`GET`, `PUT` and `DELETE /api/panels/{name}` read, save and remove a panel
(admins only). `PUT` also takes the state the edit started from (`was`), and
refuses to save if the panel changed in the file meanwhile. While editing,
`POST /api/panel-preview/{name}` returns what the unsaved panel would show now.

### 3.7 MQTT bridge (state ↔ MQTT)

An `mqtt` endpoint with a `bridge` section mirrors the state store to MQTT
and takes commands from it, so Home Assistant, Node-RED, dashboards, a PA
or an antenna switch can follow the radio and drive it.

```yaml
endpoints:
  sdr: { kind: tci, url: "ws://127.0.0.1:50001" }
  broker:
    kind: mqtt
    url: "mqtt://192.168.1.10:1883"
    bridge:
      topic: shackhub                 # base topic (default)
      publish: ["radio.*"]            # keys to publish (default), `*` = anything
      commands:                       # keys MQTT may set; nothing by default
        - "radio.sdr.rx1.vfo.a.freq"
        - "radio.sdr.rx1.mode"
        - "radio.sdr.tx.ptt"
      retain: true                    # default
      interval_ms: 200                # at most one message per key and interval
```

- **State out**: a key `radio.sdr.rx1.vfo.a.freq` goes to
  `shackhub/radio/sdr/rx1/vfo/a/freq` whenever it changes, whichever side
  changed it (radio, control, REST, MQTT). Payloads are plain: numbers,
  text, `ON`/`OFF` for switches. Fast values such as meters are throttled
  to `interval_ms`, and the latest value is always sent at the end. When
  the broker connection comes up, every published key is sent once.
- **Commands in**: a message on `shackhub/set/radio/sdr/rx1/vfo/a/freq`
  sets that key exactly as a control would, so it is routed to the radio,
  drives the controller's feedback, and is confirmed on the state topic.
  Keys not listed in `commands` are refused and logged. `ON`/`OFF`,
  `true`/`false` and numbers are understood; JSON is not taken here.
- **Availability**: `shackhub/status` is `online` (retained), and the
  broker sets it to `offline` (last will) when the bridge disappears.
- Keys that come from the same endpoint's own subscriptions
  (`mqtt.<endpoint>.…`) are never published back to it.

### 3.8 Selectors: one set of controls for several radios

A *selector* is a named list of choices, one of which is active:

```yaml
endpoints:
  thetis: { kind: tci, url: "ws://127.0.0.1:50001" }
  ftx1:   { kind: kenwood, dialect: yaesu, address: "192.168.1.50:4001" }

selectors:
  radio: [thetis, ftx1]     # the first one is active at start

mappings:
  - name: Switch radio
    input: { surface: xtouch1, cc: 7 }
    control: { kind: button }
    action: { select: { name: radio, to: next } }   # next, prev, or a choice
  - name: Tune
    input: { surface: xtouch1, cc: 88 }
    control: { kind: relative, encoding: { inc_dec: { up: 65, down: 1 } } }
    action: { step: { key: "radio.$radio.rx1.vfo.a.freq", base: 10 } }

feedback:
  - key: "radio.$radio.rx1.vfo.a.freq"
    output: { surface: xtouch1, display: segments }
  - key: var.radio
    output: { surface: xtouch1, led: { cc: 7, on_when: "var.radio == ftx1" } }
  - text: "{var.radio}|{radio.$radio.rx1.mode}"
    output: { surface: xtouch1, display: lcd }
```

- The active choice is the state key `var.<name>`; it can also be set from
  the REST API, MQTT (if the bridge allows it) or the web UI.
- `$<name>` is filled in wherever a key is read or written: action keys
  (`set`, `step` with `mode_key` and `min_from`, `toggle`, `cycle`), the
  endpoint and command of `raw`, MQTT/HTTP payloads, feedback keys, text
  templates and `when`/`on_when`/`blink_when` conditions.
- On a switch every feedback rule that uses `$<name>` is rendered again, so
  displays, LEDs, LED rings and motor faders show the new radio at once.
  Knobs without motors that use `takeover: pickup` have to reach the new
  radio's value before they act.
- All radios stay connected and keep their state up to date; only the
  controls move. Keys with a fixed radio name are not affected.
- The profile check reports a `$name` without a selector, and a `select`
  action with an unknown selector or choice.
- `selectors: { rx: [rx1, rx2] }` works the same way for receivers or VFOs.

### 3.9 Sync between radios

`sync` copies values from one radio to another: an SDR panadapter that
follows the transceiver, or a second radio that tracks the first.

```yaml
sync:
  # one way: the FTX-1 follows Thetis
  - { from: radio.thetis.rx1.vfo.a.freq, to: radio.ftx1.rx1.vfo.a.freq }
  # both ways, the last change wins; only while var.sync is on
  - keys: [radio.thetis.rx1.mode, radio.ftx1.rx1.mode]
    when: var.sync
    map: { SAM: AM, DSB: AM }     # modes one radio lacks

mappings:
  - name: Sync on/off (latching)
    input: { surface: xtouch1, cc: 7 }
    control: { kind: button }
    action: { toggle: var.sync }
  # or: sync only while the button is held
  # action: { set: { key: var.sync, value: "{pressed}" } }

feedback:
  - { key: var.sync, output: { surface: xtouch1, led: { cc: 7 } } }
```

- A change from the radio, a control, the REST API or MQTT is copied.
- A value the other radio already has is not sent again, so the radios do
  not echo each other. A late answer from the radio being tuned does not
  pull the first one back: numbers set by the bridge are held for a moment,
  as for controls. `map` names count as equal, so SAM on one radio and AM
  on the other stay as they are.
- With `when`, the rule only works while the condition holds; when it
  becomes true, the first key (`from`, or the first of `keys`) is copied
  at once.
- `to` can be a list. PTT and TUNE cannot be synced.

## 4. Real-time behaviour

- MIDI input threads (`midir` callbacks) timestamp each message and push it
  into a bounded channel; the engine processes it immediately.
- **Coalescing**: every endpoint keeps a "latest wanted value" slot per
  parameter. If a command for `freq` is still in flight, newer values replace
  the pending one instead of queueing. A fast jog spin therefore produces
  as many CAT commands as the link can carry, always with the newest
  frequency, and never a backlog.
- **Echo suppression**: after the bridge sets a value it ignores stale
  read-backs for a short window, so faders and frequency do not jump back.
- **Adaptive polling** for endpoints without push: fast while the user
  interacts or while transmitting (meters), slow when idle.
- The web frontend and logging never sit on the engine's hot path; they
  receive copies of events through a broadcast channel that may drop
  messages when a client is slow.

## 5. Safety

- PTT/tune actions can be restricted to `momentary` (only while held).
- TX timeout and drive ceiling, set once for all sources (controls, REST
  API, MQTT commands):

  ```yaml
  safety:
    ptt_timeout_s: 180   # release PTT/TUNE the bridge keyed after 3 minutes
    max_drive: 50        # tx.drive and tx.tune_drive are clamped to 50 (0..100)
    interlock: true      # only one radio keyed at a time
  ```

  The timeout only releases transmissions the bridge itself started, not
  one started with the radio's own PTT. *(Implemented.)*
- Antenna switches (`shackhub-core/src/antenna_lock.rs`): the profile says which
  port of a switch belongs to which radio:

  ```yaml
  antenna_ports:
    4x4 port 1: { radio: sdr, key: var.antenna_1, shows: mqtt.shack.shack.antenna.1.state }
    8x2 port A: { radio: ftx1, key: radio.genius.port.a.ant }   # Antenna Genius
  safety:
    antenna_settle_ms: 500   # no PTT for this long after switching (default)
  ```

  The `ports` of an `antenna_switch` endpoint and rows with a `radio` on a
  panel's `antenna_switch` count as well. The rules
  hold for every source, because the engine checks every key it sets:
  - A port is not switched while its radio transmits (PTT or TUNE, also when
    keyed at the radio itself) and 100 ms after. Somebody who asks for it is
    refused; an automation or sync rule waits until the radio is quiet.
  - The radio is not keyed for `antenna_settle_ms` after its port was
    switched, by ShackHub or at the box. With `shows` (built in for an Antenna
    Genius) not before the switch reports the new antenna either. If it does
    not within 5 s, the lock ends and the position it reports counts.
  - When a switch reports another antenna while a radio transmits that
    ShackHub keyed, PTT is released.
  - `radio.<name>.tx.locked` is on while the radio may not be keyed. The CAT
    proxy then answers PTT with an error.

  ShackHub cannot hold back a radio's own PTT, `raw` commands, or messages that an
  automation or button sends to a switch without setting the port's key. The
  switch's own lockout stays necessary. *(Implemented.)*
- On loss of a MIDI device while PTT is held, the bridge releases PTT.
- Releasing a momentary button ends exactly what it keyed, also when SHIFT was
  let go first or a selector points to another radio by then.
- A web site open in the same browser cannot press buttons, change anything or
  open the live connection: requests whose `Sec-Fetch-Site` or `Origin` header
  names another site are refused, with or without accounts. Scripts and home
  automation send neither header and work as before.
- Web panels (`shackhub-core/src/panel.rs`): always behind a login; without
  accounts in the profile their controls do nothing. Viewers only watch,
  operators operate, and keying the radio or running a `raw` command needs the
  account's TX right as well. Rights are looked up for every message. What a
  page keyed is released when its connection ends, when it sends nothing for
  2 seconds, or when its account logs out or loses the right. A button held on one page cannot be
  pressed on another, and a refused PTT never ends another transmission.

## 6. Configuration

- One YAML file per *profile* (e.g. "Thetis + X-Touch One"), plus surface
  profiles for the controllers. The web UI edits the same model through the
  REST API and writes it back; changes are applied without restart
  (hot reload).
- Profiles can be exported/imported to share them with other hams.
- `version:` names the profile format (now 1; a profile without it is 1).
  A newer ShackHub updates older profiles on load, step by step; an older
  one refuses a profile made by a newer release instead of misreading it.

Sketch (a complete, validated example is in `examples/thetis-xtouch-one.yaml`):

```yaml
surfaces:
  xtouch1: { kind: midi, port: "X-Touch One", profile: xtouch-one }

endpoints:
  thetis: { kind: tci, url: "ws://127.0.0.1:50001" }
  antenna: { kind: mqtt, url: "mqtt://192.168.1.10", prefix: "shack/antenna" }

mappings:
  - name: Tune VFO A
    input: { surface: xtouch1, cc: 60, channel: 1 }
    control: { kind: relative, encoding: sign_magnitude }
    action:
      step:
        key: "radio.thetis.rx1.vfo.a.freq"
        mode_key: "radio.thetis.rx1.mode"
        base: { default: { min: 10, max: 5000 }, CW: { min: 1, max: 500 } }
        snap: true
        acceleration: { slow: 4, fast: 16 }

  - name: Volume
    input: { surface: xtouch1, pitch_bend: true, channel: 1 }
    control: { kind: absolute, curve: { log: { range_db: 60 } } }
    action: { set: { key: "radio.thetis.rx1.volume" } }

  - name: NR
    input: { surface: xtouch1, note: 16 }
    control: { kind: button, mode: latching }
    action: { toggle: "radio.thetis.rx1.nr" }

feedback:
  - { key: "radio.thetis.rx1.nr", output: { surface: xtouch1, led: { note: 16 } } }
  - { key: "radio.thetis.meter.power", output: { surface: xtouch1, bar: { cc: 48, max: 100 } } }
  - { text: "{radio.thetis.rx1.vfo.a.freq:MHz.3} {radio.thetis.rx1.mode}",
      output: { surface: xtouch1, display: scribble } }
```

Radio commands that a codec does not translate itself come from command
templates (`shackhub-core/src/commands.rs`): a built-in table of extra TCI
commands (Thetis, AetherSDR, Zeus) and the `commands:` of an endpoint in the
profile, which take precedence. Unknown incoming commands are kept as
`tci.*`/`cat.*` keys. See [COMMANDS.md](COMMANDS.md).

## 7. Web frontend and API

- `axum` HTTP server on `127.0.0.1:8737` by default; the frontend is plain
  HTML/CSS/JavaScript without a build step, embedded in the binary
  (`crates/shackhub/web/`).
- REST API (see `crates/shackhub/src/api.rs`): state (read/write), status of
  surfaces and endpoints, the profile as JSON and as YAML text (read, check,
  save and apply), add/remove mappings and feedback rules, trigger a mapping
  by name, list MIDI ports. The same API is available to home automation and
  scripts.
- WebSocket `/api/ws`: a `hello` snapshot (state, status, profile, recent
  messages), then live events: MIDI in/out, state changes, protocol traffic,
  messages, status and profile changes. MIDI-learn runs in the browser on
  these events. Web panels use it both ways: the page sends
  `{"t":"panel","panel":"shack","control":"ptt","press":true}` (or `value` 0..1, `choose`,
  `turn` in steps, or `add` to change by an exact amount) and `{"t":"alive"}` every second while it holds something;
  it gets `{"t":"panel", …, "show":{…}}` and, if refused, `{"t":"refused", …}`.
- Profile edits from the UI are text edits that keep comments and layout
  (`shackhub-core/src/profile_edit.rs`, `panel_edit.rs`); the old file is kept as `.bak`.
- Reload: on save, and when the file changes on disk. The engine is rebuilt
  with the current state; surfaces and endpoints restart only when their
  settings changed.
- Binds to localhost by default. `server: { listen: ... }` in the profile or
  `--listen` (which wins) change it; Settings → Web UI access saves the profile
  setting and moves the running server (`GET`/`PUT /api/server`). A busy port
  is refused before saving; if the new address cannot be bound, the server
  goes back to the old one.

## 8. Code layout (Rust workspace)

```
crates/
  shackhub-core/     pure logic, no I/O: config model, state store,
                     control interpreters (jog decoding, acceleration,
                     curves, takeover), mapping engine, feedback renderer
  shackhub/          the service: tokio runtime, MIDI I/O (midir),
                     endpoint adapters, web server, CLI
  (later) shackhub-web/  frontend sources
profiles/            surface profiles (X-Touch One, X-Touch Universal)
examples/            example configurations
docs/                this document and protocol notes
```

The core crate has no OS dependencies so it is fully unit-testable and could
later run on other platforms.

Main dependencies: `tokio`, `midir`, `serialport`/`tokio-serial`,
`tokio-tungstenite` (TCI), `rumqttc` (MQTT), `reqwest` (HTTP out),
`axum` (web/REST), `rhai` (scripting), `serde` + YAML.

## 9. Delivery steps

1. Architecture (this document) and workspace skeleton with the core
   control logic and tests. *Done.*
2. First working slice: X-Touch One + one network SDR over TCI. *Done.*
3. Breadth: rigctld, Kenwood/ZZ/Yaesu CAT and Icom CI-V (TCP and serial),
   rotctld, Antenna Genius, loggers, Wavelog, MQTT, REST in/out, X-Touch
   Universal incl. Ethernet, meters and alarms, macros, formulas. *Done.*
   CAT proxy (`rigctld_server`, Hamlib NET rigctl) with TX interlock.
   *Done.* Postponed until after 1.0: Rhai scripts. Radio drivers are not our focus: a radio without a codec here
   is reached through Hamlib's rigctld.
4. Web UI with MIDI-learn, bundled profile templates, accounts, release
   builds for macOS, Windows, Linux and Raspberry Pi, tray icon and installers.
   *Done.* Still open: signed macOS and Windows installers.
5. Web panels: panel engine and access rights, editor, phone and tablet
   layouts, band map, memories, rotator, antenna switch with its lock against
   PTT, spectrum and waterfall over TCI. *Done.* Receive audio over
   TCI and from USB sound devices, transmit audio from the browser's
   microphone. *Done.* Logging QSOs in Wavelog and other logging programs,
   DX cluster spots. *Done.*

## 10. Questions answered, and open ones

- TCI or CAT: Thetis offers both (TCI and ZZ CAT over TCP); AetherSDR and
  Zeus speak TCI. Their extensions are listed in `docs/COMMANDS.md`.
- The X-Touch One display, the Universal's scribble strips and 7-segment
  display, and the Xctl Ethernet protocol were verified on the hardware.
- The CAT proxy serves Hamlib rigctld (NET rigctl, used by WSJT-X, Log4OM
  and fldigi): it needs no radio drivers, applies the TX safety rules and an
  interlock, and shares TCI radios and radios with a single serial port.
  Kenwood TCP for OmniRig could follow if asked; a virtual serial port needs a third-party driver on Windows
  and stays out.
