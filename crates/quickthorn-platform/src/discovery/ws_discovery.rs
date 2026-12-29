use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quick_xml::events::Event;
use quick_xml::name::{QName, ResolveResult};
use quick_xml::reader::NsReader;

use super::{DiscoveredService, DiscoveryError, DiscoveryProbe, DiscoverySnapshot};

const PUBLICATION_SERVICES_NAMESPACE: &[u8] = b"http://schemas.microsoft.com/windows/pub/2005/07";
const WS_DISCOVERY_NAMESPACE: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery";

pub(super) const WS_DISCOVERY_MAX_DATAGRAM: usize = 32 * 1024;
// Maximum IPv4 UDP payload. Receiving the whole legal datagram avoids
// WSAEMSGSIZE on Windows; Quickthorn still accepts only the smaller limit above.
pub(super) const WS_DISCOVERY_RECEIVE_BUFFER: usize = 65_507;
pub(super) const WS_DISCOVERY_MAX_DATAGRAMS: usize = 128;
pub(super) const WS_DISCOVERY_MAX_MATCHES: usize = 128;
pub(super) const WS_DISCOVERY_MULTICAST_TTL: u32 = 1;
pub(super) const WS_DISCOVERY_DESTINATION: SocketAddrV4 =
    SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 3702);

/// Stable platform service identifier for a Publication Services computer.
pub const SERVICE_TYPE_WSD_COMPUTER: &str = "ws-discovery:pub-computer";

/// IPv4 WS-Discovery probe for Microsoft Publication Services computers.
#[derive(Clone)]
pub struct WsDiscoveryProbe {
    socket_factory: Arc<dyn WsDiscoverySocketFactory>,
}

impl Default for WsDiscoveryProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl WsDiscoveryProbe {
    /// Construct the production UDP probe.
    #[must_use]
    pub fn new() -> Self {
        Self {
            socket_factory: Arc::new(NativeWsDiscoverySocketFactory),
        }
    }

    #[cfg(test)]
    fn with_socket_factory(socket_factory: Arc<dyn WsDiscoverySocketFactory>) -> Self {
        Self { socket_factory }
    }
}

impl DiscoveryProbe for WsDiscoveryProbe {
    fn browse(&self, timeout: Duration) -> DiscoverySnapshot {
        if timeout.is_zero() {
            return DiscoverySnapshot::default();
        }

        let message_id = random_message_id();
        let request = build_ws_discovery_probe(&message_id);
        let outcome =
            exchange_udp_with_factory(request.as_bytes(), timeout, self.socket_factory.as_ref());
        let mut snapshot = DiscoverySnapshot::default();
        for datagram in outcome
            .datagrams
            .into_iter()
            .take(WS_DISCOVERY_MAX_DATAGRAMS)
        {
            let remaining = WS_DISCOVERY_MAX_MATCHES.saturating_sub(snapshot.services.len());
            if remaining == 0 {
                break;
            }
            snapshot.services.extend(
                parse_ws_discovery_response(&datagram.bytes, &message_id, datagram.source)
                    .into_iter()
                    .take(remaining),
            );
        }
        if let Some(reason) = outcome.error {
            snapshot.errors.push(DiscoveryError::BrowseFailed {
                service_type: "ws-discovery".to_string(),
                reason,
            });
        }
        snapshot
    }
}

fn random_message_id() -> String {
    let value = rand::random::<u128>();
    format!(
        "urn:uuid:{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        value >> 96,
        (value >> 80) & 0xffff,
        (value >> 64) & 0xffff,
        (value >> 48) & 0xffff,
        value & 0xffff_ffff_ffff
    )
}

trait WsDiscoverySocketFactory: Send + Sync {
    fn bind(&self) -> io::Result<Box<dyn WsDiscoverySocket>>;
}

trait WsDiscoverySocket: Send + Sync {
    fn set_multicast_ttl_v4(&self, ttl: u32) -> io::Result<()>;
    fn send_to(&self, request: &[u8], destination: SocketAddrV4) -> io::Result<usize>;
    fn set_read_timeout(&self, timeout: Duration) -> io::Result<()>;
    fn recv_from(&self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)>;
}

struct ReceivedDatagram {
    bytes: Vec<u8>,
    source: SocketAddr,
}

#[derive(Default)]
struct TransportOutcome {
    datagrams: Vec<ReceivedDatagram>,
    error: Option<String>,
}

