use super::{canonical_origin, valid_fingerprint, RouteKind, Secret, DEFAULT_ORIGIN};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::{fmt, net::IpAddr};
use url::Url;
use zeroize::Zeroizing;

pub const DEFAULT_DIRECT_PORT: u16 = 41920;
pub const PAIRING_URI_VERSION: u8 = 1;
pub const PAIRING_SECRET_MIN_BYTES: usize = 16;
pub const PAIRING_SECRET_MAX_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingUriError {
    InvalidFormat,
    UnsupportedVersion,
    InvalidFingerprint,
    InvalidSecret,
    MissingRoute,
    InvalidName,
    InvalidLanAddress,
    InvalidTailscaleAddress,
    InvalidPort,
    InvalidRelayHostId,
    InvalidOrigin,
    DuplicateParameter,
    QrEncode,
}

impl PairingUriError {
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidFormat => "Enter a valid runner://pair link.",
            Self::UnsupportedVersion => "This pairing link uses an unsupported version.",
            Self::InvalidFingerprint => "This pairing link has an invalid host fingerprint.",
            Self::InvalidSecret => "This pairing link has an invalid pairing secret.",
            Self::MissingRoute => "This pairing link does not include any connection route.",
            Self::InvalidName => "This pairing link has an invalid computer name.",
            Self::InvalidLanAddress => "This pairing link has an invalid local network address.",
            Self::InvalidTailscaleAddress => "This pairing link has an invalid Tailscale address.",
            Self::InvalidPort => "This pairing link has an invalid port.",
            Self::InvalidRelayHostId => "This pairing link has an invalid relay host ID.",
            Self::InvalidOrigin => "This pairing link has an invalid relay service origin.",
            Self::DuplicateParameter => "This pairing link has duplicate parameters.",
            Self::QrEncode => "Could not encode the pairing link as a QR code.",
        }
    }
}

impl fmt::Display for PairingUriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for PairingUriError {}

#[derive(Clone)]
pub struct PairingLink {
    pub fingerprint: String,
    pub secret: Secret,
    pub name: Option<String>,
    pub lan: Option<String>,
    pub tailscale: Option<String>,
    pub port: u16,
    pub relay_host_id: Option<String>,
    pub origin: String,
}

impl PartialEq for PairingLink {
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
            && self.secret.0 == other.secret.0
            && self.name == other.name
            && self.lan == other.lan
            && self.tailscale == other.tailscale
            && self.port == other.port
            && self.relay_host_id == other.relay_host_id
            && self.origin == other.origin
    }
}

impl Eq for PairingLink {}

impl fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingLink")
            .field("fingerprint", &self.fingerprint)
            .field("secret", &"[redacted]")
            .field("name", &self.name)
            .field("lan", &self.lan)
            .field("tailscale", &self.tailscale)
            .field("port", &self.port)
            .field("relay_host_id", &self.relay_host_id)
            .field("origin", &self.origin)
            .finish()
    }
}

impl PairingLink {
    pub fn routes(&self) -> Vec<RouteKind> {
        let mut routes = Vec::new();
        if self.lan.is_some() {
            routes.push(RouteKind::Lan);
        }
        if self.tailscale.is_some() {
            routes.push(RouteKind::Tailscale);
        }
        if self.relay_host_id.is_some() {
            routes.push(RouteKind::Relay);
        }
        routes
    }

