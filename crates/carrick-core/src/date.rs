//! Noticing that the date of this computer is wrong, and going on anyway if
//! the person says so.
//!
//! Finding each other over the Internet depends on the date twice. The
//! servers (the relays and n0's address lookup) are reached over TLS, and
//! their certificates are only good between two dates: far off, every one is
//! refused. And where a computer is gets announced with the date on it: the
//! lookup drops what is a week old (measured on 2026-12-24: five days behind
//! works, eight does not). Either way the other computer never finds this
//! one, without a word about why.
//!
//! So a server is asked for the date, which comes with any of its answers.
//! When the person chooses to go on with the date wrong, that one is used
//! instead of the computer's, to check certificates and to announce where
//! this computer is. What travels does not depend on it: the connection
//! between the two computers has its own encryption, checked against the code.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

use anyhow::{ensure, Context, Result};
use iroh::{
    address_lookup::{EndpointInfo, DEFAULT_PKARR_TTL, DEFAULT_REPUBLISH_INTERVAL, N0_DNS_PKARR_RELAY_PROD},
    Endpoint, EndpointAddr,
};
use iroh_relay::tls::{default_provider, CaTlsConfig};
use n0_future::task::AbortOnDropHandle;
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureScheme,
};

use crate::events::{emit, Event, EventTx};

/// Off by this much, the date is about to keep this computer from being
/// found, or already does.
const FAR: Duration = Duration::from_secs(5 * 86_400);

/// Off by this much, the date is why a certificate was refused.
const OFF: Duration = Duration::from_secs(60 * 60);

/// How often the date is looked at; without asking any server.
const TICK: Duration = Duration::from_secs(1);

/// How long a server's answer is good to say that the date is wrong: a
/// computer that slept does not know for how long.
const FRESH: Duration = Duration::from_secs(20);

/// How long to wait before asking again when no server answered.
const ASK_AGAIN: Duration = Duration::from_secs(10);

/// How long a receive looks for the sender before the date is blamed: on the
/// same network it finds it all the same.
pub(crate) const RECEIVE_PATIENCE: Duration = Duration::from_secs(8);

/// What is known about the date of this computer. Every transfer of the
/// program shares it, as they share the computer.
#[derive(Debug, Default)]
struct Dates {
    /// The date a server gave, and when.
    server: Mutex<Option<(Instant, SystemTime)>>,
    /// A certificate was refused for its dates.
    refused: AtomicBool,
    /// The person chose to go on with the date as it is.
    ignored: AtomicBool,
}

static DATES: LazyLock<Arc<Dates>> = LazyLock::new(Default::default);

impl Dates {
    fn tell(&self, date: SystemTime) {
        *self.server.lock().expect("date") = Some((Instant::now(), date));
    }

    /// The date it is by the servers, once one has said it.
    fn real(&self) -> Option<SystemTime> {
        self.server.lock().expect("date").map(|(at, date)| date + at.elapsed())
    }

    fn fresh(&self) -> bool {
        self.server.lock().expect("date").is_some_and(|(at, _)| at.elapsed() < FRESH)
    }

    /// Whether a computer whose date is `now` has it wrong enough to matter.
    fn wrong(&self, now: SystemTime) -> bool {
        let Some(real) = self.real() else { return false };
        let off = now.duration_since(real).unwrap_or_else(|e| e.duration());
        off > FAR || (off > OFF && self.refused.load(Ordering::Relaxed))
    }

    fn ignored(&self) -> bool {
        self.ignored.load(Ordering::Relaxed)
    }
}

/// Goes on with the date as it is, until the program closes: the answer
/// "copy anyway" of the person.
pub fn ignore() {
    DATES.ignored.store(true, Ordering::Relaxed);
}

