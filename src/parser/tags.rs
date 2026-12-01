use crate::{parser::make_url_from_fragment, CORE_TELEGRAM_URL};
use html2md::{common::get_tag_attr, Handle, StructuredPrinter, TagHandler, TagHandlerFactory};
use std::collections::HashMap;

pub(crate) enum TagsHandlerFactory {
    Anchor,
    Image,
}

impl TagsHandlerFactory {
    pub(crate) fn new_in_map() -> HashMap<String, Box<dyn TagHandlerFactory>> {
        let mut map = HashMap::new();
        map.insert("a".to_string(), Box::new(TagsHandlerFactory::Anchor) as _);
        map.insert("img".to_string(), Box::new(TagsHandlerFactory::Image) as _);
        map
    }
}

impl TagHandlerFactory for TagsHandlerFactory {
    fn instantiate(&self) -> Box<dyn TagHandler> {
        match self {
            TagsHandlerFactory::Anchor => Box::<AnchorHandler>::default(),
            TagsHandlerFactory::Image => Box::new(ImageHandler),
        }
    }
}

#[derive(Default)]
struct AnchorHandler {
    inner: Option<(usize, String)>,
}

impl TagHandler for AnchorHandler {
    fn handle(&mut self, tag: &Handle, printer: &mut StructuredPrinter) {
        self.inner = get_tag_attr(tag, "href")
            .map(|value| normalize_href(&value))
            .map(|value| (printer.data.len(), value))
    }

    fn after_handle(&mut self, printer: &mut StructuredPrinter) {
        let Some((pos, value)) = self.inner.as_ref() else {
            return;
        };
        if *pos != printer.data.len() {
            printer.insert_str(*pos, "[");
            printer.append_str(&format!("]({})", value));
        }
    }
}

pub(super) fn normalize_href(href: &str) -> String {
    let href = original_href(href);
    if href.starts_with('#') {
        make_url_from_fragment(href)
    } else if href.starts_with('/') && !href.starts_with("//") {
        [CORE_TELEGRAM_URL, href].concat()
    } else {
        href.to_string()
    }
}

fn original_href(href: &str) -> &str {
    let path = [
        "https://web.archive.org",
        "http://web.archive.org",
        "//web.archive.org",
        CORE_TELEGRAM_URL,
    ]
    .iter()
    .find_map(|host| href.strip_prefix(host))
    .unwrap_or(href);
    let Some((stamp, original)) = path.strip_prefix("/web/").and_then(|p| p.split_once('/')) else {
        return href;
    };
    let digits = stamp.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '_');
    if digits.len() == 14
        && digits.bytes().all(|c| c.is_ascii_digit())
        && (original.starts_with("https://") || original.starts_with("http://"))
    {
        original
    } else {
        href
    }
}

struct ImageHandler;

impl TagHandler for ImageHandler {
    fn handle(&mut self, tag: &Handle, printer: &mut StructuredPrinter) {
        let alt = get_tag_attr(tag, "alt");

        if let Some(alt) = alt {
            printer.append_str(&alt);
        } else {
            html2md::images::ImgHandler::default().handle(tag, printer)
        }
    }

    fn after_handle(&mut self, _printer: &mut StructuredPrinter) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BOT_API_DOCS_URL;

    #[test]
    fn empty_link_skipped() {
        let map = TagsHandlerFactory::new_in_map();
        let md = html2md::parse_html_custom(r#"<a href=""></a>"#, &map);
        assert_eq!(md, "");
    }

    #[test]
    fn make_absolute_a_href() {
        let map = TagsHandlerFactory::new_in_map();
        let md = html2md::parse_html_custom(r##"<a href="#fragment">This is a link</a>"##, &map);
        assert_eq!(
            md,
            format!("[This is a link]({}#fragment)", BOT_API_DOCS_URL)
        );
        let md =
            html2md::parse_html_custom(r##"<a href="/bots/webapps">This is a link</a>"##, &map);
        assert_eq!(
            md,
            format!("[This is a link]({}/bots/webapps)", CORE_TELEGRAM_URL)
        )
    }

    #[test]
    fn rewrites_wayback_links_to_originals() {
        let map = TagsHandlerFactory::new_in_map();
        for wrapper in [
            "/web/20250817052931/",
            "https://web.archive.org/web/20250817052931id_/",
            "//web.archive.org/web/20250817052931if_/",
            "https://core.telegram.org/web/20250817052931/",
        ] {
            let original = "https://example.org/path?a=b#fragment";
            let md = html2md::parse_html_custom(
                &format!(r#"<a href="{wrapper}{original}">docs</a>"#),
                &map,
            );
            assert_eq!(md, format!("[docs]({original})"));
        }
        assert_eq!(
            normalize_href("/web/custom/path"),
            "https://core.telegram.org/web/custom/path"
        );
    }

    #[test]
    fn extract_img_alt() {
        let map = TagsHandlerFactory::new_in_map();
        let md = html2md::parse_html_custom(
            r#"<img alt="🎲" src="//telegram.org/img/emoji/40/F09F8EB2.png" height="20" width="20">, <img alt="🎯" src="//telegram.org/img/emoji/40/F09F8EAF.png" height="20" width="20">"#,
            &map,
        );
        assert_eq!(md, "🎲, 🎯");

        const TAGS: &str = r#"<img src="//telegram.org/img/emoji/40/F09F8EB2.png" height="20" width="20">, <img src="//telegram.org/img/emoji/40/F09F8EAF.png" height="20" width="20">"#;
        let md = html2md::parse_html_custom(TAGS, &map);
        assert_eq!(md, TAGS);
    }
}
