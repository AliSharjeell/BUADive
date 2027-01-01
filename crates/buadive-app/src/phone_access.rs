//! Phone access: lets iPhones pair from Settings and reach `remote.rs` over the local network.
//!
//! A second listener serves the same API as `remote.json` does, over TLS 1.3 and with its own key.
//! It runs only while the switch in Settings is on. The QR code carries the addresses, the
//! certificate's fingerprint and a code that works once. The phone trades that code for the key.
//! The switch, key and certificate live in `phone.json`, which only the owner can read.

use crate::mcp::constant_time_eq;
use crate::remote::{self, Access, Host, Remote, Reply};
use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use buadive_core::AppConfig;
use parking_lot::Mutex;
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::rustls::{self, pki_types::PrivateKeyDer, ServerConfig};
use tokio_rustls::TlsAcceptor;

const PORT: u16 = 47847;
const PAIR_PATH: &str = "/v1/pair";
const CODE_LIFE: Duration = Duration::from_secs(120);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Counted before the handshake, so strangers on the network can't pile up work.
const MAX_CONNECTIONS: usize = 32;
/// So one device can't shut the others out.
const MAX_PER_DEVICE: usize = 12;

/// What the Phone page shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    Off,
    On,
    Pairing { link: String, expires: SystemTime, tailscale: bool },
    Connected,
    Expired,
    Problem(Problem),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Problem {
    /// No private address a phone could reach.
    NoNetwork,
    PortInUse,
    /// `phone.json` exists but can't be used. It stays as it is until the user resets it.
    Damaged,
    CannotStart(String),
    /// The switch is off now, but the file still says on.
    OffNotSaved,
    /// Phones are cut off now, but the file still holds their key.
    DisconnectNotSaved,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Saved {
    on: bool,
    key: String,
    certificate: String,
    private_key: String,
}

struct Code {
    code: String,
    expires: SystemTime,
    mac_name: String,
}

/// The running listener. Ending `accepting` closes the port and every connection.
struct Open {
    access: Arc<Access>,
    remote: Arc<Remote>,
    fingerprint: String,
    accepting: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    /// The settings as the user wants them, even when the last save failed.
    saved: Option<Saved>,
    open: Option<Open>,
    code: Option<Code>,
}

pub(crate) struct PhoneAccess {
    host: Arc<Host>,
    path: PathBuf,
    port: u16,
    interfaces: fn() -> Vec<(String, Ipv4Addr)>,
    /// Held through each change, so two can't overlap.
    changing: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
    state: watch::Sender<State>,
}

impl PhoneAccess {
    pub(crate) fn new(host: Arc<Host>) -> Arc<Self> {
        Self::with(host, AppConfig::config_path().with_file_name("phone.json"), PORT, interfaces)
    }

    fn with(host: Arc<Host>, path: PathBuf, port: u16, interfaces: fn() -> Vec<(String, Ipv4Addr)>) -> Arc<Self> {
        Arc::new(Self {
            host,
            path,
            port,
            interfaces,
            changing: tokio::sync::Mutex::new(()),
            inner: Mutex::default(),
            state: watch::Sender::new(State::Off),
        })
    }

    pub(crate) fn state(&self) -> State {
        self.state.borrow().clone()
    }

    pub(crate) fn changes(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }

    /// Whether a paired phone's task is running or waiting.
    pub(crate) fn busy(&self) -> bool {
        self.inner.lock().open.as_ref().is_some_and(|o| o.remote.busy_for(&o.access))
    }

    /// Picks up where the last run left off.
    pub(crate) async fn start(self: Arc<Self>) {
        let _changing = self.changing.lock().await;
        match load(&self.path) {
            Ok(None) => {}
            Ok(Some(saved)) => {
                let on = saved.on;
                self.inner.lock().saved = Some(saved);
                if on {
                    self.open().await;
                }
            }
            Err(e) => self.damaged(&e),
        }
    }

    pub(crate) async fn turn_on(self: Arc<Self>) {
        let _changing = self.changing.lock().await;
        if self.inner.lock().open.is_some() {
            return;
        }
        let known = self.inner.lock().saved.clone();
        let saved = match known.map_or_else(|| load(&self.path), |saved| Ok(Some(saved))) {
            Ok(saved) => saved,
            Err(e) => return self.damaged(&e),
        };
        self.save_and_open(saved).await;
    }

    pub(crate) async fn turn_off(self: Arc<Self>) {
        let _changing = self.changing.lock().await;
        self.close().await;
        let saved = {
            let mut inner = self.inner.lock();
            inner.saved.as_mut().map(|saved| {
                saved.on = false;
                saved.clone()
            })
        };
        match saved.map_or(Ok(()), |saved| save(&self.path, &saved)) {
            Ok(()) => self.show(State::Off),
            Err(e) => {
                tracing::warn!("phone access is off, but that was not saved: {e:#}");
                self.show(State::Problem(Problem::OffNotSaved));
            }
        }
    }

    /// Cuts every phone off at once, then opens again under a new key.
    pub(crate) async fn disconnect(self: Arc<Self>) {
        let _changing = self.changing.lock().await;
        self.close().await;
        let saved = {
            let mut inner = self.inner.lock();
            let Some(saved) = inner.saved.as_mut() else { return };
            saved.key = secret();
            saved.clone()
        };
        if let Err(e) = save(&self.path, &saved) {
            tracing::warn!("phones are disconnected, but that was not saved: {e:#}");
            return self.show(State::Problem(Problem::DisconnectNotSaved));
        }
        tracing::info!("phones disconnected");
        self.open().await;
    }

    /// Replaces a damaged file. Phones have to pair again.
    pub(crate) async fn reset(self: Arc<Self>) {
        let _changing = self.changing.lock().await;
        self.close().await;
        self.save_and_open(None).await;
    }

    /// Repeats whatever the problem on the page interrupted.
    pub(crate) async fn try_again(self: Arc<Self>) {
        let State::Problem(problem) = self.state() else { return };
        match problem {
            Problem::NoNetwork => self.new_code().await,
            Problem::PortInUse | Problem::CannotStart(_) | Problem::Damaged => self.turn_on().await,
            Problem::OffNotSaved => self.turn_off().await,
            Problem::DisconnectNotSaved => self.disconnect().await,
        }
    }

    /// Shows a new code. Any earlier one stops working.
    pub(crate) async fn new_code(self: Arc<Self>) {
        let _changing = self.changing.lock().await;
        let (local_name, mac_name) = tokio::join!(computer_name("LocalHostName"), computer_name("ComputerName"));
        let found = addresses((self.interfaces)());
        let (code, expires) = (secret(), SystemTime::now() + CODE_LIFE);
        {
            let mut inner = self.inner.lock();
            inner.code = None;
            let Some(open) = &inner.open else { return };
            if found.is_empty() {
                return self.show(State::Problem(Problem::NoNetwork));
            }
            let hosts: Vec<String> =
                local_name.map(|n| format!("{n}.local")).into_iter().chain(found.iter().map(Ipv4Addr::to_string)).collect();
            let link = link(&hosts, self.port, &open.fingerprint, &code);
            let mac_name = mac_name.unwrap_or_else(|| "Mac".into());
            inner.code = Some(Code { code: code.clone(), expires, mac_name });
            self.show(State::Pairing { link, expires, tailscale: found.iter().any(is_tailscale) });
        }
        let this = Arc::downgrade(&self);
        tokio::spawn(async move {
            // The clock is checked each second because timers stop while the Mac sleeps.
            while SystemTime::now() < expires {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if let Some(this) = this.upgrade() {
                this.expire(&code);
            }
        });
    }

    /// Leaves the code, or the message after it, and cancels a code still in use.
    pub(crate) fn done(&self) {
        let mut inner = self.inner.lock();
        inner.code = None;
        if inner.open.is_some() {
            self.show(State::On);
        }
    }

    fn expire(&self, code: &str) {
        let mut inner = self.inner.lock();
        if inner.code.as_ref().is_some_and(|c| c.code == code) {
            inner.code = None;
            self.show(State::Expired);
        }
    }

    fn show(&self, state: State) {
        self.state.send_replace(state);
    }

    fn damaged(&self, e: &anyhow::Error) {
        tracing::warn!("phone access is off: {e:#}");
        self.show(State::Problem(Problem::Damaged));
    }

    /// Saves before going live, so a key that works is always one that lasts.
    async fn save_and_open(self: &Arc<Self>, saved: Option<Saved>) {
        let saved = saved.map_or_else(Saved::new, Ok).and_then(|mut saved| {
            saved.on = true;
            save(&self.path, &saved).context("Cannot save phone.json")?;
            Ok(saved)
        });
        match saved {
            Ok(saved) => {
                self.inner.lock().saved = Some(saved);
                self.open().await;
            }
            Err(e) => self.show(State::Problem(Problem::CannotStart(format!("{e:#}")))),
        }
    }

    async fn open(self: &Arc<Self>) {
        match self.listen().await {
            Ok(()) => self.show(State::On),
            Err(e) => {
                tracing::warn!("phone access did not start: {e:#}");
                let in_use = e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::AddrInUse);
                self.show(State::Problem(if in_use { Problem::PortInUse } else { Problem::CannotStart(format!("{e:#}")) }));
            }
        }
    }

    async fn listen(self: &Arc<Self>) -> Result<()> {
        let saved = self.inner.lock().saved.clone().ok_or_else(|| anyhow!("Phone access is not set up"))?;
        let (tls, fingerprint) = saved.tls()?;
        let remote = self.host.remote()?;
        let listener = bind(self.port).await?;
        tracing::info!("phone access listening on port {}", self.port);
        let access = Access::new(saved.key);
        let accepting = tokio::spawn(accept(
            listener,
            TlsAcceptor::from(Arc::new(tls)),
            Arc::downgrade(self),
            Arc::clone(&remote),
            Arc::clone(&access),
        ));
        self.inner.lock().open = Some(Open { access, remote, fingerprint, accepting });
        Ok(())
    }

    /// Refuses the key first, then ends the phones' work and their connections.
    async fn close(&self) {
        let open = {
            let mut inner = self.inner.lock();
            inner.code = None;
            inner.open.take()
        };
        if let Some(open) = open {
            open.access.revoke();
            open.remote.cut_off(&open.access);
            open.accepting.abort();
            let _ = open.accepting.await;
        }
    }

    /// Trades a code for the key, once.
    fn pair(&self, access: &Access, body: &Value) -> Reply {
        let given = body["code"].as_str().unwrap_or_default();
        let mut inner = self.inner.lock();
        let right = inner
            .code
            .as_ref()
            .is_some_and(|c| SystemTime::now() < c.expires && constant_time_eq(given.as_bytes(), c.code.as_bytes()));
        if !access.live() || !right {
            return Reply::error("403 Forbidden", "This code expired or was already used");
        }
        let name = inner.code.take().map(|c| c.mac_name);
        self.show(State::Connected);
        tracing::info!("a phone paired");
        Reply::ok(json!({ "key": access.key, "name": name }))
    }
}

/// A program being started holds copies of this app's sockets for a few milliseconds, so a port
/// that was just closed can still look taken.
async fn bind(port: u16) -> std::io::Result<TcpListener> {
    for _ in 0..10 {
        match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => tokio::time::sleep(Duration::from_millis(20)).await,
            bound => return bound,
        }
    }
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
}