struct NativeWsDiscoverySocketFactory;

impl WsDiscoverySocketFactory for NativeWsDiscoverySocketFactory {
    fn bind(&self) -> io::Result<Box<dyn WsDiscoverySocket>> {
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .map(|socket| Box::new(socket) as Box<dyn WsDiscoverySocket>)
    }
}

impl WsDiscoverySocket for UdpSocket {
    fn set_multicast_ttl_v4(&self, ttl: u32) -> io::Result<()> {
        UdpSocket::set_multicast_ttl_v4(self, ttl)
    }

    fn send_to(&self, request: &[u8], destination: SocketAddrV4) -> io::Result<usize> {
        UdpSocket::send_to(self, request, destination)
    }

    fn set_read_timeout(&self, timeout: Duration) -> io::Result<()> {
        UdpSocket::set_read_timeout(self, Some(timeout))
    }

    fn recv_from(&self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        UdpSocket::recv_from(self, buffer)
    }
}

fn exchange_udp_with_factory(
    request: &[u8],
    timeout: Duration,
    socket_factory: &dyn WsDiscoverySocketFactory,
) -> TransportOutcome {
    let started = Instant::now();
    let socket = match socket_factory.bind() {
        Ok(socket) => socket,
        Err(error) => return failed_transport("socket setup", error),
    };
    if let Err(error) = socket.set_multicast_ttl_v4(WS_DISCOVERY_MULTICAST_TTL) {
        return failed_transport("multicast TTL setup", error);
    }
    match socket.send_to(request, WS_DISCOVERY_DESTINATION) {
        Ok(sent) if sent == request.len() => {}
        Ok(sent) => {
            return TransportOutcome {
                datagrams: Vec::new(),
                error: Some(format!(
                    "probe send was incomplete: sent {sent} of {} bytes",
                    request.len()
                )),
            };
        }
        Err(error) => return failed_transport("probe send", error),
    }

    let mut outcome = TransportOutcome::default();
    let mut buffer = vec![0_u8; WS_DISCOVERY_RECEIVE_BUFFER];
    let mut datagrams_seen = 0_usize;
    while datagrams_seen < WS_DISCOVERY_MAX_DATAGRAMS {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        if let Err(error) = socket.set_read_timeout(remaining) {
            outcome.error = Some(format!("receive deadline setup failed: {error}"));
            break;
        }
        match socket.recv_from(&mut buffer) {
            Ok((length, source)) => {
                datagrams_seen = datagrams_seen.saturating_add(1);
                if length <= WS_DISCOVERY_MAX_DATAGRAM {
                    outcome.datagrams.push(ReceivedDatagram {
                        bytes: buffer[..length].to_vec(),
                        source,
                    });
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(error) => {
                outcome.error = Some(format!("probe receive failed: {error}"));
                break;
            }
        }
    }
    outcome
}

fn failed_transport(operation: &str, error: io::Error) -> TransportOutcome {
    TransportOutcome {
        datagrams: Vec::new(),
        error: Some(format!("{operation} failed: {error}")),
    }
}

pub(super) fn build_ws_discovery_probe(message_id: &str) -> String {
    let message_id = quick_xml::escape::escape(message_id);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
 xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
 xmlns:d="{WS_DISCOVERY_NAMESPACE}"
 xmlns:pub="http://schemas.microsoft.com/windows/pub/2005/07">
 <s:Header>
  <a:Action s:mustUnderstand="1">{WS_DISCOVERY_NAMESPACE}/Probe</a:Action>
  <a:MessageID>{message_id}</a:MessageID>
  <a:ReplyTo><a:Address>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:Address></a:ReplyTo>
  <a:To s:mustUnderstand="1">urn:schemas-xmlsoap-org:ws:2005:04:discovery</a:To>
 </s:Header>
 <s:Body><d:Probe><d:Types>pub:Computer</d:Types></d:Probe></s:Body>
</s:Envelope>"#
    )
}

#[derive(Default)]
struct MatchFields {
    is_publication_computer: bool,
    xaddrs: String,
}

#[derive(Clone, Copy)]
enum TextField {
    RelatesTo,
    Types,
    XAddrs,
}

pub(super) fn parse_ws_discovery_response(
    xml: &[u8],
    expected_message_id: &str,
    source: SocketAddr,
) -> Vec<DiscoveredService> {
    if xml.len() > WS_DISCOVERY_MAX_DATAGRAM {
        return Vec::new();
    }

    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(true);
    let mut depth = 0_usize;
    let mut match_depth = None;
    let mut fields = MatchFields::default();
    let mut text_field = None;
    let mut text = String::new();
    let mut relates_to = String::new();
    let mut services = Vec::new();

    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(_) => return Vec::new(),
        };
        match event {
            Event::Start(start) => {
                depth = depth.saturating_add(1);
                match start.local_name().as_ref() {
                    b"ProbeMatch" if match_depth.is_none() => {
                        match_depth = Some(depth);
                        fields = MatchFields::default();
                    }
                    b"RelatesTo" => begin_text(&mut text_field, &mut text, TextField::RelatesTo),
                    b"Types" if match_depth.is_some() => {
                        begin_text(&mut text_field, &mut text, TextField::Types);
                    }
                    b"XAddrs" if match_depth.is_some() => {
                        begin_text(&mut text_field, &mut text, TextField::XAddrs);
                    }
                    _ => {}
                }
            }
            Event::Text(value) if text_field.is_some() => {
                let Ok(decoded) = value.decode() else {
                    return Vec::new();
                };
                let Ok(unescaped) = quick_xml::escape::unescape(&decoded) else {
                    return Vec::new();
                };
                text.push_str(&unescaped);
            }
            Event::End(end) => {
                match end.local_name().as_ref() {
                    b"RelatesTo" if matches!(text_field, Some(TextField::RelatesTo)) => {
                        relates_to = text.trim().to_string();
                        text_field = None;
                    }
                    b"Types" if matches!(text_field, Some(TextField::Types)) => {
                        fields.is_publication_computer = text.split_whitespace().any(|value| {
                            let (namespace, local_name) =
                                reader.resolver().resolve(QName(value.as_bytes()), false);
                            local_name.as_ref() == b"Computer"
                                && matches!(
                                    namespace,
                                    ResolveResult::Bound(namespace)
                                        if namespace.as_ref() == PUBLICATION_SERVICES_NAMESPACE
                                )
                        });
                        text_field = None;
                    }
                    b"XAddrs" if matches!(text_field, Some(TextField::XAddrs)) => {
                        fields.xaddrs = text.trim().to_string();
                        text_field = None;
                    }
                    b"ProbeMatch" if match_depth == Some(depth) => {
                        if fields.is_publication_computer
                            && services.len() < WS_DISCOVERY_MAX_MATCHES
                        {
                            let host = fields
                                .xaddrs
                                .split_whitespace()
                                .find_map(host_from_http_xaddr)
                                .or_else(|| source_host(source));
                            if let Some(host) = host {
                                services.push(publication_computer(host));
                            }
                        }
                        match_depth = None;
                        fields = MatchFields::default();
                    }
                    _ => {}
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if relates_to == expected_message_id {
        services
    } else {
        Vec::new()
    }
}

fn begin_text(field: &mut Option<TextField>, text: &mut String, next: TextField) {
    *field = Some(next);
    text.clear();
}

fn publication_computer(host: String) -> DiscoveredService {
    DiscoveredService {
        instance_name: host.clone(),
        service_type: SERVICE_TYPE_WSD_COMPUTER.to_string(),
        host,
        port: 445,
        txt: HashMap::from([("provenance".to_string(), "ws-discovery".to_string())]),
    }
}

fn source_host(source: SocketAddr) -> Option<String> {
    (!source.ip().is_unspecified()).then(|| source.ip().to_string())
}

fn host_from_http_xaddr(value: &str) -> Option<String> {
    let (scheme, remainder) = value.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = remainder
        .split(['/', '?', '#'])
        .next()
        .filter(|authority| !authority.is_empty())?;
    if authority.contains('@')
        || authority.chars().any(|character| {
            character.is_whitespace() || character.is_control() || character == '\\'
        })
    {
        return None;
    }

    if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']')?;
        if host.parse::<std::net::Ipv6Addr>().is_err()
            || (!suffix.is_empty() && !suffix.strip_prefix(':').is_some_and(valid_port))
        {
            return None;
        }
        return Some(host.to_string());
    }

    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && valid_port(port) => host,
        Some(_) => return None,
        None => authority,
    };
    valid_dns_or_ipv4_host(host).then(|| host.to_string())
}

