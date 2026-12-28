//! Downloads, all of them with curl.

use std::process::Command;

use serde_json::Value;

const NAME: &str = concat!("opendeck-weather-plugin/", env!("CARGO_PKG_VERSION"));
/// MET Norway may block programs that don't say where to reach their maker. The
/// others don't ask for it, so they don't get it.
const CONTACT: &str = "https://github.com/VilleNur/Ville-opendeck-plugins";

fn agent(url: &str) -> String {
    if url.starts_with("https://api.met.no/") { format!("{NAME} {CONTACT}") } else { NAME.into() }
}

/// curl for one download, with what they all need. It takes at most `seconds`.
pub fn curl(url: &str, seconds: u32) -> Command {
    let mut c = Command::new("/usr/bin/curl");
    // -g: addresses from a feed are taken as they are, without curl's [1-9] and {a,b}.
    c.args(["-q", "-g", "-sS", "--compressed", "-A", &agent(url)]);
    // The tests have a server of their own, without https.
    if !cfg!(test) {
        c.args(["--proto", "=https"]);
    }
    c.args(["--max-time", &seconds.to_string(), "--url", url]);
    c
}

#[derive(Debug, PartialEq)]
pub enum Error {
    /// The server answered with this instead of 200.
    Status(u16),
    Other(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Status(code) => write!(f, "the server answered {code}"),
            Error::Other(e) => f.write_str(e),
        }
    }
}

pub fn json(url: &str, query: &[(&str, &str)]) -> Result<Value, Error> {
    let other = |e: String| Error::Other(e);
    let mut c = curl(url, 15);
    // One more line after the answer.
    c.args(["--max-filesize", "33554432", "-G", "-w", "\n%{http_code}"]);
    for (name, value) in query {
        // Everything after the first "=" is taken as it is, and encoded.
        c.args(["--data-urlencode", &format!("{name}={value}")]);
    }
    let o = c.output().map_err(|e| other(e.to_string()))?;
    if !o.status.success() {
        return Err(other(String::from_utf8_lossy(&o.stderr).trim().into()));
    }
    let end = o.stdout.iter().rposition(|b| *b == b'\n').ok_or_else(|| other("no answer from curl".into()))?;
    match std::str::from_utf8(&o.stdout[end + 1..]).ok().and_then(|s| s.parse().ok()) {
        Some(200) => serde_json::from_slice(&o.stdout[..end]).map_err(|e| other(e.to_string())),
        Some(code) => Err(Error::Status(code)),
        None => Err(other("unexpected answer".into())),
    }
}

#[test]
fn only_met_norway_gets_the_contact() {
    assert!(agent("https://api.met.no/weatherapi/nowcast/2.0/complete").ends_with(CONTACT));
    for url in ["https://api.open-meteo.com/v1/forecast", "https://example.com/?https://api.met.no/", "https://api.met.no.example.com/"] {
        assert_eq!(agent(url), NAME);
    }
    // The version that OpenDeck shows.
    let manifest: Value = serde_json::from_str(include_str!("../../plugins/dev.deckplugins.weather.sdPlugin/manifest.json")).unwrap();
    assert_eq!(manifest["Version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn addresses_are_taken_as_they_are() {
    let args: Vec<_> = curl("https://example.com/[1-9]", 5).get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    assert!(args.contains(&"-g".to_string()) && args.ends_with(&["--url".into(), "https://example.com/[1-9]".into()]));
}

#[test]
fn asks_and_reads_the_answer() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/search", server.local_addr().unwrap());
    // Answers one request, and returns its first line.
    let ask = |status: &str, body: &str| {
        std::thread::scope(|s| {
            let asked = s.spawn(|| {
                let mut c = server.accept().unwrap().0;
                let head: Vec<_> =
                    BufReader::new(c.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                write!(c, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                head[0].clone()
            });
            (json(&url, &[("name", "@Å & b=c"), ("count", "8")]), asked.join().unwrap())
        })
    };
    let (answer, asked) = ask("200 OK", "{\"a\":\n1}");
    assert_eq!(answer, Ok(serde_json::json!({"a": 1})));
    // Older versions of curl write %c3 instead of %C3, which means the same.
    assert_eq!(asked.to_lowercase(), "get /search?name=%40%c3%85+%26+b%3dc&count=8 http/1.1");
    assert_eq!(ask("422 Unprocessable", "{}").0, Err(Error::Status(422)));
    assert!(matches!(ask("200 OK", "<html>").0, Err(Error::Other(_))));
}