async fn accept(
    listener: TcpListener,
    tls: TlsAcceptor,
    phones: Weak<PhoneAccess>,
    remote: Arc<Remote>,
    access: Arc<Access>,
) {
    let mut connections = JoinSet::new();
    let mut open: Vec<(IpAddr, Weak<()>)> = Vec::new();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("phone access accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        while connections.try_join_next().is_some() {}
        open.retain(|(_, held)| held.strong_count() > 0);
        let Ok(from) = stream.peer_addr().map(|a| a.ip()) else { continue };
        if !has_room(&open, from) || !from_nearby(&stream) {
            continue;
        }
        let held_open = Arc::new(());
        open.push((from, Arc::downgrade(&held_open)));
        let (tls, phones, remote, access) = (tls.clone(), phones.clone(), Arc::clone(&remote), Arc::clone(&access));
        connections.spawn(async move {
            let _held_open = held_open;
            let Ok(Ok(stream)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, tls.accept(stream)).await else { return };
            let (phones, remote, held) = (&phones, &remote, &access);
            remote::serve(stream, held, Some(PAIR_PATH), |path, body| async move {
                match phones.upgrade() {
                    Some(phones) if path == PAIR_PATH => Ok(phones.pair(held, &body)),
                    _ => remote::route(remote, held, &path, body).await,
                }
            })
            .await;
        });
    }
}

