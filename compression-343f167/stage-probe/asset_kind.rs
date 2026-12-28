use serde::{Deserialize,Serialize};
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Css,
    Javascript,
    Png,
    Jpeg,
    Svg,
    Webp,
    Woff,
    Woff2,
    Json,
    Text,
}
impl AssetKind {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Css => "css",
            Self::Javascript => "js",
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Svg => "svg",
            Self::Webp => "webp",
            Self::Woff => "woff",
            Self::Woff2 => "woff2",
            Self::Json => "json",
            Self::Text => "txt",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            Self::Css => "text/css",
            Self::Javascript => "application/javascript",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Svg => "image/svg+xml",
            Self::Webp => "image/webp",
            Self::Woff => "font/woff",
            Self::Woff2 => "font/woff2",
            Self::Json => "application/json",
            Self::Text => "text/plain",
        }
    }
    pub fn from_path(path: &str) -> Option<Self> {
        Some(
            match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
                "css" => Self::Css,
                "js" | "mjs" => Self::Javascript,
                "png" => Self::Png,
                "jpg" | "jpeg" => Self::Jpeg,
                "svg" => Self::Svg,
                "webp" => Self::Webp,
                "woff" => Self::Woff,
                "woff2" => Self::Woff2,
                "json" => Self::Json,
                "txt" => Self::Text,
                _ => return None,
            },
        )
    }
}

