/// Where a link in the page leads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LinkTarget {
    /// Opens in the browser.
    Url(String),
    /// A file in the root, by its path from the root: opens in a new tab.
    File(String),
    /// Nothing to open: an anchor, another scheme, or a path that leaves
    /// the root.
    None,
}

/// How Compact Markdown classifies `![alt](source)` image references.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum CompactImageMode {
    /// Non-workspace Compact surfaces (Role/Crew prompts, Skills, Chat Info,
    /// Template Import): no workspace root. Only `https://` becomes a
    /// non-fetching chip; relative paths and other schemes stay inline alt text.
    #[default]
    NoRoot,
    /// Local Mission Feed and Question cards with a trusted `mission.cwd`:
    /// relative paths resolve against `""`, `https://` stays a non-fetching
    /// chip, and escaping/disallowed sources become blocked fallback chips.
    LocalWorkspace,
    /// Remote Mission Feed and Question cards: zero host disk access and zero
    /// network fetches; relative paths and `https://` stay non-fetching chips.
    RemoteMission,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ImageParseMode<'p> {
    Document(&'p str),
    Compact(CompactImageMode),
}

/// Why a Markdown image reference cannot be read from disk or fetched over HTTPS.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BlockedImageReason {
    /// Plain `http://` URL (only HTTPS loads in Files).
    HttpsOnly,
    /// Disallowed scheme (`file:`, `data:`, `javascript:`, etc.) or URL with credentials.
    UnsupportedScheme,
    /// Relative path escaping the root (`..`) or containing backslashes.
    EscapesRoot,
    /// Relative workspace image in a remote mission where host disk access is disabled.
    RemoteHostLocal,
}

/// Typed source for a Markdown `![alt](dest_url)` image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MarkdownImageSource {
    /// Root-contained normalized relative path from [`route`].
    Local(String),
    /// Trimmed `https://` URL without embedded credentials.
    Remote(String),
    /// Non-fetchable image reference rendered as a fallback chip without disk or network I/O.
    Blocked {
        raw: String,
        reason: BlockedImageReason,
    },
}

impl MarkdownImageSource {
    pub(crate) fn as_local(&self) -> Option<&str> {
        match self {
            Self::Local(path) => Some(path.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_remote(&self) -> Option<&str> {
        match self {
            Self::Remote(url) => Some(url.as_str()),
            _ => None,
        }
    }

    /// Fallback display text when an image's Markdown `alt` is empty:
    /// basename for local paths, or `host/last-segment` (or `host`) for URLs.
    pub(crate) fn fallback_label(&self) -> String {
        match self {
            Self::Local(path)
            | Self::Blocked {
                raw: path,
                reason: BlockedImageReason::EscapesRoot | BlockedImageReason::RemoteHostLocal,
            } => path
                .rsplit('/')
                .find(|segment| !segment.is_empty())
                .unwrap_or(path)
                .to_owned(),
            Self::Remote(raw) | Self::Blocked { raw, .. } => {
                if let Ok(parsed) = url::Url::parse(raw)
                    && let Some(host) = parsed.host_str()
                {
                    if let Some(last) = parsed
                        .path_segments()
                        .and_then(|segments| segments.rev().find(|s| !s.is_empty()))
                    {
                        format!("{host}/{last}")
                    } else {
                        host.to_owned()
                    }
                } else {
                    raw.clone()
                }
            }
        }
    }
}

/// Validates a remote image URL: must be `https://` with a host and no embedded
/// username or password so credentials are never sent.
pub(crate) fn parse_https_image_url(raw: &str) -> Result<url::Url, BlockedImageReason> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed).map_err(|_| BlockedImageReason::UnsupportedScheme)?;
    if parsed.scheme() == "http" {
        return Err(BlockedImageReason::HttpsOnly);
    }
    if parsed.scheme() != "https"
        || !parsed.has_host()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(BlockedImageReason::UnsupportedScheme);
    }
    Ok(parsed)
}

