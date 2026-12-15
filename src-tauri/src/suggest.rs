//! Search suggestions from the search engine's suggestion service.

use std::{sync::LazyLock, time::Duration};

use tauri::Url;

/// A slow network must not hold up the suggestion list.
const TIMEOUT: Duration = Duration::from_millis(1000);

static AGENT: LazyLock<ureq::Agent> =
    LazyLock::new(|| ureq::AgentBuilder::new().timeout(TIMEOUT).build());

/// The engine's suggestion endpoint for `query`. Google and DuckDuckGo answer in the
/// OpenSearch format; Bing's OpenSearch endpoint is retired (204), so it uses its own.
fn endpoint(engine: &str, query: &str) -> Option<Url> {
    let (base, param, extra): (&str, &str, &[(&str, &str)]) = match engine {
        "duckduckgo" => ("https://duckduckgo.com/ac/", "q", &[("type", "list")]),
        "bing" => ("https://api.bing.com/qsonhs.aspx", "q", &[("type", "cb")]),
        _ => (
            "https://suggestqueries.google.com/complete/search",
            "q",
            &[("client", "firefox"), ("ie", "utf-8"), ("oe", "utf-8")],
        ),
    };
    let mut url = Url::parse(base).ok()?;
    url.query_pairs_mut()
        .extend_pairs(extra.iter().copied())
        .append_pair(param, query);
    Some(url)
}

/// The suggestions in an engine's response; anything unexpected gives none.
pub fn parse(engine: &str, json: &str, limit: usize) -> Vec<String> {
    let texts = if engine == "bing" {
        parse_bing(json)
    } else {
        parse_opensearch(json)
    };
    texts
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .take(limit)
        .collect()
}

/// `["query", ["suggestion", ...], ...]`
fn parse_opensearch(json: &str) -> Vec<String> {
    let Ok(serde_json::Value::Array(parts)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    let Some(serde_json::Value::Array(items)) = parts.get(1) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| item.as_str())
        .map(str::to_string)
        .collect()
}

/// `{"AS": {"Results": [{"Suggests": [{"Txt": "suggestion"}, ...]}, ...]}}`
fn parse_bing(json: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(results) = value["AS"]["Results"].as_array() else {
        return Vec::new();
    };
    results
        .iter()
        .filter_map(|r| r["Suggests"].as_array())
        .flatten()
        .filter_map(|s| s["Txt"].as_str())
        .map(str::to_string)
        .collect()
}

/// Blocking: call it off the main thread.
pub fn fetch(engine: &str, query: &str, limit: usize) -> Vec<String> {
    let Some(url) = endpoint(engine, query) else {
        return Vec::new();
    };
    match AGENT.get(url.as_str()).call() {
        Ok(response) => response
            .into_string()
            .map(|body| parse(engine, &body, limit))
            .unwrap_or_default(),
        Err(e) => {
            eprintln!("[suggest] {engine}: {e}");
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_opensearch_suggestions() {
        let json = r#"["git",["github","gitlab","git commands"],[],{"google:suggestsubtypes":[]}]"#;
        assert_eq!(
            parse("google", json, 4),
            ["github", "gitlab", "git commands"]
        );
        assert_eq!(parse("google", json, 2), ["github", "gitlab"]);
    }

    #[test]
    fn ignores_anything_unexpected() {
        assert!(parse("google", "", 4).is_empty());
        assert!(parse("google", "<html>blocked</html>", 4).is_empty());
        assert!(parse("google", r#"{"error":"nope"}"#, 4).is_empty());
        assert!(parse("google", r#"["git"]"#, 4).is_empty());
        assert_eq!(
            parse("google", r#"["git",["github",42,"  ",null,"gitlab"]]"#, 4),
            ["github", "gitlab"]
        );
    }

    #[test]
    fn parses_bing_suggestions() {
        let json = r#"{"AS":{"Query":"rust","FullResults":1,"Results":[{"Type":"AS","Suggests":[{"Txt":"rusta","Type":"AS"},{"Txt":"rustdesk","Type":"AS"}]},{"Type":"AS","Suggests":[{"Txt":"rust lang"}]}]}}"#;
        assert_eq!(parse("bing", json, 4), ["rusta", "rustdesk", "rust lang"]);
        assert!(parse("bing", "", 4).is_empty());
        assert!(parse("bing", r#"["rust",["x"]]"#, 4).is_empty());
    }

    #[test]
    fn endpoints_encode_the_query() {
        let url = endpoint("google", "c++ & rust").unwrap();
        assert_eq!(url.host_str(), Some("suggestqueries.google.com"));
        assert!(url.as_str().ends_with("q=c%2B%2B+%26+rust"));

        let ddg = endpoint("duckduckgo", "x").unwrap();
        assert_eq!(ddg.as_str(), "https://duckduckgo.com/ac/?type=list&q=x");

        let bing = endpoint("bing", "x").unwrap();
        assert_eq!(
            bing.as_str(),
            "https://api.bing.com/qsonhs.aspx?type=cb&q=x"
        );
    }
}