fn has_room(open: &[(IpAddr, Weak<()>)], from: IpAddr) -> bool {
    open.len() < MAX_CONNECTIONS && open.iter().filter(|(ip, _)| *ip == from).count() < MAX_PER_DEVICE
}

fn from_nearby(stream: &TcpStream) -> bool {
    match (stream.peer_addr().map(|a| a.ip()), stream.local_addr().map(|a| a.ip())) {
        (Ok(IpAddr::V4(from)), Ok(IpAddr::V4(to))) => nearby(from, to),
        _ => false,
    }
}

/// Carriers use Tailscale's range too, so it counts only on the Mac's own address in that range.
fn nearby(from: Ipv4Addr, to: Ipv4Addr) -> bool {
    from.is_loopback() || from.is_private() || from.is_link_local() || (is_tailscale(&from) && is_tailscale(&to))
}

/// 100.64.0.0/10
fn is_tailscale(ip: &Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// Up to two Wi-Fi or Ethernet addresses, then Tailscale's. Virtual machines and other VPNs have
/// private addresses too, and a phone can't reach those.
fn addresses(interfaces: Vec<(String, Ipv4Addr)>) -> Vec<Ipv4Addr> {
    let local = interfaces.iter().filter(|(name, ip)| name.starts_with("en") && ip.is_private()).take(2);
    let tailscale = interfaces.iter().filter(|(name, ip)| name.starts_with("utun") && is_tailscale(ip)).take(1);
    local.chain(tailscale).map(|(_, ip)| *ip).collect()
}

fn interfaces() -> Vec<(String, Ipv4Addr)> {
    let mut found = Vec::new();
    let mut first: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: on success `first` heads a list that stays valid until `freeifaddrs`. Names are C
    // strings, and an address tagged AF_INET is a `sockaddr_in`.
    unsafe {
        if libc::getifaddrs(&mut first) != 0 {
            return found;
        }
        let mut next = first;
        while let Some(entry) = next.as_ref() {
            next = entry.ifa_next;
            let up = entry.ifa_flags & libc::IFF_RUNNING as u32 != 0;
            if up && !entry.ifa_addr.is_null() && i32::from((*entry.ifa_addr).sa_family) == libc::AF_INET {
                let address = entry.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned();
                let name = std::ffi::CStr::from_ptr(entry.ifa_name).to_string_lossy().into_owned();
                found.push((name, Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr))));
            }
        }
        libc::freeifaddrs(first);
    }
    found
}

