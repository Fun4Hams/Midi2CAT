# Radio commands and state keys

Every radio value is a state key `radio.<endpoint>.<key>`, e.g.
`radio.thetis.rx1.vfo.a.freq`. Mappings set keys, feedback rules watch them.
The **State** tab of the web UI lists all keys a radio has sent, and the
**Commands** tab is a searchable reference of all keys and of the raw TCI,
Thetis/Kenwood CAT and rigctld commands. The learn form shows the same hints
while you type a key or a command.

The reference is `crates/shackhub/web/commands.json`, built by
`tools/build_catalog.py <OpenHPSDR-Thetis checkout>`: the CAT list comes
from the Thetis source, the rest is written in that script.

`rx1`, `rx2` are the receivers (TCI receiver 0, 1); `vfo.a`/`vfo.b` are the
channels/VFOs of a receiver. Switches are `true`/`false`, volumes 0..1
(linear amplitude; faders with `curve: { log: … }` feel right), frequencies
in Hz.

## TCI (Thetis, ExpertSDR, AetherSDR, Zeus and others)

Sources: the TCI 1.6 specification
([github.com/maksimus1210/TCI](https://github.com/maksimus1210/TCI)) and the
TCI servers of Thetis ([mi0bot/OpenHPSDR-Thetis](https://github.com/mi0bot/OpenHPSDR-Thetis)),
[AetherSDR](https://github.com/aethersdr/AetherSDR) and
[Zeus station-engine](https://github.com/Zeus-SDR/station-engine).
A server ignores commands it does not know, so a key that your software does
not support simply does nothing.

### TCI 1.6, all servers

| Key | TCI command | Notes |
|---|---|---|
| `rx1.vfo.a.freq`, `rx1.vfo.b.freq` | `vfo` | Hz |
| `rx1.vfo.a.if` | `if` | read only |
| `rx1.mode` | `modulation` | `USB`, `LSB`, `CWU`, `AM`, `DIGU`, … |
| `rx1.filter.low`, `.high`, `.width` | `rx_filter_band` | width keeps the edge at the carrier |
| `rx1.volume`, `volume` | `rx_volume`, `volume` | 0..1 |
| `mute`, `rx1.mute` | `mute`, `rx_mute` | |
| `rx1.nr`, `.nb`, `.anf`, `.anc`, `.apf`, `.bin`, `.dse`, `.nf` | `rx_*_enable` | |
| `rx1.enable`, `rx1.sql`, `rx1.sql_level` | `rx_enable`, `sql_enable`, `sql_level` | |
| `rx1.rit`, `rx1.rit_offset`, `rx1.xit`, `rx1.xit_offset` | `rit_*`, `xit_*` | |
| `rx1.split`, `rx1.dds` | `split_enable`, `dds` | |
| `rx1.agc`, `rx1.agc_gain` | `agc_mode`, `agc_gain` | `off`, `fast`, `normal`, `slow`, `long`, `custom` |
| `rx1.lock`, `rx1.vfo.a.lock` | `lock`, `vfo_lock` | |
| `rx1.vfo.a.balance` | `rx_balance` | dB |
| `rx1.tx_enable`, `tx.freq` | `tx_enable`, `tx_frequency` | read only |
| `tx.ptt`, `tx.tune` | `trx`, `tune` | |
| `tx.drive`, `tx.tune_drive` | `drive`, `tune_drive` | 0..100 |
| `tx.monitor`, `tx.monitor_volume` | `mon_enable`, `mon_volume` | volume 0..1 |
| `cw.speed`, `cw.macro_speed`, `cw.macro_stop` | `cw_keyer_speed`, `cw_macros_speed`, `cw_macros_stop` | WPM |
| `digl_offset`, `digu_offset` | `digl_offset`, `digu_offset` | Hz |
| `rx1.meter.s` | `rx_sensors`, `rx_smeter`, `rx_channel_sensors` | dBm |
| `tx.meter.mic`, `.power`, `.power_peak`, `.swr` | `tx_sensors`, `tx_power`, `tx_swr` | |
| `info.protocol`, `info.device`, `info.ready`, … | | read only |

### Thetis extensions (`_ex`)

| Key | TCI command | Notes |
|---|---|---|
| `rx1.agc_auto` | `agc_auto_ex` | |
| `rx1.nr_level`, `rx1.nb_level` | `rx_nr_enable_ex`, `rx_nb_enable_ex` | which NR (1..4) / NB (1..2); 0 switches it off. A button that toggles NR2: `cycle: { key: radio.thetis.rx1.nr_level, values: ["2", "0"] }` |
| `rx1.att`, `rx1.att_enable` | `rx_step_att_ex`, `rx_step_att_enabled_ex` | step attenuator, dB |
| `rx1.preamp_att` | `rx_preamp_att_ex` | |
| `rx1.ctun`, `rx1.fm_deviation` | `rx_ctun_ex`, `fm_deviation_ex` | |
| `rx1.meter.s_avg`, `rx1.meter.s_peak` | `rx_channel_sensors_ex` | dBm |
| `vfo.sync`, `vfo.swap` | `vfo_sync_ex`, `vfo_swap_ex` | set `vfo.swap` to anything to swap |
| `tx.profile` | `tx_profile_ex` | TX profile name |
| `tx.filter.low`, `tx.filter.high` | `tx_filter_band_ex` | read only |

### AetherSDR

| Key | TCI command |
|---|---|
| `rx1.nb_param` | `rx_nb_param` (NB level 0..100) |
| `tx.mic_level` | `mic_level` |
| `tx.gain` | `tx_gain` (TCI TX audio gain 0..100) |

### Zeus station-engine

| Key | TCI command |
|---|---|
| `rx1.nb2` | `rx_nb2_enable` |
| `rx1.preamp`, `rx1.attenuator` | `preamp`, `attenuator` (dB) |
| `rx1.antenna` | `rx_antenna` (0..2 = ANT1..3) |

### Anything else

A TCI command that ShackHub does not know is kept as `tci.<command>`, or
`tci.<command>.<n>` when its first argument is a receiver number, with the
remaining arguments as value. Setting such a key sends the command back:

| Received | Key | Value |
|---|---|---|
| `rx_fancy_enable:1,true;` | `tci.rx_fancy_enable.1` | `true` |
| `app_theme:dark;` | `tci.app_theme` | `dark` |

So `set: { key: radio.thetis.tci.rx_fancy_enable.0, value: "true" }` sends
`rx_fancy_enable:0,true;`, and a feedback rule on that key lights an LED.

## Kenwood / Thetis ZZ CAT

Built in: `rx1.vfo.a.freq`, `rx1.vfo.b.freq`, `rx1.mode`, `volume`,
`rx1.nb`, `rx1.nr`, `tx.drive`, `tx.ptt`, `rx1.split`, `rx1.meter.s`, and for
ZZ also `tx.tune`, `mute`, `tx.meter.power`.

Unknown answers are kept as `cat.<COMMAND>` (e.g. `ZZAP1;` →
`cat.ZZAP = 1`), and setting `cat.ZZAP` sends `ZZAP<value>;` (switches as
1/0). Use `query:` in your own commands to have a value polled.

Thetis also reports `tune_step` (Hz, the tune step chosen in Thetis, from
`ZZAC`) over ZZ CAT. A tuning mapping can use it as its slow step:
`step: { key: …, min_from: "radio.thetis_cat.tune_step", base: … }`; fast
turns still grow to the mode's `max`. `min_from` belongs to the step itself,
next to `base`: the `min`/`max` inside `base` take numbers only (see
"Step sizes and acceleration" in ARCHITECTURE.md).

## Yaesu CAT (`dialect: yaesu`)

For the FTX-1 and other Yaesu radios with the "new CAT" command set
(FT-710, FTDX10, FTDX101, FT-991A). The command list in the web UI comes from
the FTX-1 list in Hamlib (`rigs/yaesu/ftx1`).

| Key | Command | Notes |
|---|---|---|
| `rx1.vfo.a.freq`, `rx1.vfo.b.freq` | `FA`, `FB` | Hz, 9 digits |
| `rx1.mode`, `rx2.mode` | `MD0`, `MD1` | main / sub; `LSB`, `USB`, `CWU`, `CWL`, `AM`, `AMN`, `FM`, `NFM`, `DIGU`, `DIGL`, `RTTYU`, `RTTYL`, `PSK`, `DIGFM`, `C4FM` |
| `volume`, `rx1.rf_gain` | `AG0`, `RG0` | 0..1 |
| `rx1.nb`, `rx1.nb_level` | `NL0` | level 0..10, on = 5 |
| `rx1.nr`, `rx1.nr_level` | `RL0` | DNR level 0..10, on = 5 |
| `rx1.anf` | `BC0` | |
| `tx.ptt` | `TX` | |
| `tx.power`, `tx.drive` | `PC` | watts, and % of the maximum: 10 W on the FTX-1 field head (0.5 W steps), 100 W with the SPA-1 or on other radios |
| `rx1.split` | `FT` | TX on the sub VFO |
| `rx1.lock` | `LK` | |
| `rx1.meter.s` | `SM0` | dBm (0..255, S9 ≈ 130) |

Band up/down, tuner and the rest are raw commands, e.g.
`raw: { endpoint: ftx1, command: "BU0;" }`; see the Commands tab.
`examples/yaesu-ftx1-xtouch-one.yaml` is a complete profile.

## Icom CI-V (`kind: icom`)

For Icom radios with CI-V over the USB port or a serial line: IC-7300, IC-705,
IC-9700, IC-7610, IC-905, IC-7100 and others. Set `civ_address` to the radio's
CI-V address (IC-7300 `94`, IC-705 `A4`, IC-9700 `A2`, IC-7610 `98`, IC-905
`AC`, IC-7100 `88`); the bridge uses `E0` as its own address (`controller`).
Turn on *CI-V Transceive* in the radio's menu so a turn of the dial shows up at
once; otherwise it is polled. `address:` works with a serial-to-TCP gateway
such as ser2net. The Icom LAN protocol (RS-BA1, wfview's network mode) is not
supported.

```yaml
endpoints:
  ic7300: { kind: icom, civ_address: "94", serial: { port: /dev/ttyUSB0, baud: 115200 } }
```

| Key | Command | Notes |
|---|---|---|
| `rx1.vfo.a.freq` | `03` / `05` | Hz, BCD |
| `rx1.mode` | `04` / `06`, `1A 06` | `LSB`, `USB`, `AM`, `CWU`, `CWL`, `RTTYL`, `RTTYU`, `FM`, `WFM`, `DV`; `DIGU`/`DIGL` = USB/LSB with data mode |
| `volume`, `rx1.rf_gain` | `14 01`, `14 02` | 0..1 |
| `tx.drive` | `14 0A` | 0..1 of `max_power_w` (default 100) |
| `rx1.nb`, `rx1.nr`, `rx1.anf` | `16 22`, `16 40`, `16 41` | |
| `rx1.split` | `0F` | |
| `tx.ptt` | `1C 00` | |
| `rx1.meter.s` | `15 02` | dBm (S9 = −73) |
| `tx.meter.power`, `tx.meter.swr` | `15 11`, `15 12` | polled only while transmitting |

Everything else is a raw command in hex, without the `FE FE`, the addresses
and `FD`, e.g. `raw: { endpoint: ic7300, command: "1C 01 02" }` starts the
tuner; see the Commands tab. `examples/icom-ic7300-xtouch-one.yaml` is a
complete profile.

## Hamlib rigctld

Built in: frequency, mode, PTT, split, `volume` (AF), `rx1.rf_gain` (RF),
`tx.drive` (RFPOWER), `rx1.lock` (LOCK),
`rx1.nr`, `rx1.nb`, `rx1.anf`, `mute`, S-meter, power and SWR while
transmitting.

Modes use the same names as the other endpoints: `CWU`/`CWL`, `DIGU`/`DIGL`,
`RTTYL`/`RTTYU` and `NFM` are sent as Hamlib's `CW`/`CWR`, `PKTUSB`/`PKTLSB`,
`RTTY`/`RTTYR` and `FM`, and read back the same way, so a profile's mode list
works with TCI, CAT and rigctld alike. Queries a server answers with
`RPRT -11` (not available, e.g. levels a network bridge doesn't offer) are
asked once per connection and then skipped; so is a query that fails three
times in a row (e.g. `RPRT -1` for a function the Hamlib driver lacks).

## Hamlib rotctld (antenna rotators)

`kind: rotctld` talks to Hamlib's rotator daemon, so every rotator Hamlib
supports works (Yaesu GS-232, SPID, Green Heron, EasyComm, …). Start it first,
e.g. `rotctld -m 603 -r /dev/ttyUSB0` (it listens on port 4533).

```yaml
endpoints:
  rotor: { kind: rotctld, address: "127.0.0.1:4533" }
```

| Key | Command | Notes |
|---|---|---|
| `rot.az`, `rot.el` | `p` | the position the rotator reports, degrees; setting one turns like the target |
| `rot.target.az`, `rot.target.el` | `P az el` | where to turn; map the jog wheel or a knob here |
| `rot.heading` | | where the antenna points as a compass heading, 0..360 (read only) |
| `rot.target.heading` | `P az el` | compass heading to turn to. Works whether the rotator counts 0..360, -180..180 or 0..450, and takes the short way its limits allow; `stop` stops |
| `rot.stop`, `rot.park` | `S`, `K` | true = stop / park |
| `rot.move` | `M dir speed` | `CW`, `CCW`, `UP`, `DOWN` until `rot.stop` |
| `rot.speed` | | speed for `rot.move`, 1..100 (default 50) |
| `rot.moving` | | true while the position changes (read only) |
| `rot.min_az`, `rot.max_az`, `rot.min_el`, `rot.max_el` | `\dump_caps` | the limits (read only); targets are kept inside them |

The limits come from rotctld; `min_az`, `max_az`, `min_el` and `max_el` in the
endpoint override them (e.g. `max_az: 450` for an overlap rotator). The
position is polled every `poll_ms` (500 ms), five times as often while the
rotator turns. Keys go under the endpoint's name like a radio's, e.g.
`radio.rotor.rot.target.az`. `examples/rotctld-xtouch-one.yaml` is a complete
profile.

## 4O3A Antenna Genius (`kind: antenna_genius`)

The antenna switch's TCP API on port 9007. Port `a` is radio port 1 (A),
`b` is port 2 (B).

| Key | Command | Notes |
|---|---|---|
| `port.a.band` | `port set 1 auto=0 source=MANUAL band=<id>` | band name as the Antenna Genius calls it (`20m`), or its id 1..15; the switch then selects that band's antennas. Empty is ignored, so the last band stays |
| `port.a.rx`, `port.a.tx` | `port set 1 rxant=<n>` / `txant=<n>` | antenna number, 0 = none |
| `port.a.ant` | `port set 1 rxant=<n> txant=<n>` | both at once |
| `port.a.auto` | `port set 1 auto=1` | the band comes from the radio's band data again |
| `port.a.tx_on`, `port.a.inhibit` | `port get 1` | read only |
| `antenna.<n>` | `antenna list` | the antenna's name, read only |

Band names come from `band list`. The ports are read every `poll_ms` (500 ms)
and after each change. Raw commands are sent without the `C<n>|` prefix, e.g.
`raw: { endpoint: ag, command: "output set 1 state=1" }`.

## Antenna switch over MQTT or HTTP (`kind: antenna_switch`)

Any switch, any number of radio ports and antennas:

```yaml
antennas:
  kind: antenna_switch
  url: "mqtt://192.168.1.10:1883"        # or http://… of the switch
  antennas: [Beam, Dipole, Vertical, Loop]
  ports: [sdr, ftx1, "", ""]             # the radio on each port, "" = none
  set: "shack/antenna/{port}/set"        # topic, or path for HTTP
  payload: "{antenna}"                   # MQTT default; HTTP: POST body, without it a GET
  state: "shack/antenna/{port}/state"    # optional: where the switch reports
  # json: "/ports/{port}"                # pointer into a JSON report
  # poll_ms: 1000                        # HTTP: how often to read `state`
  # shared: true                         # several radios may use one antenna
```

| Placeholder | Becomes |
|---|---|
| `{port}` | number of the port, from 1 |
| `{antenna}` | number of the antenna, from 1; 0 = none |
| `{name}` | name of the antenna; `off` = none |

| Key | Notes |
|---|---|
| `port.<n>.ant` | connects port n to an antenna (number, 0 = none) |
| `port.<n>.at` | read only: the antenna reported (number or name); without `state`, set once the command is out |
| `antenna.<n>` | read only: name of the antenna |

An antenna another port has is refused, unless `shared` is set. While there is
no connection to the broker commands are dropped, not sent later.

## Contest loggers (`kind: logger`)

N1MM Logger+ / DXLog.net XML broadcasts over UDP; its keys are read only. `listen` is one
address or a list (default `0.0.0.0:12060` for the broadcasts and
`0.0.0.0:12040` for N1MM Rotor). `my_locator` gives the bearings. `send_to`
(`host:port`) and `send_as` (`n1mm` or `adif`) let a panel's `log_qso` control
send QSOs to the program.

| Key | From | Notes |
|---|---|---|
| `radio1.freq`, `radio1.tx_freq` | `<RadioInfo>` | Hz (N1MM sends tens of Hz). `radio2.*` = second radio |
| `radio1.mode`, `radio1.op`, `radio1.antenna` | `<RadioInfo>` | |
| `radio1.running`, `radio1.transmitting`, `radio1.split` | `<RadioInfo>` | true/false; running = run, false = S&P |
| `active_radio`, `focus_radio` | `<RadioInfo>` | 1 or 2 |
| `entry.call`, `entry.grid`, `entry.prefix`, `entry.bearing` | `<lookupinfo>` | the call being entered |
| `last.call`, `last.band`, `last.mode`, `last.grid`, `last.prefix`, `last.continent`, `last.run`, `last.bearing` | `<contactinfo>`, `<contactreplace>` | last logged QSO; an edit leaves out what it does not send |
| `qsos` | `<contactinfo>` | QSOs logged since ShackHub started |
| `rotor.az`, `rotor.name`, `rotor.stop` | `<N1MMRotor>` | the heading N1MM Rotor asks for |

Bearings are great-circle bearings from `my_locator` to the station's
locator (4, 6 or 8 characters), in whole degrees.

## DX cluster (`kind: dx_cluster`)

Spots from a telnet DX cluster or the Reverse Beacon Network. Needs `address`
(`host:port`) and `call`; `password`, `commands` (default `sh/dx 50`) and
`max_age_min` (default 30) are optional. `send_spots: true` lets operators send
spots from a panel (`send_spot`). The keys are read only.

| Key | Notes |
|---|---|
| `last.call`, `last.freq`, `last.band` | the latest spot; the frequency in Hz |
| `last.spotter`, `last.comment` | who sent it, and the text |

## Wavelog (`kind: wavelog`)

Reports radios to Wavelog accounts and takes QSY requests. Keys of the
endpoint itself:

| Key | Notes |
|---|---|
| `assign.<radio>` | accounts the radio reports to, a comma list; settable (empty = none) |
| `account.<name>.ok` | the last update to that account worked |
| `cat_url.<radio>` | the QSY address of the radio, to enter in Wavelog for v2 keys |
| `qsy` | the last QSY request, e.g. `ftx1 14074000 USB` |
| `qso.waiting` | QSOs not sent to Wavelog yet |
| `qso.problem` | why QSOs are waiting, empty when all is well |
| `qso.last` | the last QSO logged, e.g. `DL1ABC 20m SSB` |

What is sent, per radio: `rx1.vfo.a.freq` as `frequency` and `rx1.mode` as
`mode` (DIGU → PKTUSB, DIGL → PKTLSB, CWR → CW, SAM → AM, …). With `split`
on, the radio transmits on `rx1.vfo.b.freq`: that is `frequency` and VFO A
is `frequency_rx`. `power` is the radio's `power` formula, in W. A QSY
`<Hz>/<mode>` sets `rx1.vfo.a.freq` and `rx1.mode` (`pktusb` → DIGU, …).

## The band and automations

`rx1.band` (and `rx2.band`) of every radio is worked out from its VFO A
frequency: `2200m`, `630m`, `160m`, `80m`, `60m`, `40m`, `30m`, `20m`, `17m`,
`15m`, `12m`, `10m`, `6m`, `4m`, `2m`, `70cm`, `23cm`, empty outside them. The
edges cover all three IARU regions. It is a state value like any other: use
it in feedback, conditions, sync rules and automations (see the README).

## Your own commands

Each `tci`, `kenwood` and `rigctld` endpoint takes a list of `commands`. They
come before the built-in ones, so they also fix a command that your radio
software implements differently.

```yaml
endpoints:
  thetis:
    kind: tci
    url: "ws://172.16.1.111:50001"
    commands:
      # two-way: what is sent is also what comes back
      - key: "rx{rx}.apf"                           # radio.thetis.rx1.apf, rx2.apf …
        command: "rx_apf_enable:{rx},{value:bool}"
      # different text in each direction
      - key: "rx{rx}.nr_level"
        set: "rx_nr_enable_ex:{rx},true,{value:int}"
        update: "rx_nr_enable_ex:{rx},{_},{value:int}"

  flex:
    kind: kenwood
    address: "127.0.0.1:5002"
    dialect: zz
    commands:
      - key: "rx1.apf"
        set: "ZZAP{value:01}"
        update: "ZZAP{value:bool}"
        query: "ZZAP"                               # polled

  rig:
    kind: rigctld
    address: "127.0.0.1:4532"
    commands:
      - key: "rx1.agc"
        set: "+L AGC {value:int}"
        query: "+l AGC"
        update: "{value:int}"                       # the answer's value
```

Placeholders:

| Placeholder | In the key | In the command |
|---|---|---|
| `{rx}` | `1`, `2`, … | `0`, `1`, … |
| `{vfo}` | `a`, `b` | `0`, `1` |
| `{value}` | | the value |
| `{_}` | | any argument (only in `update`) |

Value formats, e.g. `{value:int}`: `bool` (true/false), `01` (1/0), `on`
(ON/OFF), `int`, `000` (zero-padded, as many digits as zeros), `0.0`/`0.00`
(decimals), `lower`, `upper`, `db` (volume 0..1 as dB). In `update` the
format says how to read the value; without one, `true`/`false` become
switches, numbers numbers and anything else text.

Commands are compared without the trailing `;` and ignoring case.
`shackhub check` and the web UI report mistakes in a template.
