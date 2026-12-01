#[macro_use]
extern crate ego_tree;

mod custom2;
mod extractor;
mod parser;
mod util;

pub use extractor::ExtractorError;
pub use parser::{
    Argument, Field, Method, MethodArgs, Object, ObjectData, ParseError, Parsed, Type,
};
use std::{fs, io::Write, path::Path};

pub const CORE_TELEGRAM_URL: &str = "https://core.telegram.org";
pub const BOT_API_DOCS_URL: &str = "https://core.telegram.org/bots/api";

use extractor::Extractor;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Extractor: {0}")]
    Extractor(
        #[from]
        #[source]
        ExtractorError,
    ),
    #[error("Parser: {0}")]
    Parse(
        #[from]
        #[source]
        ParseError,
    ),
}

pub fn get(html_doc: &str) -> Result<Parsed, Error> {
    let extractor = Extractor::from_str(html_doc);
    let extracted = extractor.extract()?;
    let parsed = parser::parse(extracted)?;
    Ok(parsed)
}

fn generate(url: &str, publish_dir: &Path) -> anyhow::Result<()> {
    let html = reqwest::blocking::get(url)?.error_for_status()?.text()?;
    let schema = custom2::generate(get(&html)?);
    let content = serde_json::to_vec_pretty(&schema)?;

    fs::create_dir_all(publish_dir)?;
    // Keep the previous schema intact even if writing the replacement fails.
    let temporary = publish_dir.join(format!(".custom_v2.json.{}.tmp", std::process::id()));
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = output.write_all(&content).and_then(|()| output.sync_all());
    drop(output);
    let published =
        written.and_then(|()| fs::rename(&temporary, publish_dir.join("custom_v2.json")));
    if published.is_err() {
        let _ = fs::remove_file(temporary);
    }
    published?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    pretty_env_logger::init();

    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| BOT_API_DOCS_URL.to_string());

    generate(&url, Path::new("schema"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, net::TcpListener, thread, time::Duration};

    const FIXTURE: &str = include_str!("../tests/fixtures/bot-api.html");

    fn fixture() -> String {
        let objects = (0..25)
            .map(|i| {
                format!(r##"<h4><a href="#example{i}"></a>Example{i}</h4><p>An example.</p>"##)
            })
            .collect::<String>();
        let methods = (0..25)
            .map(|i| format!(r##"<h4><a href="#getexample{i}"></a>getExample{i}</h4><p>Returns <em>True</em> on success.</p>"##))
            .collect::<String>();
        FIXTURE
            .replace("<!-- additional objects -->", &objects)
            .replace("<!-- additional methods -->", &methods)
    }

    #[test]
    fn visible_heading_can_change_with_anchor_intact() {
        let parsed = get(&fixture().replace(">Getting updates<", ">Receiving updates<")).unwrap();
        assert_eq!(parsed.methods.len(), 26);
        assert_eq!(parsed.objects.len(), 27);
        let ObjectData::Fields(fields) = &parsed.objects[0].data else {
            panic!("Update should have fields")
        };
        assert_eq!(fields.len(), 2);
    }

    #[test]
    fn missing_section_anchor_fails_even_with_original_heading() {
        let error = get(&fixture().replace("getting-updates", "renamed-anchor")).unwrap_err();
        assert!(matches!(
            error,
            Error::Extractor(ExtractorError::MissingSection("getting-updates"))
        ));
    }

    #[test]
    fn implausibly_short_schema_fails() {
        assert!(matches!(
            get(FIXTURE),
            Err(Error::Extractor(ExtractorError::Incomplete { .. }))
        ));
    }

    #[test]
    fn short_rows_fail_in_property_and_argument_tables() {
        for (cell, owner, expected) in [
            ("<td>The update ID</td>", "Update", 3),
            ("<td>Yes</td>", "sendMessage", 4),
        ] {
            let error = get(&fixture().replace(cell, "")).unwrap_err();
            assert!(
                matches!(error, Error::Extractor(ExtractorError::InvalidRow { name, expected: count, actual, row: 2 }) if name == owner && count == expected && actual + 1 == expected)
            );
        }
    }

    #[test]
    fn rich_text_union_contains_prose_types() {
        let generated = serde_json::to_value(custom2::generate(get(&fixture()).unwrap())).unwrap();
        let rich_text = &generated["objects"][1];
        assert_eq!(rich_text["name"], "RichText");
        assert_eq!(rich_text["type"], "any_of");
        assert_eq!(
            rich_text["any_of"],
            serde_json::json!([
                {"type":"reference", "reference":"RichTextBold"},
                {"type":"string", "enumeration":[]},
                {"type":"array", "array":{"type":"reference", "reference":"RichText"}},
            ])
        );
    }

    #[test]
    fn failed_http_or_parse_does_not_replace_schema() {
        let dir = Path::new("target").join(format!("schema-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let destination = dir.join("custom_v2.json");
        fs::write(&destination, "previous schema").unwrap();

        let html = fixture();
        for (status, body) in [
            ("503 Service Unavailable", html.clone()),
            ("200 OK", html.replace("<td>The update ID</td>", "")),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let error = generate(&url, &dir).unwrap_err();
            if status.starts_with("503") {
                assert_eq!(
                    error.downcast_ref::<reqwest::Error>().unwrap().status(),
                    Some(reqwest::StatusCode::SERVICE_UNAVAILABLE)
                );
            } else {
                assert!(matches!(
                    error.downcast_ref::<Error>(),
                    Some(Error::Extractor(ExtractorError::InvalidRow { .. }))
                ));
            }
            server.join().unwrap();
            assert_eq!(fs::read_to_string(&destination).unwrap(), "previous schema");
        }
        fs::remove_file(destination).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
