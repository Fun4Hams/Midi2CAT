# ShackHub

**More than just Midi2CAT: one hub for the controllers, radios and
station of a shack, a club station or a contest station.**

ShackHub (formerly Midi2CAT) is a standalone bridge between physical MIDI
controllers, radios and the devices around them. It maps any MIDI input to any radio command (TCI, Hamlib rigctld,
Kenwood/Thetis/Yaesu CAT and Icom CI-V over TCP or serial, Hamlib rotctld
for antenna rotators, 4O3A Antenna Genius), MQTT message or REST call,
reports radios to Wavelog and logs QSOs there, and
sends radio state back to the controller: LEDs, LED rings and bars,
motor faders, scribble strips and 7-segment displays.

It runs as a service on macOS, Windows, Linux and Raspberry Pi and comes
with a web UI: live monitor, MIDI-learn, state view and profile editor.

![Overview: two radios, an X-Touch and the connection state](docs/images/overview.png)

> **Renamed:** Midi2CAT is now ShackHub. On first start ShackHub copies an
> existing Midi2CAT profile to its own settings folder, and
> `shackhub service install` replaces the old autostart entry. The MQTT
> bridge's default topic is now `shackhub` (set `topic: midi2cat` to keep
> the old one).

> **Status:** 1.2, with receive and transmit audio, QSO logging and DX
> cluster spots in [web panels](#web-panels). ShackHub is tested with
> Thetis, an FTX-1 and the Behringer X-Touch One and Universal; rotators,
> antenna switches and transmit audio through a USB sound device so far with
> simulated devices only. The profile format is
> stable (`version: 1`); later releases update older profiles by themselves.
> New here? Start with [docs/GETTING-STARTED.md](docs/GETTING-STARTED.md).

## What it does

- **Controls:** jog wheels with per-mode step ranges and speed-dependent
  steps for all common encodings; faders and knobs with linear, log, exp or
  table curves and soft takeover; buttons as momentary or latching with
  short, long and double press; layers and shift buttons.
- **Feedback:** LEDs, LED rings and bars, motor faders, scribble strips,
  7-segment displays and LCDs always show the radio's real state; meters
  (S, power, SWR, ALC) and alarms as blinking LEDs.
- **Radios and station:** TCI (Thetis, ExpertSDR, AetherSDR, Zeus, …),
  Thetis ZZ, Kenwood, Yaesu CAT and Icom CI-V (TCP or serial), Hamlib
  rigctld and rotctld, 4O3A Antenna Genius and other antenna
  switches over MQTT or HTTP, N1MM Logger+ / DXLog.net, DX clusters,
  Wavelog, MQTT and HTTP (e.g. smart-home switches).
- **Several radios:** a selector button moves one set of controls to the
  next radio; `sync` keeps radios on the same frequency and mode.
- **Automation:** macros, formulas, band-dependent automations.
- **CAT hub:** WSJT-X, Log4OM, fldigi and other Hamlib programs connect to
  ShackHub (rigctld protocol) and share the radios with the controllers.
- **Safety:** momentary-only PTT and tune, TX timeout, drive ceiling, TX
  interlock across radios, lock between PTT and antenna switches; no
  automation can transmit.
- **Web panels:** your own control panel in the browser, on a PC, tablet or
  phone, with meters, spectrum and waterfall, receive and transmit audio,
  band map, memories, rotator, antenna switch, QSO logging and DX cluster
  spots.
- **Web UI:** devices with connection state, MIDI-learn, live monitor,
  state view, profile editor, command reference, accounts with roles.
- **Runs** on macOS, Windows, Linux and Raspberry Pi, with autostart.

Tested on hardware: Behringer X-Touch One and X-Touch Universal (USB and
Ethernet). Profiles for more controllers (X-Touch Mini, Hercules
DJControl, Arturia BeatStep, Akai MIDImix and APC mini, Novation Launch
Control XL and Launchpad Mini, Mackie Control surfaces, PreSonus
FaderPort, Elgato Stream Deck) are in [docs/CONTROLLERS.md](docs/CONTROLLERS.md);
those are not tested on hardware yet. Reports welcome.

## What's next

- Hardware tests of the controller profiles not yet tested, and signed
  installers for macOS and Windows.
- Later: Rhai scripts (`script:` in a profile only logs a note today).

Radio drivers are not ShackHub's focus: for a
radio ShackHub has no codec for, run Hamlib's rigctld and add it as a
`rigctld` endpoint: Hamlib keeps the radio drivers up to date.

## Download

Each [release](https://github.com/Fun4Hams/ShackHub/releases) has
installers and plain archives:

- **Windows:** `ShackHub-<version>-setup.exe`. Installs for your user, no
  admin rights needed, with a Start menu entry and, if you tick it, a start
  at login. ShackHub then lives in the tray. Uninstall in Windows Settings.
- **macOS (Apple silicon, M1 and later):** `ShackHub-<version>.dmg`. Drag
  ShackHub to Applications. It runs in the menu bar, not in the Dock. The
  app is not signed by Apple: the first start needs a right-click → Open. On
  an Intel Mac, build ShackHub from source.
- **Debian, Ubuntu, Raspberry Pi OS (64-bit):** `shackhub_<version>_amd64.deb`
  or `_arm64.deb`, installed with `sudo apt install ./shackhub_….deb`.
  Start it from the applications menu or with `shackhub`.
- **Archives** (`.zip`, `.tar.gz`): unpack and run `shackhub`. On macOS
  a downloaded program needs a right-click → Open the first time, or
  `xattr -d com.apple.quarantine shackhub`.

Start at login can also be set up later with `shackhub service install`
(see [Start automatically](#start-automatically)).

## Building

Install Rust (https://rustup.rs). On Linux you also need the ALSA and udev
headers (`libasound2-dev libudev-dev` on Debian/Ubuntu/Raspberry Pi OS).

```sh
cargo build --release
# without Elgato Stream Deck support (no libudev needed):
cargo build --release --no-default-features
```

## Trying it

The quickest start needs no file at all:

```sh
shackhub            # or: cargo run
```

Plain `shackhub` is the same as `shackhub run`, so a double-click on the
program starts it too.
Started that way (or from the Start menu, the macOS app or a menu entry)
it opens the web UI in your browser; starting it again while it runs just
opens the web UI of the running one (`--open` does the same from a
command line). While it runs, a tray icon (a menu bar icon on macOS) offers
*Open ShackHub* (the web UI) and *Quit ShackHub*, which stops it cleanly
like Ctrl+C; on Windows and Linux a click on the icon opens the web UI
right away. On Linux the icon needs a desktop with tray support; without one
(e.g. a Raspberry Pi without a screen) ShackHub runs as before. `--no-tray`
leaves it out.

On first start this creates an empty profile in your settings folder and
opens the web UI, where you add your controller and radio (Devices tab) and
assign controls with MIDI-learn (Mappings tab). The profile lives in
`~/Library/Application Support/ShackHub/profile.yaml` on macOS,
`%APPDATA%\ShackHub\profile.yaml` on Windows and
`~/.config/shackhub/profile.yaml` on Linux. Give a file name to use another
profile, for example one of the examples:

```sh
# list MIDI ports
cargo run -- ports

# show everything a controller sends (move every control once)
cargo run -- monitor --port "X-Touch"

# try the X-Touch One without a radio (put it into "CChgRel" mode first)
cargo run -- demo-xtouch-one

# run the bridge (see the comments in the example first),
# then open http://127.0.0.1:8737/
cargo run -- run examples/thetis-xtouch-one.yaml --verbose

# more examples in examples/, one per controller (see docs/CONTROLLERS.md)

# several controllers: give each surface its own name and use
# `surface: [usb_unit, eth_unit]` in mappings and feedback to drive both

# validate a profile
cargo run -- check examples/thetis-xtouch-one.yaml
```

## Radio commands

[docs/COMMANDS.md](docs/COMMANDS.md) lists the state keys for TCI (with the
extensions of Thetis, AetherSDR and Zeus), Kenwood/ZZ/Yaesu CAT, Icom CI-V, rigctld and rotctld (rotators), and
how to add your own commands to a profile when a radio does something
differently.

## Syncing radios

Two or more radios can follow each other, for example an SDR panadapter
that tracks the transceiver, or a second radio that stays on the same
frequency. A `sync` section in the profile copies values from one radio to
another:

```yaml
sync:
  # both ways: a change on either radio is copied to the other
  - keys: [radio.thetis.rx1.vfo.a.freq, radio.ftx1.rx1.vfo.a.freq]
    when: var.sync                    # only while SYNC is on (optional)
  - keys: [radio.thetis.rx1.mode, radio.ftx1.rx1.mode]
    when: var.sync
    map: { SAM: AM }                  # a mode the other radio lacks
  # one way: the FTX-1 follows Thetis, not the other way round
  # - { from: radio.thetis.rx1.vfo.a.freq, to: radio.ftx1.rx1.vfo.a.freq }

mappings:
  - name: SYNC on/off                 # latching: press on, press off
    input: { surface: xtouch1, cc: 7 }
    control: { kind: button }
    action: { toggle: var.sync }
  # momentary instead, sync only while held:
  #   control: { kind: button, mode: momentary }
  #   action: { set: { key: var.sync, value: "{pressed}" } }

feedback:
  - { key: var.sync, output: { surface: xtouch1, led: { cc: 7 } } }
```

- Any value can be synced (frequency, mode, filter, NR, …) and `to:` can
  list several radios. Changes are copied wherever they come from: the
  radio's own knob, a controller, the web UI, the REST API or MQTT.
- The radios do not echo each other: a value the other radio already has is
  not sent again, and late answers while tuning do not pull a radio back.
- With `when:`, a rule works only while its condition holds. Switching it on
  copies the first radio's value to the others at once.
- PTT and TUNE can never be synced.

[examples/sync-thetis-ftx1-xtouch-one.yaml](examples/sync-thetis-ftx1-xtouch-one.yaml)
is a complete profile: an X-Touch One controls Thetis, and button 7 keeps
a Yaesu FTX-1 in step with it. Details:
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#39-sync-between-radios).


## Formulas

A text that starts with `=` is a formula: it calculates a value from other
values. Formulas work in `set` values, sync rules, conditions (`when:`,
`on_when:`, `blink_when:`) and display texts:

```yaml
sync:
  # 2 m transverter with a 28 MHz IF: the IF radio follows the 2 m radio.
  - { from: radio.ic9700.rx1.vfo.a.freq, to: radio.ftx1.rx1.vfo.a.freq, formula: "= value - 116000000" }

mappings:
  - name: Jump to the IF
    input: { surface: x1, cc: 7 }
    control: { kind: button }
    action: { set: { key: radio.ftx1.rx1.vfo.a.freq, value: "= {radio.ftx1.rx1.vfo.a.freq} + 455000" } }
  - name: Drive, at most 50 %
    input: { surface: x1, cc: 70 }
    control: { kind: absolute }
    action: { set: { key: radio.ftx1.tx.drive, value: "= round(value * 50)" } }

feedback:
  - text: "{= {radio.ftx1.rx1.vfo.a.freq} / 1000 :1} kHz|SWR {= round({radio.ftx1.tx.swr}, 1)}"
    output: { surface: x1, display: lcd }
  - key: radio.ftx1.tx.ptt
    output: { surface: x1, led: { cc: 0, blink_when: "= {radio.ftx1.tx.swr} > 2 and {radio.ftx1.tx.ptt}" } }
```

- `{key}` is the current value of a state key (`$radio` works inside);
  `value` is the incoming value: the control's value in a `set`, the copied
  value in a sync rule.
- Numbers (`1e6` too), text in quotes, `true`/`false`; `+ - * / %`, `^`
  (power), `== != < > <= >=` (text is compared without case), `and`/`&&`,
  `or`/`||`, `not`/`!`, parentheses. `+` joins text when one side is text.
- Functions: `min`, `max`, `abs`, `round(x)` or `round(x, decimals)`, `floor`,
  `ceil`, `trunc`, `sqrt`, `log10`, `ln`, `exp`, `clamp(x, lo, hi)`,
  `if(condition, a, b)`, `db(x)`, `number(x)`, `text(x)`, `has({key})`.
- In a display text write `{= formula}` or `{= formula :format}` with the
  formats `freq`, `int`, `0`…`3` and `db`.
- A formula that reads a key without a value has no result: a condition is
  false, a display shows `--`, a `set` does nothing. Mistakes in a formula
  are reported when the profile is checked. A sync rule with a formula works
  one way; add a second rule (e.g. `= value + 116000000`) for the way back.

## Band switching and automations

Every radio reports its band as `radio.<name>.rx1.band` (`160m` … `10m`,
`6m`, `4m`, `2m`, `70cm`, `23cm`), worked out from VFO A, also while you tune
with the jog wheel; outside the amateur bands it is empty. A sync rule sends
it to a 4O3A **Antenna Genius**, which then picks the antennas set up for
that band. An `automations` section runs actions when a value changes, e.g.
relays of a band-pass filter box over MQTT or HTTP:

```yaml
endpoints:
  ag: { kind: antenna_genius, address: "192.168.1.39:9007" }

sync:
  - { from: radio.ftx1.rx1.band, to: radio.ag.port.a.band }

automations:
  - name: Filter 40/30 m
    on: radio.ftx1.rx1.band          # the key to watch
    is: [40m, 30m]                   # only for these values (optional)
    when: "!var.manual"              # only while this holds (optional)
    do:
      - mqtt_publish: { endpoint: shack, topic: cmnd/bpf/Power2, payload: "ON" }
```

`do` takes the same actions as a button (set, toggle, cycle, raw, MQTT,
HTTP, macro), except `step`. An automation can never transmit: keys such as
`tx.ptt` and `tx.tune` are refused when the profile is checked.
`examples/band-antenna-switching.yaml` is a complete profile.

## Contest loggers (N1MM Logger+, DXLog.net)

A `logger` endpoint listens for the UDP broadcasts of N1MM Logger+ (and
DXLog.net, which sends the same format). It gives the radio state as the logger sees it (`radio1.freq`,
`radio1.mode`, `radio1.running` for run or S&P, …), the call being entered
(`entry.call`, `entry.grid`), the last logged QSO (`last.call`, `last.band`,
…), the number of QSOs logged since the start (`qsos`) and, with your
locator, the bearing to the station (`entry.bearing`, `last.bearing`). The
headings that N1MM Rotor asks for arrive as `rotor.az`, so a sync rule turns
a rotctld rotator:

```yaml
endpoints:
  n1mm: { kind: logger, my_locator: JN58td }   # listens on UDP 12060 and 12040
  rotor: { kind: rotctld, address: "127.0.0.1:4533" }

sync:
  - { from: radio.n1mm.rotor.az, to: radio.rotor.rot.target.heading, when: var.follow }
```

In N1MM+, open Config → Configure Ports, Mode Control, Winkey, etc. →
Broadcast Data, tick Radio, Contacts and Lookup, and enter the address of the
computer running ShackHub with port 12060. For the rotor, point N1MM Rotor at
port 12040. Several programs on one computer can listen to the same port.
`examples/logger-n1mm-rotator.yaml` adds an X-Touch One with a follow button
and the call, QSO count and heading on its display.

### Send QSOs to a logging program

With `send_to`, the panel control **Log QSO** (see [Log a QSO](#log-a-qso))
also sends QSOs to a logging program, beside Wavelog or without it. Each
program has a checkbox in the form.

```yaml
endpoints:
  n1mm:   { kind: logger, send_to: "192.168.1.20:2333" }
  log4om: { kind: logger, listen: off, send_to: "192.168.1.21:2333", send_as: adif }
```

| Program | `send_as` | In the program |
|---|---|---|
| N1MM Logger+ | `n1mm` (default) | Configure Ports… → WSJT/JTDX Setup: enable the UDP settings, port 2333 |
| Log4OM | `adif` | an inbound UDP connection of type ADIF, port 2333 |
| HRD Logbook | `adif` | QSO Forwarding: receive WSJT-X QSOs, port 2333 |
| DXLog.net | `adif` | Options → Broadcast → Receive broadcasts, with the same port; only for contests with the locator as the only exchange, and DXpedition logs |

`listen: off` is for a program ShackHub only sends to. These programs do not
confirm a QSO: ShackHub notices when no program listens on the port of a
computer that is on, and then keeps the form filled in, but not when a program
ignores the QSO or the computer is off. So check that the first one arrives.
Letters such as ü become ue. This was built after the programs' descriptions
and is not yet tested with the programs themselves.

## DX cluster spots

A `dx_cluster` endpoint logs in to a telnet DX cluster (DXSpider, CC Cluster,
AR-Cluster) or the Reverse Beacon Network. The **Spectrum** of web panels then
shows the stations spotted there at their frequencies. Point at a call to see
who heard it and when; click it to tune to it. The mode stays as it is.

```yaml
endpoints:
  dxcluster:
    kind: dx_cluster
    address: "cluster.example.org:7300"
    call: DL1ABC-2          # your callsign
    max_age_min: 30         # spots disappear after this time
    commands: ["sh/dx 50"]  # sent after the login: latest spots, filters
```

Most clusters take each callsign only once. If your logger is logged in to the
same one, use a number after the call, as above. The latest spot is also in `last.call`,
`last.freq`, `last.band`, `last.spotter` and `last.comment`, for displays.

### Send spots

Tick **Spots may be sent here** for the cluster (`send_spots: true`), then add
the control **Send spot** to a panel. Type the call and a comment; the
frequency is the radio's. The line that goes out is shown before you send it.
**Log QSO** gets a **Spot** button too, for the call typed there or logged last.

- With several clusters you choose for each spot where it goes. Most clusters
  pass spots on to each other, so one is enough unless yours are not linked.
- A spot goes out to the world under the callsign of the login and can't be
  taken back. Only accounts that may operate can send one; mappings and
  automations never can.
- ShackHub checks the call and that the frequency is in an amateur band. The
  same spot goes to a cluster only once in five minutes.
- Afterwards you see whether the cluster has shown the spot, or what it said.
  Some take spots only from registered users.

## Sharing radios with WSJT-X, Log4OM and fldigi (CAT proxy)

A `rigctld_server` endpoint makes ShackHub answer like Hamlib's `rigctld`.
Programs choose **Hamlib NET rigctl** and ShackHub's address; they share
the radio with the controllers and with each other, whatever connects
ShackHub to the radio (TCI, CAT, CI-V or Hamlib itself):

```yaml
endpoints:
  thetis: { kind: tci, url: "ws://127.0.0.1:50001" }
  wsjtx:  { kind: rigctld_server, listen: "127.0.0.1:4532", radio: thetis, allow_ptt: true }
  logger: { kind: rigctld_server, listen: "127.0.0.1:4533", radio: $radio }
safety: { interlock: true }
```

- Reads (frequency, mode, split, PTT, S-meter, power, SWR, …) are answered
  from what ShackHub already knows, so many programs never slow the radio
  down. Writes (frequency, mode, split, AF/RF gain, power, NR/NB/…) go to
  the radio like a control's.
- `radio: $radio` follows a selector: the program always works on the
  radio the selector button picked.
- **PTT** stays refused unless `allow_ptt: true`. The PTT timeout and the
  drive ceiling apply, and a program that keyed the radio releases it when
  it disconnects. With `safety: { interlock: true }` only one radio
  transmits at a time, whichever program, control or topic asks.
- `listen` defaults to `127.0.0.1:4532`. To serve other computers, listen
  on `0.0.0.0:<port>` and list the clients: `allow: [192.168.1.0/24]`.
- In the web UI: Devices → Add radio or service → *CAT proxy*. Its row
  shows the connected clients; the same is in the state keys
  `radio.<proxy>.clients` (count) and `radio.<proxy>.client_list`.

ShackHub does not need radio drivers for this. For a radio it has no codec
for, run Hamlib's `rigctld` for that radio and add it as a `rigctld`
endpoint; programs still connect to ShackHub. See
`examples/cat-proxy-station.yaml`.

## Wavelog

A `wavelog` endpoint does what WaveLogGate does, for several radios and
several Wavelog accounts at once:

- **Radio → Wavelog.** Each radio's frequency, mode and split (and its power
  if you give a formula) go to every account it is assigned to, at most once a
  second while you turn the dial, and again every 5 minutes so Wavelog keeps
  the radio. The QSO entry form and the bandmap then follow the radio.
- **Wavelog → radio (QSY).** Clicking a spot or a frequency in Wavelog tunes
  the radio you picked there.
- **Switching at runtime.** Which radio reports to which account is the key
  `assign.<radio>` (a comma list). The Overview shows each account as a
  button to switch it on or off; a controller button, an automation or MQTT can
  set it too.
- **Logging.** The **Log QSO** control of a [web panel](#web-panels) puts a
  QSO into Wavelog, see [below](#log-a-qso).

```yaml
endpoints:
  ftx1:   { kind: kenwood, dialect: yaesu, address: "192.168.1.20:4533" }
  thetis: { kind: tci, url: "ws://127.0.0.1:50001" }
  wavelog:
    kind: wavelog
    url: https://log.example.org          # /index.php is added
    accounts:
      dl1abc: { token: wl2_xxxxxxxx }      # API v2 key (scopes: see below)
      club:   { token: 0123456789abcdef }  # API v1 key (read+write)
    radios:
      ftx1:   { accounts: [dl1abc], name: "FTX-1", power: "= {radio.ftx1.tx.power}" }
      thetis: { accounts: [dl1abc, club] }
    qsy_listen: 127.0.0.1:54321           # default, as WaveLogGate; "off" turns QSY off
                                          # a second Wavelog entry needs its own port, e.g. 54322

mappings:   # a button moves the FTX-1 between the two accounts
  - name: FTX-1 to the club log
    input: { surface: xtouch, cc: 1 }
    control: { kind: button }
    action: { cycle: { key: radio.wavelog.assign.ftx1, values: [dl1abc, club] } }
```

Both Wavelog APIs work, chosen by the key: `wl2_…` keys use API v2 (token in
the Authorization header), other keys API v1, like WaveLogGate. **Test
connection** in the Devices tab checks every key: a v1 key needs read+write
rights, a v2 key the `radio:write` scope. To log QSOs, a v2 key also needs
`qso:write`, `station:read` and `lookup:read`; the test names what is missing.

For QSY, Wavelog's page in your browser calls `<cat_url>/<Hz>/<mode>`, where
`cat_url` is stored with each radio in Wavelog. ShackHub answers on
`qsy_listen` under `/<radio>`, e.g. `http://127.0.0.1:54321/ftx1`. With a v1
key ShackHub registers this address itself. With a v2 key, which cannot set
it, enter it in Wavelog's radio settings; the state key `cat_url.<radio>`
shows it. The default address only works in a browser on the computer that
runs ShackHub. For other computers, listen on `0.0.0.0:54321`, set `cat_url`
to an address they reach and set a `qsy_secret`, which then comes first in the
path. An HTTPS Wavelog page may not call plain `http://` on another
computer; serve the QSY port through your reverse proxy with HTTPS (see
below) in that case. A QSY never transmits: it only sets the frequency and
the mode.

### Log a QSO

Add the control **Log QSO** to a panel and choose the radio it is for. The
radio must be listed in the `wavelog` endpoint. You type the call and the
reports; ShackHub adds frequency, band, mode, power and the time in UTC.

- **While you type the call**, ShackHub asks Wavelog for the name, locator and
  country, and shows whether you worked the station before. When you leave the
  field, Wavelog also asks its callbook: HamQTH, or QRZ.com and others if you
  set them up in Wavelog's `config.php` (`$config['callbook'] = 'qrz';` with
  `qrz_username` and `qrz_password`).
- **Station location** lists all locations of all your Wavelog accounts. The
  browser remembers your choice for each radio.
- **Mode** is taken from the radio. For a data mode the radio does not say
  which one it is, so choose FT8, RTTY and so on yourself.
- **Time:** the QSO begins when you type the call and ends when you log it.
- **When Wavelog cannot be reached**, the QSO waits in ShackHub, also over a
  restart, and is sent as soon as Wavelog answers again. The button
  **waiting** shows these QSOs, with the reason, to try again or delete. They
  are kept in a file next to the profile, `<profile name>.qsos.json`.
- **Open Wavelog** opens Wavelog's own entry page in a new tab with the call
  filled in.

ShackHub can also ask QRZ.com itself, for what Wavelog does not know or when you
log without Wavelog. Enter your login under **Settings → QRZ.com**, or as
`qrz: { username: DL1ABC, password: "…" }` in the profile. QRZ.com gives most
data only to accounts with an XML subscription. For a call such as
`EA8/DL1ABC/P` only the name is filled in.

Other logging programs, such as N1MM Logger+ and Log4OM, can get the QSO too,
see [Send QSOs to a logging program](#send-qsos-to-a-logging-program).

Logging needs the role operator or admin.

### Switching something over HTTP

A button can toggle a device with a plain URL (GET) or a POST. `{key:bool}`
puts in `true` or `false`, `{key:int}` 1 or 0:

```yaml
endpoints:
  home: { kind: http, base_url: "http://web.example.org:8383" }
mappings:
  - name: Light
    input: { surface: xtouch_one, cc: 34 }
    control: { kind: button }
    action:
      macro:
        - toggle: var.light
        - http_request:
            endpoint: home
            method: GET                      # the default is POST
            path: "/admin/item_change_value.html?item_path=HW.OG.Light1&value={var.light:bool}"
```

For a POST, use `method: POST`, give the parameters in `body`, and set
`headers: { Content-Type: application/x-www-form-urlencoded }` on the endpoint.
A device behind a login takes `username:` and `password:` on the endpoint
(HTTP Basic auth).
More examples (Tasmota, Shelly with read-back, Home Assistant with a token,
form posts, a fader as dimmer): [examples/http-smarthome-xtouch-one.yaml](examples/http-smarthome-xtouch-one.yaml).
A JSON body keeps its braces; only `{key}` placeholders are filled in.

In the web UI: **Devices → Add radio or service → HTTP service** (URL, login,
headers such as `Authorization: Bearer …`, values to read), and in a mapping
**Do: HTTP request** with **Switch first** set to e.g. `var.light1`.

## Web UI

While `shackhub run` is running, open <http://127.0.0.1:8737/>.

- **Overview:** connections of surfaces and endpoints, the radio's
  frequency, mode and TX state, recent messages.
- **Panels:** operate the radio in the browser and build your own control
  panels, see [Web panels](#web-panels).
- **Devices:** your controllers and radios, each with its connection state
  and, when it is not connected, the reason (for example the MIDI ports that
  were found, or the host address to set on an X-Touch in Xctl mode).
  Controllers that are plugged in but not set up yet are listed with an
  *Add* button; the X-Touch One and X-Touch Universal are recognised by
  their port name. *Add radio or service* covers TCI, Thetis ZZ CAT, Yaesu
  CAT, Kenwood CAT, Icom CI-V (network or serial port), Hamlib rigctld and rotctld, Antenna Genius, MQTT and HTTP;
  *Test connection* connects once and shows the radio's frequency before
  anything is saved. A short notice appears when a device connects or drops.
  After adding a controller that one of the examples covers (X-Touch One,
  X-Touch Universal, X-Touch Mini, FaderPort, APC mini, MIDImix, BeatStep,
  DJControl, Launch Control XL, Launchpad Mini, Platform M+, Stream Deck),
  its ready-made mappings and setup notes are offered for your radio
  (*Presets* on the controller does the same later).
  *Radio selector* picks the radios one set of controls switches between,
  shows and changes the active one, rewrites fixed radio names in mappings
  to `radio.$radio.…` on request, and learns the switch button.
  *Switch off* stops using a controller, radio or service without removing
  it: ShackHub does not connect to it, and its mappings do nothing until
  *Switch on*. In the profile this is `enabled: false` on the entry.
- **Mappings:** every mapping, with a *Press* button to test buttons.
  *Learn new mapping* waits for a control on your controller (turn knobs
  and wheels clockwise), guesses the control type and encoding, and adds
  the mapping, plus an LED or motor fader feedback, to your profile file.
- **Monitor:** MIDI in and out, state changes, protocol traffic, messages.
- **State:** all values; click one to change it.
- **Profile:** edit the YAML file, check it and apply it without a restart.
- **Commands:** a searchable list of every ShackHub key and the raw TCI,
  Thetis/Kenwood CAT, Yaesu CAT, Icom CI-V and rigctld commands; click a row to copy it.

| | |
|---|---|
| ![Devices tab with controllers, radios and the radio selector](docs/images/devices.png) | ![Adding a Yaesu radio: Test connection shows its frequency](docs/images/add-radio.png) |
| **Devices:** connection state and, when something is missing, why. | **Add radio or service:** *Test connection* before saving. |
| ![MIDI-learn: a jog wheel detected and mapped to the filter width](docs/images/mappings-learn.png) | ![The list of mappings](docs/images/mappings.png) |
| **Learn new mapping:** turn a knob, pick what it does. | **Mappings:** every mapping, with *Press*, *Edit* and *Delete*. |
| ![Monitor with MIDI and protocol traffic](docs/images/monitor.png) | ![Command reference filtered for rx1](docs/images/commands.png) |
| **Monitor:** MIDI in/out and what goes to the radios. | **Commands:** keys and raw commands with their values. |

The screenshots were taken with simulated radios (Thetis over TCI, an FTX-1
over Yaesu CAT) and a simulated X-Touch.

Changes keep the comments in your profile, and the previous version is saved
as `<profile>.yaml.bak`. Edits in another editor are applied as soon as the
file is saved. Surfaces and endpoints only reconnect when their settings
changed.

The UI listens on this computer only (`127.0.0.1:8737`). To reach it from
another device, pick *Whole network* under **Settings → Web UI access**: the
page shows the address to open elsewhere and moves to the new address at once.
The choice is saved in the profile as `server: { listen: "0.0.0.0:8737" }`.
On the command line, `--listen 0.0.0.0:8737` does the same and wins over the
profile; `--listen off` disables the UI.

### Accounts

Without accounts, anyone who can reach the web UI can operate the radio,
including PTT. Add accounts under **Settings → Accounts** (the first one must
be an admin; you stay logged in) or on the command line:

```sh
shackhub user set deti --role admin --tx     # asks for the password
shackhub user set guest --role viewer
shackhub user list
shackhub user remove guest
```

From then on everyone logs in. A **viewer** sees the state, meters and the
monitor; an **operator** can also change radio values and press mapped
buttons; an **admin** can do everything, including devices, mappings, the
profile and accounts. Keying the radio (PTT, tune) from the web UI or the
REST API also needs the account's **TX right**; letting go of PTT is always
allowed. The accounts are stored in the profile with Argon2 password hashes
(`users:`); controllers connected to the computer are not affected. A login
lasts 12 hours after the last use; a password change or removal ends the
account's other sessions.

### Remote access and HTTPS

ShackHub itself speaks plain HTTP. Over HTTPS browsers also allow the
microphone on phones and tablets, use Opus for audio and keep the screen on.
Add accounts first: whoever reaches the page can otherwise operate the radio.
Never forward ShackHub's port 8737 to the internet.

**With a reverse proxy** and a certificate of your own. The page uses relative
addresses only, so it also works on a subpath. nginx:

```nginx
location /shackhub/ {
    proxy_pass http://127.0.0.1:8737/;        # the trailing slash strips /shackhub
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;   # the live updates use a WebSocket
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $http_host;        # with the port, if it is not 443
    proxy_read_timeout 1h;
}
```

Caddy: `handle_path /shackhub/* { reverse_proxy 127.0.0.1:8737 }`. Keep
ShackHub on `127.0.0.1` then, so only the proxy reaches it, and add accounts:
the proxy makes the UI reachable from wherever the proxy is.

If the page loads but stays *offline* at the top right, the proxy does not pass
on the WebSocket (`Upgrade`) or the `Host` header.

**Without a proxy of your own**, Tailscale does it: a private network between your own devices. No port has to
be opened, and the certificate comes with it:

1. Install [Tailscale](https://tailscale.com/download) on the ShackHub computer
   and on the phone, tablet or laptop, with the same account.
2. On the ShackHub computer, run

   ```sh
   tailscale serve --bg 8737
   ```

   The first time it may ask you to allow HTTPS for your network. It then
   shows the address, `https://<computer>.<network>.ts.net`, and still works
   after a restart. ShackHub can stay on *This computer only*.
   If a Mac does not know the command, use
   `/Applications/Tailscale.app/Contents/MacOS/Tailscale` instead of
   `tailscale`.
3. Open that address on the other device and log in.

`tailscale serve status` shows what is served, `tailscale serve reset` ends
all of it. Do not use `tailscale funnel`: that opens the page to the whole
internet.

## Web panels

A control panel in the browser, on a PC, a tablet or an old phone. It works
like a controller: same mappings, same TX safety rules.

![A panel with frequency, meters, PTT, rotator, spectrum and waterfall, band map, memories and antenna switch](docs/images/panel.png)

![A panel to operate with: spots in the spectrum, receive audio, microphone, Log QSO and Send spot](docs/images/panel-operate.png)

ShackHub shows a ready-made panel for your radio in the **Panels** tab, with
spectrum and waterfall if the radio is connected over TCI. It is there as long
as you have no panel of your own. The controls need a login (**Settings → Accounts**), and PTT an account that may
transmit; viewers can only watch. PTT transmits while you hold it, and lets go
when you release it, leave the page or lose the connection.

**Build your own.** **Edit** (for admins) opens the panel editor, **New
panel** adds another panel. Add controls from the list (the field above it
searches: `volume`, `waterfall`; Enter adds the first), drag them into place
(others swap with them or make room) and pull the corner to resize. Click one
to choose its label, color, what it does and what it shows; meters and
displays show live values while you edit. Ctrl (⌘ on a Mac) with C, X, V and Z
copies, cuts, pastes and undoes, also from one panel to another. Nothing
changes until you press **Save**.

| | |
|---|---|
| ![The panel editor with a selected meter](docs/images/panel-editor.png) | <img src="docs/images/panel-phone.png" alt="The same panel with its phone layout" width="260"> |
| **Editor:** drag, resize, and choose what a control does and shows. | **Phone:** an arrangement of its own, opened alone. |

**The controls:**

- **Buttons, switches, knobs, faders, displays, LEDs, meters** (bar or
  needle) for any key. A fader goes to where you click or tap, or drag its
  handle.
- **Keys on the keyboard:** a button can have one, for example the space bar
  for PTT. Frequency, knobs, faders and selectors have two, for up and down.
  They work while the panel is on screen and you are not typing in a field.
- **Frequency:** turn the mouse wheel over a digit, or swipe it up and down, to
  tune by that digit. + and − use the step of the mode, or a digit you
  clicked.
- **Step size:** 10 Hz to 10 kHz for + and − and for clicks in the spectrum on
  the same panel; **Auto** goes back to the step of the mode, and in the
  spectrum to what the zoom allows. The choices can be changed in the editor. A jog
  wheel follows it too if you tick that in its mapping.
- **Selector:** band, mode, radio or anything else with several choices.
  Choosing a band returns to the frequency and mode you last used on it.
- **Spectrum** with waterfall, for radios connected over TCI (such as
  Thetis): click a signal to tune, the slider zooms. ShackHub reads the
  signal only while a page shows it, at the sample rate set in the SDR
  software. With a [DX cluster](#dx-cluster-spots) it shows spots too.
- **Receive audio:** press **Listen** to hear the radio in the browser, see
  [Receive audio](#receive-audio).
- **Microphone:** talk through the browser, see
  [Transmit audio](#transmit-audio).
- **Band map:** the segments of the band plan, your place on the band and your
  memories; click or tap to tune. Set your IARU region once under
  **Settings**.
- **Memories:** stores frequency, mode and filter under a name and recalls
  them on any of your radios.
- **Rotator:** a compass for a rotctld rotator. Click or drag to a direction
  and let go to turn there; **Stop** stops.
- **Antenna switch:** radios against antennas, for any number of both; a click
  connects. An antenna goes to one radio at a time. Add the switch under
  **Devices** first, see [Antenna switches](#antenna-switches).
- **Log QSO:** logs a contact in Wavelog, N1MM Logger+, Log4OM and others, see [Log a QSO](#log-a-qso).
- **Send spot:** sends a spot to a DX cluster, see [Send spots](#send-spots).

### Receive audio

- **Radios over TCI** (Thetis 2.10.3.13 or newer, AetherSDR and others) need no
  setup.
- **Transceivers with USB sound**, such as the FTX-1: connect the USB port to
  the computer ShackHub runs on. Then choose the sound device under **Devices →
  Edit → Receive audio**. This works for CAT, CI-V and rigctld radios.

The ready-made panel then has an **Audio** control; on your own panel, add
**Receive audio** from the list. Its slider sets the volume in this browser
only; the bar below it shows the level the radio sends. The sound pauses while the radio transmits, and arrives a little later
than from the radio's own speaker.

If you hear nothing:

- **macOS** treats USB sound as a microphone. Allow ShackHub (or Terminal, if
  you start it there) under **System Settings → Privacy & Security →
  Microphone**. Windows has a similar switch under **Privacy → Microphone**.
- **Linux** often lets only one program use a sound device. If WSJT-X or another
  program has it, the panel says so.

### Transmit audio

Talk into the microphone of the computer you have the panel open on. The
**Microphone** control is on the ready-made panel and in the editor's list.

1. **Radios over TCI** need no setup. For a **transceiver with USB sound**,
   choose its sound device under **Devices → Edit → Transmit audio**, and set
   the radio itself to take its modulation from USB (a menu setting; often it
   is also what the DATA modes use).
2. Press **Turn on**, and allow the browser to use the microphone. The control
   shows **Ready**. Nothing is transmitted yet.
3. Press PTT on this panel or on a MIDI controller: **On air**. Set the level
   with the slider so that the bar stays out of the red, and watch the ALC of
   the radio.

The gear button opens the sound settings: which microphone, noise reduction, bass,
middle, treble and compressor. **Test recording** records five seconds and
plays them back as the radio would get them, without transmitting. Use
headphones or a headset if you can; a laptop's own microphone picks up the room.
If the radio's own compressor or equalizer is on as well, turn one of the two
down. The settings are kept in this browser.

- Browsers allow the microphone only on the computer ShackHub runs on
  (`http://localhost:8737`), or over HTTPS. ShackHub has no HTTPS of its own
  yet; [Remote access and HTTPS](#remote-access-and-https) shows two ways to
  add it. On a phone, add the control to the phone layout in the editor.
- The account needs the TX right. One page at a time can have its microphone on
  for a radio.
- If the page, the network or the microphone drops out while you talk, PTT is
  released after at most two seconds.
- Your microphone is not used when another page or program (WSJT-X, MQTT)
  keys the radio.

### Audio over a slow connection

Over [HTTPS](#remote-access-and-https), audio is compressed with Opus in both directions: about 26 kbit/s
instead of 390 (receive) and 770 (transmit). This needs Chrome or Edge 94,
Firefox 130 (not on Android) or Safari 26, or newer; others get the
uncompressed sound. Without HTTPS browsers offer no Opus. On the ShackHub
computer itself the sound stays uncompressed. To choose yourself, set **Sound**
of the **Receive audio** or **Microphone** control in the panel editor to *Opus*
or *Uncompressed*.

### Antenna switches

A 4O3A Antenna Genius is a device type of its own. Any other switch that
listens to MQTT or HTTP, a 4x4 for example, goes in like this:

1. **Devices → Add radio or service**, type **Antenna switch over MQTT or
   HTTP**. Enter the address of your MQTT broker (`mqtt://…`) or of the switch
   itself (`http://…`).
2. Set the number of transceivers and of antennas; any size works, such as 2x6
   or 6x4. Pick the transceiver on each port and name the antennas.
3. Enter what the switch listens to. `{port}` and `{antenna}` stand for the
   numbers, so with the topic `shack/antenna/{port}/set` ShackHub sends `3` to
   `shack/antenna/1/set` to connect port 1 to antenna 3, and `0` to disconnect
   it.
4. If the switch reports its position, enter where. The panel then also
   follows changes made at the switch, and PTT waits until it has confirmed.
5. **Panels → Edit**: **Antenna switch** is in the list, ready to use.

`examples/antenna-switch-mqtt.yaml` is such a profile for a 4x4 switch. For
buttons on a controller, set `radio.<switch>.port.<n>.ant` to the antenna's
number. A switch that needs something else, such as one topic for each relay,
can still be worked with automations on a variable.

**Antenna switches and PTT.** ShackHub doesn't switch an antenna port while
its radio transmits, and doesn't key the radio while its port is being
switched. Radios on the ports of a switch in **Devices** or in a panel's
antenna switch count by themselves; for other switches you work from a controller or an automation, name the ports and their
radios under **Settings → Antenna switches and PTT**. A radio's own PTT
(microphone, foot switch) can't be blocked from here, so keep the switch's own
lockout.

**Phones and tablets.** **Phone** and **Tablet** in the editor give those
screens an arrangement of their own, with fewer controls if you like. **Open
alone** shows a panel at its own address, `/panel/<name>`, without the rest of
the page: bookmark it on an old phone and use that as a small control unit.
**Full screen** hides the browser as well (iPhones do not allow it). The
screen stays on only over HTTPS; otherwise set that in the device. To reach
ShackHub from another device, see **Settings → Web UI access**.

Panels are stored in the profile, see
[web panels](docs/ARCHITECTURE.md#36-feedback-state--midi).

## Start automatically

```sh
shackhub service install                         # start now and at every login
shackhub service install /path/to/profile.yaml   # the same with another profile
shackhub service uninstall
```

This is a launchd agent on macOS (log in `~/Library/Logs/shackhub.log`), a
systemd user service on Linux (`journalctl --user -u shackhub -f`; on a
Raspberry Pi without a desktop login also run
`sudo loginctl enable-linger $USER`), and a scheduled task at logon on
Windows. Without a file name it uses the default profile; with one, move
the profile to its final place first: the service uses its full path.

## License

Copyright (C) 2026 Fun4Hams

This program is free software: you can redistribute it and/or modify it
under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option)
any later version. See [LICENSE](LICENSE).