async fn computer_name(kind: &str) -> Option<String> {
    let output = tokio::process::Command::new("/usr/sbin/scutil").args(["--get", kind]).output().await.ok()?;
    let name = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (output.status.success() && !name.is_empty()).then_some(name)
}

fn link(hosts: &[String], port: u16, fingerprint: &str, code: &str) -> String {
    format!("diveremote://pair?v=2&h={}&p={port}&f={fingerprint}&c={code}", hosts.join(","))
}

pub(crate) fn qr(link: &str) -> Option<qrcodegen::QrCode> {
    qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Medium).ok()
}

/// rustls prefers aws-lc for its post-quantum key exchange, but that needs a C toolchain to build.
#[allow(deprecated)]
fn crypto() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn secret() -> String {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).expect("the system has no randomness");
    URL_SAFE_NO_PAD.encode(bytes)
}

impl Saved {
    fn new() -> Result<Self> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        // The name is the same on every Mac, so the certificate says nothing about its owner.
        let mut params = rcgen::CertificateParams::new(vec!["buadive.local".to_string()])?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.distinguished_name.push(rcgen::DnType::CommonName, "BUA Dive");
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        params.not_after = rcgen::date_time_ymd(2046, 1, 1);
        Ok(Self {
            on: false,
            key: secret(),
            certificate: URL_SAFE_NO_PAD.encode(params.self_signed(&key)?.der()),
            private_key: URL_SAFE_NO_PAD.encode(key.serialize_der()),
        })
    }

    /// The TLS setup, and the fingerprint phones check.
    fn tls(&self) -> Result<(ServerConfig, String)> {
        let certificate = URL_SAFE_NO_PAD.decode(&self.certificate)?;
        let fingerprint = URL_SAFE_NO_PAD.encode(Sha256::digest(&certificate));
        let private_key = PrivateKeyDer::try_from(URL_SAFE_NO_PAD.decode(&self.private_key)?).map_err(|e| anyhow!(e))?;
        let config = ServerConfig::builder_with_provider(Arc::new(crypto()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![certificate.into()], private_key)?;
        Ok((config, fingerprint))
    }
}

