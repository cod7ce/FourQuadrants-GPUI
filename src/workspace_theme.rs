//! The original eleven workspace palettes are from MonoCode (docs/licenses/monocode.txt).
//! Halftone Sun pairs warm paper with an original screened sunset illustration.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceTheme {
    #[default]
    Default,
    Harbor,
    Moss,
    Ember,
    Orchid,
    Tidepool,
    Dune,
    Rosewood,
    Glacier,
    Arcade,
    Ink,
    #[serde(rename = "halftone-sun")]
    HalftoneSun,
    #[serde(rename = "ember-halftone")]
    EmberHalftone,
    #[serde(rename = "verdant-halftone")]
    VerdantHalftone,
    #[serde(rename = "riso-halftone")]
    RisoHalftone,
}

#[derive(Clone, Copy)]
pub struct WorkspaceColors {
    pub surface: u32,
    pub panel: u32,
    pub solid: u32,
    pub text: u32,
    pub accent: u32,
    pub link: u32,
}

#[derive(Clone, Copy)]
pub struct ThemeArtwork {
    pub asset: &'static str,
    pub preview_asset: &'static str,
    pub opacity: f32,
    pub inks: [u32; 3],
}

impl WorkspaceTheme {
    pub fn artwork(self, dark: bool) -> Option<ThemeArtwork> {
        let (asset, preview_asset, opacity, inks) = match self {
            Self::HalftoneSun => (
                "halftone-sun.png",
                "halftone-sun-preview.png",
                0.42,
                [0xffd23f, 0xef6f26, 0xa32d0c],
            ),
            Self::EmberHalftone => (
                "ember-halftone.png",
                "ember-halftone-preview.png",
                if dark { 0.65 } else { 0.40 },
                [0xffe1b8, 0xff9b3d, 0xff5a1f],
            ),
            Self::VerdantHalftone => (
                "verdant-halftone.png",
                "verdant-halftone-preview.png",
                if dark { 0.65 } else { 0.30 },
                [0xa8e063, 0x75d887, 0x4f9e70],
            ),
            Self::RisoHalftone => (
                "riso-halftone.png",
                "riso-halftone-preview.png",
                if dark { 0.45 } else { 0.72 },
                [0xffb800, 0xff4f7b, 0x3a5bff],
            ),
            _ => return None,
        };
        Some(ThemeArtwork {
            asset,
            preview_asset,
            opacity,
            inks,
        })
    }

