//! Announces the server on the local network via mDNS / DNS-SD, so that
//! controllers (e.g. a phone app) can find it without typing an address.

use mdns_sd::{ServiceDaemon, ServiceInfo};

/// DNS-SD service type that controllers browse for.
pub const SERVICE_TYPE: &str = "_bards-song._tcp.local.";

/// A live announcement; withdrawn when dropped.
pub struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl std::fmt::Debug for Advertisement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Advertisement")
            .field("fullname", &self.fullname)
            .finish_non_exhaustive()
    }
}

impl Advertisement {
    /// Announces an HTTP server listening on `port` on every local interface.
    ///
    /// TXT records tell clients where the API lives: `api=/api/v1`,
    /// `spec=/api/v1/openapi.json` and the server `version`.
    ///
    /// # Errors
    /// If the mDNS responder cannot be started or the service registered.
    pub fn start(port: u16) -> Result<Self, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        let properties = [
            ("api", "/api/v1"),
            ("spec", "/api/v1/openapi.json"),
            ("version", env!("CARGO_PKG_VERSION")),
        ];
        let service = ServiceInfo::new(
            SERVICE_TYPE,
            "Bard's Song",
            "bards-song.local.",
            (),
            port,
            &properties[..],
        )?
        .enable_addr_auto();
        let fullname = service.get_fullname().to_owned();
        daemon.register(service)?;
        Ok(Self { daemon, fullname })
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}
