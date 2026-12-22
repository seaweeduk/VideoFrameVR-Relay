//! VideoFrameVR's artwork and the window's line icons.

use rune::{Icon, Image, ImageCache, Pixels};
use std::sync::{LazyLock, OnceLock};

/// The mark's side in the sidebar, in points.
pub const MARK_SIDE: f32 = 44.0;
/// The wordmark's width beside it. It is 11 points high.
pub const WORDMARK_WIDTH: f32 = 104.0;
/// The connection picture's width at its largest. It is two fifths as high.
pub const CONNECTION_WIDTH: f32 = 400.0;
/// The artwork is reduced to these many pixels a point. Its halved copies then fit screens
/// of one, two and four pixels a point exactly, and the nearest serves the rest.
const DENSITY: f32 = 4.0;

struct Artwork {
    mark: Image,
    light: Image,
    dark: Image,
    connection: Image,
}

static ARTWORK: OnceLock<Artwork> = OnceLock::new();
static NOTHING: LazyLock<Pixels> = LazyLock::new(Pixels::new);

/// Reduces the artwork to the sizes it is drawn at, off the window's thread. A picture shows
/// once it is ready.
pub fn load(cache: &ImageCache) {
    let reduced = |bytes: &'static [u8], width| cache.load_scaled(bytes, width, DENSITY);
    let _ = ARTWORK.set(Artwork {
        mark: reduced(include_bytes!("../../assets/icon-256.png"), MARK_SIDE),
        light: reduced(
            include_bytes!("../../assets/wordmark-light.png"),
            WORDMARK_WIDTH,
        ),
        dark: reduced(
            include_bytes!("../../assets/wordmark-dark.png"),
            WORDMARK_WIDTH,
        ),
        connection: reduced(
            include_bytes!("../../assets/connection.png"),
            CONNECTION_WIDTH,
        ),
    });
}

fn shown(picture: fn(&Artwork) -> &Image) -> &'static Pixels {
    ARTWORK
        .get()
        .map_or(&NOTHING, |artwork| picture(artwork).pixels())
}

pub fn mark() -> &'static Pixels {
    shown(|artwork| &artwork.mark)
}

/// The wordmark for a dark or a light window.
pub fn wordmark(dark: bool) -> &'static Pixels {
    shown(if dark {
        |artwork| &artwork.dark
    } else {
        |artwork| &artwork.light
    })
}

pub fn connection() -> &'static Pixels {
    shown(|artwork| &artwork.connection)
}

pub static HOME: Icon = Icon {
    name: "home",
    view: 20.0,
    body: r#"<path d="M2.5 8.5 10 2l7.5 6.5v8a1 1 0 0 1-1 1H12v-6H8v6H3.5a1 1 0 0 1-1-1Z" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};

pub static SEND: Icon = Icon {
    name: "send",
    view: 20.0,
    body: r#"<path d="M2 8.5 17.5 2.5 11.5 18 9 11 2 8.5ZM9 11l8.5-8.5" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};

pub static PLAY: Icon = Icon {
    name: "play",
    view: 20.0,
    body: r#"<circle cx="10" cy="10" r="8" stroke="currentColor" stroke-width="1.6"/><path d="M8 6.25v7.5L14 10Z" fill="currentColor"/>"#,
};

pub static SOURCES: Icon = Icon {
    name: "sources",
    view: 20.0,
    body: r#"<path d="M2 6l8-4 8 4-8 4ZM2 10l8 4 8-4M2 14l8 4 8-4" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static SETTINGS: Icon = Icon {
    name: "settings",
    view: 20.0,
    body: r#"<path d="M2 6h2m5 0h9M2 14h9m5 0h2M9 6a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0Zm7 8a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0Z" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

pub static MONITOR: Icon = Icon {
    name: "monitor",
    view: 20.0,
    body: r#"<rect x="2" y="3" width="16" height="11" rx="2" stroke="currentColor" stroke-width="1.6"/><path d="M10 14v3.5m-3.5 0h7" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

pub static SUN: Icon = Icon {
    name: "sun",
    view: 20.0,
    body: r#"<circle cx="10" cy="10" r="4" stroke="currentColor" stroke-width="1.6"/><path d="M10 1v2m0 14v2M1 10h2m14 0h2M3.6 3.6 5 5m10 10 1.4 1.4M3.6 16.4 5 15M15 5l1.4-1.4" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

pub static MOON: Icon = Icon {
    name: "moon",
    view: 20.0,
    body: r#"<path d="M17.8 11.9A8 8 0 1 1 8.1 2.2a7 7 0 0 0 9.7 9.7Z" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};

pub static LINK: Icon = Icon {
    name: "link",
    view: 20.0,
    body: r#"<path d="m7 13 6-6M7 8 5 10a3.54 3.54 0 0 0 5 5l2-2M8 7l2-2a3.54 3.54 0 0 1 5 5l-2 2" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

pub static EXTERNAL_LINK: Icon = Icon {
    name: "external-link",
    view: 20.0,
    body: r#"<path d="M8 4H4a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-4M11 2h7v7M18 2l-9 9" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
