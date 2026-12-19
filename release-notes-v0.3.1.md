**Midi2CAT 0.3.1** is a bug-fix release. Please update if you use a Kenwood CAT endpoint.

### Important: PTT fix
- **Kenwood CAT (TS-2000 type) keyed the radio.** It asked for the TX state with `TX;`, and on Kenwood radios (and Thetis in Kenwood mode) that command keys the transmitter. As soon as such an endpoint was added the radio went into TX, and PTT could not be turned off until the endpoint was removed. The TX state is now read from `IF;`, and a test makes sure no poll ever sends a transmit command. The Thetis ZZ and Yaesu types were not affected.

### Other fixes
- **Stuck momentary buttons:** SHIFT or a momentary PTT is released when a controller reconnects or the profile is reloaded, so a lost button release can no longer leave them on.
- **Presets kept their `when:` conditions:** when you applied a preset, its feedback rules lost their conditions. On the X-Touch One the LCD then always showed the red DRIVE view. Profiles made with an older version need `when: "!var.shift"` and `when: var.shift` added back to the two LCD rules.
- **Editing a mapping updates its feedback:** change a fader's key, and its motor fader, LED or display follows the new key. The edit form shows that feedback.
- **Commands tab:** a search with no match in the selected list now points you to the list that has it (for example the Thetis ZZ commands).
- **README:** screenshots of the web UI.
