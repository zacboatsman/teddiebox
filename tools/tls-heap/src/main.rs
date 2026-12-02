//! How much heap mbedtls needs on the box.
//!
//! Runs the box's TLS client (`teddiebox-tls`) against a local teddyCloud,
//! through every kind of connection the firmware makes, and records each
//! allocation mbedtls makes. Then places the trace as the box's allocator
//! would, and prints the smallest region that holds it.
//!
//! The trace is the box's when this runs as 32-bit ARM Linux (`just
//! tls-heap`): there every mbedtls structure has the size and alignment it has
//! on the ESP32-S3 (`scripts/tls-heap.sh` checks), the C configuration is the
//! firmware's, and RSA allocates as the box's peripheral path does
//! ([`rsa`]). Each boot draws new random numbers, which can change a big
//! integer's length, so the result is the largest over all boots.
//!
//! Usage: `tls-heap <state directory> [boots]`, the directory
//! `teddycloud-prepare` writes.

mod replay;
mod rsa;
mod trace;

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mbedtls_rs::{Session, Tls};
use teddiebox_cloud::stream::{self, Begun, Body};
use teddiebox_cloud::ContentRequest;
use teddiebox_tls::{Client, Identity, Sources, Warm};
use teddycloud_probe::{files, FIXTURE_UID};

use trace::Event;

/// How many sessions teddyCloud remembers for resumption (`tlsInitCache(8)`
/// in its `tls_adapter.c`); one more pushes the oldest out. It resumes none
/// of a box's sessions, but a server that did would forget them so.
const SERVER_CACHE: usize = 8;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(dir) = args.next().map(PathBuf::from) else {
        eprintln!("usage: tls-heap <state directory> [boots]");
        return ExitCode::FAILURE;
    };
    let boots: usize = match args.next().map(|a| a.into_string().map(|s| s.parse())) {
        None => 20,
        Some(Ok(Ok(n))) if n > 0 => n,
        _ => {
            eprintln!("tls-heap: boots must be a positive number");
            return ExitCode::FAILURE;
        }
    };
    let server = match Server::read(&dir) {
        Ok(server) => &*Box::leak(Box::new(server)),
        Err(e) => {
            eprintln!("tls-heap: {}: {e}", dir.display());
            return ExitCode::FAILURE;
        }
    };

    trace::install();
    rsa::install();

    let mut worst = Worst::default();
    for boot in 1..=boots {
        let steps = match run_boot(server) {
            Ok(steps) => steps,
            Err(e) => {
                eprintln!("tls-heap: boot {boot}: {e}");
                return ExitCode::FAILURE;
            }
        };
        if let Err(e) = check(&steps) {
            report_steps(&steps);
            eprintln!("tls-heap: boot {boot}: {e}");
            return ExitCode::FAILURE;
        }
        let events: Vec<Event> = steps
            .iter()
            .flat_map(|s| s.events.iter().copied())
            .collect();
        let region = replay::smallest_region(&events);
        if boot == 1 {
            report_steps(&steps);
        }
        worst.add(region, replay::requested_peak(&events));
    }
    println!(
        "tls-heap: {boots} boots; smallest region {} bytes (fewest {}), peak requested {} bytes",
        worst.region, worst.fewest, worst.requested
    );
    ExitCode::SUCCESS
}

/// What the state directory says about the server and the test box.
struct Server {
    address: String,
    ca: Vec<u8>,
    certificate: Vec<u8>,
    key: Vec<u8>,
}

impl Server {
    fn read(dir: &Path) -> std::io::Result<Self> {
        let read = |name: &str| std::fs::read(dir.join(name));
        Ok(Self {
            address: String::from_utf8_lossy(&read(files::ADDRESS)?)
                .trim()
                .to_owned(),
            ca: read(files::CA)?,
            certificate: read(files::BOX_CERTIFICATE)?,
            key: read(files::BOX_KEY)?,
        })
    }
}

impl<'a> Sources<'a> for &'static Server {
    fn identity(&self) -> Option<Identity<'a>> {
        Some(Identity {
            certificate: &self.certificate,
            key: &self.key,
        })
    }

    fn anchor(&self) -> Option<&'a [u8]> {
        Some(&self.ca)
    }
}

