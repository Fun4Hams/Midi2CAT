# Midi2CAT

A standalone bridge between physical MIDI controllers and radios.
Midi2CAT maps any MIDI input to any radio command (TCI, Hamlib rigctld,
Kenwood/Thetis CAT over TCP or serial), MQTT message or REST call, and
sends radio state back to the controller: LEDs, LED rings and bars,
motor faders, scribble strips and 7-segment displays.

It runs as a service on macOS, Windows, Linux and Raspberry Pi and is
configured through a web frontend (planned).

> **Status:** early development. The architecture is in
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Working today: the mapping
> engine (jog wheels with per-mode step ranges and acceleration, log faders,
> momentary/latching buttons, layers, LED/fader/meter/display feedback);
> endpoints for TCI (Thetis, ExpertSDR, AetherSDR, …), Hamlib rigctld,
> Kenwood/Thetis ZZ CAT (TCP and serial), MQTT and HTTP; a REST API;
> X-Touch One (USB) and X-Touch Universal (USB, Ethernet/Xctl).
> The web UI follows.

## Planned features

- Jog wheels with speed-dependent step size, for all common encodings
  (separate up/down values, relative deltas, two's complement, offset).
- Faders and knobs with linear, logarithmic (audio taper), exponential or
  custom curves, and soft takeover for knobs without motors.
- Buttons as momentary or latching, with short, long and double press.
- Layers and shift buttons, press-and-turn combinations, target switching
  between radios, receivers and VFOs.
- Two-way state sync: the controller always shows the radio's real state.
- Meters (S, power, SWR, ALC) on LED bars, alarms as blinking LEDs, text and
  frequency on displays.
- MQTT and REST actions and feedback for the rest of the station.
- Macros, Rhai scripts, CAT proxy for loggers and digimode software.
- Safety: momentary-only PTT/tune, TX timeout, power ceiling.
- Web UI with MIDI-learn and a live monitor.

Test hardware: Behringer X-Touch One and X-Touch Universal (USB and Ethernet).

## Building

Install Rust (https://rustup.rs). On Linux you also need the ALSA headers
(`libasound2-dev` on Debian/Ubuntu/Raspberry Pi OS).

```sh
cargo build --release
```

## Trying it

```sh
# list MIDI ports
cargo run -- ports

# show everything a controller sends (move every control once)
cargo run -- monitor --port "X-Touch"

# try the X-Touch One without a radio (put it into "CChgRel" mode first)
cargo run -- demo-xtouch-one

# run the bridge (see the comments in the example first)
cargo run -- run examples/thetis-xtouch-one.yaml --verbose

# more examples: examples/rigctld-station.yaml, examples/thetis-xtouch-universal.yaml

# validate a profile
cargo run -- check examples/thetis-xtouch-one.yaml
```

## License

Copyright (C) 2026 Fun4Hams

This program is free software: you can redistribute it and/or modify it
under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option)
any later version. See [LICENSE](LICENSE).
