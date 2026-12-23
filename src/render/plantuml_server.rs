//! Render PlantUML diagrams through a PlantUML server instead of starting a JVM.
//!
//! Works with PlantUML's built-in server (`plantuml -picoweb`), the official
//! `plantuml/plantuml-server` image, and anything else that serves
//! `GET <base>/png/<encoded source>`.

use flate2::write::DeflateEncoder;
use flate2::Compression;
use image::DynamicImage;
use std::io::Write;

/// Why a server render failed.
#[derive(Debug, PartialEq)]
pub enum ServerError {
    /// The server answered, but rejected the diagram (e.g. a syntax error).
    /// Rendering locally would fail the same way.
    #[cfg_attr(not(feature = "plantuml-server"), expect(dead_code, reason = "only a compiled-in HTTP client makes it"))]
    Diagram(String),
    /// The server could not be reached or gave an unusable answer; rendering
    /// locally may still work.
    Unavailable(String),
}

/// Fetch the PNG for `source` (already wrapped in `@start…`/`@end…`).
pub fn fetch(base_url: &str, source: &str) -> Result<DynamicImage, ServerError> {
    let url = diagram_url(base_url, &with_hidpi(source));
    let png = http_get(&url)?;
    image::load_from_memory(&png)
        .map_err(|e| ServerError::Unavailable(format!("server sent an unreadable image: {e}")))
}

/// `<base>/png/<encoded>`, where `base` is e.g. `http://localhost:8080` or
/// `https://www.plantuml.com/plantuml`.
pub fn diagram_url(base_url: &str, source: &str) -> String {
    format!("{}/png/{}", base_url.trim_end_matches('/'), encode(source))
}

/// Render `@startuml` diagrams at 192 dpi, as the local path does with
/// `-Sdpi=192` (see ADR-0003). A URL can't carry command-line options, so the
/// setting goes into the source. Other diagram kinds (ditaa, salt, …) don't
/// all accept skinparams and are left as they are.
fn with_hidpi(source: &str) -> String {
    let mut out = String::with_capacity(source.len() + 20);
    let mut inserted = false;
    for line in source.lines() {
        out.push_str(line);
        out.push('\n');
        if !inserted {
            let word = line.split_whitespace().next().unwrap_or("");
            if word.eq_ignore_ascii_case("@startuml") {
                out.push_str("skinparam dpi 192\n");
                inserted = true;
            } else if word.to_ascii_lowercase().starts_with("@start") {
                inserted = true;
            }
        }
    }
    out
}

/// PlantUML's text encoding: raw deflate, then base64 with PlantUML's own
/// alphabet (`0-9A-Za-z-_`). Shorter than the `~h` hex form, which matters as
/// servers limit URL length.
pub fn encode(source: &str) -> String {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(source.as_bytes()).expect("writing to a Vec cannot fail");
    let compressed = encoder.finish().expect("writing to a Vec cannot fail");
    encode_base64(&compressed)
}

fn encode_base64(data: &[u8]) -> String {
    fn encode6bit(b: u8) -> char {
        match b {
            0..=9 => (b'0' + b) as char,
            10..=35 => (b'A' + b - 10) as char,
            36..=61 => (b'a' + b - 36) as char,
            62 => '-',
            _ => '_',
        }
    }
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b1 = chunk[0];
        let b2 = chunk.get(1).copied().unwrap_or(0);
        let b3 = chunk.get(2).copied().unwrap_or(0);
        out.push(encode6bit(b1 >> 2));
        out.push(encode6bit(((b1 & 0x3) << 4) | (b2 >> 4)));
        out.push(encode6bit(((b2 & 0xF) << 2) | (b3 >> 6)));
        out.push(encode6bit(b3 & 0x3F));
    }
    out
}

#[cfg(feature = "plantuml-server")]
fn http_get(url: &str) -> Result<Vec<u8>, ServerError> {
    use std::sync::OnceLock;
    use std::time::Duration;

    // One agent for the whole run, so connections to the server are reused.
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into()
    });

    let response = agent
        .get(url)
        .call()
        .map_err(|e| ServerError::Unavailable(e.to_string()))?;
    let status = response.status();
    if status.is_success() {
        return response
            .into_body()
            .read_to_vec()
            .map_err(|e| ServerError::Unavailable(e.to_string()));
    }
    // The PlantUML servers describe diagram errors in this header.
    let detail = response
        .headers()
        .get("X-PlantUML-Diagram-Error")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    match (status.as_u16(), detail) {
        (_, Some(detail)) => Err(ServerError::Diagram(detail)),
        (400, None) => Err(ServerError::Diagram("syntax error".to_string())),
        (code, None) => Err(ServerError::Unavailable(format!("server returned HTTP {code}"))),
    }
}