/// One step of a boot, and what mbedtls allocated and freed during it.
struct Step {
    name: &'static str,
    events: Vec<Event>,
    /// RSA operations, which only a full handshake runs.
    rsa: usize,
}

/// One boot's connections, in the firmware's order.
///
/// The context and the parsed key live for the whole boot, as on the box.
/// The connections are each kind the firmware makes, offering the last
/// session where the firmware does, and last one whose session the server
/// has forgotten: a full handshake while the offered session is still held,
/// the most a connection holds at once. teddyCloud resumes no session with a
/// client certificate (`httpServerConfigureTls`), so against it every
/// connection that offers one is that case.
fn run_boot(server: &'static Server) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    let mut step = |name: &'static str, result: Result<(), String>| {
        steps.push(Step {
            name,
            events: trace::take(),
            rsa: rsa::take_operations(),
        });
        result.map_err(|e| format!("{name}: {e}"))
    };

    let rng: &'static mut Os = Box::leak(Box::new(Os));
    let tls = Tls::new(rng).map_err(|e| format!("Tls::new: {e:?}"))?;
    let client = Client::new(tls.reference(), server);
    step("context", Ok(()))?;
    let warmed = match client.warm() {
        Warm::Warmed => Ok(()),
        Warm::Nothing => Err("no identity".to_owned()),
        Warm::Failed(e) => Err(format!("{e:?}")),
    };
    step("key warmed", warmed)?;

    step("probe, no identity", probe(&client, server))?;
    step("prime", prime(&client, server))?;
    step("fetch", fetch(&client, server))?;
    step("exchange", exchange(&client, server))?;
    step("raw stream", raw(&client, server))?;
    let mut forgetting = Ok(());
    for _ in 0..SERVER_CACHE {
        forgetting = forgetting.and_then(|()| probe(&client, server));
    }
    step("server forgets", forgetting)?;
    step("fetch, forgotten", fetch(&client, server))?;

    drop(client);
    drop(tls);
    step("released", Ok(()))?;

    Ok(steps)
}

/// Whether the boot was what it set out to be.
fn check(steps: &[Step]) -> Result<(), String> {
    let rsa = |name| steps.iter().find(|s| s.name == name).expect("a step").rsa;
    if rsa("fetch, forgotten") == 0 {
        return Err("teddyCloud resumed a session it should have forgotten".to_owned());
    }
    if replay::live_at_end(steps.iter().flat_map(|s| s.events.iter())) != 0 {
        return Err("mbedtls kept blocks after the context was released".to_owned());
    }
    Ok(())
}

/// `tls::probe`: a session without the box's identity, one request.
fn probe(client: &Client<'_, &'static Server>, server: &Server) -> Result<(), String> {
    let mut session = client
        .session(connect(server)?, false)
        .map_err(|e| format!("{e:?}"))?;
    pollster::block_on(async {
        use embedded_io_async::Write;
        session
            .write_all(b"HEAD / HTTP/1.1\r\nHost: teddycloud\r\nConnection: close\r\n\r\n")
            .await
            .map_err(|e| format!("{e:?}"))?;
        let mut buffer = [0u8; 128];
        session
            .read(&mut buffer)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let _ = session.close().await;
        Ok(())
    })
}

/// `tls::prime`: a handshake with the box's identity, kept for resumption.
fn prime(client: &Client<'_, &'static Server>, server: &Server) -> Result<(), String> {
    let mut session = identified(client, server)?;
    pollster::block_on(async {
        let _ = session.close().await;
    });
    Ok(())
}

/// `tls::fetch`: the fixture story, read to its end.
fn fetch(client: &Client<'_, &'static Server>, server: &Server) -> Result<(), String> {
    let mut session = identified(client, server)?;
    let request = ContentRequest {
        uid: FIXTURE_UID,
        etag: None,
        server: &server.address,
        from: None,
        auth: None,
    };
    pollster::block_on(async {
        let mut buf = [0u8; 1024];
        let begun = stream::begin(&mut session, &request, &mut buf)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let Begun::Content {
            body_length,
            prefix,
            ..
        } = begun
        else {
            return Err("the fixture story is not on the server".to_owned());
        };
        let mut body = Body::new(body_length, prefix.len() as u32);
        while !body.is_complete() {
            body.read(&mut session, &mut buf)
                .await
                .map_err(|e| format!("{e:?}"))?;
        }
        let _ = session.close().await;
        Ok(())
    })
}

