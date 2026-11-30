//! Backend-neutral theme values used by the prototype.

/// An opaque `0xRRGGBB` color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

/// Semantic colors shared by both prototype backends.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    /// Window and list-row surface.
    pub surface: u32,
    /// Raised control surface.
    pub accent: u32,
    /// Primary foreground.
    pub ink: u32,
    /// Foreground drawn on the accent surface.
    pub accent_ink: u32,
}

impl Theme {
    /// Dark prototype theme.
    pub const fn dark() -> Self {
        Self {
            surface: 0x18232b,
            accent: 0x365849,
            ink: 0xf0f4e8,
            accent_ink: 0xf0f4e8,
        }
    }
}
