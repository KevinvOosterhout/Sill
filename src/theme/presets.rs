use serde::{Deserialize, Serialize};

use super::{EditorPalette, SILL_EDITOR_PALETTE, rgb, vira};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    #[default]
    Sill,
    Graphite,
    GraphiteVibrant,
    IslandsDark,
    IslandsLight,
    ClassicDark,
    ClassicLight,
    WarmDark,
    HighContrast,
    TokyoNight,
    TokyoNightStorm,
    TokyoNightLight,
    ViraTeal,
    ViraOcean,
    ViraCarbon,
    ViraPalenight,
    ViraGraphene,
    ViraDeepforest,
    ViraClay,
    ViraSand,
    ViraMontana,
    ViraAnthracite,
}

impl ThemePreset {
    pub const ALL: [Self; 22] = [
        Self::Sill,
        Self::Graphite,
        Self::GraphiteVibrant,
        Self::IslandsDark,
        Self::IslandsLight,
        Self::ClassicDark,
        Self::ClassicLight,
        Self::WarmDark,
        Self::HighContrast,
        Self::TokyoNight,
        Self::TokyoNightStorm,
        Self::TokyoNightLight,
        Self::ViraTeal,
        Self::ViraOcean,
        Self::ViraCarbon,
        Self::ViraPalenight,
        Self::ViraGraphene,
        Self::ViraDeepforest,
        Self::ViraClay,
        Self::ViraSand,
        Self::ViraMontana,
        Self::ViraAnthracite,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Sill => "Sill",
            Self::Graphite => "Sill Graphite",
            Self::GraphiteVibrant => "Graphite Vibrant",
            Self::IslandsDark => "Islands Dark",
            Self::IslandsLight => "Islands Light",
            Self::ClassicDark => "Classic Dark",
            Self::ClassicLight => "Classic Light",
            Self::WarmDark => "Warm Dark",
            Self::HighContrast => "High Contrast",
            Self::TokyoNight => "Tokyo Night",
            Self::TokyoNightStorm => "Tokyo Night Storm",
            Self::TokyoNightLight => "Tokyo Night Light",
            Self::ViraTeal => "Vira Teal",
            Self::ViraOcean => "Vira Ocean",
            Self::ViraCarbon => "Vira Carbon",
            Self::ViraPalenight => "Vira Palenight",
            Self::ViraGraphene => "Vira Graphene",
            Self::ViraDeepforest => "Vira Deepforest",
            Self::ViraClay => "Vira Clay",
            Self::ViraSand => "Vira Sand",
            Self::ViraMontana => "Vira Montana",
            Self::ViraAnthracite => "Vira Anthracite",
        }
    }

    pub const fn palette(self) -> EditorPalette {
        match self {
            Self::Sill => SILL_EDITOR_PALETTE,
            Self::Graphite => EditorPalette {
                background: rgb(0x191A1C),
                gutter: rgb(0x191A1C),
                active_line: rgb(0x202226),
                muted: rgb(0x969DA9),
                accent: rgb(0x80AFFF),
                ..SILL_EDITOR_PALETTE
            },
            Self::GraphiteVibrant => EditorPalette {
                keyword: rgb(0xF39769),
                string: rgb(0x78C982),
                number: rgb(0x39C8D6),
                function: rgb(0x65B9FF),
                type_name: rgb(0xC6ADFA),
                ..Self::Graphite.palette()
            },
            Self::IslandsDark => ISLANDS_DARK,
            Self::IslandsLight => ISLANDS_LIGHT,
            Self::ClassicDark => CLASSIC_DARK,
            Self::ClassicLight => CLASSIC_LIGHT,
            Self::WarmDark => WARM_DARK,
            Self::HighContrast => HIGH_CONTRAST,
            Self::TokyoNight => TOKYO_NIGHT,
            Self::TokyoNightStorm => TOKYO_NIGHT_STORM,
            Self::TokyoNightLight => TOKYO_NIGHT_LIGHT,
            Self::ViraTeal => vira::TEAL,
            Self::ViraOcean => vira::OCEAN,
            Self::ViraCarbon => vira::CARBON,
            Self::ViraPalenight => vira::PALENIGHT,
            Self::ViraGraphene => vira::GRAPHENE,
            Self::ViraDeepforest => vira::DEEPFOREST,
            Self::ViraClay => vira::CLAY,
            Self::ViraSand => vira::SAND,
            Self::ViraMontana => vira::MONTANA,
            Self::ViraAnthracite => vira::ANTHRACITE,
        }
    }
}

const ISLANDS_DARK: EditorPalette = EditorPalette {
    background: rgb(0x191A1C),
    gutter: rgb(0x191A1C),
    active_line: rgb(0x1F2024),
    selection: rgb(0x263D60),
    text: rgb(0xBCBEC4),
    muted: rgb(0x8B8E94),
    accent: rgb(0x71A1FE),
    border: rgb(0x292B2F),
    comment: rgb(0x7A7E85),
    keyword: rgb(0xCF8E6D),
    string: rgb(0x6AAB73),
    number: rgb(0x2AACB8),
    function: rgb(0x56A8F5),
    type_name: rgb(0xBCBEC4),
    error: rgb(0xFA6675),
    warning: rgb(0xF2C55C),
    success: rgb(0x73BD79),
};