/// Tells whoever shows a transfer when the date of this computer keeps it
/// from being found (`Event::WrongDate`), and when that is over
/// (`Event::DateSettled`); and announces this computer with the right date
/// when its own is ignored. For as long as the handle lives. Nothing is said
/// before `patience` is over, nor while `connected`.
pub(crate) fn watch(endpoint: Endpoint, events: EventTx, patience: Duration, connected: Arc<AtomicBool>) -> AbortOnDropHandle<()> {
    let dates = DATES.clone();
    AbortOnDropHandle::new(tokio::spawn(async move {
        let since = Instant::now();
        let mut asked: Option<Instant> = None;
        let mut told = false;
        let mut announced: Option<(Instant, EndpointAddr)> = None;
        loop {
            let mut wrong = dates.wrong(SystemTime::now());
            let unknown = dates.real().is_none();
            if (unknown || (wrong && !dates.fresh())) && asked.is_none_or(|at| at.elapsed() > ASK_AGAIN) {
                asked = Some(Instant::now());
                match ask().await {
                    Ok(date) => dates.tell(date),
                    Err(e) => tracing::debug!("asking a server for the date: {e:#}"),
                }
                wrong = dates.wrong(SystemTime::now());
            }
            let in_the_way = wrong && !dates.ignored() && !connected.load(Ordering::Relaxed);
            if in_the_way && !told && since.elapsed() >= patience {
                told = true;
                emit(&events, Event::WrongDate { today: SystemTime::now() });
            }
            let mut settled = false;
            if told && !in_the_way {
                told = false;
                settled = true;
                emit(&events, Event::DateSettled);
                // The servers are tried again now, not when their turn comes.
                endpoint.network_change().await;
            }
            // Announced here with the date of the servers: while the
            // computer's is ignored, and once when it was just put right,
            // because iroh would wait minutes to do it again.
            let here = endpoint.addr();
            let due = announced.as_ref().is_none_or(|(at, addr)| *addr != here || at.elapsed() > DEFAULT_REPUBLISH_INTERVAL);
            if here.relay_urls().next().is_some() && ((wrong && dates.ignored() && due) || settled || (announced.is_some() && due)) {
                match announce(&endpoint, &here, &dates).await {
                    Ok(()) => announced = Some((Instant::now(), here)),
                    Err(e) => tracing::debug!("announcing this computer with the date of the servers: {e:#}"),
                }
            }
            tokio::time::sleep(TICK).await;
        }
    }))
}

/// The date, as n0's address lookup has it. Only the date is taken from the
/// answer, so a certificate refused for its dates alone is let through here.
async fn ask() -> Result<SystemTime> {
    let tls = CaTlsConfig::custom_server_cert_verifier(Arc::new(|crypto| {
        Ok(Arc::new(AnyDate(CaTlsConfig::embedded().server_cert_verifier(crypto)?)))
    }))
    .client_config(default_provider())
    .context("prepare TLS")?;
    let response = http(tls)?.head(N0_DNS_PKARR_RELAY_PROD).send().await?;
    let date = response.headers().get("date").context("no date in the answer")?.to_str()?;
    Ok(httpdate::parse_http_date(date)?)
}

/// Announces where this computer is, as iroh does, but with the date of the
/// servers on it.
async fn announce(endpoint: &Endpoint, here: &EndpointAddr, dates: &Dates) -> Result<()> {
    let date = dates.real().context("no server has given the date")?;
    let micros = date.duration_since(SystemTime::UNIX_EPOCH)?.as_micros() as u64;
    // Only the relay, as iroh does: addresses of this network are not public.
    let relay = here.relay_urls().next().context("no relay yet")?.clone();
    let key = endpoint.secret_key();
    let packet = EndpointInfo::new(endpoint.id()).with_relay_url(relay).to_pkarr_signed_packet(key, DEFAULT_PKARR_TTL)?;
    let records = packet.encoded_packet();
    // What pkarr signs (BEP 44), and what it takes: signature, date, records.
    let mut signed = format!("3:seqi{micros}e1:v{}:", records.len()).into_bytes();
    signed.extend(records);
    let mut body = key.sign(&signed).to_bytes().to_vec();
    body.extend(micros.to_be_bytes());
    body.extend(records);
    let url = format!("{N0_DNS_PKARR_RELAY_PROD}/{}", endpoint.id().to_z32());
    let response = http(endpoint.tls_config().clone())?.put(url).body(body).send().await?;
    ensure!(response.status().is_success(), "the address lookup answered {}", response.status());
    Ok(())
}

fn http(tls: rustls::ClientConfig) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .timeout(Duration::from_secs(10))
        .build()
        .context("prepare the HTTP client")
}

/// The nearest date the certificate was good on, when it was refused for
/// its dates.
fn nearest_good(error: &Error) -> Option<UnixTime> {
    match error {
        Error::InvalidCertificate(CertificateError::NotValidYetContext { not_before, .. }) => Some(*not_before),
        Error::InvalidCertificate(CertificateError::ExpiredContext { not_after, .. }) => Some(*not_after),
        _ => None,
    }
}

/// The parts of a verifier that have nothing to do with the date.
macro_rules! the_rest_as {
    ($inner:tt) => {
        fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            self.$inner.verify_tls12_signature(message, cert, dss)
        }

        fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            self.$inner.verify_tls13_signature(message, cert, dss)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.$inner.supported_verify_schemes()
        }

        fn requires_raw_public_keys(&self) -> bool {
            self.$inner.requires_raw_public_keys()
        }

        fn root_hint_subjects(&self) -> Option<&[DistinguishedName]> {
            self.$inner.root_hint_subjects()
        }
    };
}

/// Checks the certificate of a server as usual; and, once the person chose to
/// ignore the date of this computer, by the date of the servers.
#[derive(Debug)]
pub(crate) struct DateAware {
    inner: Arc<dyn ServerCertVerifier>,
    dates: Arc<Dates>,
}

impl DateAware {
    pub(crate) fn new(inner: Arc<dyn ServerCertVerifier>) -> Self {
        Self { inner, dates: DATES.clone() }
    }
}

