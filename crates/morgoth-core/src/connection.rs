//! Connection profiles: what the user edits in the connection manager.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::password::Password;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ConnectionKind {
    /// Standalone server or mongos.
    #[default]
    Standalone,
    /// Replica set (seed list).
    ReplicaSet,
    /// DNS seed list (`mongodb+srv://`).
    Srv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AuthMode {
    #[default]
    None,
    ScramSha256,
    ScramSha1,
    /// Let the server negotiate (SCRAM-SHA-256 / SHA-1).
    Default,
    X509,
    /// LDAP (PLAIN).
    Ldap,
}

impl AuthMode {
    pub const ALL: [AuthMode; 6] = [
        AuthMode::None,
        AuthMode::Default,
        AuthMode::ScramSha256,
        AuthMode::ScramSha1,
        AuthMode::X509,
        AuthMode::Ldap,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AuthMode::None => "None",
            AuthMode::Default => "Basic (negotiate SCRAM)",
            AuthMode::ScramSha256 => "SCRAM-SHA-256",
            AuthMode::ScramSha1 => "SCRAM-SHA-1",
            AuthMode::X509 => "X.509",
            AuthMode::Ldap => "LDAP (PLAIN)",
        }
    }

    fn mechanism(self) -> Option<&'static str> {
        match self {
            AuthMode::ScramSha256 => Some("SCRAM-SHA-256"),
            AuthMode::ScramSha1 => Some("SCRAM-SHA-1"),
            AuthMode::X509 => Some("MONGODB-X509"),
            AuthMode::Ldap => Some("PLAIN"),
            AuthMode::None | AuthMode::Default => None,
        }
    }

    pub fn needs_password(self) -> bool {
        matches!(self, AuthMode::Default | AuthMode::ScramSha256 | AuthMode::ScramSha1 | AuthMode::Ldap)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TlsSettings {
    pub enabled: bool,
    pub allow_invalid_certificates: bool,
    pub allow_invalid_hostnames: bool,
    pub ca_file: String,
    pub cert_key_file: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ReadPref {
    #[default]
    Primary,
    PrimaryPreferred,
    Secondary,
    SecondaryPreferred,
    Nearest,
}

impl ReadPref {
    pub const ALL: [ReadPref; 5] = [
        ReadPref::Primary,
        ReadPref::PrimaryPreferred,
        ReadPref::Secondary,
        ReadPref::SecondaryPreferred,
        ReadPref::Nearest,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            ReadPref::Primary => "primary",
            ReadPref::PrimaryPreferred => "primaryPreferred",
            ReadPref::Secondary => "secondary",
            ReadPref::SecondaryPreferred => "secondaryPreferred",
            ReadPref::Nearest => "nearest",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionProfile {
    pub id: Uuid,
    pub name: String,
    /// When set, `uri` is used verbatim and the structured fields are ignored.
    pub use_uri: bool,
    pub uri: String,

    pub kind: ConnectionKind,
    /// `host:port` entries (for SRV: a single host name).
    pub hosts: Vec<String>,
    pub replica_set: String,
    pub direct_connection: bool,

    pub auth: AuthMode,
    pub username: String,
    pub auth_db: String,
    /// Persist the password in the secrets file.
    pub save_password: bool,
    /// Never written to the profiles file (see [`crate::store`]).
    #[serde(skip)]
    pub password: Password,

    pub tls: TlsSettings,

    pub default_db: String,
    pub app_name: String,
    pub read_preference: ReadPref,
    pub connect_timeout_ms: u32,
    pub server_selection_timeout_ms: u32,
    /// Extra raw URI options, e.g. `w=majority&retryWrites=false`.
    pub extra_options: String,
}

impl Default for ConnectionProfile {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            name: "New Connection".into(),
            use_uri: false,
            uri: String::new(),
            kind: ConnectionKind::Standalone,
            hosts: vec!["localhost:27017".into()],
            replica_set: String::new(),
            direct_connection: false,
            auth: AuthMode::None,
            username: String::new(),
            auth_db: "admin".into(),
            save_password: false,
            password: Password::default(),
            tls: TlsSettings::default(),
            default_db: String::new(),
            app_name: "MorgothStudio".into(),
            read_preference: ReadPref::Primary,
            connect_timeout_ms: 10_000,
            server_selection_timeout_ms: 10_000,
            extra_options: String::new(),
        }
    }
}

/// RFC 3986 percent encoding for the userinfo part of a URI.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl ConnectionProfile {
    /// Build the connection string. With `include_password == false` the
    /// password is replaced by `****` (for display).
    pub fn to_uri(&self, include_password: bool) -> String {
        if self.use_uri {
            return self.inject_password(&self.uri, include_password);
        }
        let scheme = if self.kind == ConnectionKind::Srv { "mongodb+srv" } else { "mongodb" };
        let mut uri = format!("{scheme}://");
        if self.auth != AuthMode::None && !self.username.is_empty() {
            uri.push_str(&percent_encode(&self.username));
            if self.auth.needs_password() && !self.password.is_empty() {
                uri.push(':');
                if include_password {
                    uri.push_str(&percent_encode(&self.password));
                } else {
                    uri.push_str("****");
                }
            }
            uri.push('@');
        }
        let hosts: Vec<&str> = self.hosts.iter().map(|h| h.trim()).filter(|h| !h.is_empty()).collect();
        let hosts = if hosts.is_empty() { vec!["localhost:27017"] } else { hosts };
        if self.kind == ConnectionKind::Srv {
            uri.push_str(hosts[0].split(':').next().unwrap_or(hosts[0]));
        } else if self.kind == ConnectionKind::Standalone {
            uri.push_str(hosts[0]);
        } else {
            uri.push_str(&hosts.join(","));
        }
        uri.push('/');
        uri.push_str(&percent_encode(&self.default_db));

        let mut opts: Vec<String> = Vec::new();
        if self.kind == ConnectionKind::ReplicaSet && !self.replica_set.is_empty() {
            opts.push(format!("replicaSet={}", percent_encode(&self.replica_set)));
        }
        if self.kind == ConnectionKind::Standalone && self.direct_connection {
            opts.push("directConnection=true".into());
        }
        if self.auth != AuthMode::None {
            if let Some(m) = self.auth.mechanism() {
                opts.push(format!("authMechanism={m}"));
            }
            let src = match self.auth {
                AuthMode::X509 => "$external",
                AuthMode::Ldap => "$external",
                _ if self.auth_db.is_empty() => "admin",
                _ => self.auth_db.as_str(),
            };
            opts.push(format!("authSource={}", percent_encode(src)));
        }
        if self.tls.enabled {
            opts.push("tls=true".into());
            if self.tls.allow_invalid_certificates {
                opts.push("tlsAllowInvalidCertificates=true".into());
            }
            if self.tls.allow_invalid_hostnames {
                opts.push("tlsAllowInvalidHostnames=true".into());
            }
            if !self.tls.ca_file.is_empty() {
                opts.push(format!("tlsCAFile={}", percent_encode(&self.tls.ca_file)));
            }
            if !self.tls.cert_key_file.is_empty() {
                opts.push(format!("tlsCertificateKeyFile={}", percent_encode(&self.tls.cert_key_file)));
            }
        }
        if self.read_preference != ReadPref::Primary {
            opts.push(format!("readPreference={}", self.read_preference.as_str()));
        }
        if !self.app_name.is_empty() {
            opts.push(format!("appName={}", percent_encode(&self.app_name)));
        }
        if self.connect_timeout_ms > 0 {
            opts.push(format!("connectTimeoutMS={}", self.connect_timeout_ms));
        }
        if self.server_selection_timeout_ms > 0 {
            opts.push(format!("serverSelectionTimeoutMS={}", self.server_selection_timeout_ms));
        }
        let extra = self.extra_options.trim().trim_start_matches('?').trim_start_matches('&');
        if !extra.is_empty() {
            opts.push(extra.to_string());
        }
        if !opts.is_empty() {
            uri.push('?');
            uri.push_str(&opts.join("&"));
        }
        uri
    }

    /// In URI mode the password may be kept separately from the URI.
    fn inject_password(&self, uri: &str, include: bool) -> String {
        if self.password.is_empty() {
            return uri.to_string();
        }
        let Some((scheme, rest)) = uri.split_once("://") else {
            return uri.to_string();
        };
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let Some(at) = authority.rfind('@') else { return uri.to_string() };
        let userinfo = &authority[..at];
        if userinfo.contains(':') {
            return uri.to_string();
        }
        let pw = if include { percent_encode(&self.password) } else { "****".into() };
        format!("{scheme}://{userinfo}:{pw}{}", &rest[at..])
    }

    /// Fill the structured fields from a connection string (best effort).
    pub fn apply_uri(&mut self, uri: &str) -> Result<(), String> {
        let uri = uri.trim();
        let (scheme, rest) = uri.split_once("://").ok_or("missing scheme (mongodb:// or mongodb+srv://)")?;
        self.kind = match scheme {
            "mongodb" => ConnectionKind::Standalone,
            "mongodb+srv" => ConnectionKind::Srv,
            _ => return Err(format!("unsupported scheme '{scheme}'")),
        };
        let (main, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (authority, db) = main.split_once('/').unwrap_or((main, ""));
        let (userinfo, hosts) = match authority.rfind('@') {
            Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
            None => (None, authority),
        };
        self.auth = AuthMode::None;
        self.username.clear();
        if let Some(ui) = userinfo {
            let (u, p) = ui.split_once(':').unwrap_or((ui, ""));
            self.username = percent_decode(u);
            if !p.is_empty() {
                self.password = percent_decode(p).into();
            }
            self.auth = AuthMode::Default;
        }
        self.hosts = hosts.split(',').map(|s| s.to_string()).filter(|s| !s.is_empty()).collect();
        if self.hosts.len() > 1 && self.kind == ConnectionKind::Standalone {
            self.kind = ConnectionKind::ReplicaSet;
        }
        self.default_db = percent_decode(db);
        self.auth_db = if self.default_db.is_empty() {
            "admin".into()
        } else {
            self.default_db.clone()
        };
        self.tls = TlsSettings {
            enabled: self.kind == ConnectionKind::Srv,
            ..Default::default()
        };
        self.replica_set.clear();
        self.direct_connection = false;
        self.read_preference = ReadPref::Primary;
        let mut extra = Vec::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let val = percent_decode(v);
            match k.to_ascii_lowercase().as_str() {
                "replicaset" => {
                    self.replica_set = val;
                    if self.kind == ConnectionKind::Standalone {
                        self.kind = ConnectionKind::ReplicaSet;
                    }
                }
                "authsource" => self.auth_db = val,
                "authmechanism" => {
                    self.auth = match val.as_str() {
                        "SCRAM-SHA-256" => AuthMode::ScramSha256,
                        "SCRAM-SHA-1" => AuthMode::ScramSha1,
                        "MONGODB-X509" => AuthMode::X509,
                        "PLAIN" => AuthMode::Ldap,
                        _ => {
                            extra.push(pair.to_string());
                            self.auth
                        }
                    }
                }
                "tls" | "ssl" => self.tls.enabled = val == "true",
                "tlsallowinvalidcertificates" | "sslallowinvalidcertificates" => self.tls.allow_invalid_certificates = val == "true",
                "tlsallowinvalidhostnames" | "sslallowinvalidhostnames" => self.tls.allow_invalid_hostnames = val == "true",
                "tlsinsecure" => {
                    self.tls.allow_invalid_certificates = val == "true";
                    self.tls.allow_invalid_hostnames = val == "true";
                }
                "tlscafile" => self.tls.ca_file = val,
                "tlscertificatekeyfile" => self.tls.cert_key_file = val,
                "directconnection" => self.direct_connection = val == "true",
                "appname" => self.app_name = val,
                "connecttimeoutms" => self.connect_timeout_ms = val.parse().unwrap_or(self.connect_timeout_ms),
                "serverselectiontimeoutms" => self.server_selection_timeout_ms = val.parse().unwrap_or(self.server_selection_timeout_ms),
                "readpreference" => self.read_preference = ReadPref::ALL.into_iter().find(|r| r.as_str().eq_ignore_ascii_case(&val)).unwrap_or_default(),
                _ => extra.push(pair.to_string()),
            }
        }
        self.extra_options = extra.join("&");
        Ok(())
    }

    /// In URI mode, move a password written inside the connection string
    /// (`user:secret@host`) to [`Self::password`], so the URI that gets saved
    /// to disk never contains it. Returns true when one was found.
    pub fn take_uri_password(&mut self) -> bool {
        let Some((scheme, rest)) = self.uri.split_once("://") else { return false };
        let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let Some(at) = authority.rfind('@') else { return false };
        let Some((user, pw)) = authority[..at].split_once(':') else { return false };
        let password = Password::from(percent_decode(pw));
        let stripped = format!("{scheme}://{user}{}", &rest[at..]);
        self.uri = stripped;
        self.password = password;
        true
    }

    /// Reject settings that would build a broken or unsafe connection string.
    pub fn validate(&self) -> Result<(), String> {
        if !self.use_uri {
            for h in self.hosts.iter().map(|h| h.trim()).filter(|h| !h.is_empty()) {
                let ok = h
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']' | '%'));
                if !ok {
                    return Err(format!("Invalid host '{h}': use host:port, one per line"));
                }
            }
        }
        let f = UriFacts::parse(&self.to_uri(false));
        if f.mechanism_is_plain() && !f.tls() && !f.all_local() {
            return Err("LDAP (PLAIN) authentication sends the password in clear text: enable TLS to use it with a remote server".into());
        }
        Ok(())
    }

    /// Human-readable risks of the current settings, shown in the editor.
    pub fn security_warnings(&self) -> Vec<String> {
        let f = UriFacts::parse(&self.to_uri(false));
        let mut out = Vec::new();
        if f.tls() {
            let insecure = [
                "tlsinsecure",
                "tlsallowinvalidcertificates",
                "sslallowinvalidcertificates",
                "tlsallowinvalidhostnames",
                "sslallowinvalidhostnames",
            ]
            .iter()
            .any(|k| f.opt(k) == Some("true"));
            if insecure {
                out.push("TLS certificate validation is disabled: a man-in-the-middle could read the traffic and capture credentials.".into());
            }
        } else if !f.all_local() {
            out.push("TLS is off for a remote server: queries and data travel unencrypted.".into());
            if f.mechanism_is_plain() {
                out.push("LDAP (PLAIN) without TLS would send the password in clear text; the connection will be refused.".into());
            }
        }
        out
    }

    /// Short "host:port" summary for the connection list.
    pub fn summary(&self) -> String {
        if self.use_uri {
            let shown = self.to_uri(false);
            return shown.split('?').next().unwrap_or(&shown).to_string();
        }
        let hosts = self.hosts.join(", ");
        match self.kind {
            ConnectionKind::Standalone => hosts,
            ConnectionKind::ReplicaSet => format!("{} [replica set {}]", hosts, self.replica_set),
            ConnectionKind::Srv => format!("{hosts} [SRV]"),
        }
    }
}

