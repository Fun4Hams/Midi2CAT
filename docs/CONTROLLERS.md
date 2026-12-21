# Supported controllers

ShackHub works with any MIDI controller: MIDI-learn in the web UI finds the
note or CC number and the encoding of each control. For the controllers
below there is a surface profile (`profiles/`, reference data: note and CC
numbers, LED values) and a ready-to-edit example (`examples/`).

| Controller | Good for | Profile | Example | Tested |
|---|---|---|---|---|
| Behringer X-Touch One | jog wheel, motor fader, LCD, 7-segment frequency | `xtouch-one` | `thetis-xtouch-one.yaml` | yes |
| Behringer X-Touch (Universal) | 9 motor faders, V-pots, jog, scribble strips, meters | `xtouch-universal` | `thetis-xtouch-universal.yaml` | yes |
| Behringer X-Touch Mini | 8 encoders with LED rings, 16 buttons, fader; cheap and small | `xtouch-mini` | `tci-xtouch-mini.yaml` | no |
| Hercules DJControl Starlight / Inpulse 200 | two big jog wheels (VFO A/B), pads | `hercules-djcontrol` | `tci-hercules-djcontrol.yaml` | no |
| Arturia BeatStep | 16 endless encoders + big knob, 16 pads | `arturia-beatstep` | `tci-arturia-beatstep.yaml` | no |
| Akai MIDImix | 24 pots, 9 faders, 16 LED buttons: mixer for several receivers | `akai-midimix` | `tci-akai-midimix.yaml` | no |
| Novation Launch Control XL (MK1/MK2) | 24 pots, 8 faders, 16 colour buttons | `novation-launch-control-xl` | `tci-launch-control-xl.yaml` | no |
| Icon Platform M+, Mackie MCU Pro, other Mackie Control surfaces | motor faders, V-pots, jog wheel | `mackie` | `rigctld-mackie-platform-m.yaml` | no (same protocol as the tested X-Touch) |
| PreSonus FaderPort (2018) | one motor fader, encoder, transport buttons | `presonus-faderport` | `tci-presonus-faderport.yaml` | no |
| Novation Launchpad Mini MK3 | 8 × 8 RGB pads: band and mode selector, contest macros | `novation-launchpad-mini-mk3` | `tci-launchpad-mini-mk3.yaml` | no |
| Akai APC mini / APC mini mk2 | 8 × 8 pads plus 9 faders | `akai-apc-mini` | `tci-akai-apc-mini.yaml` | no |
| Elgato Stream Deck (all models, incl. Stream Deck + dials) | keys with text and colour: bands, modes, frequency | `kind: streamdeck` | `tci-streamdeck.yaml` | no |

"No" means the profile was written from the manufacturer's MIDI
documentation or from open-source mappings (Mixxx, Ardour, npm packages),
named at the top of each profile file, without the hardware at hand. Please
check the numbers with `shackhub monitor --port "<name>"` and report
differences.

## Colour pads and LEDs with other values

LED feedback sends 127 for on, 0 for off and the surface's blink value by
default. Controllers that use the value as a colour or need other values
take these settings in `led:`:

```yaml
led:
  note: 61
  on_when: "radio.sdr.rx1.mode == USB"
  on_value: 21          # Launchpad palette: green
  off_value: 1          # dim white instead of dark
  blink_value: 5        # red
  blink_channel: 2      # Launchpad: channel 2 flashes
```

LED rings with few positions take a raw value range in `bar:`, e.g.
`bar: { cc: 9, min: 0, max: 100, out_range: [1, 13] }` for the X-Touch
Mini.

## Not MIDI: possible future adapter

- **Contour ShuttlePRO v2 / ShuttleXpress**: jog and shuttle ring, but a USB
  HID device, not MIDI. Would need a HID surface adapter in the bridge.

## Elgato Stream Deck

The Stream Deck is a USB HID device; the bridge talks to it directly
(`kind: streamdeck`, no Elgato software needed; close the Elgato app
first). Its controls appear as MIDI on channel 1, so mappings and MIDI-learn
work as for any controller:

| Control | MIDI |
|---|---|
| key n (0 = top left, row by row) | note n, velocity 127 / 0 |
| dial n turned (Stream Deck +) | CC n, two's complement (`encoding: twos_complement`) |
| dial n pressed | note 64 + n |
| touch strip tapped above dial n | note 72 + n |

Feedback: `led: { note: n }` colours key n (`color:` red, green, yellow,
blue, magenta, cyan or white; default green; `blink_when` works), and
`display: keyN` writes text on key N (`|` starts a second line). On the
Stream Deck + `display: dialN` writes on the touch strip above dial N.

On Linux, allow access without root with a udev rule
(`/etc/udev/rules.d/70-streamdeck.rules`), then replug the device:

```
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0fd9", MODE="0660", TAG+="uaccess"
SUBSYSTEM=="usb", ATTRS{idVendor}=="0fd9", MODE="0660", TAG+="uaccess"
```

`shackhub ports` lists connected Stream Decks with their serial numbers.
