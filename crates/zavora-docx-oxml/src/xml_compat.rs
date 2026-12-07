use quick_xml::events::{BytesRef, BytesText};

pub(crate) fn decode_text(text: &BytesText<'_>) -> String {
    text.decode().unwrap_or_default().into_owned()
}

pub(crate) fn decode_reference(reference: &BytesRef<'_>) -> String {
    if let Ok(Some(character)) = reference.resolve_char_ref() {
        return character.to_string();
    }

    let name = reference.decode().unwrap_or_default();
    match name.as_ref() {
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "amp" => "&".to_string(),
        "apos" => "'".to_string(),
        "quot" => "\"".to_string(),
        other => format!("&{other};"),
    }
}

/// Replace the predefined entities and character references in escaped XML text with the
/// characters they stand for. A reference this cannot resolve (a DTD entity, say) is kept as
/// written, so hostile input is never expanded and nothing else in the text is lost.
pub(crate) fn unescape_lenient(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let resolved = tail.find(';').filter(|&end| end <= 12).and_then(|end| {
            let name = &tail[1..end];
            let ch = match name {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "apos" => Some('\''),
                "quot" => Some('"'),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .map(|hex| u32::from_str_radix(hex, 16))
                    .or_else(|| name.strip_prefix('#').map(str::parse::<u32>))
                    .and_then(Result::ok)
                    .and_then(char::from_u32),
            };
            ch.map(|ch| (ch, end))
        });
        match resolved {
            Some((ch, end)) => {
                out.push(ch);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// An attribute value as text: UTF-8, with its entities resolved as [`unescape_lenient`] does.
pub(crate) fn attr_text(value: &[u8]) -> String {
    unescape_lenient(&String::from_utf8_lossy(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_lenient_resolves_predefined_and_numeric_references() {
        assert_eq!(
            unescape_lenient("R&amp;D &lt;b&gt; &quot;q&quot; &apos;s&apos; &#169; &#x2014;"),
            "R&D <b> \"q\" 's' \u{a9} \u{2014}"
        );
    }

    #[test]
    fn unescape_lenient_keeps_what_it_cannot_resolve() {
        assert_eq!(
            unescape_lenient("&i; and &amp; & alone"),
            "&i; and & & alone"
        );
        assert_eq!(unescape_lenient("no entities"), "no entities");
    }
}
