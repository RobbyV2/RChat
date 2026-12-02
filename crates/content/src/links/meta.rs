use url::Url;

use super::{DESCRIPTION_MAX, SITE_NAME_MAX, TITLE_MAX, parse_color};

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn cap(s: &str, n: usize) -> Option<String> {
    let t = decode_entities(s.trim());
    match t.is_empty() {
        true => None,
        false => Some(t.chars().take(n).collect()),
    }
}

fn image_url(raw: &str, base: &Url) -> Option<String> {
    let joined = base.join(decode_entities(raw.trim()).as_str()).ok()?;
    match joined.scheme() {
        "http" | "https" => Some(joined.to_string().chars().take(1000).collect()),
        _ => None,
    }
}

/// What a page says about itself in its `og:`, `twitter:` and plain meta tags.
#[derive(Clone, Default)]
pub struct Meta {
    pub site_name: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub video: Option<String>,
    pub color: Option<String>,
}

impl Meta {
    pub fn is_empty(&self) -> bool {
        self.site_name.is_none()
            && self.title.is_none()
            && self.description.is_none()
            && self.image.is_none()
            && self.video.is_none()
    }
}

/// Reads the card of a page from its HTML: the site name, title and description cut to the
/// card caps, and the image and video addresses resolved against `base`.
pub fn parse_meta(html: &str, base: &Url) -> Meta {
    let mut meta = Meta::default();
    let mut fallback_title: Option<String> = None;
    let mut fallback_desc: Option<String> = None;
    let mut theme: Option<String> = None;
    let mut theme_media: Option<String> = None;
    let mut tile: Option<String> = None;
    let mut video_type = None;
    let dom = match tl::parse(html, tl::ParserOptions::default()) {
        Ok(dom) => dom,
        Err(_) => return meta,
    };
    let parser = dom.parser();
    for node in dom.nodes() {
        let tag = match node.as_tag() {
            Some(tag) => tag,
            None => continue,
        };
        let name = tag.name().as_utf8_str();
        if name.eq_ignore_ascii_case("title") && fallback_title.is_none() {
            fallback_title = cap(&tag.inner_text(parser), TITLE_MAX);
            continue;
        }
        if !name.eq_ignore_ascii_case("meta") {
            continue;
        }
        let attr = |key: &str| {
            tag.attributes()
                .get(key)
                .flatten()
                .map(|v| v.as_utf8_str().into_owned())
        };
        let key = attr("property")
            .or_else(|| attr("name"))
            .unwrap_or_default();
        let content = match attr("content") {
            Some(content) => content,
            None => continue,
        };
        match key.as_str() {
            "og:site_name" if meta.site_name.is_none() => {
                meta.site_name = cap(&content, SITE_NAME_MAX)
            }
            "og:title" if meta.title.is_none() => meta.title = cap(&content, TITLE_MAX),
            "og:description" if meta.description.is_none() => {
                meta.description = cap(&content, DESCRIPTION_MAX)
            }
            "og:image" | "og:image:url" if meta.image.is_none() => {
                meta.image = image_url(&content, base)
            }
            "og:video" | "og:video:url" | "og:video:secure_url" if meta.video.is_none() => {
                meta.video = image_url(&content, base)
            }
            "og:video:type" if video_type.is_none() => {
                video_type = Some(content.trim().to_ascii_lowercase())
            }
            "twitter:title" if meta.title.is_none() => meta.title = cap(&content, TITLE_MAX),
            "twitter:description" if meta.description.is_none() => {
                meta.description = cap(&content, DESCRIPTION_MAX)
            }
            "twitter:image" | "twitter:image:src" if meta.image.is_none() => {
                meta.image = image_url(&content, base)
            }
            "description" if fallback_desc.is_none() => {
                fallback_desc = cap(&content, DESCRIPTION_MAX)
            }
            _ if key.eq_ignore_ascii_case("theme-color") => {
                let slot = match attr("media") {
                    Some(_) => &mut theme_media,
                    None => &mut theme,
                };
                if slot.is_none() {
                    *slot = parse_color(&content);
                }
            }
            _ if key.eq_ignore_ascii_case("msapplication-tilecolor") && tile.is_none() => {
                tile = parse_color(&content)
            }
            _ => {}
        }
    }
    if video_type
        .as_deref()
        .is_some_and(|mime| !matches!(mime, "video/mp4" | "video/webm" | "video/quicktime"))
    {
        meta.video = None;
    }
    meta.title = meta.title.or(fallback_title);
    meta.description = meta.description.or(fallback_desc);
    meta.color = theme.or(theme_media).or(tile);
    meta
}
