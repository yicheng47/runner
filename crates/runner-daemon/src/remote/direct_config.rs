use runner_core::remote::{RouteKind, DEFAULT_DIRECT_PORT};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::Path};

fn default_direct_port() -> u16 {
    DEFAULT_DIRECT_PORT
}

fn default_route_priority() -> Vec<RouteKind> {
    RouteKind::default_priority()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectConfig {
    pub version: u8,
    #[serde(default)]
    pub lan_enabled: bool,
    #[serde(default)]
    pub tailscale_enabled: bool,
    #[serde(default = "default_direct_port")]
    pub direct_port: u16,
    #[serde(default = "default_route_priority")]
    pub route_priority: Vec<RouteKind>,
}

impl Default for DirectConfig {
    fn default() -> Self {
        Self {
            version: 1,
            lan_enabled: false,
            tailscale_enabled: false,
            direct_port: DEFAULT_DIRECT_PORT,
            route_priority: RouteKind::default_priority(),
        }
    }
}

impl DirectConfig {
    /// Read-only inspection used for initial status snapshots without mutating `.bad` files.
    pub fn peek(root: &Path) -> Self {
        let Ok(bytes) = std::fs::read(root.join("remote-direct.json")) else {
            return Self::default();
        };
        match serde_json::from_slice::<Self>(&bytes)
            .ok()
            .filter(|cfg| cfg.version == 1 && cfg.direct_port != 0)
        {
            Some(mut cfg) => {
                // Global route order is fixed to LAN -> Tailscale -> Relay; ignore saved values.
                cfg.route_priority = RouteKind::default_priority();
                cfg
            }
            None => Self::default(),
        }
    }

    #[cfg(test)]
    pub fn load(root: &Path) -> Result<Self, &'static str> {
        Self::load_checked(root).map(|(cfg, _)| cfg)
    }

    pub fn load_checked(root: &Path) -> Result<(Self, bool), &'static str> {
        let path = root.join("remote-direct.json");
        let bad_path = root.join("remote-direct.json.bad");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let has_bad = bad_path.try_exists().unwrap_or(true);
                return Ok((Self::default(), has_bad));
            }
            Err(_) => return Err("Could not read remote-direct.json"),
        };
        let value = serde_json::from_slice::<Self>(&bytes)
            .ok()
            .filter(|cfg| cfg.version == 1 && cfg.direct_port != 0);
        match value {
            Some(mut cfg) => {
                // Global route order is fixed to LAN -> Tailscale -> Relay; ignore saved values.
                cfg.route_priority = RouteKind::default_priority();
                let has_bad = bad_path.try_exists().unwrap_or(true);
                Ok((cfg, has_bad))
            }
            None => {
                log::warn!(
                    "remote: invalid remote-direct.json; preserving as remote-direct.json.bad"
                );
                std::fs::rename(path, &bad_path)
                    .map_err(|_| "Could not preserve invalid remote-direct.json")?;
                Ok((Self::default(), true))
            }
        }
    }

    pub fn save(&self, root: &Path) -> Result<(), &'static str> {
        if self.version != 1 || self.direct_port == 0 {
            return Err("Invalid direct configuration");
        }
        std::fs::create_dir_all(root).map_err(|_| "Could not create remote config directory")?;
        let builder = tempfile::Builder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::PermissionsExt;
            let mut builder = builder;
            builder.permissions(std::fs::Permissions::from_mode(0o600));
            builder
        };
        let mut file = builder
            .tempfile_in(root)
            .map_err(|_| "Could not create remote direct config file")?;
        let mut normalized = self.clone();
        normalized.route_priority = RouteKind::default_priority();
        serde_json::to_writer(&mut file, &normalized)
            .map_err(|_| "Could not serialize remote direct config")?;
        file.flush()
            .map_err(|_| "Could not write remote direct config")?;
        file.as_file()
            .sync_all()
            .map_err(|_| "Could not sync remote direct config")?;
        // Windows refuses to replace a file while anything holds it open.
        let mut attempts = if cfg!(windows) { 50 } else { 1 };
        loop {
            attempts -= 1;
            match file.persist(root.join("remote-direct.json")) {
                Ok(_) => return Ok(()),
                Err(error) if attempts > 0 => {
                    file = error.file;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => return Err("Could not replace remote direct config"),
            }
        }
    }

    pub fn set_lan(&mut self, enabled: bool, port: Option<u16>) -> Result<(), &'static str> {
        if let Some(port) = port {
            if port == 0 {
                return Err("Port must be between 1 and 65535.");
            }
            self.direct_port = port;
        }
        self.lan_enabled = enabled;
        Ok(())
    }

    pub fn set_tailscale(&mut self, enabled: bool, port: Option<u16>) -> Result<(), &'static str> {
        if let Some(port) = port {
            if port == 0 {
                return Err("Port must be between 1 and 65535.");
            }
            self.direct_port = port;
        }
        self.tailscale_enabled = enabled;
        Ok(())
    }

    pub fn set_route_priority(&mut self, order: Vec<RouteKind>) -> Result<(), &'static str> {
        if order.is_empty() {
            return Err("Route priority must include at least one route.");
        }
        self.route_priority = RouteKind::default_priority();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_with_private_permissions_and_preserves_bad_file() {
        let root = tempfile::tempdir().unwrap();
        let initial = DirectConfig::load(root.path()).unwrap();
        assert_eq!(initial, DirectConfig::default());
        assert!(!initial.lan_enabled);
        assert!(!initial.tailscale_enabled);
        assert_eq!(initial.direct_port, DEFAULT_DIRECT_PORT);
        assert_eq!(
            initial.route_priority,
            vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay]
        );

        let mut cfg = initial;
        assert!(cfg.set_lan(true, Some(0)).is_err());
        assert!(cfg.set_tailscale(true, Some(0)).is_err());
        cfg.set_lan(true, Some(41921)).unwrap();
        cfg.set_tailscale(true, Some(41922)).unwrap();
        assert!(cfg.lan_enabled);
        assert!(cfg.tailscale_enabled);
        assert_eq!(cfg.direct_port, 41922);
        cfg.set_route_priority(vec![RouteKind::Relay, RouteKind::Lan])
            .unwrap();
        assert_eq!(cfg.route_priority, RouteKind::default_priority());
        cfg.save(root.path()).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(root.path().join("remote-direct.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }

        let restored = DirectConfig::load(root.path()).unwrap();
        assert_eq!(restored, cfg);

        // An existing saved Relay-first global preference is ignored on both peek and load while
        // preserving direct listener switches and port.
        std::fs::write(
            root.path().join("remote-direct.json"),
            r#"{"version":1,"lan_enabled":true,"tailscale_enabled":true,"direct_port":41922,"route_priority":["relay","tailscale","lan"]}"#,
        )
        .unwrap();
        let peeked = DirectConfig::peek(root.path());
        assert!(peeked.lan_enabled && peeked.tailscale_enabled);
        assert_eq!(peeked.direct_port, 41922);
        assert_eq!(peeked.route_priority, RouteKind::default_priority());
        let loaded = DirectConfig::load(root.path()).unwrap();
        assert_eq!(loaded, peeked);

        for bad in [
            "{",
            r#"{"version":2,"lan_enabled":true,"direct_port":41920}"#,
            r#"{"version":1,"lan_enabled":true,"direct_port":0}"#,
        ] {
            std::fs::write(root.path().join("remote-direct.json"), bad).unwrap();
            assert_eq!(
                DirectConfig::load(root.path()).unwrap(),
                DirectConfig::default()
            );
            assert_eq!(
                std::fs::read_to_string(root.path().join("remote-direct.json.bad")).unwrap(),
                bad
            );
        }
    }
}
