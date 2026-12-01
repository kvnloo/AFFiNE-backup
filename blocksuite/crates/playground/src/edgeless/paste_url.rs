//! Place links on the canvas as surface-parented cards.

use std::{borrow::Cow, net::Ipv6Addr};

use crate::PlaygroundView;
use blocksuite_playground_doc::schema::BlockSpec;
use serde_json::{Map, Value};
use ui::{Context, Window};

pub(super) struct CanvasUrlCard {
    block: BlockSpec,
    params: Map<String, Value>,
}

fn decode_component(raw: &str) -> Option<String> {
    let mut bytes = raw.bytes();
    let mut out = Vec::with_capacity(raw.len());
    while let Some(byte) = bytes.next() {
        out.push(if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    String::from_utf8(out).ok()
}

fn encode_component(raw: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn reference_params(query: &str) -> Option<Map<String, Value>> {
    let mut params = Map::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(&key.replace('+', " "))?;
        let value = decode_component(&raw.replace('+', " "))?;
        if matches!(key.as_str(), "blockIds" | "elementIds") {
            let ids = params
                .entry(key)
                .or_insert_with(|| Value::Array(Vec::new()));
            ids.as_array_mut()?
                .extend(value.split(',').filter(|s| !s.is_empty()).map(Value::from));
        } else {
            params.insert(key, Value::String(value));
        }
    }
    Some(params)
}

pub(crate) fn linked_card_url(room: &str, doc: &str, params: Option<&Value>) -> String {
    linked_card_url_for_origin(None, room, doc, params)
}

fn block_link_origin(origin: Option<&str>) -> Cow<'_, str> {
    origin
        .filter(|s| !s.trim().is_empty())
        .map(Cow::Borrowed)
        .unwrap_or_else(|| Cow::Owned(crate::default_block_link_origin()))
}

pub(crate) fn linked_card_url_for_origin(
    origin: Option<&str>,
    room: &str,
    doc: &str,
    params: Option<&Value>,
) -> String {
    let origin = block_link_origin(origin);
    let mut url = format!(
        "{}/workspace/{}/{}",
        origin.trim_end_matches('/'),
        encode_component(room),
        encode_component(doc)
    );
    let mut delimiter = '?';
    for (key, value) in params.and_then(Value::as_object).into_iter().flatten() {
        let value = match value {
            Value::String(s) => s.clone(),
            Value::Array(ids) => ids
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
            _ => continue,
        };
        url.push(delimiter);
        url.push_str(&encode_component(key));
        url.push('=');
        url.push_str(&encode_component(&value));
        delimiter = '&';
    }
    url
}

fn split_url(raw: &str) -> Option<(&str, &str, &str, &str)> {
    let (scheme, rest) = raw.split_once("://")?;
    let rest = rest.split('#').next()?;
    let (address, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path_start = address.find('/').unwrap_or(address.len());
    let (authority, path) = address.split_at(path_start);
    (!authority.is_empty()).then_some((scheme, authority, path, query))
}

#[derive(PartialEq, Eq)]
enum Host {
    Name(String),
    Ipv6(Ipv6Addr),
}

fn http_origin(scheme: &str, authority: &str) -> Option<(&'static str, Host, u16)> {
    let (scheme, default_port) = if scheme.eq_ignore_ascii_case("https") {
        ("https", 443)
    } else if scheme.eq_ignore_ascii_case("http") {
        ("http", 80)
    } else {
        return None;
    };
    let (host, suffix) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (literal, suffix) = bracketed.split_once(']')?;
        (Host::Ipv6(literal.parse().ok()?), suffix)
    } else {
        let port_start = authority.find(':').unwrap_or(authority.len());
        let (host, suffix) = authority.split_at(port_start);
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        {
            return None;
        }
        (Host::Name(host.to_ascii_lowercase()), suffix)
    };
    let port = if suffix.is_empty() {
        default_port
    } else {
        let digits = suffix.strip_prefix(':')?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()?
    };
    Some((scheme, host, port))
}

pub(super) fn canvas_url_card(
    raw: &str,
    origin: Option<&str>,
    workspace: &str,
) -> Option<CanvasUrlCard> {
    let url = crate::clipboard::sanitize::sanitize_url(raw)?;
    if url.chars().any(char::is_whitespace) {
        return None;
    }
    let (scheme, authority, path, query) = split_url(&url)?;
    let is_http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let same_origin = || {
        let base = block_link_origin(origin);
        let Some((base_scheme, base_authority, _, _)) = split_url(base.trim()) else {
            return false;
        };
        http_origin(scheme, authority)
            .is_some_and(|link| http_origin(base_scheme, base_authority).as_ref() == Some(&link))
    };
    if let Some(path) = path.trim_end_matches('/').strip_prefix("/workspace/")
        && let Some((room, doc)) = path.split_once('/')
        && !doc.contains('/')
        && !path.contains('\\')
        && (scheme.eq_ignore_ascii_case("affine") && !authority.contains(['@', '\\'])
            || is_http && same_origin())
        && let Some(room) = decode_component(room)
        && room == workspace
        && let Some(page_id) = decode_component(doc)
        && !matches!(page_id.as_str(), "." | "..")
        && !matches!(room.as_str(), "." | "..")
        && let Some(params) = reference_params(query)
    {
        return Some(CanvasUrlCard {
            block: BlockSpec::EmbedLinkedDoc {
                page_id,
                style: "horizontal".into(),
                caption: String::new(),
            },
            params,
        });
    }
    is_http.then_some(CanvasUrlCard {
        block: BlockSpec::Bookmark {
            url,
            title: None,
            description: None,
        },
        params: Map::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn self_hosted_canvas_links_round_trip_reference_params() {
        let origin = Some("https://team.example:8443/");
        let room = "team /研";
        let url = "https://TEAM.example:8443/workspace/team%20%2F%E7%A0%94/doc%20id?blockIds=a,,b&mode=edgeless&elementIds=e&elementIds=f,";
        let card = canvas_url_card(url, origin, room).unwrap();
        let BlockSpec::EmbedLinkedDoc { page_id, .. } = card.block else {
            panic!("expected a linked document");
        };
        assert_eq!(page_id, "doc id");
        let params = Value::Object(card.params);
        assert_eq!(
            params,
            json!({"blockIds": ["a", "b"], "elementIds": ["e", "f"], "mode": "edgeless"})
        );

        let copied = linked_card_url_for_origin(origin, room, &page_id, Some(&params));
        assert_eq!(
            copied,
            "https://team.example:8443/workspace/team%20%2F%E7%A0%94/doc%20id?blockIds=a%2Cb&mode=edgeless&elementIds=e%2Cf"
        );
        let pasted = canvas_url_card(&copied, origin, room).unwrap();
        assert!(
            matches!(pasted.block, BlockSpec::EmbedLinkedDoc { page_id: id, .. } if id == page_id)
        );
        assert_eq!(Value::Object(pasted.params), params);
    }

    #[test]
    fn canvas_url_card_checks_origin_and_workspace() {
        for (origin, raw, linked) in [
            (None, "https://app.affine.pro:443/workspace/w/d", true),
            (Some(" "), "https://app.affine.pro/workspace/w/d", true),
            (None, "http://app.affine.pro/workspace/w/d", false),
            (None, "https://app.affine.pro:8443/workspace/w/d", false),
            (None, "https://app.affine.pro/workspace/other/d", false),
            (None, "https://external.example/workspace/w/d", false),
            (None, "affine://desktop/workspace/w/d", true),
            (
                Some("http://[::1]:8080"),
                "http://[::1]:8080/workspace/w/d",
                true,
            ),
            (
                Some("http://[::1]:8080"),
                "http://[0:0:0:0:0:0:0:1]:8080/workspace/w/d",
                true,
            ),
            (
                Some("https://team.example:8443"),
                "https://user@team.example:8443/workspace/w/d",
                false,
            ),
            (
                Some("http://team.example"),
                "http://team.example:80/workspace/w/d",
                true,
            ),
            (
                Some("http://localhost:8080"),
                "http://localhost:8080/workspace/w/d?mode=page&blockIds=b1",
                true,
            ),
            (
                Some("http://localhost:8080"),
                "https://localhost:8080/workspace/w/d",
                false,
            ),
            (
                Some("https://team.example:8443"),
                "https://team.example/workspace/w/d",
                false,
            ),
        ] {
            let card = canvas_url_card(raw, origin, "w").unwrap();
            match card.block {
                BlockSpec::EmbedLinkedDoc { page_id, .. } => {
                    assert!(linked, "{raw}");
                    assert_eq!(page_id, "d", "{raw}");
                }
                BlockSpec::Bookmark { url, .. } => {
                    assert!(!linked, "{raw}");
                    assert_eq!(url, raw);
                }
                _ => panic!("unexpected card for {raw}"),
            }
        }
    }

    #[test]
    fn canvas_url_card_filters_empty_reference_ids() {
        let url = "https://team.example/workspace/w/d?blockIds=&elementIds=";
        let card = canvas_url_card(url, Some("https://team.example"), "w").unwrap();
        assert!(matches!(card.block, BlockSpec::EmbedLinkedDoc { .. }));
        assert_eq!(
            Value::Object(card.params),
            json!({"blockIds": [], "elementIds": []})
        );
    }
}

impl PlaygroundView {
    pub(crate) fn canvas_linked_card_url(&self, doc: &str, params: Option<&Value>) -> String {
        linked_card_url_for_origin(
            self.block_link_origin.as_deref(),
            self.state.workspace.room(),
            doc,
            params,
        )
    }

    pub(super) fn paste_canvas_url(
        &mut self,
        card: CanvasUrlCard,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (_, size) = self.canvas_rect(window);
        let (x, y) = self.edgeless.camera.viewport_center_world(size);
        let Some((w, h)) = crate::block_flow::embed_card_size("horizontal") else {
            return false;
        };
        let id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let Some(index) = self
            .snapshot
            .as_deref()
            .and_then(|s| super::next_spatial_index(s).ok())
        else {
            return false;
        };
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now, |page| {
                let surface = page.ensure_surface_block(now)?;
                page.add_block(&id, card.block, Some(&surface), None, now)?;
                if !card.params.is_empty() {
                    let params = blocksuite_playground_doc::schema::json_to_session_value(
                        &Value::Object(card.params),
                    );
                    page.set_block_prop(&id, "prop:params", params, now)?;
                }
                page.set_block_xywh(
                    &id,
                    [
                        (x - w / 2.0).into(),
                        (y - h / 2.0).into(),
                        w.into(),
                        h.into(),
                    ],
                    now,
                )?;
                page.set_block_index(&id, &index, now)?;
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless_set_selection([id], cx);
            return true;
        }
        false
    }
}