const CLASSIC_DARK: EditorPalette = EditorPalette {
    background: rgb(0x1E1F22),
    gutter: rgb(0x1E1F22),
    active_line: rgb(0x26282E),
    selection: rgb(0x2E436E),
    muted: rgb(0x868A91),
    accent: rgb(0x6B9BFA),
    border: rgb(0x393B40),
    ..ISLANDS_DARK
};

const CLASSIC_LIGHT: EditorPalette = EditorPalette {
    background: rgb(0xFFFFFF),
    gutter: rgb(0xFFFFFF),
    active_line: rgb(0xF5F8FE),
    selection: rgb(0xA6D2FF),
    text: rgb(0x080808),
    muted: rgb(0x6C707E),
    accent: rgb(0x3369D6),
    border: rgb(0xD4D4D4),
    comment: rgb(0x8C8C8C),
    keyword: rgb(0x0033B3),
    string: rgb(0x067D17),
    number: rgb(0x1750EB),
    function: rgb(0x00627A),
    type_name: rgb(0x080808),
    error: rgb(0xC7222D),
    warning: rgb(0xA46704),
    success: rgb(0x1F7536),
};

// Islands Light uses the Light syntax scheme with Islands surface colors.
const ISLANDS_LIGHT: EditorPalette = EditorPalette {
    gutter: rgb(0xF7F8F9),
    selection: rgb(0xD0DFFE),
    muted: rgb(0x5F6269),
    accent: rgb(0x3871E1),
    border: rgb(0xDDDFE4),
    ..CLASSIC_LIGHT
};

const WARM_DARK: EditorPalette = EditorPalette {
    background: rgb(0x2B2B2B),
    gutter: rgb(0x313335),
    active_line: rgb(0x323232),
    selection: rgb(0x214283),
    text: rgb(0xA9B7C6),
    muted: rgb(0x90949A),
    accent: rgb(0x589DF6),
    border: rgb(0x515151),
    comment: rgb(0x808080),
    keyword: rgb(0xCC7832),
    string: rgb(0x6A8759),
    number: rgb(0x6897BB),
    function: rgb(0xFFC66D),
    type_name: rgb(0x769AA5),
    error: rgb(0xF75464),
    warning: rgb(0xD6AE58),
    success: rgb(0x62CC47),
};

const HIGH_CONTRAST: EditorPalette = EditorPalette {
    background: rgb(0x131314),
    gutter: rgb(0x131314),
    active_line: rgb(0x000066),
    selection: rgb(0x003442),
    text: rgb(0xEBEBEB),
    muted: rgb(0xADADAD),
    accent: rgb(0x4FF0FF),
    border: rgb(0x999999),
    comment: rgb(0x7EC3E6),
    keyword: rgb(0xED864A),
    string: rgb(0x80C968),
    number: rgb(0x33CCFF),
    function: rgb(0xFFCF40),
    type_name: rgb(0xFFFFFF),
    error: rgb(0xFF6666),
    warning: rgb(0xFFCF40),
    success: rgb(0x62CC47),
};

// Colors adapted from Tokyo Night, copyright (c) 2018-present Enkia (MIT).
// https://github.com/tokyo-night/tokyo-night-vscode-theme/tree/master/themes
// https://github.com/tokyo-night/tokyo-night-vscode-theme/blob/master/LICENSE.txt
// The extension's translucent selections are composited onto each editor background.
const TOKYO_NIGHT: EditorPalette = EditorPalette {
    background: rgb(0x1A1B26),
    gutter: rgb(0x16161E),
    active_line: rgb(0x1E202E),
    selection: rgb(0x2B2F41),
    text: rgb(0xA9B1D6),
    muted: rgb(0x787C99),
    accent: rgb(0x7DCFFF),
    border: rgb(0x2B2B3B),
    comment: rgb(0x646E9C),
    keyword: rgb(0xBB9AF7),
    string: rgb(0x9ECE6A),
    number: rgb(0xFF9E64),
    function: rgb(0x7AA2F7),
    type_name: rgb(0xC0CAF5),
    error: rgb(0xF7768E),
    warning: rgb(0xE0AF68),
    success: rgb(0x73DACA),
};

const TOKYO_NIGHT_STORM: EditorPalette = EditorPalette {
    background: rgb(0x24283B),
    gutter: rgb(0x1F2335),
    active_line: rgb(0x292E42),
    selection: rgb(0x373D5A),
    muted: rgb(0x8089B3),
    border: rgb(0x2E344F),
    comment: rgb(0x7582BA),
    ..TOKYO_NIGHT
};

const TOKYO_NIGHT_LIGHT: EditorPalette = EditorPalette {
    background: rgb(0xE6E7ED),
    gutter: rgb(0xD6D8DF),
    active_line: rgb(0xDCDEE3),
    selection: rgb(0xD7D9E1),
    text: rgb(0x343B59),
    muted: rgb(0x606269),
    accent: rgb(0x2959AA),
    border: rgb(0xC1C2C7),
    comment: rgb(0x6C6E75),
    keyword: rgb(0x65359D),
    string: rgb(0x385F0D),
    number: rgb(0x965027),
    function: rgb(0x2959AA),
    type_name: rgb(0x343B58),
    error: rgb(0xBD4040),
    warning: rgb(0x8F5E15),
    success: rgb(0x33635C),
};