/// The parts of a connection string that matter for the security checks.
struct UriFacts {
    srv: bool,
    hosts: Vec<String>,
    /// Lower-cased option names and values, in order.
    opts: Vec<(String, String)>,
}

impl UriFacts {
    fn parse(uri: &str) -> Self {
        let (scheme, rest) = uri.split_once("://").unwrap_or(("mongodb", uri));
        let (main, query) = rest.split_once('?').unwrap_or((rest, ""));
        let authority = main.split('/').next().unwrap_or("");
        let hosts = authority.rsplit('@').next().unwrap_or("");
        Self {
            srv: scheme == "mongodb+srv",
            hosts: hosts.split(',').filter(|h| !h.is_empty()).map(|h| h.to_ascii_lowercase()).collect(),
            opts: query
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let (k, v) = p.split_once('=').unwrap_or((p, ""));
                    (k.to_ascii_lowercase(), percent_decode(v).to_ascii_lowercase())
                })
                .collect(),
        }
    }

    fn opt(&self, key: &str) -> Option<&str> {
        self.opts.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    fn tls(&self) -> bool {
        match self.opt("tls").or_else(|| self.opt("ssl")) {
            Some(v) => v == "true",
            None => self.srv,
        }
    }

    fn mechanism_is_plain(&self) -> bool {
        self.opt("authmechanism") == Some("plain")
    }

    fn all_local(&self) -> bool {
        !self.srv && !self.hosts.is_empty() && self.hosts.iter().all(|h| is_local_host(h))
    }
}