    pub const ALL: [Self; 15] = [
        Self::Default,
        Self::Harbor,
        Self::Moss,
        Self::Ember,
        Self::Orchid,
        Self::Tidepool,
        Self::Dune,
        Self::Rosewood,
        Self::Glacier,
        Self::Arcade,
        Self::Ink,
        Self::HalftoneSun,
        Self::EmberHalftone,
        Self::VerdantHalftone,
        Self::RisoHalftone,
    ];
    pub fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Default => ("默认", "Default"),
            Self::Harbor => ("港湾", "Harbor"),
            Self::Moss => ("苔藓", "Moss"),
            Self::Ember => ("余烬", "Ember"),
            Self::Orchid => ("兰花", "Orchid"),
            Self::Tidepool => ("潮池", "Tidepool"),
            Self::Dune => ("沙丘", "Dune"),
            Self::Rosewood => ("玫瑰木", "Rosewood"),
            Self::Glacier => ("冰川", "Glacier"),
            Self::Arcade => ("街机", "Arcade"),
            Self::Ink => ("墨色", "Ink"),
            Self::HalftoneSun => ("落日印彩", "Halftone Sun"),
            Self::EmberHalftone => ("余烬印彩", "Ember Halftone"),
            Self::VerdantHalftone => ("青翠印彩", "Verdant Halftone"),
            Self::RisoHalftone => ("孔版印彩", "Riso Halftone"),
        }
    }

    pub fn colors(self, dark: bool) -> WorkspaceColors {
        let [surface, panel, solid, text, accent, link] = match (self, dark) {
            (Self::Default, true) => [0x0d0d0d, 0x060606, 0x141414, 0xebebeb, 0x4da3f5, 0x7dd3fc],
            (Self::Default, false) => [0xf5f5f5, 0xffffff, 0xffffff, 0x2e2e2e, 0x4da3f5, 0x0866c6],
            (Self::Harbor, true) => [0x0b1018, 0x060a10, 0x121a26, 0xdbe4f0, 0x5b9cf2, 0x8cc4ff],
            (Self::Harbor, false) => [0xeef2f7, 0xffffff, 0xffffff, 0x1b2533, 0x2f6fd0, 0x1f5fbf],
            (Self::Moss, true) => [0x0d110e, 0x070a08, 0x151b17, 0xdde5dc, 0x6fbf73, 0x9ad6a0],
            (Self::Moss, false) => [0xf1f4ee, 0xffffff, 0xffffff, 0x1f2a20, 0x3d8a45, 0x2e7a3a],
            (Self::Ember, true) => [0x120e0c, 0x0a0706, 0x1c1613, 0xecdfd6, 0xf08a4b, 0xf6b07c],
            (Self::Ember, false) => [0xf7f2ee, 0xffffff, 0xffffff, 0x2d211b, 0xc75c1e, 0xb4501a],
            (Self::Orchid, true) => [0x110d16, 0x09070c, 0x1a1522, 0xe6def0, 0xb57cf0, 0xcfa6ff],
            (Self::Orchid, false) => [0xf4f0f8, 0xffffff, 0xffffff, 0x261e33, 0x8048c8, 0x6f3bb8],
            (Self::Tidepool, true) => [0x0a1213, 0x050a0b, 0x111c1e, 0xd8e8e8, 0x3fc1b5, 0x7fdcd3],
            (Self::Tidepool, false) => [0xedf5f5, 0xffffff, 0xffffff, 0x162a2b, 0x138a80, 0x0f7a71],
            (Self::Dune, true) => [0x13110d, 0x0b0a07, 0x1d1a14, 0xebe3d2, 0xd9b25c, 0xe8cc8a],
            (Self::Dune, false) => [0xf6f1e7, 0xfffdf8, 0xfffdf8, 0x2e2819, 0xa57d1e, 0x8c6914],
            (Self::Rosewood, true) => [0x140e10, 0x0b0809, 0x1e1518, 0xefdfe3, 0xe7798f, 0xf2a6b4],
            (Self::Rosewood, false) => [0xf8f0f2, 0xffffff, 0xffffff, 0x2f1f24, 0xc0405c, 0xa8344f],
            (Self::Glacier, true) => [0x0e1114, 0x080a0c, 0x161a1e, 0xe1e7ec, 0x7fb4d9, 0xa7d0ec],
            (Self::Glacier, false) => [0xf2f5f8, 0xffffff, 0xffffff, 0x20262d, 0x3a7aa8, 0x2d6a96],
            (Self::Arcade, true) => [0x0f0b1a, 0x08060f, 0x181229, 0xece6ff, 0xff5fd2, 0x5ff2ff],
            (Self::Arcade, false) => [0xf5f2fc, 0xffffff, 0xffffff, 0x231a3a, 0xc2189a, 0x0a7f90],
            (Self::Ink, true) => [0x000000, 0x000000, 0x0a0a0a, 0xf5f5f5, 0x7aa7ff, 0x9cc0ff],
            (Self::Ink, false) => [0xffffff, 0xffffff, 0xffffff, 0x000000, 0x0050d8, 0x0040b0],
            (Self::HalftoneSun, true) => {
                [0x1b100d, 0x251712, 0x2e1c15, 0xffe9c4, 0xffd23f, 0xffe9c4]
            }
            (Self::HalftoneSun, false) => {
                [0xfff4e0, 0xffe9c4, 0xfff8ec, 0x3c2116, 0xef6f26, 0xa32d0c]
            }
            (Self::EmberHalftone, true) => {
                [0x120806, 0x1a0b07, 0x24130d, 0xffe8cf, 0xff9b3d, 0xffb970]
            }
            (Self::EmberHalftone, false) => {
                [0xfff2df, 0xffe5c4, 0xfff8ed, 0x351b12, 0xdb4c19, 0xa32d0c]
            }
            (Self::VerdantHalftone, true) => {
                [0x09140e, 0x101f15, 0x182b1b, 0xe2efdc, 0xa8e063, 0xc2e79f]
            }
            (Self::VerdantHalftone, false) => {
                [0xf0f5e9, 0xe7efdc, 0xf9fcf4, 0x263227, 0x4f8d3d, 0x387136]
            }
            (Self::RisoHalftone, true) => {
                [0x151722, 0x202231, 0x292c3d, 0xf6f1e7, 0xffb800, 0x718bff]
            }
            (Self::RisoHalftone, false) => {
                [0xf6f1e7, 0xf1e9da, 0xf6f1e7, 0x171719, 0xffb800, 0x3a5bff]
            }
        };
        WorkspaceColors {
            surface,
            panel,
            solid,
            text,
            accent,
            link,
        }
    }
}