impl ServerCertVerifier for DateAware {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let check = |at| self.inner.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, at);
        let result = check(now);
        if !result.as_ref().is_err_and(|e| nearest_good(e).is_some()) {
            return result;
        }
        self.dates.refused.store(true, Ordering::Relaxed);
        let real = self.dates.real().filter(|_| self.dates.ignored());
        match real.and_then(|date| date.duration_since(SystemTime::UNIX_EPOCH).ok()) {
            Some(real) => check(UnixTime::since_unix_epoch(real)),
            None => result,
        }
    }

    the_rest_as!(inner);
}

/// Checks a certificate for everything but its dates: who signed it, and for
/// which name. Only to ask for the date.
#[derive(Debug)]
struct AnyDate(Arc<dyn ServerCertVerifier>);

impl ServerCertVerifier for AnyDate {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let mut result = self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now);
        // Each certificate of the chain has its own dates: a few steps reach
        // one good for them all, if there is one.
        for _ in 0..4 {
            let Some(at) = result.as_ref().err().and_then(nearest_good) else { break };
            result = self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, at);
        }
        result
    }

    the_rest_as!(0);
}

/// The day of a time, `2026-12-12` (UTC: close enough to be read).
pub fn day(time: SystemTime) -> String {
    let secs = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server whose certificate is good from 1000 to 2000, signed by one
    /// good from 500 to 1500; or signed by nobody known.
    #[derive(Debug)]
    struct Server {
        known: bool,
    }

    fn at(secs: u64) -> UnixTime {
        UnixTime::since_unix_epoch(Duration::from_secs(secs))
    }

    fn date(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    impl ServerCertVerifier for Server {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], now: UnixTime) -> Result<ServerCertVerified, Error> {
            for (from, to) in [(1000, 2000), (500, 1500)] {
                if now.as_secs() < from {
                    return Err(CertificateError::NotValidYetContext { time: now, not_before: at(from) }.into());
                }
                if now.as_secs() > to {
                    return Err(CertificateError::ExpiredContext { time: now, not_after: at(to) }.into());
                }
            }
            if self.known { Ok(ServerCertVerified::assertion()) } else { Err(CertificateError::UnknownIssuer.into()) }
        }
        fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            unreachable!()
        }
        fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            unreachable!()
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            Vec::new()
        }
    }

    fn server(known: bool) -> DateAware {
        DateAware { inner: Arc::new(Server { known }), dates: Default::default() }
    }

    fn accepts(v: &impl ServerCertVerifier, now: u64) -> bool {
        let cert = CertificateDer::from(vec![0u8]);
        v.verify_server_cert(&cert, &[], &ServerName::try_from("relay.example").unwrap(), &[], at(now)).is_ok()
    }

    #[test]
    fn days_read_as_dates() {
        assert_eq!(day(SystemTime::UNIX_EPOCH), "1970-01-01");
        assert_eq!(
            day(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_765_497_600)),
            "2025-12-12"
        );
    }

    #[test]
    fn a_certificate_is_checked_by_the_date_of_the_servers_only_when_told() {
        for now in [10, 9000] {
            let v = server(true);
            v.dates.tell(date(1200));
            assert!(!accepts(&v, now), "let in before the person said so");
            v.dates.ignored.store(true, Ordering::Relaxed);
            assert!(accepts(&v, now));
            // One that is not good on the real date either stays out.
            v.dates.tell(date(1700));
            assert!(!accepts(&v, now));
        }
        // Without a server's date there is nothing to check it by.
        let v = server(true);
        v.dates.ignored.store(true, Ordering::Relaxed);
        assert!(!accepts(&v, 10));
    }

    #[test]
    fn nothing_but_the_dates_is_forgiven() {
        let v = server(false);
        v.dates.tell(date(1200));
        v.dates.ignored.store(true, Ordering::Relaxed);
        assert!(!accepts(&v, 10), "a certificate nobody known signed got in");
        assert!(!accepts(&AnyDate(Arc::new(Server { known: false })), 10));
        for now in [10, 1200, 9000] {
            assert!(accepts(&AnyDate(Arc::new(Server { known: true })), now));
        }
    }

    #[test]
    fn the_date_is_wrong_when_it_matters() {
        let day = 86_400;
        let dates = Dates::default();
        assert!(!dates.wrong(date(0)), "no server has said what day it is");
        dates.tell(date(100 * day));
        for right in [100 * day, 100 * day + 7200, 96 * day, 104 * day] {
            assert!(!dates.wrong(date(right)), "{right}");
        }
        for wrong in [0, 92 * day, 108 * day, 465 * day] {
            assert!(dates.wrong(date(wrong)), "{wrong}");
        }
        // Off by less, but certificates are refused for it.
        dates.refused.store(true, Ordering::Relaxed);
        assert!(dates.wrong(date(97 * day)));
        assert!(!dates.wrong(date(100 * day + 60)), "a server's own expired certificate is not the date");
    }
}