fn load(path: &Path) -> Result<Option<Saved>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("Cannot read phone.json"),
    };
    let saved: Saved = serde_json::from_slice(&bytes).map_err(|_| anyhow!("phone.json is damaged"))?;
    anyhow::ensure!(saved.key.len() >= 32, "The key in phone.json is too short");
    saved.tls().map_err(|_| anyhow!("The certificate in phone.json is damaged"))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).context("Cannot make phone.json private")?;
    Ok(Some(saved))
}

/// The temporary file starts out readable only by the owner, and keeps that when it is renamed.
fn save(path: &Path, saved: &Saved) -> Result<()> {
    let dir = path.parent().ok_or_else(|| anyhow!("phone.json has no folder"))?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, saved)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::remote::tests::test_host;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use tokio_rustls::rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
    use tokio_rustls::{client::TlsStream, TlsConnector};

    /// Checks the fingerprint, as the phone does.
    #[derive(Debug)]
    struct Pinned(String);

    impl ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            cert: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            if URL_SAFE_NO_PAD.encode(Sha256::digest(cert)) == self.0 {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General("another Mac".into()))
            }
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            unreachable!("TLS 1.3 only")
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(message, cert, dss, &crypto().signature_verification_algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ECDSA_NISTP256_SHA256]
        }
    }

    fn home_wifi() -> Vec<(String, Ipv4Addr)> {
        vec![("en0".into(), Ipv4Addr::new(192, 168, 1, 5))]
    }

    fn cellular_only() -> Vec<(String, Ipv4Addr)> {
        vec![("en0".into(), Ipv4Addr::new(169, 254, 3, 4)), ("en1".into(), Ipv4Addr::new(8, 8, 8, 8))]
    }

    #[test]
    fn one_device_cannot_take_every_connection() {
        let held = Arc::new(());
        let ip = |last| IpAddr::from([192, 168, 1, last]);
        let mut open = vec![(ip(9), Arc::downgrade(&held)); MAX_PER_DEVICE];
        assert!(!has_room(&open, ip(9)));
        assert!(has_room(&open, ip(10)));
        open.extend((20..40).map(|last| (ip(last), Arc::downgrade(&held))));
        assert!(!has_room(&open, ip(10)));
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port()
    }

    pub(crate) fn phones_in(dir: &tempfile::TempDir) -> Arc<PhoneAccess> {
        PhoneAccess::with(test_host(), dir.path().join("phone.json"), free_port(), home_wifi)
    }

    /// Leaves a phone's task waiting.
    pub(crate) fn queue_task(phones: &PhoneAccess) {
        let inner = phones.inner.lock();
        let open = inner.open.as_ref().unwrap();
        crate::remote::tests::queue_task(&open.remote, &open.access);
    }

    async fn connect(phones: &PhoneAccess, fingerprint: &str) -> std::io::Result<TlsStream<TcpStream>> {
        let config = ClientConfig::builder_with_provider(Arc::new(crypto()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(fingerprint.into())))
            .with_no_client_auth();
        let stream = TcpStream::connect(("127.0.0.1", phones.port)).await?;
        TlsConnector::from(Arc::new(config)).connect("buadive.local".try_into().unwrap(), stream).await
    }

    fn fingerprint(phones: &PhoneAccess) -> String {
        phones.inner.lock().saved.as_ref().unwrap().tls().unwrap().1
    }

    /// The status code and body of one request.
    async fn ask(phones: &PhoneAccess, path: &str, key: &str, body: Value) -> (u16, Value) {
        let mut stream = connect(phones, &fingerprint(phones)).await.unwrap();
        let body = body.to_string();
        let auth = if key.is_empty() { String::new() } else { format!("Authorization: Bearer {key}\r\n") };
        let request = format!("POST {path} HTTP/1.1\r\nHost: mac\r\n{auth}Content-Length: {}\r\n\r\n{body}", body.len());
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply).await;
        let reply = String::from_utf8(reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(body).unwrap())
    }

    async fn status(phones: &PhoneAccess, key: &str) -> u16 {
        ask(phones, "/v1/run/status", key, json!({})).await.0
    }

    async fn shown_code(phones: &Arc<PhoneAccess>) -> String {
        Arc::clone(phones).new_code().await;
        let State::Pairing { link, .. } = phones.state() else { panic!("no code: {:?}", phones.state()) };
        link.split("&c=").nth(1).unwrap().to_string()
    }

    async fn pair(phones: &PhoneAccess, code: &str) -> (u16, Value) {
        ask(phones, PAIR_PATH, "", json!({ "code": code })).await
    }

    fn is_open(port: u16) -> bool {
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    }

    /// Allows for the delay `bind` describes.
    fn closed(port: u16) -> bool {
        (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            !is_open(port)
        })
    }

    #[tokio::test]
    async fn a_code_gives_one_phone_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        Arc::clone(&phones).turn_on().await;
        assert_eq!(phones.state(), State::On);
        let code = shown_code(&phones).await;
        assert_eq!(pair(&phones, "wrong").await.0, 403);
        let (code_status, reply) = pair(&phones, &code).await;
        assert_eq!(code_status, 200);
        assert_eq!(phones.state(), State::Connected);
        assert!(reply["name"].as_str().is_some_and(|n| !n.is_empty()));
        let key = reply["key"].as_str().unwrap();
        assert_eq!(status(&phones, key).await, 200);
        assert_eq!(status(&phones, "").await, 401);
        // The listener from remote.json has its own key, which is no use here.
        assert_eq!(status(&phones, &secret()).await, 401);
        assert_eq!(pair(&phones, &code).await.0, 403);
    }

    #[tokio::test]
    async fn replaced_cancelled_and_expired_codes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        Arc::clone(&phones).turn_on().await;
        let replaced = shown_code(&phones).await;
        let cancelled = shown_code(&phones).await;
        assert_eq!(pair(&phones, &replaced).await.0, 403);
        phones.done();
        assert_eq!(phones.state(), State::On);
        assert_eq!(pair(&phones, &cancelled).await.0, 403);
        let expired = shown_code(&phones).await;
        phones.inner.lock().code.as_mut().unwrap().expires = SystemTime::now();
        assert_eq!(pair(&phones, &expired).await.0, 403);
        phones.expire(&cancelled);
        assert!(matches!(phones.state(), State::Pairing { .. }));
        phones.expire(&expired);
        assert_eq!(phones.state(), State::Expired);
    }

    #[tokio::test]
    async fn the_phone_notices_another_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        Arc::clone(&phones).turn_on().await;
        assert!(connect(&phones, &secret()).await.is_err());
    }

    #[tokio::test]
    async fn disconnecting_ends_the_old_key_and_open_connections() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        Arc::clone(&phones).turn_on().await;
        let code = shown_code(&phones).await;
        let old = phones.inner.lock().saved.clone().unwrap();
        let mut waiting = connect(&phones, &fingerprint(&phones)).await.unwrap();
        Arc::clone(&phones).disconnect().await;
        let closed = tokio::time::timeout(Duration::from_secs(2), waiting.read(&mut [0; 1])).await.unwrap();
        assert!(!matches!(closed, Ok(n) if n > 0));
        assert_eq!(phones.state(), State::On);
        assert_eq!(status(&phones, &old.key).await, 401);
        assert_eq!(pair(&phones, &code).await.0, 403);
        let new = load(&phones.path).unwrap().unwrap();
        assert_eq!(new.certificate, old.certificate);
        assert_eq!(status(&phones, &new.key).await, 200);
    }

    #[tokio::test]
    async fn a_disconnect_that_cannot_be_saved_stays_closed() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        Arc::clone(&phones).turn_on().await;
        let old = phones.inner.lock().saved.clone().unwrap().key;
        let lock = |mode| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        lock(0o500);
        Arc::clone(&phones).disconnect().await;
        assert_eq!(phones.state(), State::Problem(Problem::DisconnectNotSaved));
        assert!(closed(phones.port));
        lock(0o700);
        // Switching off and on must not bring the old key back either.
        Arc::clone(&phones).turn_off().await;
        Arc::clone(&phones).turn_on().await;
        assert_eq!(status(&phones, &old).await, 401);
        lock(0o500);
        Arc::clone(&phones).disconnect().await;
        lock(0o700);
        Arc::clone(&phones).try_again().await;
        assert_eq!(phones.state(), State::On);
        assert_eq!(status(&phones, &old).await, 401);
    }

    #[tokio::test]
    async fn the_switch_opens_and_closes_the_port_and_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        Arc::clone(&phones).start().await;
        assert_eq!(phones.state(), State::Off);
        assert!(closed(phones.port) && !phones.path.exists());
        Arc::clone(&phones).turn_on().await;
        assert!(is_open(phones.port));
        let (first, mode) = (fingerprint(&phones), |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777);
        assert_eq!(mode(&phones.path), 0o600);
        Arc::clone(&phones).turn_off().await;
        assert_eq!(phones.state(), State::Off);
        assert!(closed(phones.port));
        Arc::clone(&phones).turn_on().await;
        assert!(is_open(phones.port));
        Arc::clone(&phones).close().await;

        std::fs::set_permissions(&phones.path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let next = phones_in(&dir);
        Arc::clone(&next).start().await;
        assert_eq!((next.state(), fingerprint(&next)), (State::On, first));
        assert_eq!(mode(&next.path), 0o600);
    }

    #[tokio::test]
    async fn a_damaged_file_is_reported_and_kept_until_reset() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        std::fs::write(&phones.path, "{ \"on\": tr").unwrap();
        Arc::clone(&phones).start().await;
        assert_eq!(phones.state(), State::Problem(Problem::Damaged));
        Arc::clone(&phones).turn_off().await;
        Arc::clone(&phones).turn_on().await;
        assert_eq!(phones.state(), State::Problem(Problem::Damaged));
        assert_eq!(std::fs::read_to_string(&phones.path).unwrap(), "{ \"on\": tr");
        assert!(closed(phones.port));
        Arc::clone(&phones).reset().await;
        assert_eq!(phones.state(), State::On);
    }

    #[tokio::test]
    async fn a_busy_port_is_reported_and_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let phones = phones_in(&dir);
        let other = std::net::TcpListener::bind(("0.0.0.0", phones.port)).unwrap();
        Arc::clone(&phones).turn_on().await;
        assert_eq!(phones.state(), State::Problem(Problem::PortInUse));
        drop(other);
        Arc::clone(&phones).try_again().await;
        assert_eq!(phones.state(), State::On);
    }

    #[tokio::test]
    async fn no_code_without_an_address_a_phone_can_reach() {
        let dir = tempfile::tempdir().unwrap();
        let phones = PhoneAccess::with(test_host(), dir.path().join("phone.json"), free_port(), cellular_only);
        Arc::clone(&phones).turn_on().await;
        Arc::clone(&phones).new_code().await;
        assert_eq!(phones.state(), State::Problem(Problem::NoNetwork));
        assert!(phones.inner.lock().code.is_none());
        phones.done();
        assert_eq!(phones.state(), State::On);
    }

    #[test]
    fn only_nearby_senders_are_welcome() {
        let (wifi, tailscale) = (Ipv4Addr::new(192, 168, 1, 2), Ipv4Addr::new(100, 64, 0, 2));
        for from in ["192.168.1.5", "10.0.0.5", "172.16.0.5", "127.0.0.1", "169.254.1.1"] {
            assert!(nearby(from.parse().unwrap(), wifi), "{from}");
        }
        for from in ["172.32.0.5", "8.8.8.8", "100.64.0.5", "100.128.0.5"] {
            assert!(!nearby(from.parse().unwrap(), wifi), "{from}");
        }
        assert!(nearby(Ipv4Addr::new(100, 64, 0, 5), tailscale));
        assert!(!nearby(Ipv4Addr::new(100, 128, 0, 5), tailscale));
    }

    #[test]
    fn the_link_skips_virtual_machines_and_other_vpns() {
        let named = |name: &str, ip: [u8; 4]| (name.to_string(), Ipv4Addr::from(ip));
        let found = addresses(vec![
            named("lo0", [127, 0, 0, 1]),
            named("bridge100", [192, 168, 64, 1]),
            named("utun3", [10, 8, 0, 2]),
            named("utun4", [100, 100, 1, 1]),
            named("en0", [169, 254, 9, 9]),
            named("en1", [192, 168, 1, 5]),
            named("en2", [10, 0, 0, 5]),
            named("en3", [10, 0, 1, 5]),
        ]);
        assert_eq!(found, [[192, 168, 1, 5], [10, 0, 0, 5], [100, 100, 1, 1]].map(Ipv4Addr::from));
    }

    #[test]
    fn the_longest_link_still_scans() {
        let mut hosts = vec![format!("{}.local", "m".repeat(63))];
        hosts.extend(["192.168.100.100", "192.168.200.200", "100.100.100.100"].map(String::from));
        assert!(qr(&link(&hosts, PORT, &secret(), &secret())).unwrap().size() <= 77);
    }
}
