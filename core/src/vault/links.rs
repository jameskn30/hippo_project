use idna::punycode;
use markdown_it::parser::linkfmt::{LinkFormatter, MDLinkFormatter};
use mdurl::urlencode::{DECODE_DEFAULT_CHARS, ENCODE_DEFAULT_CHARS, decode, encode};

#[derive(Debug)]
pub(super) struct LinkFormat;

impl LinkFormatter for LinkFormat {
    fn validate_link(&self, url: &str) -> Option<()> {
        MDLinkFormatter.validate_link(url.trim())
    }

    fn normalize_link(&self, url: &str) -> String {
        let url = convert_hostname(url, |label| {
            if label.is_ascii() {
                Some(label.to_owned())
            } else {
                punycode::encode_str(label).map(|encoded| format!("xn--{encoded}"))
            }
        });
        encode(&url, ENCODE_DEFAULT_CHARS, true).into_owned()
    }

    fn normalize_link_text(&self, url: &str) -> String {
        let url = convert_hostname(url, |label| {
            if let Some(encoded) = label.strip_prefix("xn--") {
                punycode::decode_to_string(&encoded.to_ascii_lowercase())
            } else {
                Some(label.to_owned())
            }
        });
        decode(&url, DECODE_DEFAULT_CHARS.add(b'%')).into_owned()
    }
}

fn convert_hostname(url: &str, convert_label: impl Fn(&str) -> Option<String>) -> String {
    let mut parsed = mdurl::parse_url(url);
    if matches!(
        parsed.protocol.as_deref(),
        None | Some("http:" | "https:" | "mailto:")
    ) && let Some(host) = &mut parsed.hostname
        && let Some(labels) = host
            .split(['.', '\u{3002}', '\u{ff0e}', '\u{ff61}'])
            .map(convert_label)
            .collect::<Option<Vec<_>>>()
    {
        *host = labels.join(".");
    }
    parsed.to_string()
}
