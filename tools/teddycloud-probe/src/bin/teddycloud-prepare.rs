//! Readies a local teddyCloud for the probe's tests.
//!
//! Enrols a test box on it the way a box is enrolled, puts the story the tests
//! ask for there, and writes what [`Harness`] reads into the directory
//! [`STATE_DIR`] names.
//!
//! `TEDDIEBOX_TEDDYCLOUD_CONTAINER` (default `teddycloud`) names the container
//! and `TEDDIEBOX_TEDDYCLOUD_ADDRESS` (default `127.0.0.1:10443`) its box port.
//! Needs `docker` and `openssl`. Safe to run again.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use teddycloud_probe::{files, fixture_taf, Harness, FIXTURE_UID, STATE_DIR};

/// The test box's ID, its certificate's common name: twelve hex digits, as a
/// box's MAC address is.
const BOX_ID: &str = "7E57B0C5E000";

/// The test box's subject: a real box's five attributes, country to common
/// name, with neutral values. mbedtls allocates per attribute when it parses
/// the box's certificate, so `tls-heap` needs the real count.
const BOX_SUBJECT: &str = "/C=DE/ST=NRW/L=Test/O=teddiebox test/CN=";

/// teddyCloud accepts box certificates from issuers whose name contains one
/// of a few strings, its own name among them.
const BOX_CA_NAME: &str = "TeddyCloud test box CA";

/// teddyCloud's CA, inside the container.
const SERVER_CA: &str = "/teddycloud/certs/server/ca.der";

/// Where teddyCloud files stories, inside the container.
const CONTENT: &str = "/teddycloud/data/content/default";

/// The user the container runs teddyCloud as (`PUID` and `PGID`).
const SERVER_USER: &str = "1000:1000";

fn main() -> ExitCode {
    match prepare() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("teddycloud-prepare: {error}");
            ExitCode::FAILURE
        }
    }
}

fn prepare() -> io::Result<()> {
    let dir = PathBuf::from(
        std::env::var_os(STATE_DIR).ok_or_else(|| failure(format!("{STATE_DIR} is not set")))?,
    );
    let container = setting("TEDDIEBOX_TEDDYCLOUD_CONTAINER", "teddycloud");
    let address = setting("TEDDIEBOX_TEDDYCLOUD_ADDRESS", "127.0.0.1:10443");
    fs::create_dir_all(&dir)?;

    let image = run(Command::new("docker").args([
        "inspect",
        "--format",
        "{{.Config.Image}} {{.Image}}",
        &container,
    ]))?;
    println!("teddyCloud: {}", image.trim());

    fs::write(dir.join(files::ADDRESS), &address)?;
    copy_out(&container, SERVER_CA, &dir.join(files::CA))?;
    if make_identity(&dir)? {
        forget(&container)?;
    }
    enrol(&container, &dir)?;
    seed_fixture(&container)?;
    Ok(())
}

/// A box CA and a box certificate it signed, shaped like a real box's: an
/// RSA-2048 key, SHA-256, the subject's five attributes, no extensions.
/// Returns whether it made a new one, replacing one of another shape.
fn make_identity(dir: &Path) -> io::Result<bool> {
    let ca_key = dir.join("box-ca.key");
    let ca = dir.join("box-ca.der");
    let key = dir.join(files::BOX_KEY);
    let certificate = dir.join(files::BOX_CERTIFICATE);
    if key.exists() && fs::read(&certificate).is_ok_and(|der| shaped_like_a_box(&der)) {
        return Ok(false);
    }
    for path in [&ca_key, &key] {
        run(Command::new("openssl")
            .args([
                "genpkey",
                "-algorithm",
                "RSA",
                "-pkeyopt",
                "rsa_keygen_bits:2048",
            ])
            .args(["-outform", "DER", "-out"])
            .arg(path))?;
    }
    run(Command::new("openssl")
        .args(["req", "-x509", "-new", "-sha256", "-days", "3650"])
        .args(["-subj", &format!("/CN={BOX_CA_NAME}")])
        .args(["-keyform", "DER", "-key"])
        .arg(&ca_key)
        .args(["-outform", "DER", "-out"])
        .arg(&ca))?;
    let request = dir.join("box.csr");
    run(Command::new("openssl")
        .args([
            "req",
            "-new",
            "-sha256",
            "-subj",
            &format!("{BOX_SUBJECT}{BOX_ID}"),
        ])
        .args(["-keyform", "DER", "-key"])
        .arg(&key)
        .arg("-out")
        .arg(&request))?;
    // `x509 -req` adds key identifiers unless told not to; a box's
    // certificate has none.
    let no_extensions = dir.join("box.cnf");
    fs::write(
        &no_extensions,
        "subjectKeyIdentifier = none\nauthorityKeyIdentifier = none\n",
    )?;
    run(Command::new("openssl")
        .args(["x509", "-req", "-sha256", "-days", "3650", "-in"])
        .arg(&request)
        .arg("-extfile")
        .arg(&no_extensions)
        .args(["-CAform", "DER", "-CA"])
        .arg(&ca)
        .args(["-CAkeyform", "DER", "-CAkey"])
        .arg(&ca_key)
        .args(["-outform", "DER", "-out"])
        .arg(&certificate))?;
    fs::remove_file(request)?;
    fs::remove_file(no_extensions)?;
    Ok(true)
}

