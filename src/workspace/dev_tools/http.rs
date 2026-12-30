use std::collections::BTreeMap;

pub(in crate::workspace) fn curl_command(text: &str, line: usize) -> Result<String, String> {
    let request = parse(text, line, &BTreeMap::new())?;
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\"'\"'"));
    let mut command = "curl --globoff".to_owned();
    for (name, value) in request {
        command.push_str(" --");
        command.push_str(name);
        if let Some(value) = value {
            command.push(' ');
            command.push_str(&quote(&value));
        }
    }
    Ok(command)
}

pub(in crate::workspace) fn curl_config(
    text: &str,
    line: usize,
    environment: &BTreeMap<String, String>,
) -> Result<String, String> {
    let request = parse(text, line, environment)?;
    let mut config = "silent\nshow-error\ninclude\ngloboff\nmax-time = 30\nmax-filesize = 4194304\nproto = \"=http,https\"\n".to_owned();
    for (name, value) in request {
        if let Some(value) = value {
            add_option(&mut config, name, &value);
        } else {
            config.push_str(name);
            config.push('\n');
        }
    }
    Ok(config)
}

fn parse(
    text: &str,
    line: usize,
    environment: &BTreeMap<String, String>,
) -> Result<Vec<(&'static str, Option<String>)>, String> {
    let rows: Vec<_> = text.lines().collect();
    let start = rows
        .iter()
        .take(line + 1)
        .rposition(|row| row.starts_with("###"))
        .map_or(0, |index| index + 1);
    let end = rows
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, row)| row.starts_with("###"))
        .map_or(rows.len(), |(index, _)| index);
    let mut variables: BTreeMap<_, _> = environment
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    variables.extend(
        rows[..end]
            .iter()
            .filter_map(|row| row.trim().strip_prefix('@')?.split_once('='))
            .map(|(key, value)| (key.trim(), value.trim())),
    );
    let mut request = rows[start..end].iter().copied().skip_while(|row| {
        let row = row.trim();
        row.is_empty() || row.starts_with(['#', '@']) || row.starts_with("//")
    });
    let first = request
        .next()
        .ok_or("Place the caret inside an HTTP request.")?;
    let mut pieces = first.split_whitespace();
    let method = pieces.next().ok_or("Enter an HTTP method.")?;
    if method.is_empty() || !method.bytes().all(token) {
        return Err("Invalid HTTP method.".into());
    }
    let address = substitute(pieces.next().ok_or("Enter an HTTP URL.")?, &variables)?;
    let parsed = url::Url::parse(&address).map_err(|error| error.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err("Enter an http:// or https:// URL.".into());
    }
    if let Some(version) = pieces.next()
        && (!matches!(version, "HTTP/1.1" | "HTTP/2") || pieces.next().is_some())
    {
        return Err("The request line should contain a method and URL.".into());
    }
    let mut options = vec![("url", Some(address))];
    if method == "HEAD" {
        options.push(("head", None));
    } else {
        options.push(("request", Some(method.to_owned())));
    }
    for row in request.by_ref() {
        if row.trim().is_empty() {
            break;
        }
        if row.starts_with('#') || row.starts_with("//") {
            continue;
        }
        let (key, value) = row
            .split_once(':')
            .ok_or("Separate the request headers from the body with an empty line.")?;
        if key.is_empty() || !key.bytes().all(token) {
            return Err("Invalid HTTP header name.".into());
        }
        let value = substitute(value.trim_start(), &variables)?;
        if value.contains(['\r', '\n', '\0']) {
            return Err("Each HTTP header must fit on one line.".into());
        }
        options.push(("header", Some(format!("{key}: {value}"))));
    }
    let body = request.collect::<Vec<_>>().join("\n");
    if !body.is_empty() {
        let body = substitute(&body, &variables)?;
        options.push(("data-raw", Some(body)));
    }
    Ok(options)
}

fn token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn substitute(source: &str, variables: &BTreeMap<&str, &str>) -> Result<String, String> {
    let mut result = String::new();
    let mut rest = source;
    while let Some((prefix, possible)) = rest.split_once("{{") {
        result.push_str(prefix);
        let (key, after) = possible
            .split_once("}}")
            .ok_or("An HTTP variable is missing its closing braces.")?;
        result.push_str(
            variables
                .get(key.trim())
                .copied()
                .ok_or_else(|| format!("HTTP variable {key} is undefined."))?,
        );
        if result.len() > 2 * 1024 * 1024 {
            return Err("Expanded HTTP request is too large.".into());
        }
        rest = after;
    }
    result.push_str(rest);
    Ok(result)
}

fn add_option(config: &mut String, option: &str, value: &str) {
    config.push_str(option);
    config.push_str(" = \"");
    for ch in value.chars() {
        match ch {
            '\\' => config.push_str("\\\\"),
            '"' => config.push_str("\\\""),
            '\n' => config.push_str("\\n"),
            '\r' => config.push_str("\\r"),
            '\t' => config.push_str("\\t"),
            _ => config.push(ch),
        }
    }
    config.push_str("\"\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_use_the_caret_and_escape_curl_config_values() {
        let request = "@host = https://example.test\nGET {{host}}/first\n###\nPOST {{host}}/second\nContent-Type: application/json\n\n{\"name\":\"Sill\"}";
        let config = curl_config(request, 5, &BTreeMap::new()).unwrap();
        assert!(config.contains("request = \"POST\""));
        assert!(config.contains("url = \"https://example.test/second\""));
        assert!(config.contains("data-raw = \"{\\\"name\\\":\\\"Sill\\\"}\""));
        assert!(!config.contains("/first"));
        assert!(curl_config("GET file:///etc/passwd", 0, &BTreeMap::new()).is_err());
    }
}
