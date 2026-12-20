//! Desktop handling for `openbazaar://store/...` deep links.
//!
//! Pairing links (`openbazaar://pair?...`) continue to be pasted in the shop UI.
//! Store/listing links are forwarded into the shop webview as `__obDeepLink(url)`.

/// True when `arg` is an OpenBazaar store or listing deep link.
pub fn is_store_deep_link(arg: &str) -> bool {
    let trimmed = arg.trim();
    let rest = trimmed
        .strip_prefix("openbazaar://")
        .or_else(|| trimmed.strip_prefix("OPENBAZAAR://"))
        .or_else(|| trimmed.strip_prefix("openbazaar:"))
        .or_else(|| trimmed.strip_prefix("OPENBAZAAR:"));
    let Some(rest) = rest else {
        return false;
    };
    let rest = rest.trim_start_matches('/');
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    match (parts.next(), parts.next()) {
        (Some(store), Some(id)) if store.eq_ignore_ascii_case("store") => {
            id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
        }
        _ => false,
    }
}

/// First store/listing deep link in process args, if any.
pub fn from_args<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .map(|s| s.as_ref().to_string())
        .find(|arg| is_store_deep_link(arg))
}

/// JS snippet that delivers a deep link into the shop page.
pub fn inject_script(url: &str) -> String {
    let escaped = url
        .replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!(
        r#"(function(){{var u='{escaped}';if(typeof window.__obDeepLink==='function'){{window.__obDeepLink(u);}}else{{window.__obPendingDeepLink=u;window.dispatchEvent(new CustomEvent('ob-deep-link',{{detail:u}}));}}}})();"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_store_links_only() {
        let id = "ab".repeat(32);
        assert!(is_store_deep_link(&format!("openbazaar://store/{id}")));
        assert!(is_store_deep_link(&format!("openbazaar://store/{id}/listing/mug")));
        assert!(!is_store_deep_link("openbazaar://pair?v=2&s=abc"));
        assert!(!is_store_deep_link("https://shop.openbazaar.org/store/x"));
        let link = format!("openbazaar://store/{id}");
        assert_eq!(
            from_args(["openbazaar-desktop", link.as_str()]),
            Some(link.clone())
        );
    }
}
