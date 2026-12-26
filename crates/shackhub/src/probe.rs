// SPDX-License-Identifier: GPL-3.0-or-later
//! One-shot connection test for an endpoint, used by the web UI before a
//! radio is added: connect, read the frequency, disconnect.

use futures_util::StreamExt;
use serde::Serialize;
use shackhub_core::config::{Endpoint, KenwoodDialect};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const LIMIT: Duration = Duration::from_secs(5);

#[derive(Serialize, Default)]
pub struct ProbeResult {
    pub ok: bool,
    /// What was found, or why it failed, in words.
    pub detail: String,
    /// VFO A frequency in Hz, when the endpoint reports one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freq: Option<u64>,
}

fn fail(detail: impl Into<String>) -> ProbeResult {
    ProbeResult {
        ok: false,
        detail: detail.into(),
        freq: None,
    }
}

pub async fn probe(ep: &Endpoint) -> ProbeResult {
    match tokio::time::timeout(LIMIT, run(ep)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => fail(e),
        Err(_) => fail(format!(
            "no answer within {} s: check the address, the port and that the program or radio is running",
            LIMIT.as_secs()
        )),
    }
}

async fn run(ep: &Endpoint) -> Result<ProbeResult, String> {
    match ep {
        Endpoint::Tci { url, .. } => tci(url).await,
        Endpoint::Rigctld { address, .. } => rigctld(address).await,
        Endpoint::Rotctld { address, .. } => rotctld(address).await,
        Endpoint::AntennaGenius { address, .. } => antenna_genius(address).await,
        Endpoint::DxCluster { address, .. } => dx_cluster(address).await,
        Endpoint::Logger {
            listen, send_to, ..
        } => logger_udp(&listen.0, send_to.as_deref()).await,
        Endpoint::RigctldServer { listen, .. } => rigctld_server(listen).await,
        Endpoint::Wavelog {
            url,
            accounts,
            insecure,
            ..
        } => wavelog(url, accounts, *insecure).await,
        Endpoint::Kenwood {
            address,
            serial,
            dialect,
            ..
        } => cat(address, serial, *dialect).await,
        Endpoint::Icom {
            address,
            serial,
            civ_address,
            controller,
            ..
        } => civ(address, serial, civ_address, controller).await,
        Endpoint::Mqtt { url, .. } => mqtt(url).await,
        Endpoint::Http {
            base_url,
            username,
            password,
            ..
        } => http(base_url, username, password).await,
        Endpoint::AntennaSwitch(c) if c.is_mqtt() => mqtt(&c.url).await,
        Endpoint::AntennaSwitch(c) => http(&c.url, &c.username, &c.password).await,
    }
}

async fn mqtt(url: &str) -> Result<ProbeResult, String> {
    let addr = mqtt_addr(url)?;
    tcp_reach(&addr).await?;
    Ok(ok(format!("MQTT broker reachable at {addr}"), None))
}

async fn http(
    base_url: &str,
    username: &Option<String>,
    password: &Option<String>,
) -> Result<ProbeResult, String> {
    crate::endpoint_util::ensure_tls();
    let client = reqwest::Client::builder()
        .timeout(LIMIT)
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.get(base_url);
    if let Some(u) = username {
        req = req.basic_auth(u, password.as_deref());
    }
    let r = req
        .send()
        .await
        .map_err(|e| format!("cannot reach {base_url}: {e}"))?;
    Ok(ok(
        format!("{base_url} answers (HTTP {})", r.status().as_u16()),
        None,
    ))
}

fn ok(detail: String, freq: Option<u64>) -> ProbeResult {
    ProbeResult {
        ok: true,
        detail,
        freq,
    }
}

fn explain(what: &str, e: std::io::Error) -> String {
    format!("cannot open {what}: {e}{}", hint(&e))
}

/// A short hint on what to check after a failed connect.
pub fn hint(e: &std::io::Error) -> &'static str {
    use std::io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused => ". Is the program running, and is the port right?",
        TimedOut => ". Is the address right and reachable from here?",
        PermissionDenied => ". Is the port in use by another program?",
        NotFound => ". Is the device plugged in?",
        _ => "",
    }
}

async fn tcp_reach(addr: &str) -> Result<(), String> {
    tokio::net::TcpStream::connect(addr)
        .await
        .map(|_| ())
        .map_err(|e| explain(addr, e))
}

fn mqtt_addr(url: &str) -> Result<String, String> {
    let rest = url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or_default();
    let rest = rest.rsplit('@').next().unwrap_or(rest);
    if rest.is_empty() {
        return Err(format!("no host in '{url}'"));
    }
    Ok(if rest.contains(':') {
        rest.to_string()
    } else {
        format!("{rest}:1883")
    })
}