    pub fn encode(&self) -> Result<Secret, PairingUriError> {
        let fp_hex = compact_fingerprint(&self.fingerprint)?;
        validate_secret(&self.secret.0)?;
        if self.port == 0 {
            return Err(PairingUriError::InvalidPort);
        }
        if self.lan.is_none() && self.tailscale.is_none() && self.relay_host_id.is_none() {
            return Err(PairingUriError::MissingRoute);
        }
        let origin = canonical_origin(&self.origin).map_err(|_| PairingUriError::InvalidOrigin)?;
        if let Some(name) = &self.name {
            validate_name(name)?;
        }
        if let Some(lan) = &self.lan {
            validate_lan(lan)?;
        }
        if let Some(ts) = &self.tailscale {
            validate_tailscale(ts)?;
        }
        if let Some(relay) = &self.relay_host_id {
            validate_relay_host_id(relay)?;
        }

        let mut uri = String::from("runner://pair?v=1");
        append_param(&mut uri, "fp", &fp_hex);
        append_param(&mut uri, "k", &self.secret.0);
        if let Some(name) = &self.name {
            append_param(&mut uri, "n", name);
        }
        if let Some(lan) = &self.lan {
            append_param(&mut uri, "lan", lan);
        }
        if let Some(ts) = &self.tailscale {
            append_param(&mut uri, "ts", ts);
        }
        if self.port != DEFAULT_DIRECT_PORT {
            append_param(&mut uri, "p", &self.port.to_string());
        }
        if let Some(relay) = &self.relay_host_id {
            append_param(&mut uri, "r", relay);
        }
        if origin != DEFAULT_ORIGIN {
            append_param(&mut uri, "o", &origin);
        }
        Ok(Secret(uri))
    }

    pub fn parse(input: &str) -> Result<Self, PairingUriError> {
        if input.is_empty() || input.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(PairingUriError::InvalidFormat);
        }
        let url = Url::parse(input).map_err(|_| PairingUriError::InvalidFormat)?;
        if url.scheme() != "runner"
            || url.host_str() != Some("pair")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || !url.path().is_empty()
            || url.fragment().is_some()
            || url.query().is_none()
        {
            return Err(PairingUriError::InvalidFormat);
        }

        let mut version: Option<String> = None;
        let mut fp: Option<String> = None;
        let mut secret: Option<Secret> = None;
        let mut name: Option<String> = None;
        let mut lan: Option<String> = None;
        let mut tailscale: Option<String> = None;
        let mut port: Option<u16> = None;
        let mut relay_host_id: Option<String> = None;
        let mut origin: Option<String> = None;

        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "v" => set_once(&mut version, value.into_owned())?,
                "fp" => set_once(&mut fp, expand_fingerprint(&value)?)?,
                "k" => {
                    validate_secret(&value)?;
                    set_once(&mut secret, Secret(value.into_owned()))?;
                }
                "n" => {
                    validate_name(&value)?;
                    set_once(&mut name, value.into_owned())?;
                }
                "lan" => {
                    validate_lan(&value)?;
                    set_once(&mut lan, value.into_owned())?;
                }
                "ts" => {
                    validate_tailscale(&value)?;
                    set_once(&mut tailscale, value.into_owned())?;
                }
                "p" => {
                    let parsed = parse_port(&value)?;
                    set_once(&mut port, parsed)?;
                }
                "r" => {
                    validate_relay_host_id(&value)?;
                    set_once(&mut relay_host_id, value.into_owned())?;
                }
                "o" => {
                    let canonical =
                        canonical_origin(&value).map_err(|_| PairingUriError::InvalidOrigin)?;
                    set_once(&mut origin, canonical)?;
                }
                _ => {}
            }
        }

        match version.as_deref() {
            Some("1") => {}
            Some(_) => return Err(PairingUriError::UnsupportedVersion),
            None => return Err(PairingUriError::InvalidFormat),
        }
        let fingerprint = fp.ok_or(PairingUriError::InvalidFingerprint)?;
        let secret = secret.ok_or(PairingUriError::InvalidSecret)?;
        if lan.is_none() && tailscale.is_none() && relay_host_id.is_none() {
            return Err(PairingUriError::MissingRoute);
        }

        Ok(Self {
            fingerprint,
            secret,
            name,
            lan,
            tailscale,
            port: port.unwrap_or(DEFAULT_DIRECT_PORT),
            relay_host_id,
            origin: origin.unwrap_or_else(|| DEFAULT_ORIGIN.to_owned()),
        })
    }

    pub fn qr_matrix(&self) -> Result<QrMatrix, PairingUriError> {
        let encoded = self.encode()?;
        qr_matrix(&encoded.0)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub size: usize,
    pub modules: Vec<bool>,
}

impl fmt::Debug for QrMatrix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QrMatrix")
            .field("size", &self.size)
            .field("modules", &"[redacted]")
            .finish()
    }
}

impl QrMatrix {
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }
}

