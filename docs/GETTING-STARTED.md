# Getting started

From download to a controller that tunes your radio, in about ten minutes.
Everything here is done in the web UI; no file editing needed.

## 1. Install

Download the archive for your system from the
[releases](https://github.com/Fun4Hams/ShackHub/releases) and unpack it.

- **Windows:** `shackhub.exe`.
- **macOS:** `shackhub`. The builds are not signed yet: the first start
  needs a right-click → Open, or `xattr -d com.apple.quarantine shackhub`.
- **Linux / Raspberry Pi (64-bit):** `shackhub`.

## 2. Prepare the radio software

ShackHub talks to the radio over the network or a serial port. Switch on
the interface your radio or SDR program offers:

| Radio / program | What to switch on | Type in ShackHub |
|---|---|---|
| Thetis, ExpertSDR, AetherSDR, Zeus | the TCI server in its settings | TCI |
| Thetis (alternative) | Setup → CAT Control: TCP/IP CAT, command set **PowerSDR** | Thetis / PowerSDR CAT |
| Yaesu (FTX-1, FTDX10, …) | CAT on the USB port, or a network CAT server | Yaesu CAT |
| Kenwood and compatibles | CAT on the serial port | Kenwood CAT |
| Icom (IC-7300, IC-705, …) | CI-V on USB, **CI-V Transceive** on | Icom CI-V |
| Anything Hamlib supports | `rigctld -m <model> -r <port>` | Hamlib rigctld |

## 3. Start ShackHub

Double-click `shackhub` (`shackhub.exe` on Windows), or open a terminal in
the unpacked folder and run:

```sh
shackhub
```

Then open <http://127.0.0.1:8737/> in a browser. On the first start an
empty profile is created in your settings folder
(`%APPDATA%\ShackHub\profile.yaml` on Windows,
`~/Library/Application Support/ShackHub/profile.yaml` on macOS,
`~/.config/shackhub/profile.yaml` on Linux). Every change in the web UI is
saved there; the previous version is kept as `profile.yaml.bak`.

## 4. Add the radio

**Devices → Add radio or service**, pick the type from the table above and
enter the address (for example `ws://127.0.0.1:50001` for TCI, or
`127.0.0.1:14533` for Thetis CAT) or the serial port and baud rate.

Press **Test connection**: it connects once and shows the radio's
frequency. Then **Save**. The radio's dot turns green on the Devices tab
and its frequency and mode appear on the Overview.

## 5. Add the controller

Plug in the controller, then open **Devices**. Controllers that are
plugged in but not set up yet are listed with an **Add** button.

For a controller ShackHub knows (X-Touch One and Universal, X-Touch Mini,
FaderPort, APC mini, MIDImix, BeatStep, DJControl, Launch Control XL,
Launchpad Mini, Platform M+, Stream Deck), ready-made mappings for your
radio are offered right after adding it, with notes on how to set the
controller up: accept them, and the jog wheel tunes, the fader sets the
volume, buttons switch modes and the display shows the frequency. You can
change any of them later, or apply them again with **Presets**. Two
examples:

- **X-Touch One:** put it into *CChgRel* mode (hold STOP, press the encoder
  knob, turn to *CChgRel*, press the knob three times).
- **X-Touch Universal over Ethernet:** set it to *Xctl* mode and enter the
  computer's address as its host; the Devices tab shows which address.

## 6. Map a control yourself

**Mappings → Learn new mapping**, then move the control: turn knobs and
wheels clockwise, press buttons once. ShackHub guesses what kind of control
it is. Pick what it should do:

- **Set a value**, for example `radio.<name>.volume` for a fader;
- **Step up/down** for a knob or wheel, for example the frequency;
- **Toggle on/off**, for example `radio.<name>.rx1.nr`;
- **Send a raw command** or an **HTTP request** for anything else.

The key field suggests the keys your radio has; the **Commands** tab lists
them all with a description. Buttons get an LED that follows the radio,
faders with a motor follow it too. **Save mapping**, and try it.

## 7. Operate from the browser

**Panels** shows a ready-made control panel for your radio. Add an account
under **Settings → Accounts** first: the controls need a login, and PTT an
account that may transmit. With a radio connected over TCI, **Listen** plays
its sound in the browser; for a transceiver with USB sound, choose its sound
device under **Devices → Edit** first. **Edit** makes the panel your own, see
[Web panels](../README.md#web-panels).

## 8. Start automatically

```sh
shackhub service install
```

ShackHub now starts at every login (launchd on macOS, systemd user service
on Linux, a scheduled task on Windows). `shackhub service uninstall` undoes
it.

## When something does not work

- **The dot stays red:** the Devices tab says why, for example the MIDI
  ports that were found or the error from the radio.
- **A control does nothing:** open **Monitor**. If MIDI arrives but nothing
  goes to the radio, the mapping's key is wrong; if no MIDI arrives, the
  controller is in another mode or another program holds the port.
- **More detail:** run `shackhub run --verbose` and look at the lines in
  the terminal; send them along when you ask for help.

## Next steps

- [README](../README.md): several radios, sync, formulas, band
  automations, loggers, Wavelog, HTTP and smart-home switches, accounts,
  remote access with HTTPS.
- [COMMANDS.md](COMMANDS.md): every key, and how to add your own commands.
- [CONTROLLERS.md](CONTROLLERS.md): controllers and their profiles.
- [examples/](../examples): complete profiles to start from.