async fn tci(url: &str) -> Result<ProbeResult, String> {
    let (mut ws, _) = tokio_tungstenite::connect_async(url)
        .await
        .map_err(|e| format!("cannot open {url}: {e}"))?;
    let mut device = String::new();
    let mut freq = None;
    while let Some(msg) = ws.next().await {
        let msg = msg.map_err(|e| e.to_string())?;
        let Ok(text) = msg.to_text() else { continue };
        for cmd in text.split(';') {
            let cmd = cmd.trim();
            let (name, args) = cmd.split_once(':').unwrap_or((cmd, ""));
            match name.to_ascii_lowercase().as_str() {
                "device" => device = args.to_string(),
                "vfo" => {
                    let a: Vec<&str> = args.split(',').collect();
                    if a.len() == 3 && a[0] == "0" && a[1] == "0" {
                        freq = a[2].trim().parse().ok();
                    }
                }
                "ready" => {
                    let _ = ws.close(None).await;
                    let who = if device.is_empty() {
                        "TCI server".into()
                    } else {
                        device
                    };
                    return Ok(ok(format!("{who} answers"), freq));
                }
                _ => {}
            }
        }
    }
    Err("the TCI server closed the connection".into())
}

async fn rigctld(address: &str) -> Result<ProbeResult, String> {
    let s = tokio::net::TcpStream::connect(address)
        .await
        .map_err(|e| explain(address, e))?;
    let (r, mut w) = s.into_split();
    w.write_all(b"f\n").await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(r)
        .read_line(&mut line)
        .await
        .map_err(|e| e.to_string())?;
    let line = line.trim();
    match line.parse::<f64>() {
        Ok(f) => Ok(ok("rigctld answers".into(), Some(f as u64))),
        Err(_) => Err(format!("rigctld answered '{line}' instead of a frequency")),
    }
}

/// Read the Antenna Genius greeting (`V4.0.22 AG`).
async fn antenna_genius(address: &str) -> Result<ProbeResult, String> {
    let s = tokio::net::TcpStream::connect(address)
        .await
        .map_err(|e| explain(address, e))?;
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        BufReader::new(s).read_line(&mut line),
    )
    .await
    .map_err(|_| format!("{address} accepted the connection but sent no greeting"))?
    .map_err(|e| e.to_string())?;
    let line = line.trim();
    match line.strip_prefix('V').and_then(|v| v.split_once(' ')) {
        Some((version, kind)) if kind.starts_with("AG") => Ok(ok(
            format!("Antenna Genius answers (firmware {version})"),
            None,
        )),
        _ => Err(format!(
            "{address} answered '{line}', not like an Antenna Genius (port 9007)"
        )),
    }
}