#[cfg(not(feature = "plantuml-server"))]
fn http_get(_url: &str) -> Result<Vec<u8>, ServerError> {
    Err(ServerError::Unavailable(
        "PlantUML server support not compiled in (build with --features plantuml-server)".into(),
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use flate2::read::DeflateDecoder;
    use std::io::Read;

    fn decode_base64(s: &str) -> Vec<u8> {
        fn decode6bit(c: u8) -> u8 {
            match c {
                b'0'..=b'9' => c - b'0',
                b'A'..=b'Z' => c - b'A' + 10,
                b'a'..=b'z' => c - b'a' + 36,
                b'-' => 62,
                _ => 63,
            }
        }
        let mut out = Vec::new();
        for chunk in s.as_bytes().chunks(4) {
            let c: Vec<u8> = chunk.iter().map(|&c| decode6bit(c)).collect();
            out.push((c[0] << 2) | (c[1] >> 4));
            out.push(((c[1] & 0xF) << 4) | (c[2] >> 2));
            out.push(((c[2] & 0x3) << 6) | c[3]);
        }
        out
    }

    #[test]
    fn base64_uses_plantuml_alphabet() {
        assert_eq!(encode_base64(&[0, 0, 0]), "0000");
        assert_eq!(encode_base64(&[0xff, 0xff, 0xff]), "____");
        assert_eq!(encode_base64(&[0x00, 0x10, 0x83]), "0123");
        assert_eq!(encode_base64(&[0xfb, 0xef, 0xbe]), "----");
        // A partial final group is zero-padded, with no '=' characters.
        assert_eq!(encode_base64(&[0xff]), "_m00");
    }

    #[test]
    fn encode_round_trips_through_deflate() {
        let source = "@startuml\nAlice -> Bob: héllo\n@enduml\n";
        let encoded = encode(source);
        assert!(encoded.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'));
        let mut decoded = String::new();
        DeflateDecoder::new(&decode_base64(&encoded)[..])
            .read_to_string(&mut decoded)
            .unwrap();
        // Decoding pads to whole groups, which can leave trailing junk after
        // the deflate stream ends; the stream itself must round-trip.
        assert_eq!(decoded, source);
    }

    #[test]
    fn diagram_url_joins_base_and_encoding() {
        let url = diagram_url("http://localhost:8080/", "x");
        assert_eq!(url, format!("http://localhost:8080/png/{}", encode("x")));
        let url = diagram_url("https://www.plantuml.com/plantuml", "x");
        assert!(url.starts_with("https://www.plantuml.com/plantuml/png/"));
    }

    #[test]
    fn hidpi_is_added_to_uml_diagrams_only() {
        assert_eq!(
            with_hidpi("@startuml\nA -> B\n@enduml\n"),
            "@startuml\nskinparam dpi 192\nA -> B\n@enduml\n"
        );
        assert_eq!(
            with_hidpi("@startuml name\nA -> B\n@enduml\n"),
            "@startuml name\nskinparam dpi 192\nA -> B\n@enduml\n"
        );
        let ditaa = "@startditaa\n+--+\n@endditaa\n";
        assert_eq!(with_hidpi(ditaa), ditaa);
        // Only the first diagram's start line counts.
        let two = "@startmindmap\n* a\n@endmindmap\n@startuml\nA\n@enduml\n";
        assert_eq!(with_hidpi(two), two);
    }

    /// A one-shot HTTP server on localhost that answers every request with
    /// `response`, returning its base URL and the paths it was asked for.
    #[cfg(feature = "plantuml-server")]
    pub(crate) fn serve(
        responses: Vec<Vec<u8>>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                paths.push(line.split_whitespace().nth(1).unwrap_or("").to_string());
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                }
                stream.write_all(&response).unwrap();
            }
            paths
        });
        (base, handle)
    }

    #[cfg(feature = "plantuml-server")]
    pub(crate) fn http_response(status: &str, headers: &[&str], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
        for h in headers {
            out.push_str(h);
            out.push_str("\r\n");
        }
        out.push_str("\r\n");
        let mut out = out.into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[cfg(feature = "plantuml-server")]
    pub(crate) fn png(width: u32) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgba8(width, 1)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    #[cfg(feature = "plantuml-server")]
    #[test]
    fn fetch_returns_server_image() {
        let (base, handle) = serve(vec![http_response("200 OK", &["Content-Type: image/png"], &png(7))]);
        let img = fetch(&base, "@startuml\nA -> B\n@enduml\n").unwrap();
        assert_eq!(img.width(), 7);
        let paths = handle.join().unwrap();
        let expected = encode("@startuml\nskinparam dpi 192\nA -> B\n@enduml\n");
        assert_eq!(paths, vec![format!("/png/{expected}")]);
    }

    #[cfg(feature = "plantuml-server")]
    #[test]
    fn fetch_reports_diagram_errors_from_header() {
        let (base, handle) = serve(vec![http_response(
            "400 ERROR",
            &["X-PlantUML-Diagram-Error: Syntax Error?"],
            &png(1),
        )]);
        let err = fetch(&base, "@startuml\noops\n@enduml\n").unwrap_err();
        assert_eq!(err, ServerError::Diagram("Syntax Error?".into()));
        handle.join().unwrap();
    }

    #[cfg(feature = "plantuml-server")]
    #[test]
    fn fetch_treats_server_failures_as_unavailable() {
        let (base, handle) = serve(vec![http_response("503 Service Unavailable", &[], b"")]);
        assert!(matches!(fetch(&base, "x"), Err(ServerError::Unavailable(_))));
        handle.join().unwrap();

        // Nothing listening on the port.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let err = fetch(&format!("http://127.0.0.1:{port}"), "x").unwrap_err();
        assert!(matches!(err, ServerError::Unavailable(_)), "{err:?}");
    }
}