/// Whether `der` is a certificate of [`make_identity`]'s shape.
fn shaped_like_a_box(der: &[u8]) -> bool {
    x509_parser::parse_x509_certificate(der).is_ok_and(|(_, certificate)| {
        certificate.subject().iter_rdn().count() == 5 && certificate.extensions().is_empty()
    })
}

/// Enrols the test box as a box is enrolled: new boxes allowed, one request,
/// new boxes refused again. teddyCloud pins the certificate the box presents.
fn enrol(container: &str, dir: &Path) -> io::Result<()> {
    if !pin(container)?.is_empty() {
        return Ok(());
    }
    set(container, "core.allowNewBox", "true")?;
    let request = time_request(dir);
    set(container, "core.allowNewBox", "false")?;
    request?;
    if pin(container)?.is_empty() {
        return Err(failure(format!(
            "teddyCloud did not pin the certificate of box {BOX_ID}"
        )));
    }
    println!("enrolled box {BOX_ID}");
    Ok(())
}

/// One request as the test box, the first contact that enrols it.
fn time_request(dir: &Path) -> io::Result<()> {
    let harness = Harness::open(dir)?;
    let mut connection = harness.connect()?;
    let request = format!(
        "GET /v1/time HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        harness.address()
    );
    pollster::block_on(async {
        use embedded_io_async::{Read, Write};
        connection.write_all(request.as_bytes()).await?;
        connection.flush().await?;
        let mut answer = [0u8; 512];
        connection.read(&mut answer).await.map(drop)
    })
}

/// Puts the fixture story where teddyCloud looks for [`FIXTURE_UID`].
fn seed_fixture(container: &str) -> io::Result<()> {
    let ruid: String = FIXTURE_UID
        .iter()
        .rev()
        .map(|b| format!("{b:02X}"))
        .collect();
    let (directory, file) = ruid.split_at(8);
    let directory = format!("{CONTENT}/{directory}");
    run(Command::new("docker").args(["exec", container, "mkdir", "-p", &directory]))?;
    let target = format!("{container}:{directory}/{file}");
    run(Command::new("docker")
        .arg("cp")
        .arg(fixture_taf())
        .arg(target))?;
    run(Command::new("docker").args(["exec", container, "chown", "-R", SERVER_USER, CONTENT]))?;
    Ok(())
}

/// The certificate pin teddyCloud keeps for the test box, empty if none.
fn pin(container: &str) -> io::Result<String> {
    get(container, &format!("toniebox.certPin?overlay={BOX_ID}"))
}

fn get(container: &str, name: &str) -> io::Result<String> {
    let url = format!("http://localhost:8080/api/settings/get/{name}");
    Ok(
        run(Command::new("docker").args(["exec", container, "curl", "-s", &url]))?
            .trim()
            .to_owned(),
    )
}

/// Changes a setting and reads it back: the answer to a change has no body.
fn set(container: &str, name: &str, value: &str) -> io::Result<()> {
    let url = format!("http://localhost:8080/api/settings/set/{name}");
    run(Command::new("docker").args([
        "exec",
        container,
        "curl",
        "-s",
        "-X",
        "POST",
        "--data-raw",
        value,
        &url,
    ]))?;
    let now = get(container, name)?;
    if now != value {
        return Err(failure(format!(
            "{name} is {now:?} after setting it to {value:?}"
        )));
    }
    Ok(())
}

/// Removes the test box from teddyCloud, so a new certificate for it can be
/// enrolled: teddyCloud keeps the old one pinned. Nothing to remove is not a
/// failure.
fn forget(container: &str) -> io::Result<()> {
    let url = format!("http://localhost:8080/api/settings/removeOverlay?overlay={BOX_ID}");
    run(Command::new("docker").args(["exec", container, "curl", "-s", "-X", "POST", &url]))
        .map(drop)
}

fn copy_out(container: &str, from: &str, to: &Path) -> io::Result<()> {
    run(Command::new("docker")
        .arg("cp")
        .arg(format!("{container}:{from}"))
        .arg(to))
    .map(drop)
}

/// Runs a command and returns its output, or fails with its error output.
fn run(command: &mut Command) -> io::Result<String> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(failure(format!(
            "{command:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn failure(message: String) -> io::Error {
    io::Error::other(message)
}