/// Check every Wavelog account's token: v2 asks `api/v2/token` for its
/// scopes (radio:write is needed), v1 asks `api/auth/<key>` for rw rights.
async fn wavelog(
    url: &str,
    accounts: &std::collections::BTreeMap<String, shackhub_core::config::WavelogAccount>,
    insecure: bool,
) -> Result<ProbeResult, String> {
    use shackhub_core::wavelog as wl;
    crate::endpoint_util::ensure_tls();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .danger_accept_invalid_certs(insecure)
        .build()
        .map_err(|e| e.to_string())?;
    let base = wl::api_base(url);
    let mut good = Vec::new();
    for (name, acc) in accounts {
        let t = acc.token.trim();
        let res = if wl::is_v2(t) {
            let r = client
                .get(format!("{base}/api/v2/token"))
                .bearer_auth(t)
                .send()
                .await
                .map_err(|e| format!("{base}: {e}"))?;
            let code = r.status();
            let body: serde_json::Value =
                serde_json::from_str(&r.text().await.unwrap_or_default()).unwrap_or_default();
            if !code.is_success() {
                Err(format!(
                    "account {name}: Wavelog answered {code} (token wrong, expired or v2 API off?)"
                ))
            } else {
                let scopes: Vec<String> = body["data"]["scopes"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| s.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if scopes.iter().any(|s| s == "radio:write") {
                    let missing: Vec<&str> = ["qso:write", "station:read", "lookup:read"]
                        .into_iter()
                        .filter(|r| !scopes.iter().any(|s| s == r))
                        .collect();
                    if missing.is_empty() {
                        Ok(format!("{name} (v2)"))
                    } else {
                        Ok(format!(
                            "{name} (v2; to log QSOs it also needs {})",
                            missing.join(", ")
                        ))
                    }
                } else {
                    Err(format!(
                        "account {name}: the token lacks the radio:write scope"
                    ))
                }
            }
        } else {
            let r = client
                .get(format!("{base}/api/auth/{t}"))
                .send()
                .await
                .map_err(|e| format!("{base}: {e}"))?;
            let body = r.text().await.unwrap_or_default();
            if !body.contains("<status>Valid</status>") {
                Err(format!(
                    "account {name}: Wavelog does not know this API key"
                ))
            } else if !body.contains("<rights>rw</rights>") {
                Err(format!(
                    "account {name}: the API key is read only; it needs read+write"
                ))
            } else {
                Ok(format!("{name} (v1)"))
            }
        };
        match res {
            Ok(g) => good.push(g),
            Err(e) => return Ok(fail(e)),
        }
    }
    Ok(ok(format!("Wavelog accepts {}", good.join(", ")), None))
}

/// Without a login: a cluster that knows the call already would drop the
/// connection it has.
async fn dx_cluster(address: &str) -> Result<ProbeResult, String> {
    tcp_reach(address).await?;
    Ok(ok(
        format!("DX cluster reachable at {address}; the login is not tested"),
        None,
    ))
}

/// UDP only: check that the ports to listen on can be opened, and that the
/// address for QSOs is known. No test QSO: it would end up in the log.
async fn logger_udp(listen: &[String], send_to: Option<&str>) -> Result<ProbeResult, String> {
    if let Some(to) = send_to {
        let _known = tokio::net::lookup_host(to)
            .await
            .map_err(|e| format!("'{to}' does not work as address:port to send QSOs to: {e}"))?;
        if listen == ["off"] {
            let says = format!("ready to send QSOs to {to}; log one to see if it arrives");
            return Ok(ok(says, None));
        }
    }
    if listen.is_empty() {
        return Err("no UDP address to listen on".into());
    }
    for a in listen {
        let sa: std::net::SocketAddr = a
            .parse()
            .map_err(|_| format!("'{a}' is not an address like 0.0.0.0:12060"))?;
        // The running bridge may already hold the port; that is fine.
        if let Err(e) = std::net::UdpSocket::bind(sa) {
            if e.kind() != std::io::ErrorKind::AddrInUse {
                return Err(format!("cannot listen on UDP {a}: {e}"));
            }
        }
    }
    Ok(ok(
        format!(
            "ready to receive on UDP {}. In N1MM+ turn on Config > Broadcast Data (Radio, Contact, Lookup) to this computer",
            listen.join(", ")
        ),
        None,
    ))
}

/// The CAT proxy's port: free, or answering (the running bridge).
async fn rigctld_server(listen: &str) -> Result<ProbeResult, String> {
    let sa: std::net::SocketAddr = listen
        .parse()
        .map_err(|_| format!("'{listen}' is not an address like 127.0.0.1:4532"))?;
    match std::net::TcpListener::bind(sa) {
        Ok(_) => Ok(ok(
            format!(
                "port free: after saving, point WSJT-X or Log4OM to Hamlib NET rigctl at {listen}"
            ),
            None,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let ask = if sa.ip().is_unspecified() {
                format!("127.0.0.1:{}", sa.port())
            } else {
                listen.to_string()
            };
            match rigctld(&ask).await {
                Ok(r) => Ok(ok(format!("{listen} answers like rigctld"), r.freq)),
                Err(_) => Err(format!(
                    "{listen} is already used by another program (or the radio is not connected yet)"
                )),
            }
        }
        Err(e) => Err(format!("cannot listen on {listen}: {e}")),
    }
}

/// Ask rotctld for the position.
async fn rotctld(address: &str) -> Result<ProbeResult, String> {
    let s = tokio::net::TcpStream::connect(address)
        .await
        .map_err(|e| explain(address, e))?;
    let (r, mut w) = s.into_split();
    w.write_all(b"+p\n").await.map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(r);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        let n = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            reader.read_line(&mut line),
        )
        .await
        .map_err(|_| format!("{address} accepted the connection but did not answer"))?
        .map_err(|e| e.to_string())?;
        if n == 0 || line.starts_with("RPRT") {
            break;
        }
        lines.push(line.trim_end().to_string());
    }
    match shackhub_core::rotctl::parse_position(&lines) {
        Some((az, el)) => Ok(ok(
            format!("rotctld answers: azimuth {az:.0}°, elevation {el:.0}°"),
            None,
        )),
        None => Err(format!(
            "{address} answered '{}' instead of a position; is it rotctld (default port 4533)?",
            lines.join(" ")
        )),
    }
}