pub fn qr_matrix(data: &str) -> Result<QrMatrix, PairingUriError> {
    let code = qrcode::QrCode::with_error_correction_level(data.as_bytes(), qrcode::EcLevel::M)
        .map_err(|_| PairingUriError::QrEncode)?;
    let size = code.width();
    let modules = code
        .to_colors()
        .into_iter()
        .map(|color| matches!(color, qrcode::Color::Dark))
        .collect();
    Ok(QrMatrix { size, modules })
}

fn set_once<T>(slot: &mut Option<T>, value: T) -> Result<(), PairingUriError> {
    if slot.is_some() {
        return Err(PairingUriError::DuplicateParameter);
    }
    *slot = Some(value);
    Ok(())
}

// Percent-encode using RFC 3986 unreserved bytes (using %20, not +) so both Rust url::Url
// and Swift URLComponents on iOS decode host names identically.
fn append_param(uri: &mut String, key: &str, value: &str) {
    uri.push('&');
    uri.push_str(key);
    uri.push('=');
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            uri.push(byte as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            uri.push('%');
            uri.push(HEX[(byte >> 4) as usize] as char);
            uri.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
}

fn compact_fingerprint(value: &str) -> Result<String, PairingUriError> {
    if !valid_fingerprint(value) {
        return Err(PairingUriError::InvalidFingerprint);
    }
    Ok(value
        .bytes()
        .filter(|&b| b != b' ')
        .map(char::from)
        .collect())
}

fn expand_fingerprint(hex: &str) -> Result<String, PairingUriError> {
    if hex.len() != 20
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(PairingUriError::InvalidFingerprint);
    }
    let bytes = hex.as_bytes();
    let mut formatted = String::with_capacity(24);
    for (index, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        if index > 0 {
            formatted.push(' ');
        }
        formatted.push_str(std::str::from_utf8(chunk).expect("validated ASCII hex"));
    }
    debug_assert!(valid_fingerprint(&formatted));
    Ok(formatted)
}

fn validate_secret(value: &str) -> Result<(), PairingUriError> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(PairingUriError::InvalidSecret);
    }
    let decoded = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(value)
            .map_err(|_| PairingUriError::InvalidSecret)?,
    );
    if !(PAIRING_SECRET_MIN_BYTES..=PAIRING_SECRET_MAX_BYTES).contains(&decoded.len()) {
        return Err(PairingUriError::InvalidSecret);
    }
    Ok(())
}

fn validate_name(value: &str) -> Result<(), PairingUriError> {
    if value.is_empty() || value.len() > 255 || value.chars().any(|c| c.is_control()) {
        return Err(PairingUriError::InvalidName);
    }
    Ok(())
}

fn validate_lan(value: &str) -> Result<(), PairingUriError> {
    value
        .parse::<IpAddr>()
        .map_err(|_| PairingUriError::InvalidLanAddress)?;
    Ok(())
}

fn validate_tailscale(value: &str) -> Result<(), PairingUriError> {
    if value.is_empty() || value.len() > 253 {
        return Err(PairingUriError::InvalidTailscaleAddress);
    }
    if value.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    if value.starts_with('.') || value.ends_with('.') {
        return Err(PairingUriError::InvalidTailscaleAddress);
    }
    for label in value.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(PairingUriError::InvalidTailscaleAddress);
        }
    }
    Ok(())
}

fn parse_port(value: &str) -> Result<u16, PairingUriError> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PairingUriError::InvalidPort);
    }
    let port: u16 = value.parse().map_err(|_| PairingUriError::InvalidPort)?;
    if port == 0 || value != port.to_string() {
        return Err(PairingUriError::InvalidPort);
    }
    Ok(port)
}

