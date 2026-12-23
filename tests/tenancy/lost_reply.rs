//! A tenant whose role or database the server made while the reply was lost is made all the same. laravel-rust 0.5
//! runs a statement once more on a new connection when the old one drops; the second `CREATE` then finds what the
//! first made.
//!
//! A proxy between the application and PostgreSQL passes everything through until the test arms it. Armed, it lets the
//! next statement with the words it waits for reach the server, waits for the server to finish it, and cuts the
//! connection instead of passing the reply on. Each test has a proxy of its own, on a port of its own.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread;

use laravel::testing::prelude::*;

use laravel_rust_multi_tenant::{Tenant, TenantStatus};

use crate::common::{self, bounded};
use crate::provision::Provisioning;

/// The server the application reaches through the proxy, and the switch that arms the cut.
struct Proxy {
    port: u16,
    armed: Arc<AtomicBool>,
}

impl Proxy {
    /// Listens on a port of its own and forwards each connection to the server at `DATABASE_URL`; cuts the connection
    /// that sends `words` once armed.
    fn cutting(words: &'static [u8]) -> Self {
        let url = url::Url::parse(&common::database_url()).expect("DATABASE_URL is a URL");
        let server = format!(
            "{}:{}",
            url.host_str().expect("DATABASE_URL names a host"),
            url.port().unwrap_or(5432)
        );
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("the proxy's address").port();
        let armed = Arc::new(AtomicBool::new(false));

        let arming = Arc::clone(&armed);
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let database = TcpStream::connect(&server).expect("the server");
                relay(client, database, words, Arc::clone(&arming));
            }
        });

        Self { port, armed }
    }

    /// The application with tenants made through the proxy, and its provisioning connection through it too.
    fn application(&self) -> Application {
        let mut url = url::Url::parse(&common::database_url()).expect("DATABASE_URL is a URL");
        url.set_host(Some("127.0.0.1")).expect("an address");
        url.set_port(Some(self.port)).expect("a port");
        common::processes_app_at(url.as_str(), "", common::provisioning).create()
    }

    /// Cuts the connection that sends the next statement with the proxy's words, once the server has finished it.
    fn cut_the_next(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
}

/// Passes bytes both ways. The client's side notices the words while armed. From then on the server's side passes on
/// its reply message by message until the server says the statement is done (`CommandComplete`); at the end of that
/// reply (`ReadyForQuery`) it closes both sockets instead.
fn relay(client: TcpStream, database: TcpStream, words: &'static [u8], armed: Arc<AtomicBool>) {
    let cutting = Arc::new(AtomicBool::new(false));

    let (mut from_client, mut to_database) = (
        client.try_clone().expect("a socket"),
        database.try_clone().expect("a socket"),
    );
    let noticed = Arc::clone(&cutting);
    thread::spawn(move || {
        let mut buffer = [0; 16 * 1024];
        while let Ok(read @ 1..) = from_client.read(&mut buffer) {
            let sent = &buffer[..read];
            if sent.windows(words.len()).any(|seen| seen.eq_ignore_ascii_case(words))
                && armed.swap(false, Ordering::SeqCst)
            {
                noticed.store(true, Ordering::SeqCst);
            }
            if to_database.write_all(sent).is_err() {
                break;
            }
        }
    });

    let (mut from_database, mut to_client) = (database, client);
    thread::spawn(move || {
        let mut held = Vec::new();
        let mut completed = false;
        let mut buffer = [0; 16 * 1024];
        while let Ok(read @ 1..) = from_database.read(&mut buffer) {
            if !cutting.load(Ordering::SeqCst) {
                if to_client.write_all(&buffer[..read]).is_err() {
                    break;
                }
                continue;
            }
            held.extend_from_slice(&buffer[..read]);
            while let Some(length) = whole_message(&held) {
                let message: Vec<u8> = held.drain(..length).collect();
                completed |= message[0] == b'C';
                if message[0] == b'Z' && completed {
                    let _ = to_client.shutdown(Shutdown::Both);
                    let _ = from_database.shutdown(Shutdown::Both);
                    return;
                }
                if to_client.write_all(&message).is_err() {
                    return;
                }
            }
        }
    });
}

/// The length of the server's message at the start of `bytes`, once it is there whole: its kind, then its length with
/// itself counted.
fn whole_message(bytes: &[u8]) -> Option<usize> {
    let [_, a, b, c, d, ..] = bytes else { return None };
    let length = 1 + u32::from_be_bytes([*a, *b, *c, *d]) as usize;
    (bytes.len() >= length).then_some(length)
}

static ROLE: LazyLock<Proxy> = LazyLock::new(|| Proxy::cutting(b"CREATE ROLE"));
static DATABASE: LazyLock<Proxy> = LazyLock::new(|| Proxy::cutting(b"CREATE DATABASE"));

fn cutting_the_role() -> Application {
    ROLE.application()
}

fn cutting_the_database() -> Application {
    DATABASE.application()
}

#[laravel::test(app = cutting_the_role)]
async fn a_role_made_while_its_reply_was_lost_is_the_tenants(app: Application) {
    made_although_the_reply_was_lost(&app, &ROLE).await;
}

#[laravel::test(app = cutting_the_database)]
async fn a_database_made_while_its_reply_was_lost_is_the_tenants(app: Application) {
    made_although_the_reply_was_lost(&app, &DATABASE).await;
}

async fn made_although_the_reply_was_lost(app: &Application, proxy: &Proxy) {
    let provisioning = Provisioning::make(app).await;

    proxy.cut_the_next();
    let made = bounded(app.command("tenants:create acme --name Acme")).await;
    let (databases, roles) = (provisioning.databases().await, provisioning.roles().await);
    let status = Tenant::query().first().await.unwrap().map(|tenant| tenant.status);
    provisioning.drop().await;

    made.assert_successful();
    assert_eq!(status, Some(TenantStatus::Active));
    assert_eq!((databases, roles), (1, 1));
}