fn valid_port(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<u16>().is_ok()
}

fn valid_dns_or_ipv4_host(host: &str) -> bool {
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    if host
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return false;
    }

    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && label
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && label
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct SocketObservations {
        binds: usize,
        ttls: Vec<u32>,
        destinations: Vec<SocketAddrV4>,
        read_timeouts: Vec<Duration>,
        receive_buffer_capacities: Vec<usize>,
        recv_calls: usize,
    }

    enum SocketStep {
        Bytes(Vec<u8>, SocketAddr),
        RelatedComputer(String, SocketAddr),
        Error(io::ErrorKind),
    }

    struct ScriptedSocketFactory {
        steps: Arc<Mutex<VecDeque<SocketStep>>>,
        observations: Arc<Mutex<SocketObservations>>,
    }

    impl WsDiscoverySocketFactory for ScriptedSocketFactory {
        fn bind(&self) -> io::Result<Box<dyn WsDiscoverySocket>> {
            self.observations
                .lock()
                .expect("socket observation lock")
                .binds += 1;
            Ok(Box::new(ScriptedSocket {
                steps: Arc::clone(&self.steps),
                observations: Arc::clone(&self.observations),
                message_id: Mutex::new(None),
            }))
        }
    }

    struct ScriptedSocket {
        steps: Arc<Mutex<VecDeque<SocketStep>>>,
        observations: Arc<Mutex<SocketObservations>>,
        message_id: Mutex<Option<String>>,
    }

    impl WsDiscoverySocket for ScriptedSocket {
        fn set_multicast_ttl_v4(&self, ttl: u32) -> io::Result<()> {
            self.observations
                .lock()
                .expect("socket observation lock")
                .ttls
                .push(ttl);
            Ok(())
        }

        fn send_to(&self, request: &[u8], destination: SocketAddrV4) -> io::Result<usize> {
            let request = std::str::from_utf8(request)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            let message_id = request
                .split_once("<a:MessageID>")
                .and_then(|(_, rest)| rest.split_once("</a:MessageID>"))
                .map(|(message_id, _)| message_id.to_string())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing message id"))?;
            *self.message_id.lock().expect("message id lock") = Some(message_id);
            self.observations
                .lock()
                .expect("socket observation lock")
                .destinations
                .push(destination);
            Ok(request.len())
        }

        fn set_read_timeout(&self, timeout: Duration) -> io::Result<()> {
            self.observations
                .lock()
                .expect("socket observation lock")
                .read_timeouts
                .push(timeout);
            Ok(())
        }

        fn recv_from(&self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
            let mut observations = self.observations.lock().expect("socket observation lock");
            observations.recv_calls += 1;
            observations.receive_buffer_capacities.push(buffer.len());
            drop(observations);
            let step = self
                .steps
                .lock()
                .expect("socket steps lock")
                .pop_front()
                .unwrap_or(SocketStep::Error(io::ErrorKind::TimedOut));
            let (bytes, source) = match step {
                SocketStep::Bytes(bytes, source) => (bytes, source),
                SocketStep::RelatedComputer(host, source) => {
                    let message_id = self
                        .message_id
                        .lock()
                        .expect("message id lock")
                        .clone()
                        .expect("probe request stores message id");
                    (related_computer_response(&message_id, &host), source)
                }
                SocketStep::Error(kind) => return Err(io::Error::new(kind, "scripted receive")),
            };
            let copied = bytes.len().min(buffer.len());
            buffer[..copied].copy_from_slice(&bytes[..copied]);
            Ok((copied, source))
        }
    }

    fn related_computer_response(message_id: &str, host: &str) -> Vec<u8> {
        format!(
            r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
                xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
                xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"
                xmlns:pub="http://schemas.microsoft.com/windows/pub/2005/07">
              <s:Header><a:RelatesTo>{message_id}</a:RelatesTo></s:Header>
              <s:Body><d:ProbeMatches><d:ProbeMatch>
                <d:Types>pub:Computer</d:Types>
                <d:XAddrs>http://{host}/wsd</d:XAddrs>
              </d:ProbeMatch></d:ProbeMatches></s:Body>
            </s:Envelope>"#
        )
        .into_bytes()
    }

    #[test]
    fn ws_udp_loop_applies_bounds_and_preserves_data_before_receive_error() {
        let source = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 9)), 3702);
        let steps = Arc::new(Mutex::new(VecDeque::from([
            SocketStep::Bytes(vec![b'x'; WS_DISCOVERY_MAX_DATAGRAM + 1], source),
            SocketStep::RelatedComputer("desktop.local".to_string(), source),
            SocketStep::Error(io::ErrorKind::ConnectionReset),
        ])));
        let observations = Arc::new(Mutex::new(SocketObservations::default()));
        let probe = WsDiscoveryProbe::with_socket_factory(Arc::new(ScriptedSocketFactory {
            steps,
            observations: Arc::clone(&observations),
        }));
        let timeout = Duration::from_secs(5);

        let snapshot = probe.browse(timeout);

        assert_eq!(snapshot.services.len(), 1);
        assert_eq!(snapshot.services[0].host, "desktop.local");
        assert_eq!(snapshot.errors.len(), 1);
        assert!(snapshot.errors[0].to_string().contains("scripted receive"));

        let observations = observations.lock().expect("socket observation lock");
        assert_eq!(observations.binds, 1);
        assert_eq!(observations.ttls, vec![1]);
        assert_eq!(observations.destinations, vec![WS_DISCOVERY_DESTINATION]);
        assert_eq!(observations.recv_calls, 3);
        assert_eq!(WS_DISCOVERY_RECEIVE_BUFFER, 65_507);
        assert!(observations
            .receive_buffer_capacities
            .iter()
            .all(|capacity| *capacity == WS_DISCOVERY_RECEIVE_BUFFER));
        assert_eq!(observations.read_timeouts.len(), 3);
        assert!(observations
            .read_timeouts
            .iter()
            .all(|remaining| !remaining.is_zero() && *remaining <= timeout));
    }

    #[test]
    fn ws_udp_loop_stops_after_the_datagram_cap() {
        let source = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3702);
        let steps = Arc::new(Mutex::new(
            (0..(WS_DISCOVERY_MAX_DATAGRAMS + 1))
                .map(|_| SocketStep::Bytes(b"not xml".to_vec(), source))
                .collect::<VecDeque<_>>(),
        ));
        let observations = Arc::new(Mutex::new(SocketObservations::default()));
        let probe = WsDiscoveryProbe::with_socket_factory(Arc::new(ScriptedSocketFactory {
            steps: Arc::clone(&steps),
            observations: Arc::clone(&observations),
        }));

        let snapshot = probe.browse(Duration::from_secs(5));

        assert!(snapshot.services.is_empty());
        assert!(snapshot.errors.is_empty());
        assert_eq!(
            observations
                .lock()
                .expect("socket observation lock")
                .recv_calls,
            WS_DISCOVERY_MAX_DATAGRAMS
        );
        assert_eq!(steps.lock().expect("socket steps lock").len(), 1);
    }

    #[test]
    fn ws_xaddr_authority_accepts_valid_dns_ipv4_and_ipv6_hosts() {
        assert_eq!(
            host_from_http_xaddr("https://desktop-01.office.local:5357/wsd"),
            Some("desktop-01.office.local".to_string())
        );
        assert_eq!(
            host_from_http_xaddr("http://192.0.2.10:65535/wsd"),
            Some("192.0.2.10".to_string())
        );
        assert_eq!(
            host_from_http_xaddr("http://[2001:db8::10]:5357/wsd"),
            Some("2001:db8::10".to_string())
        );
    }

    #[test]
    fn ws_xaddr_authority_rejects_hostile_or_malformed_values() {
        for value in [
            "http://desktop.local:/wsd",
            "http://desktop.local:65536/wsd",
            "http://desktop.local:+80/wsd",
            "http://[desktop.local]:5357/wsd",
            "http://[2001:db8::10/wsd",
            "http://[2001:db8::10]junk/wsd",
            "http://user@desktop.local/wsd",
            "http://-desktop.local/wsd",
            "http://desktop-.local/wsd",
            "http://desktop..local/wsd",
            "http://desk_top.local/wsd",
            "http://999.0.2.10/wsd",
            "http://desk top.local/wsd",
            "http://desk\n.local/wsd",
            "http://desk%00.local/wsd",
        ] {
            assert_eq!(
                host_from_http_xaddr(value),
                None,
                "malformed authority should fall back to datagram source: {value:?}"
            );
        }
    }
}
