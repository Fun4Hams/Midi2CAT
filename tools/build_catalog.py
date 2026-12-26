#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build crates/shackhub/web/commands.json, the command reference of the web UI.

Usage: tools/build_catalog.py <OpenHPSDR-Thetis checkout> [<Hamlib>/rigs/yaesu/ftx1/ftx1-cat-commands.txt]

The Thetis ZZ/Kenwood CAT list comes from Thetis's own source
(Console/CAT/CATCommands.cs comments and CATStructs.xml, GPL). Everything
else is written here by hand.
"""
import json, os, re, sys

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "crates", "shackhub", "web", "commands.json")

# --- ShackHub state keys (radio.<endpoint>.<key>) -----------------------------
# (key, description, values/unit, which endpoint kinds support it)
ALL = ["tci", "kenwood", "rigctld"]
TCI = ["tci"]
KEYS = [
    ("rx1.vfo.a.freq", "Frequency of VFO A of receiver 1", "Hz", ALL),
    ("rx1.vfo.b.freq", "Frequency of VFO B of receiver 1 (TCI: second channel)", "Hz", ALL),
    ("rx2.vfo.a.freq", "Frequency of receiver 2", "Hz", TCI),
    ("rx1.vfo.a.if", "IF offset of the channel (read only)", "Hz", TCI),
    ("rx1.memory", "The memory VFO A is on, by its name (see `memories:` in the profile); set it to recall one", "text", ALL),
    ("rx1.mode", "Operating mode", "LSB, USB, CWL, CWU, AM, SAM, DSB, FM, NFM, DIGL, DIGU, DRM, SPEC; Yaesu also RTTYL, RTTYU, AMN, PSK, DIGFM, C4FM", ALL),
    ("rx2.mode", "Mode of receiver 2 / Yaesu sub band", "as rx1.mode", ["tci", "kenwood"]),
    ("rx1.filter.low", "Lower filter edge", "Hz", TCI),
    ("rx1.filter.high", "Upper filter edge", "Hz", TCI),
    ("rx1.filter.width", "Filter width; keeps the edge at the carrier", "Hz", TCI),
    ("volume", "Master volume (AF gain)", "0..1", ALL),
    ("rx1.volume", "Volume of receiver 1", "0..1", TCI),
    ("mute", "Mute all audio", "true/false", ALL),
    ("rx1.mute", "Mute receiver 1", "true/false", TCI),
    ("rx1.nr", "Noise reduction on/off (NR1)", "true/false", ALL),
    ("rx1.nr_level", "Thetis: which noise reduction (0 off, 1..4 = NR..NR4); Yaesu: DNR level (0 off, 1..10)", "0..4 / 0..10", ["tci", "kenwood"]),
    ("rx1.nb", "Noise blanker on/off", "true/false", ALL),
    ("rx1.nb_level", "Thetis: which noise blanker (0 off, 1..2); Yaesu: NB level (0 off, 1..10)", "0..2 / 0..10", ["tci", "kenwood"]),
    ("rx1.nb2", "Second noise blanker (Zeus)", "true/false", TCI),
    ("rx1.nb_param", "Noise blanker level (AetherSDR)", "0..100", TCI),
    ("rx1.anf", "Automatic notch filter", "true/false", ALL),
    ("rx1.anc", "Automatic noise canceller", "true/false", TCI),
    ("rx1.apf", "Audio peak filter (CW)", "true/false", TCI),
    ("rx1.bin", "Binaural (pseudo stereo)", "true/false", TCI),
    ("rx1.dse", "Digital surround effect", "true/false", TCI),
    ("rx1.nf", "Manual notch filters", "true/false", TCI),
    ("rx1.enable", "Receiver on/off", "true/false", TCI),
    ("rx1.sql", "Squelch on/off", "true/false", TCI),
    ("rx1.sql_level", "Squelch threshold", "dB", TCI),
    ("rx1.rit", "RIT on/off", "true/false", TCI),
    ("rx1.rit_offset", "RIT offset", "Hz", TCI),
    ("rx1.xit", "XIT on/off", "true/false", TCI),
    ("rx1.xit_offset", "XIT offset", "Hz", TCI),
    ("rx1.split", "Split operation", "true/false", ALL),
    ("rx1.dds", "Centre (DDS) frequency of the panorama", "Hz", TCI),
    ("rx1.agc", "AGC mode", "off, fast, normal, slow, long, custom", TCI),
    ("rx1.agc_gain", "AGC gain / RF gain", "dB", TCI),
    ("rx1.agc_auto", "Automatic AGC (Thetis)", "true/false", TCI),
    ("rx1.att", "Step attenuator (Thetis)", "dB", TCI),
    ("rx1.att_enable", "Step attenuator on/off (Thetis)", "true/false", TCI),
    ("rx1.preamp_att", "Preamp / attenuator setting (Thetis)", "dB", TCI),
    ("rx1.preamp", "Preamplifier (Zeus)", "dB", TCI),
    ("rx1.attenuator", "Attenuator (Zeus)", "dB", TCI),
    ("rx1.antenna", "RX antenna (Zeus)", "0..2 = ANT1..3", TCI),
    ("rx1.ctun", "Click tune / CTUN (Thetis)", "true/false", TCI),
    ("rx1.fm_deviation", "FM deviation (Thetis)", "Hz", TCI),
    ("rx1.lock", "Lock the receiver's tuning", "true/false", ["tci", "kenwood"]),
    ("rx1.vfo.a.lock", "Lock one VFO", "true/false", TCI),
    ("rx1.vfo.a.balance", "Audio balance of the channel", "dB", TCI),
    ("rx1.tx_enable", "Whether this receiver can transmit (read only)", "true/false", TCI),
    ("vfo.sync", "Keep VFO A and B in sync (Thetis)", "true/false", TCI),
    ("vfo.swap", "Swap VFO A and B (Thetis); set to anything", "", TCI),
    ("tx.ptt", "Transmit (PTT)", "true/false", ALL),
    ("tx.tune", "Tune carrier", "true/false", ["tci", "kenwood"]),
    ("tx.drive", "TX drive / power", "0..100", ALL),
    ("tx.power", "TX power in watts (Yaesu)", "W", ["kenwood"]),
    ("tune_step", "Tune step chosen in Thetis (ZZ CAT); use with min_from in a step action", "Hz", ["kenwood"]),
    ("rx1.rf_gain", "RF gain (Yaesu)", "0..1", ["kenwood"]),
    ("tx.tune_drive", "Drive while tuning", "0..100", TCI),
    ("tx.freq", "TX frequency (read only)", "Hz", TCI),
    ("tx.monitor", "TX monitor on/off", "true/false", TCI),
    ("tx.monitor_volume", "TX monitor volume", "0..1", TCI),
    ("tx.profile", "TX profile name (Thetis)", "text", TCI),
    ("tx.filter.low", "TX filter low edge (Thetis, read only)", "Hz", TCI),
    ("tx.filter.high", "TX filter high edge (Thetis, read only)", "Hz", TCI),
    ("tx.mic_level", "Microphone level (AetherSDR)", "0..100", TCI),
    ("tx.gain", "TCI TX audio gain (AetherSDR)", "0..100", TCI),
    ("cw.speed", "CW keyer speed", "WPM", TCI),
    ("cw.macro_speed", "CW macro speed", "WPM", TCI),
    ("cw.macro_stop", "Stop sending a CW macro; set to anything", "", TCI),
    ("digl_offset", "DIGL offset", "Hz", TCI),
    ("digu_offset", "DIGU offset", "Hz", TCI),
    ("rx1.meter.s", "S-meter (read only)", "dBm", ALL),
    ("rx1.meter.s_avg", "S-meter average (Thetis, read only)", "dBm", TCI),
    ("rx1.meter.s_peak", "S-meter peak (Thetis, read only)", "dBm", TCI),
    ("tx.meter.power", "Forward power (read only)", "W", ALL),
    ("tx.meter.power_peak", "Peak power (read only)", "W", TCI),
    ("tx.meter.swr", "SWR (read only)", "", ["tci", "rigctld"]),
    ("tx.meter.mic", "Mic level (read only)", "dB", TCI),
    ("info.device", "Radio model (read only)", "text", TCI),
    ("info.protocol", "TCI protocol name and version (read only)", "text", TCI),
    ("tci.<command>", "Any other TCI command, e.g. tci.rx_fancy_enable.0", "as the command", TCI),
    ("cat.<COMMAND>", "Any other CAT command, e.g. cat.ZZAP", "as the command", ["kenwood"]),
]

# --- TCI commands (raw), descriptions written for ShackHub ------------------
TCI_CMDS = [
    ("vfo", "rx,channel,freq", "Set or report the frequency of a channel (VFO) in Hz"),
    ("modulation", "rx,mode", "Set or report the mode (lsb, usb, cw, am, nfm, digu, …)"),
    ("rx_filter_band", "rx,low,high", "Set or report the receive filter edges in Hz"),
    ("trx", "rx,on[,source]", "Transmit on/off"),
    ("tune", "rx,on", "Tune carrier on/off"),
    ("drive", "[rx,]0..100", "TX drive"),
    ("tune_drive", "[rx,]0..100", "Drive while tuning"),
    ("volume", "dB", "Master volume (−60..0 dB)"),
    ("rx_volume", "rx,channel,dB", "Volume of a receiver"),
    ("mute", "on", "Mute all audio"),
    ("rx_mute", "rx,on", "Mute a receiver"),
    ("rx_nr_enable", "rx,on", "Noise reduction"),
    ("rx_nb_enable", "rx,on", "Noise blanker"),
    ("rx_nb_param", "rx,level,…", "Noise blanker parameters"),
    ("rx_anf_enable", "rx,on", "Automatic notch filter"),
    ("rx_anc_enable", "rx,on", "Automatic noise canceller"),
    ("rx_apf_enable", "rx,on", "Audio peak filter"),
    ("rx_bin_enable", "rx,on", "Binaural audio"),
    ("rx_dse_enable", "rx,on", "Digital surround"),
    ("rx_nf_enable", "rx,on", "Manual notch filters"),
    ("rx_enable", "rx,on", "Receiver on/off"),
    ("rx_channel_enable", "rx,channel,on", "Second channel (VFO B) on/off"),
    ("rx_balance", "rx,channel,dB", "Audio balance"),
    ("sql_enable", "rx,on", "Squelch on/off"),
    ("sql_level", "rx,dB", "Squelch threshold"),
    ("rit_enable", "rx,on", "RIT on/off"),
    ("rit_offset", "rx,Hz", "RIT offset"),
    ("xit_enable", "rx,on", "XIT on/off"),
    ("xit_offset", "rx,Hz", "XIT offset"),
    ("split_enable", "rx,on", "Split"),
    ("dds", "rx,Hz", "Centre frequency of the panorama"),
    ("if", "rx,channel,Hz", "IF offset of a channel"),
    ("if_limits", "min,max", "Allowed IF range (from the radio)"),
    ("agc_mode", "rx,mode", "AGC mode: off, fast, normal, slow, long, custom"),
    ("agc_gain", "rx,dB", "AGC gain"),
    ("lock", "rx,on", "Lock tuning"),
    ("vfo_lock", "rx,channel,on", "Lock one VFO"),
    ("mon_enable", "on", "TX monitor"),
    ("mon_volume", "dB", "TX monitor volume"),
    ("cw_keyer_speed", "wpm", "CW keyer speed"),
    ("cw_macros_speed", "wpm", "CW macro speed"),
    ("cw_macros_speed_up", "step", "Increase CW macro speed"),
    ("cw_macros_speed_down", "step", "Decrease CW macro speed"),
    ("cw_macros_delay", "ms", "Delay before a CW macro"),
    ("cw_macros", "rx,text", "Send text as CW"),
    ("cw_msg", "rx,before,callsign,after", "Send a CW message with a callsign"),
    ("cw_macros_stop", "", "Stop sending CW"),
    ("digl_offset", "Hz", "DIGL offset"),
    ("digu_offset", "Hz", "DIGU offset"),
    ("ctcss_enable", "rx,on", "CTCSS on/off"),
    ("ctcss_mode", "rx,mode", "CTCSS mode"),
    ("ctcss_rx_tone", "rx,index", "CTCSS receive tone"),
    ("ctcss_tx_tone", "rx,index", "CTCSS transmit tone"),
    ("ctcss_level", "rx,level", "CTCSS level"),
    ("rx_sensors_enable", "on,ms", "Ask for S-meter reports every ms"),
    ("tx_sensors_enable", "on,ms", "Ask for TX meter reports every ms"),
    ("spot", "call,mode,Hz,color,text", "Put a spot on the panorama"),
    ("spot_delete", "call", "Remove a spot"),
    ("spot_clear", "", "Remove all spots"),
    ("app_focus", "on", "Bring the SDR program to the front"),
    ("audio_samplerate", "Hz", "Sample rate of the audio stream"),
    ("audio_start", "rx", "Start the audio stream"),
    ("audio_stop", "rx", "Stop the audio stream"),
    ("tx_footswitch", "rx,on", "Footswitch state (read only)"),
    ("start", "", "Start the radio"),
    ("stop", "", "Stop the radio"),
    # Thetis
    ("rx_nr_enable_ex", "rx,on,1..4", "Thetis: pick NR, NR2, NR3 or NR4"),
    ("rx_nb_enable_ex", "rx,on,1..2", "Thetis: pick NB or NB2"),
    ("agc_auto_ex", "rx,on", "Thetis: automatic AGC"),
    ("rx_step_att_ex", "rx,dB", "Thetis: step attenuator"),
    ("rx_step_att_enabled_ex", "rx,on", "Thetis: step attenuator on/off"),
    ("rx_preamp_att_ex", "rx,dB", "Thetis: preamp / attenuator"),
    ("rx_ctun_ex", "rx,on", "Thetis: click tune"),
    ("fm_deviation_ex", "rx,Hz", "Thetis: FM deviation"),
    ("vfo_sync_ex", "on", "Thetis: keep VFO A and B in sync"),
    ("vfo_swap_ex", "", "Thetis: swap VFO A and B"),
    ("tx_profile_ex", "name", "Thetis: TX profile"),
    ("tx_filter_band_ex", "low,high", "Thetis: TX filter (read only)"),
    ("rx_channel_sensors_ex", "rx,channel,dBm,avg,peak", "Thetis: S-meter values"),
    # AetherSDR / Zeus
    ("mic_level", "0..100", "AetherSDR: microphone level"),
    ("tx_gain", "0..100", "AetherSDR: TCI TX audio gain"),
    ("rx_nb2_enable", "rx,on", "Zeus: second noise blanker"),
    ("preamp", "rx,dB", "Zeus: preamplifier"),
    ("attenuator", "rx,dB", "Zeus: attenuator"),
    ("rx_antenna", "rx,0..2", "Zeus: receive antenna"),
]

# --- Icom CI-V ------------------------------------------------------------------
# Keys the icom endpoint supports (added to their kinds below).
ICOM_KEYS = {
    "rx1.vfo.a.freq", "rx1.mode", "rx1.memory", "volume", "rx1.rf_gain", "rx1.nr", "rx1.nb", "rx1.anf",
    "rx1.split", "tx.ptt", "tx.drive", "rx1.meter.s", "tx.meter.power", "tx.meter.swr",
}
# Raw CI-V commands (hex: command, sub-command, data), as on the IC-7300,
# IC-705, IC-9700 and IC-7610. ShackHub adds FE FE <radio> E0 … FD.
ICOM = [
    ("03", "Read the operating frequency", "", "answer: 5 BCD bytes, least significant first"),
    ("05 nn nn nn nn nn", "Set the operating frequency", "", "5 BCD bytes, e.g. 05 00 40 07 14 00 = 14.074 MHz"),
    ("04", "Read the mode and filter", "", "00 LSB, 01 USB, 02 AM, 03 CW, 04 RTTY, 05 FM, 07 CW-R, 08 RTTY-R"),
    ("06 mm ff", "Set the mode (and filter 01..03)", "", "mode codes as 04"),
    ("07 00 / 07 01", "Select VFO A / VFO B", "", ""),
    ("07 B0", "Exchange main and sub (A/B swap)", "", ""),
    ("0F 00 / 0F 01", "Split off / on", "0F", ""),
    ("11 nn", "Attenuator (00 off, 20 = 20 dB)", "11", ""),
    ("14 01 nn nn", "AF gain (volume)", "14 01", "0000..0255"),
    ("14 02 nn nn", "RF gain", "14 02", "0000..0255"),
    ("14 03 nn nn", "Squelch level", "14 03", "0000..0255"),
    ("14 06 nn nn", "NR level", "14 06", "0000..0255"),
    ("14 0A nn nn", "RF power", "14 0A", "0000..0255 = 0..100 %"),
    ("14 0C nn nn", "CW keying speed", "14 0C", "0000..0255 = 6..48 WPM"),
    ("14 12 nn nn", "NB level", "14 12", "0000..0255"),
    ("15 02", "S-meter", "", "0000 = S0, 0120 = S9, 0241 = S9+60"),
    ("15 11", "Power meter (TX)", "", "0000..0143 = 0..50 %, 0213 = 100 %"),
    ("15 12", "SWR meter (TX)", "", "0000 = 1.0, 0048 = 1.5, 0080 = 2.0, 0120 = 3.0"),
    ("16 02 nn", "Preamp (00 off, 01 P.AMP1, 02 P.AMP2)", "16 02", ""),
    ("16 12 nn", "AGC (01 fast, 02 mid, 03 slow)", "16 12", ""),
    ("16 22 nn", "Noise blanker off/on", "16 22", "00 / 01"),
    ("16 40 nn", "Noise reduction off/on", "16 40", "00 / 01"),
    ("16 41 nn", "Auto notch off/on", "16 41", "00 / 01"),
    ("16 48 nn", "Manual notch off/on", "16 48", "00 / 01"),
    ("1A 06 dd ff", "Data mode off/on (with filter)", "1A 06", "00 00 off, 01 01 on (D1)"),
    ("1C 00 nn", "Transmit off/on", "1C 00", "00 receive, 01 transmit"),
    ("1C 01 nn", "Antenna tuner: 00 off, 01 on, 02 tune", "1C 01", ""),
    ("21 00 nn nn nn", "RIT frequency", "21 00", ""),
    ("21 01 nn", "RIT off/on", "21 01", ""),
]

# --- Hamlib rigctld (raw) ----------------------------------------------------
RIGCTLD = [
    ("F <Hz>", "Set frequency", "f"),
    ("M <mode> <passband>", "Set mode, e.g. M USB 0 (0 = keep passband)", "m"),
    ("V <VFOA|VFOB>", "Select VFO", "v"),
    ("T <0|1>", "PTT off/on", "t"),
    ("S <0|1> <VFOB>", "Split off/on with the TX VFO", "s"),
    ("I <Hz>", "Set split TX frequency", "i"),
    ("L <level> <value>", "Set a level: AF, RF, SQL, RFPOWER (0..1), MICGAIN, KEYSPD, NR, AGC, ATT, PREAMP …", "l <level>"),
    ("U <func> <0|1>", "Switch a function: NB, NR, ANF, MUTE, COMP, VOX, TUNER, LOCK, RIT, XIT …", "u <func>"),
    ("J <Hz>", "RIT offset", "j"),
    ("Z <Hz>", "XIT offset", "z"),
    ("G <op>", "VFO operation: CPY, XCHG, UP, DOWN, BAND_UP, BAND_DOWN, TUNE …", ""),
    ("b <text>", "Send CW text", ""),
    ("E <ch>", "Select memory channel", "e"),
]

# Value hints for a few ZZ commands (from the Thetis source).
ZZ_VALUES = {
    "ZZMD": "00 LSB, 01 USB, 02 DSB, 03 CWL, 04 CWU, 05 FM, 06 AM, 07 DIGU, 08 SPEC, 09 DIGL, 10 SAM, 11 DRM",
    "ZZME": "as ZZMD (RX2)",
    "ZZBS": "band in metres: 160, 080, 060, 040, 030, 020, 017, 015, 012, 010, 006, 002, 888 (GEN), 999 (WWV)",
    "ZZBT": "as ZZBS (RX2)",
    "ZZFA": "11 digits, Hz",
    "ZZFB": "11 digits, Hz",
    "ZZGT": "0 fixed, 1 long, 2 slow, 3 med, 4 fast, 5 custom",
    "ZZNR": "0 off, 1 on",
    "ZZNA": "0 off, 1 on",
    "ZZTX": "0 RX, 1 TX",
    "ZZTU": "0 off, 1 tune",
}


# Yaesu FTX-1 (new CAT): usage and values for the common commands; the full
# list (name, function, set/read) comes from Hamlib's
# rigs/yaesu/ftx1/ftx1-cat-commands.txt when its path is given.
YAESU_USAGE = {
    "FA": ("FAnnnnnnnnn;", "9 digits, Hz"),
    "FB": ("FBnnnnnnnnn;", "9 digits, Hz"),
    "MD": ("MD0x;", "0 main / 1 sub, then 1 LSB, 2 USB, 3 CW-U, 4 FM, 5 AM, 6 RTTY-L, 7 CW-L, 8 DATA-L, 9 RTTY-U, A DATA-FM, B FM-N, C DATA-U, D AM-N, E PSK, F DATA-FM-N, H C4FM-DN, I C4FM-VW"),
    "AG": ("AG0nnn;", "0 main / 1 sub, 000..255"),
    "RG": ("RG0nnn;", "0 main / 1 sub, 000..255"),
    "SQ": ("SQ0nnn;", "0 main / 1 sub, 000..255"),
    "NL": ("NL0nnn;", "noise blanker level 000..010, 000 = off"),
    "RL": ("RL0nn;", "DNR level 00..10, 00 = off"),
    "BC": ("BC0n;", "auto notch, 0 off / 1 on"),
    "BP": ("BP00nnn;", "BP00000/001 off/on, BP01nnn notch at nnn × 10 Hz"),
    "NA": ("BC0n;", "narrow filter, 0 off / 1 on"),
    "PC": ("PC1nnn;", "FTX-1 field head PC1001..PC1010 W (PC10.5 = 0.5 W), with SPA-1 PC2005..PC2100 W"),
    "TX": ("TXn;", "0 receive, 1 transmit (CAT), 2 transmit (data)"),
    "MX": ("MXn;", "MOX 0 off / 1 on"),
    "AC": ("ACnnn;", "tuner: AC000 off, AC001 on, AC002 tune"),
    "BU": ("BU0;", "band up (0 main / 1 sub)"),
    "BD": ("BD0;", "band down (0 main / 1 sub)"),
    "BS": ("BSnn;", "00 160 m, 01 80 m, 02 60 m, 03 40 m, 04 30 m, 05 20 m, 06 17 m, 07 15 m, 08 12 m, 09 10 m, 10 6 m, 11 GEN, 12 AIR, 13 2 m, 14 70 cm"),
    "UP": ("UP;", "frequency / channel up"),
    "DN": ("DN;", "frequency / channel down"),
    "SM": ("SM0;", "read: SM0nnn, 000..255 (S9 ≈ 130)"),
    "RM": ("RMn;", "read: 1 main S, 2 sub S, 3 COMP, 4 ALC, 5 PO, 6 SWR, 7 ID, 8 VDD"),
    "AI": ("AIn;", "auto information 0 off / 1 on"),
    "VS": ("VSn;", "0 main, 1 sub"),
    "FT": ("FTn;", "TX on 0 main / 1 sub (split)"),
    "SV": ("SV;", "swap main and sub"),
    "AB": ("AB;", "copy VFO-A to VFO-B"),
    "BA": ("BA;", "copy VFO-B to VFO-A"),
    "LK": ("LKn;", "0 off / 1 lock"),
    "KS": ("KSnnn;", "keyer speed, WPM"),
    "KY": ("KY text;", "send CW text"),
    "PA": ("PA0n;", "HF/50: 0 IPO, 1 AMP1, 2 AMP2"),
    "RA": ("RA0n;", "12 dB attenuator, 0 off / 1 on"),
    "GT": ("GT0n;", "AGC: 0 off, 1 fast, 2 mid, 3 slow, 4 auto"),
    "VX": ("VXn;", "VOX 0 off / 1 on"),
    "PR": ("PR0n;", "speech processor 0 off / 1 on"),
    "MG": ("MGnnn;", "mic gain 000..100"),
    "CF": ("CF001+nnnn;", "clarifier offset ±0000..9999 Hz (main)"),
    "SC": ("SCn;", "scan 0 stop, 1 up, 2 down"),
    "ZI": ("ZI0;", "zero in (CW)"),
    "ID": ("ID;", "read: ID0840 for the FTX-1"),
}


def yaesu_commands(hamlib_list):
    out = []
    for line in open(hamlib_list, encoding="utf-8"):
        m = re.match(r"\s*\d+\s*\|\s*([A-Z]{2})\s*\|\s*(.*?)\s*\|\s*(o?)\s*\|\s*(o?)\s*\|", line)
        if not m:
            continue
        code, func, can_set, can_read = m.groups()
        usage, values = YAESU_USAGE.get(code, (f"{code}…;" if can_set else "", ""))
        out.append({
            "cmd": code,
            "desc": func.capitalize().replace("Vfo", "VFO").replace("Rx", "RX").replace("Tx", "TX"),
            "usage": usage,
            "read": f"{code};" if can_read else "",
            "values": values,
            "dialect": "yaesu",
        })
    return out


def zz_commands(thetis):
    cat = os.path.join(thetis, "Project Files", "Source", "Console", "CAT")
    src = open(os.path.join(cat, "CATCommands.cs"), encoding="utf-8", errors="replace").read().splitlines()
    comments = {}
    for i, line in enumerate(src):
        m = re.match(r"\s*public string ((?:ZZ)?[A-Z][A-Z0-9])\s*\(", line)
        if not m or m.group(1) in comments:
            continue
        com, j = [], i - 1
        while j >= 0 and len(com) < 6:
            t = src[j].strip()
            if t.startswith("//"):
                com.insert(0, t.lstrip("/").strip())
            elif t or com:
                break
            j -= 1
        com = [c for c in com if c and not re.match(r"^(\[|MW0LGE|-?W2PA|G8NJJ|OBSOLETE|added|modified|todo)", c, re.I)]
        text = re.sub(r"\s+", " ", " ".join(com)).strip()
        text = re.split(r"\s*</?(summary|param|returns)", text)[0]  # XML doc comments
        text = re.sub(r"\b(MW0LGE|W2PA|G8NJJ)[_\w.\[\]]*", "", text)
        text = re.sub(r"\s+", " ", text).strip(" -:")
        if text:
            comments[m.group(1)] = text
    xml = open(os.path.join(cat, "CATStructs.xml"), encoding="utf-8").read()
    out = []
    for code, desc, active, nset, nget, nans in re.findall(
        r'<catstruct code="(\w+)">\s*<desc>(.*?)</desc>\s*<active>(\w+)</active>\s*'
        r"<nsetparms>(-?\d+)</nsetparms>\s*<ngetparms>(-?\d+)</ngetparms>\s*<nansparms>(-?\d+)</nansparms>", xml):
        if active != "true":
            continue
        nset, nans = int(nset), int(nans)
        text = comments.get(code) or desc[:1].upper() + desc[1:]
        if nset == 0 and nans <= 0:
            usage = f"{code};"
        elif nset > 0:
            usage = f"{code}{'n' * nset};" if nset <= 12 else f"{code}<{nset} characters>;"
        else:
            usage = ""
        out.append({
            "cmd": code,
            "desc": text,
            "usage": usage,
            "read": f"{code};" if nans > 0 else "",
            "values": ZZ_VALUES.get(code, ""),
            "dialect": "zz" if code.startswith("ZZ") else "ts2000",
        })
    out.sort(key=lambda c: c["cmd"])
    return out


# --- Hamlib rotctld (rotators) ----------------------------------------------
ROT_KEYS = [
    ('rot.az', 'Rotator azimuth: the position it reports (read); setting it turns the rotator like rot.target.az', 'degrees', ['rotctld']),
    ('rot.el', 'Rotator elevation: the position it reports (read); setting it turns like rot.target.el', 'degrees', ['rotctld']),
    ('rot.target.az', 'Where the rotator turns to (azimuth); map a knob or the jog wheel here', 'degrees, within rot.min_az..rot.max_az', ['rotctld']),
    ('rot.target.el', 'Where the rotator turns to (elevation)', 'degrees, within rot.min_el..rot.max_el', ['rotctld']),
    ('rot.heading', 'Where the antenna points, as a compass heading whatever way the rotator counts (read only)', 'degrees, 0..360', ['rotctld']),
    ('rot.target.heading', 'Compass heading to turn to, the short way the limits allow; stop = stop', '0..360, stop', ['rotctld']),
    ('rot.stop', 'Stop the rotator; true = stop', 'true/false', ['rotctld']),
    ('rot.park', 'Park the rotator; true = park', 'true/false', ['rotctld']),
    ('rot.move', 'Turn until rot.stop', 'CW, CCW, UP, DOWN', ['rotctld']),
    ('rot.speed', 'Speed for rot.move', '1..100 (default 50)', ['rotctld']),
    ('rot.moving', 'The rotator is turning (read only)', 'true/false', ['rotctld']),
    ('rot.min_az', 'Rotator limits from rotctld or the profile (read only); also rot.max_az, rot.min_el, rot.max_el', 'degrees', ['rotctld']),
]

ROTCTLD = [
    ('P <az> <el>', 'Turn to azimuth and elevation (degrees)', 'p'),
    ('S', 'Stop', ''),
    ('K', 'Park', ''),
    ('M <dir> <speed>', 'Move: dir 2 = up, 4 = down, 8 = CCW, 16 = CW; speed 1..100', ''),
    ('R <what>', 'Reset: 1 = all', ''),
    ('_', 'Rotator model and info', ''),
    ('\\dump_caps', 'Capabilities, including the azimuth and elevation limits', ''),
    ('w <text>', 'Send a command to the rotator controller (e.g. GS-232: w C2)', ''),
]


AG_KEYS = [
    ('rx1.band', 'The band of VFO A, from its frequency (read only): 160m … 10m, 6m, 4m, 2m, 70cm, 23cm; empty outside the bands. Use it in automations and sync rules', 'text', ['tci', 'kenwood', 'rigctld', 'icom']),
    ('port.a.band', 'Antenna Genius port A (radio 1): band by name or id; setting it selects that band by hand. port.b.* = port B', 'e.g. 20m', ['antenna_genius']),
    ('port.a.rx', 'Antenna Genius port A: receive antenna number (0 = none)', 'number', ['antenna_genius']),
    ('port.a.tx', 'Antenna Genius port A: transmit antenna number (0 = none)', 'number', ['antenna_genius']),
    ('port.a.ant', 'Antenna Genius port A: set receive and transmit antenna together', 'number', ['antenna_genius']),
    ('port.a.auto', "Antenna Genius port A: take the band from the radio's band data", 'true/false', ['antenna_genius']),
    ('port.a.tx_on', 'Antenna Genius port A is transmitting (read only)', 'true/false', ['antenna_genius']),
    ('port.a.inhibit', 'Antenna Genius port A is blocked from transmitting (read only)', 'true/false', ['antenna_genius']),
    ('antenna.<n>', 'Name of antenna n of an antenna switch (read only)', 'text', ['antenna_genius', 'antenna_switch']),
    ('port.<n>.ant', 'Antenna switch over MQTT or HTTP: connect radio port n (from 1) to an antenna (from 1, 0 = none)', 'number', ['antenna_switch']),
    ('port.<n>.at', 'Antenna switch over MQTT or HTTP: the antenna port n is on, as reported (read only)', 'number', ['antenna_switch']),
    ('radio1.freq', 'Logger: frequency of radio 1 (read only); radio2.* = second radio (SO2R)', 'Hz', ['logger']),
    ('radio1.tx_freq', 'Logger: transmit frequency of radio 1 (read only)', 'Hz', ['logger']),
    ('radio1.mode', 'Logger: mode of radio 1 (read only)', 'e.g. CW, USB', ['logger']),
    ('radio1.running', 'Logger: radio 1 is running (CQ) rather than search and pounce (read only)', 'true/false', ['logger']),
    ('radio1.transmitting', 'Logger: radio 1 is transmitting (read only)', 'true/false', ['logger']),
    ('radio1.split', 'Logger: radio 1 is in split (read only)', 'true/false', ['logger']),
    ('radio1.antenna', 'Logger: antenna selected for radio 1 (read only)', 'number', ['logger']),
    ('radio1.op', 'Logger: operator call at radio 1 (read only)', 'text', ['logger']),
    ('active_radio', 'Logger: radio that transmits (read only)', '1 or 2', ['logger']),
    ('focus_radio', 'Logger: radio with the keyboard focus (read only)', '1 or 2', ['logger']),
    ('qsos', 'Logger: QSOs logged since ShackHub started (read only)', 'number', ['logger']),
    ('last.call', 'Logger: call of the last logged QSO (read only); also last.band, last.mode, last.grid, last.prefix, last.continent, last.run', 'text', ['logger']),
    ('last.bearing', 'Logger: bearing to the last logged station, from its locator and my_locator (read only)', 'degrees', ['logger']),
    ('entry.call', 'Logger: call being entered (read only); also entry.grid, entry.prefix', 'text', ['logger']),
    ('entry.bearing', 'Logger: bearing to the call being entered, from its locator and my_locator (read only)', 'degrees', ['logger']),
    ('rotor.az', "Logger: heading N1MM Rotor asks for (read only); sync it to a rotator's rot.target.heading", 'degrees', ['logger']),
    ('rotor.stop', 'Logger: N1MM Rotor asked to stop (read only)', 'true/false', ['logger']),
    ('last.call', 'DX cluster: the station spotted last (read only); also last.band, last.spotter, last.comment', 'text', ['dx_cluster']),
    ('last.freq', 'DX cluster: frequency of the latest spot (read only)', 'Hz', ['dx_cluster']),
    ('assign.<radio>', 'Wavelog: the accounts this radio reports to, a comma list (settable at runtime; empty = none)', 'e.g. dl1abc,club', ['wavelog']),
    ('account.<name>.ok', 'Wavelog: the last update to this account worked (read only)', 'true/false', ['wavelog']),
    ('cat_url.<radio>', 'Wavelog: the QSY address of this radio, to enter in Wavelog for v2 keys (read only)', 'URL', ['wavelog']),
    ('qsy', 'Wavelog: the last QSY request from Wavelog (read only)', 'e.g. ftx1 14074000 USB', ['wavelog']),
    ('qso.waiting', 'Wavelog: QSOs not sent yet (read only)', 'number', ['wavelog']),
    ('qso.problem', 'Wavelog: why QSOs are waiting; empty when all is well (read only)', 'text', ['wavelog']),
    ('qso.last', 'Wavelog: the last QSO logged (read only)', 'text', ['wavelog']),
]


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    data = {
        "keys": [{"key": k, "desc": d, "values": v, "kinds": kinds + (["icom"] if k in ICOM_KEYS else [])} for k, d, v, kinds in KEYS]
        + [{"key": k, "desc": d, "values": v, "kinds": kinds} for k, d, v, kinds in ROT_KEYS + AG_KEYS],
        "tci": [{"cmd": c, "args": a, "desc": d, "usage": f"{c}:{a};" if a else f"{c};"} for c, a, d in TCI_CMDS],
        "cat": zz_commands(sys.argv[1]) + (yaesu_commands(sys.argv[2]) if len(sys.argv) > 2 else []),
        "rigctld": [{"cmd": c, "desc": d, "read": r} for c, d, r in RIGCTLD],
        "icom": [{"cmd": c, "desc": d, "read": r, "values": v} for c, d, r, v in ICOM],
        "rotctld": [{"cmd": c, "desc": d, "read": r} for c, d, r in ROTCTLD],
    }
    with open(OUT, "w") as f:
        json.dump(data, f, indent=0, ensure_ascii=False)
        f.write("\n")
    print(f"{OUT}: {len(data['keys'])} keys, {len(data['tci'])} TCI, {len(data['cat'])} CAT, {len(data['rigctld'])} rigctld")


if __name__ == "__main__":
    main()