/// `tls::exchange`: one prepared request and its answer.
fn exchange(client: &Client<'_, &'static Server>, server: &Server) -> Result<(), String> {
    let mut session = identified(client, server)?;
    let mut request = [0u8; 256];
    let n = teddiebox_cloud::build_path_request(&mut request, "/v1/time", &server.address, None)
        .map_err(|e| format!("{e:?}"))?;
    pollster::block_on(async {
        let mut buf = [0u8; 1024];
        let begun = stream::begin_prepared(&mut session, &request[..n], &mut buf)
            .await
            .map_err(|e| format!("{e:?}"))?;
        if let Begun::Content {
            body_length,
            prefix,
            ..
        } = begun
        {
            let mut body = Body::new(body_length, prefix.len() as u32);
            while !body.is_complete() {
                body.read(&mut session, &mut buf)
                    .await
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
        let _ = session.close().await;
        Ok(())
    })
}

/// `tls::send_raw`: telemetry's stream, written and closed.
fn raw(client: &Client<'_, &'static Server>, server: &Server) -> Result<(), String> {
    let mut session = identified(client, server)?;
    pollster::block_on(async {
        use embedded_io_async::Write;
        // A newline, then an empty length-framed record.
        session
            .write_all(&[b'\n', 0, 0, 0, 0])
            .await
            .map_err(|e| format!("{e:?}"))?;
        session.close().await.map_err(|e| format!("{e:?}"))
    })
}

/// A session with the box's identity, its handshake done.
fn identified<'a>(
    client: &Client<'a, &'static Server>,
    server: &Server,
) -> Result<Session<'a, Tcp>, String> {
    let mut session = client
        .session(connect(server)?, true)
        .map_err(|e| format!("{e:?}"))?;
    pollster::block_on(client.handshake(&mut session)).map_err(|e| format!("{e:?}"))?;
    Ok(session)
}

fn connect(server: &Server) -> Result<Tcp, String> {
    TcpStream::connect(&server.address)
        .map(Tcp)
        .map_err(|e| format!("{}: {e}", server.address))
}

fn report_steps(steps: &[Step]) {
    let mut sizes = std::collections::BTreeMap::new();
    let mut live = 0usize;
    println!("{:<24} {:>8} {:>8} {:>4}", "step", "live", "peak", "rsa");
    for step in steps {
        let mut peak = live;
        for event in &step.events {
            match *event {
                Event::Alloc { id, bytes } => {
                    sizes.insert(id, bytes);
                    live += bytes;
                    peak = peak.max(live);
                }
                Event::Free { id } => live -= sizes.remove(&id).expect("freed once"),
            }
        }
        println!("{:<24} {live:>8} {peak:>8} {:>4}", step.name, step.rsa);
    }
}

/// The largest result over all boots, and the smallest region seen.
#[derive(Default)]
struct Worst {
    region: usize,
    fewest: usize,
    requested: usize,
}

impl Worst {
    fn add(&mut self, region: usize, requested: usize) {
        self.fewest = if self.region == 0 {
            region
        } else {
            self.fewest.min(region)
        };
        self.region = self.region.max(region);
        self.requested = self.requested.max(requested);
    }
}

/// The operating system's random numbers.
struct Os;

/// mbedtls-rs takes only a generator that cannot fail, so a failure of the
/// operating system's ends the run.
impl rand_core::TryRng for Os {
    type Error = core::convert::Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut b = [0; 4];
        self.try_fill_bytes(&mut b)?;
        Ok(u32::from_ne_bytes(b))
    }
    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut b = [0; 8];
        self.try_fill_bytes(&mut b)?;
        Ok(u64::from_ne_bytes(b))
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        getrandom::fill(dst).expect("the operating system's random numbers");
        Ok(())
    }
}

impl rand_core::TryCryptoRng for Os {}

/// A host socket, as mbedtls-rs reads and writes it.
struct Tcp(TcpStream);

impl embedded_io_async::ErrorType for Tcp {
    type Error = std::io::Error;
}

impl embedded_io_async::Read for Tcp {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.0.read(buf)
    }
}

impl embedded_io_async::Write for Tcp {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.0.write(buf)
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush()
    }
}