async fn cat(
    address: &Option<String>,
    serial: &Option<shackhub_core::config::SerialPort>,
    dialect: KenwoodDialect,
) -> Result<ProbeResult, String> {
    let what = address
        .clone()
        .or_else(|| serial.as_ref().map(|s| s.port.clone()))
        .unwrap_or_default();
    let (mut s, label) = crate::kenwood_client::open(address, serial)
        .await
        .map_err(|e| explain(&what, e))?;
    let (query, prefix) = match dialect {
        KenwoodDialect::Zz => ("ZZFA;", "ZZFA"),
        _ => ("FA;", "FA"),
    };
    s.write_all(query.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        let n = s.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err(format!("{label} closed the connection"));
        }
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf).to_string();
        for reply in text.split(';') {
            if let Some(digits) = reply.trim().strip_prefix(prefix) {
                if let Ok(f) = digits.parse::<u64>() {
                    return Ok(ok(format!("radio answers on {label}"), Some(f)));
                }
            }
            if reply.trim() == "?" {
                return Err(format!(
                    "{label} answered '?;': the radio does not know {query} (wrong CAT dialect?)"
                ));
            }
        }
        if buf.len() > 4096 {
            return Err(format!(
                "{label} sends data, but no answer to {query} (wrong dialect or baud rate?)"
            ));
        }
    }
}

/// Ask an Icom for its frequency over CI-V.
async fn civ(
    address: &Option<String>,
    serial: &Option<shackhub_core::config::SerialPort>,
    civ_address: &str,
    controller: &str,
) -> Result<ProbeResult, String> {
    use shackhub_core::icom;
    let what = address
        .clone()
        .or_else(|| serial.as_ref().map(|s| s.port.clone()))
        .unwrap_or_default();
    let codec = crate::icom_client::codec(&crate::icom_client::IcomSettings {
        address: None,
        serial: None,
        civ_address: civ_address.into(),
        controller: controller.into(),
        max_power_w: 100.0,
        poll_ms: 0,
    });
    let (mut s, label) = crate::kenwood_client::open(address, serial)
        .await
        .map_err(|e| explain(&what, e))?;
    s.write_all(&codec.frame(&[0x03]))
        .await
        .map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 256];
    let mut others = std::collections::BTreeSet::new();
    loop {
        let n = s.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err(format!("{label} closed the connection"));
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some(f) = icom::take_frame(&mut buf) {
            if f.from == codec.controller {
                continue; // our own echo
            }
            if f.from != codec.radio {
                others.insert(f.from);
                continue;
            }
            if let [0x03, data @ ..] = f.body.as_slice() {
                if let Some(hz) = icom::parse_freq(data) {
                    return Ok(ok(
                        format!("radio answers on {label} (CI-V {:02X})", codec.radio),
                        Some(hz),
                    ));
                }
            }
            if f.body == [icom::NG] {
                return Err(format!("{label}: the radio refused the frequency query"));
            }
        }
        if let Some(a) = others.iter().next() {
            return Err(format!(
                "{label}: a radio answers with CI-V address {a:02X}, not {:02X}: set the address to {a:02X}",
                codec.radio
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mqtt_address() {
        assert_eq!(
            mqtt_addr("mqtt://broker.local").unwrap(),
            "broker.local:1883"
        );
        assert_eq!(
            mqtt_addr("mqtt://u:p@10.0.0.2:1884/x").unwrap(),
            "10.0.0.2:1884"
        );
    }

    #[tokio::test]
    async fn cat_probe_reads_frequency() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut b = [0u8; 16];
            let _ = s.read(&mut b).await;
            s.write_all(b"FA014074000;").await.unwrap();
        });
        let ep = Endpoint::Kenwood {
            address: Some(addr),
            serial: None,
            dialect: KenwoodDialect::Yaesu,
            poll_ms: 100,
            commands: vec![],
            audio: None,
            audio_out: None,
        };
        let r = probe(&ep).await;
        assert!(r.ok, "{}", r.detail);
        assert_eq!(r.freq, Some(14_074_000));
    }

    #[tokio::test]
    async fn refused_connection_is_explained() {
        let ep = Endpoint::Rigctld {
            address: "127.0.0.1:1".into(),
            poll_ms: 100,
            commands: vec![],
            audio: None,
            audio_out: None,
        };
        let r = probe(&ep).await;
        assert!(!r.ok);
        assert!(r.detail.contains("refused"), "{}", r.detail);
    }
}