/// Classifies a Markdown image's `dest_url` according to the active surface policy.
/// Returns `None` when the image should collapse to plain inline alt text.
pub(super) fn classify_image_source(
    dest_url: &str,
    mode: ImageParseMode<'_>,
) -> Option<MarkdownImageSource> {
    let trimmed = dest_url.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    if trimmed.starts_with("//") {
        return match mode {
            ImageParseMode::Compact(CompactImageMode::NoRoot) => None,
            _ => Some(MarkdownImageSource::Blocked {
                raw: trimmed.to_owned(),
                reason: BlockedImageReason::UnsupportedScheme,
            }),
        };
    }

    if let Some((scheme, _)) = trimmed.split_once(':') {
        let is_scheme = scheme.len() > 1
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme || scheme.len() == 1 {
            if scheme.eq_ignore_ascii_case("https") {
                return match parse_https_image_url(trimmed) {
                    Ok(_) => Some(MarkdownImageSource::Remote(trimmed.to_owned())),
                    Err(reason) => match mode {
                        ImageParseMode::Compact(CompactImageMode::NoRoot) => None,
                        _ => Some(MarkdownImageSource::Blocked {
                            raw: trimmed.to_owned(),
                            reason,
                        }),
                    },
                };
            }
            let reason = if scheme.eq_ignore_ascii_case("http") {
                BlockedImageReason::HttpsOnly
            } else {
                BlockedImageReason::UnsupportedScheme
            };
            return match mode {
                ImageParseMode::Compact(CompactImageMode::NoRoot) => None,
                _ => Some(MarkdownImageSource::Blocked {
                    raw: trimmed.to_owned(),
                    reason,
                }),
            };
        }
    }

    match mode {
        ImageParseMode::Compact(CompactImageMode::NoRoot) => None,
        ImageParseMode::Document(from) => match route(trimmed, from) {
            LinkTarget::File(path) => Some(MarkdownImageSource::Local(path)),
            _ => Some(MarkdownImageSource::Blocked {
                raw: trimmed.to_owned(),
                reason: BlockedImageReason::EscapesRoot,
            }),
        },
        ImageParseMode::Compact(CompactImageMode::LocalWorkspace) => match route(trimmed, "") {
            LinkTarget::File(path) => Some(MarkdownImageSource::Local(path)),
            _ => Some(MarkdownImageSource::Blocked {
                raw: trimmed.to_owned(),
                reason: BlockedImageReason::EscapesRoot,
            }),
        },
        ImageParseMode::Compact(CompactImageMode::RemoteMission) => match route(trimmed, "") {
            LinkTarget::File(path) => Some(MarkdownImageSource::Blocked {
                raw: path,
                reason: BlockedImageReason::RemoteHostLocal,
            }),
            _ => Some(MarkdownImageSource::Blocked {
                raw: trimmed.to_owned(),
                reason: BlockedImageReason::EscapesRoot,
            }),
        },
    }
}

fn web_scheme(href: &str) -> Option<bool> {
    let (scheme, _) = href.split_once(':')?;
    let is_scheme = scheme.len() > 1
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if is_scheme || scheme.len() == 1 {
        Some(
            scheme.eq_ignore_ascii_case("http")
                || scheme.eq_ignore_ascii_case("https")
                || scheme.eq_ignore_ascii_case("mailto"),
        )
    } else {
        None
    }
}

fn route_scheme(href: &str) -> Option<LinkTarget> {
    web_scheme(href).map(|allowed| {
        if allowed {
            LinkTarget::Url(href.to_owned())
        } else {
            LinkTarget::None
        }
    })
}

/// Whether `href` uses an allowed web scheme (`http`, `https` or `mailto`),
/// without allocating.
pub(crate) fn is_web_url(href: &str) -> bool {
    let href = href.trim();
    !href.is_empty() && !href.starts_with('#') && web_scheme(href) == Some(true)
}

/// Where `href`, written in a Compact surface, leads: only `http`, `https`
/// and `mailto` open in the browser; anything else does nothing.
#[cfg(test)]
pub(crate) fn route_web(href: &str) -> LinkTarget {
    let href = href.trim();
    if is_web_url(href) {
        LinkTarget::Url(href.to_owned())
    } else {
        LinkTarget::None
    }
}

/// Where `href`, written in the Markdown file at `from` (a path from the
/// root), leads. A relative path resolves against the file's folder and a
/// path starting with `/` against the root, as on a forge; neither may leave
/// the root.
pub(crate) fn route(href: &str, from: &str) -> LinkTarget {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return LinkTarget::None;
    }
    if let Some(target) = route_scheme(href) {
        return target;
    }
    let path = href.split(['#', '?']).next().unwrap_or_default();
    if path.is_empty() {
        return LinkTarget::None;
    }
    let path = percent_decode(path);
    if path.contains('\\') || path.contains('\0') {
        return LinkTarget::None;
    }
    let mut parts: Vec<&str> = if path.starts_with('/') {
        Vec::new()
    } else {
        let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
        folder.split('/').filter(|part| !part.is_empty()).collect()
    };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return LinkTarget::None;
                }
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        LinkTarget::None
    } else {
        LinkTarget::File(parts.join("/"))
    }
}

/// `%20` and its kind back to the bytes they stand for; anything that is
/// not a valid escape stays as written.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
        match (bytes[index], hex(index + 1), hex(index + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                index += 3;
            }
            (byte, ..) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// The image format a local image's extension names; any other file is
/// not read as an image.
pub(crate) fn image_format(path: &str) -> Option<gpui::ImageFormat> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => gpui::ImageFormat::Png,
        "jpg" | "jpeg" => gpui::ImageFormat::Jpeg,
        "gif" => gpui::ImageFormat::Gif,
        "webp" => gpui::ImageFormat::Webp,
        "svg" => gpui::ImageFormat::Svg,
        "bmp" => gpui::ImageFormat::Bmp,
        _ => return None,
    })
}