fn validate_relay_host_id(value: &str) -> Result<(), PairingUriError> {
    if value.is_empty()
        || !value.bytes().all(|b| b.is_ascii_digit())
        || value.parse::<u64>().is_err()
    {
        return Err(PairingUriError::InvalidRelayHostId);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "300c 9c96 03b9 2a4b 39ed";
    const FP_HEX: &str = "300c9c9603b92a4b39ed";

    fn secret_16() -> Secret {
        Secret(URL_SAFE_NO_PAD.encode([0x42u8; 16]))
    }

    fn base_relay_link() -> PairingLink {
        PairingLink {
            fingerprint: FP.into(),
            secret: secret_16(),
            name: None,
            lan: None,
            tailscale: None,
            port: DEFAULT_DIRECT_PORT,
            relay_host_id: Some("7383920468475904".into()),
            origin: DEFAULT_ORIGIN.into(),
        }
    }

    #[test]
    fn round_trips_minimal_and_full_links_with_default_omission() {
        let minimal = base_relay_link();
        let encoded = minimal.encode().unwrap();
        assert_eq!(
            encoded.0,
            format!(
                "runner://pair?v=1&fp={FP_HEX}&k={}&r=7383920468475904",
                minimal.secret.0
            )
        );
        assert!(!encoded.0.contains("&p="));
        assert!(!encoded.0.contains("&o="));
        assert!(!encoded.0.contains("&n="));
        assert_eq!(PairingLink::parse(&encoded.0).unwrap(), minimal);
        assert_eq!(minimal.routes(), vec![RouteKind::Relay]);

        let full = PairingLink {
            fingerprint: FP.into(),
            secret: Secret(URL_SAFE_NO_PAD.encode([0xabu8; 64])),
            name: Some("Mac Studio + C++ 主机".into()),
            lan: Some("192.168.1.42".into()),
            tailscale: Some("mac-studio.tail1a2b.ts.net".into()),
            port: 41921,
            relay_host_id: Some("42".into()),
            origin: "https://relay.example.com".into(),
        };
        let encoded_full = full.encode().unwrap();
        assert!(encoded_full
            .0
            .contains("&n=Mac%20Studio%20%2B%20C%2B%2B%20"));
        assert!(encoded_full.0.contains("&lan=192.168.1.42"));
        assert!(encoded_full.0.contains("&ts=mac-studio.tail1a2b.ts.net"));
        assert!(encoded_full.0.contains("&p=41921"));
        assert!(encoded_full.0.contains("&r=42"));
        assert!(encoded_full
            .0
            .contains("&o=https%3A%2F%2Frelay.example.com"));
        let parsed = PairingLink::parse(&encoded_full.0).unwrap();
        assert_eq!(parsed, full);
        assert_eq!(
            parsed.routes(),
            vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay]
        );
    }

    #[test]
    fn round_trips_every_optional_field_independently() {
        let cases = [
            PairingLink {
                name: Some("Studio".into()),
                ..base_relay_link()
            },
            PairingLink {
                lan: Some("10.0.0.5".into()),
                relay_host_id: None,
                ..base_relay_link()
            },
            PairingLink {
                tailscale: Some("100.88.14.2".into()),
                relay_host_id: None,
                ..base_relay_link()
            },
            PairingLink {
                tailscale: Some("fd7a:115c:a1e0::1".into()),
                relay_host_id: None,
                ..base_relay_link()
            },
            PairingLink {
                lan: Some("192.168.1.10".into()),
                port: 50000,
                relay_host_id: None,
                ..base_relay_link()
            },
            PairingLink {
                origin: "http://127.0.0.1:8080".into(),
                ..base_relay_link()
            },
        ];
        for link in cases {
            let encoded = link.encode().unwrap();
            let parsed = PairingLink::parse(&encoded.0).unwrap();
            assert_eq!(parsed, link);
        }
    }

    #[test]
    fn debug_and_errors_redact_secret() {
        let link = base_relay_link();
        let canary = link.secret.0.clone();
        let debug = format!("{link:?}");
        assert!(!debug.contains(&canary));
        assert!(debug.contains("[redacted]"));

        let bad_uri = format!("runner://pair?v=2&fp={FP_HEX}&k={canary}&r=42");
        let err = PairingLink::parse(&bad_uri).unwrap_err();
        assert!(!err.to_string().contains(&canary));
        assert!(!format!("{err:?}").contains(&canary));
    }

    #[test]
    fn enforces_every_parse_rule() {
        let k = secret_16().0.clone();
        let short_k = URL_SAFE_NO_PAD.encode([1u8; 15]);
        let long_k = URL_SAFE_NO_PAD.encode([1u8; 65]);
        let padded_k = format!("{}==", URL_SAFE_NO_PAD.encode([1u8; 16]));
        let std_b64_k = base64::engine::general_purpose::STANDARD_NO_PAD.encode([0xfbu8; 16]);

        let invalid = [
            // Scheme / host / path / fragment / userinfo / control chars
            (
                format!("https://pair?v=1&fp={FP_HEX}&k={k}&r=42"),
                PairingUriError::InvalidFormat,
            ),
            (
                format!("runner://other?v=1&fp={FP_HEX}&k={k}&r=42"),
                PairingUriError::InvalidFormat,
            ),
            (
                format!("runner://pair/extra?v=1&fp={FP_HEX}&k={k}&r=42"),
                PairingUriError::InvalidFormat,
            ),
            (
                format!("runner://pair:41920?v=1&fp={FP_HEX}&k={k}&r=42"),
                PairingUriError::InvalidFormat,
            ),
            (
                format!("runner://user@pair?v=1&fp={FP_HEX}&k={k}&r=42"),
                PairingUriError::InvalidFormat,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42#frag"),
                PairingUriError::InvalidFormat,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42\n"),
                PairingUriError::InvalidFormat,
            ),
            // Version
            (
                format!("runner://pair?fp={FP_HEX}&k={k}&r=42"),
                PairingUriError::InvalidFormat,
            ),
            (
                format!("runner://pair?v=2&fp={FP_HEX}&k={k}&r=42"),
                PairingUriError::UnsupportedVersion,
            ),
            // Fingerprint
            (
                format!("runner://pair?v=1&k={k}&r=42"),
                PairingUriError::InvalidFingerprint,
            ),
            (
                format!("runner://pair?v=1&fp=300C9C9603B92A4B39ED&k={k}&r=42"),
                PairingUriError::InvalidFingerprint,
            ),
            (
                format!("runner://pair?v=1&fp=300c9c96&k={k}&r=42"),
                PairingUriError::InvalidFingerprint,
            ),
            (
                format!("runner://pair?v=1&fp=300c%209c96%2003b9%202a4b%2039ed&k={k}&r=42"),
                PairingUriError::InvalidFingerprint,
            ),
            // Secret
            (
                format!("runner://pair?v=1&fp={FP_HEX}&r=42"),
                PairingUriError::InvalidSecret,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={short_k}&r=42"),
                PairingUriError::InvalidSecret,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={long_k}&r=42"),
                PairingUriError::InvalidSecret,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={padded_k}&r=42"),
                PairingUriError::InvalidSecret,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={std_b64_k}&r=42"),
                PairingUriError::InvalidSecret,
            ),
            // Missing route
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}"),
                PairingUriError::MissingRoute,
            ),
            // Port
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42&p=0"),
                PairingUriError::InvalidPort,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42&p=70000"),
                PairingUriError::InvalidPort,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42&p=041920"),
                PairingUriError::InvalidPort,
            ),
            // Origin
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42&o=http://example.com"),
                PairingUriError::InvalidOrigin,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42&o=https://example.com/path"),
                PairingUriError::InvalidOrigin,
            ),
            // LAN / TS / Relay / Name / Duplicates
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&lan=not-an-ip"),
                PairingUriError::InvalidLanAddress,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&ts=bad host!"),
                PairingUriError::InvalidTailscaleAddress,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=abc"),
                PairingUriError::InvalidRelayHostId,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42&n="),
                PairingUriError::InvalidName,
            ),
            (
                format!("runner://pair?v=1&fp={FP_HEX}&k={k}&r=42&r=43"),
                PairingUriError::DuplicateParameter,
            ),
        ];

        for (uri, expected) in invalid {
            assert_eq!(PairingLink::parse(&uri), Err(expected), "{uri}");
        }
    }

    #[test]
    fn qr_matrix_builds_square_module_grid() {
        let link = base_relay_link();
        let encoded = link.encode().unwrap();
        let matrix = qr_matrix(&encoded.0).unwrap();
        assert!(matrix.size >= 21);
        assert_eq!(matrix.modules.len(), matrix.size * matrix.size);
        let debug = format!("{matrix:?}");
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains("true") && !debug.contains("false"));
        // Top-left finder pattern starts with a dark border at (0, 0).
        assert!(matrix.is_dark(0, 0));
        assert!(!matrix.is_dark(matrix.size, 0));
        assert_eq!(link.qr_matrix().unwrap(), matrix);
    }
}