fn is_local_host(h: &str) -> bool {
    if h.ends_with(".sock") || h.contains("%2f") {
        return true; // Unix domain socket
    }
    let name = if let Some(rest) = h.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        h.split(':').next().unwrap_or("")
    };
    name == "localhost" || name.starts_with("127.") || name == "::1"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_password_is_moved_out() {
        let mut p = ConnectionProfile {
            use_uri: true,
            uri: "mongodb://bob:s%3Acret@h1:27017/db?tls=true".into(),
            ..Default::default()
        };
        assert!(p.take_uri_password());
        assert_eq!(p.uri, "mongodb://bob@h1:27017/db?tls=true");
        assert_eq!(p.password, "s:cret");
        assert_eq!(p.to_uri(true), "mongodb://bob:s%3Acret@h1:27017/db?tls=true");
        assert!(!p.take_uri_password());
    }

    #[test]
    fn fields_cannot_inject_options() {
        let p = ConnectionProfile {
            kind: ConnectionKind::ReplicaSet,
            replica_set: "rs0&tlsAllowInvalidCertificates=true".into(),
            default_db: "db?tls=false".into(),
            app_name: String::new(),
            connect_timeout_ms: 0,
            server_selection_timeout_ms: 0,
            ..Default::default()
        };
        let uri = p.to_uri(true);
        assert!(!uri.contains("&tlsAllowInvalidCertificates") && !uri.contains("?tls=false"), "{uri}");
        let bad = ConnectionProfile {
            hosts: vec!["evil/?tls=false".into()],
            ..Default::default()
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn plain_without_tls_is_refused_for_remote_hosts() {
        let mut p = ConnectionProfile {
            auth: AuthMode::Ldap,
            username: "u".into(),
            hosts: vec!["db.example.com:27017".into()],
            ..Default::default()
        };
        assert!(p.validate().is_err());
        assert!(!p.security_warnings().is_empty());
        p.tls.enabled = true;
        assert!(p.validate().is_ok());
        assert!(p.security_warnings().is_empty());
        p.tls.allow_invalid_certificates = true;
        assert_eq!(p.security_warnings().len(), 1);
        p.tls.enabled = false;
        p.hosts = vec!["localhost:27017".into()];
        assert!(p.validate().is_ok());
        assert!(p.security_warnings().is_empty());
    }

    #[test]
    fn extra_options_are_checked_too() {
        let p = ConnectionProfile {
            hosts: vec!["db.example.com".into()],
            tls: TlsSettings {
                enabled: true,
                ..Default::default()
            },
            extra_options: "tlsInsecure=true".into(),
            ..Default::default()
        };
        assert_eq!(p.security_warnings().len(), 1);
        let srv = ConnectionProfile {
            use_uri: true,
            uri: "mongodb+srv://u@cluster.example.net/?tls=false".into(),
            ..Default::default()
        };
        assert!(!srv.security_warnings().is_empty());
    }

    #[test]
    fn builds_basic_uri() {
        let p = ConnectionProfile {
            app_name: String::new(),
            connect_timeout_ms: 0,
            server_selection_timeout_ms: 0,
            ..Default::default()
        };
        assert_eq!(p.to_uri(true), "mongodb://localhost:27017/");
    }

    #[test]
    fn builds_auth_uri() {
        let p = ConnectionProfile {
            auth: AuthMode::ScramSha256,
            username: "user@x".into(),
            password: "p@ss:w/rd".into(),
            app_name: String::new(),
            connect_timeout_ms: 0,
            server_selection_timeout_ms: 0,
            tls: TlsSettings {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            p.to_uri(true),
            "mongodb://user%40x:p%40ss%3Aw%2Frd@localhost:27017/?authMechanism=SCRAM-SHA-256&authSource=admin&tls=true"
        );
        assert!(p.to_uri(false).contains(":****@"));
    }

    #[test]
    fn parse_uri_roundtrip() {
        let mut p = ConnectionProfile::default();
        p.apply_uri("mongodb://bob:s%3Acret@h1:27017,h2:27018/app?replicaSet=rs0&authSource=admin&tls=true&w=majority")
            .unwrap();
        assert_eq!(p.kind, ConnectionKind::ReplicaSet);
        assert_eq!(p.hosts, vec!["h1:27017", "h2:27018"]);
        assert_eq!(p.username, "bob");
        assert_eq!(p.password, "s:cret");
        assert_eq!(p.replica_set, "rs0");
        assert_eq!(p.default_db, "app");
        assert!(p.tls.enabled);
        assert_eq!(p.extra_options, "w=majority");
        let again = p.to_uri(true);
        assert!(again.starts_with("mongodb://bob:s%3Acret@h1:27017,h2:27018/app?replicaSet=rs0"));
    }

    #[test]
    fn uri_mode_password_injection() {
        let p = ConnectionProfile {
            use_uri: true,
            uri: "mongodb://bob@h/db".into(),
            password: "x y".into(),
            ..Default::default()
        };
        assert_eq!(p.to_uri(true), "mongodb://bob:x%20y@h/db");
        assert_eq!(p.to_uri(false), "mongodb://bob:****@h/db");
    }

    #[test]
    fn percent() {
        assert_eq!(percent_decode(&percent_encode("a b@c:d/é")), "a b@c:d/é");
        assert_eq!(percent_decode("%4"), "%4");
    }
}
