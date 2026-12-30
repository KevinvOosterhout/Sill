use super::{EditorPalette, rgb};

// Adapted to Sill's color roles from the public screenshots of the Vira variants.
// https://marketplace.visualstudio.com/items?itemName=vira.vsc-vira-theme
pub(super) const ANTHRACITE: EditorPalette = EditorPalette {
    background: rgb(0x151719),
    gutter: rgb(0x151719),
    active_line: rgb(0x1F2428),
    selection: rgb(0x343F46),
    text: rgb(0xCCDBE3),
    muted: rgb(0x869297),
    accent: rgb(0xE9A580),
    border: rgb(0x30363A),
    comment: rgb(0x707E87),
    keyword: rgb(0xC792EA),
    string: rgb(0xC4E88D),
    number: rgb(0xF78C6D),
    function: rgb(0x83AAFF),
    type_name: rgb(0x89DDFF),
    error: rgb(0xF07178),
    warning: rgb(0xFFCC6B),
    success: rgb(0xA6DA95),
};

pub(super) const TEAL: EditorPalette = EditorPalette {
    background: rgb(0x253338),
    gutter: rgb(0x253338),
    active_line: rgb(0x303F45),
    selection: rgb(0x3E535D),
    text: rgb(0xD8DFDF),
    muted: rgb(0x969D9F),
    border: rgb(0x40535C),
    comment: rgb(0x829BA6),
    ..ANTHRACITE
};

pub(super) const OCEAN: EditorPalette = EditorPalette {
    background: rgb(0x0F111A),
    gutter: rgb(0x0F111A),
    active_line: rgb(0x1A1B25),
    selection: rgb(0x2E354A),
    text: rgb(0xCED1E3),
    muted: rgb(0x868998),
    border: rgb(0x2D3142),
    comment: rgb(0x788099),
    ..ANTHRACITE
};

pub(super) const CARBON: EditorPalette = EditorPalette {
    background: rgb(0x0A0A0A),
    gutter: rgb(0x0A0A0A),
    active_line: rgb(0x161618),
    selection: rgb(0x292931),
    text: rgb(0xD9D9D9),
    muted: rgb(0x8B8B8B),
    border: rgb(0x29292D),
    comment: rgb(0x76767F),
    keyword: rgb(0xA178C5),
    string: rgb(0xA3C679),
    number: rgb(0xCE765C),
    function: rgb(0x6990D0),
    type_name: rgb(0x6FBBD8),
    error: rgb(0xC85E60),
    warning: rgb(0xD5B060),
    success: rgb(0x94BD7A),
    ..ANTHRACITE
};

pub(super) const PALENIGHT: EditorPalette = EditorPalette {
    background: rgb(0x2A2D3F),
    gutter: rgb(0x2A2D3F),
    active_line: rgb(0x34384D),
    selection: rgb(0x454D6C),
    text: rgb(0xCED1E3),
    muted: rgb(0x9194A4),
    border: rgb(0x464C6A),
    comment: rgb(0x8C94BB),
    ..ANTHRACITE
};

pub(super) const GRAPHENE: EditorPalette = EditorPalette {
    background: rgb(0x212121),
    gutter: rgb(0x212121),
    active_line: rgb(0x2A2A2A),
    selection: rgb(0x404040),
    text: rgb(0xD9D9D9),
    muted: rgb(0x949494),
    border: rgb(0x3D3D3D),
    comment: rgb(0x858585),
    ..ANTHRACITE
};

pub(super) const DEEPFOREST: EditorPalette = EditorPalette {
    background: rgb(0x121716),
    gutter: rgb(0x121716),
    active_line: rgb(0x19241F),
    selection: rgb(0x2A4138),
    text: rgb(0xCAE5D5),
    muted: rgb(0x85978D),
    border: rgb(0x2B3D35),
    comment: rgb(0x738F83),
    keyword: rgb(0xA78DCD),
    number: rgb(0xCC8868),
    function: rgb(0x6FA0DE),
    type_name: rgb(0x73C9DE),
    ..ANTHRACITE
};

pub(super) const CLAY: EditorPalette = EditorPalette {
    background: rgb(0x1B1818),
    gutter: rgb(0x1B1818),
    active_line: rgb(0x271F1F),
    selection: rgb(0x413331),
    text: rgb(0xE3D3CC),
    muted: rgb(0x978C88),
    border: rgb(0x3D3331),
    comment: rgb(0x8A7774),
    ..ANTHRACITE
};

pub(super) const SAND: EditorPalette = EditorPalette {
    background: rgb(0x121210),
    gutter: rgb(0x121210),
    active_line: rgb(0x201E18),
    selection: rgb(0x38352A),
    text: rgb(0xDFDAD0),
    muted: rgb(0x928E87),
    border: rgb(0x353126),
    comment: rgb(0x80796B),
    ..ANTHRACITE
};

pub(super) const MONTANA: EditorPalette = EditorPalette {
    background: rgb(0x130F14),
    gutter: rgb(0x130F14),
    active_line: rgb(0x211A25),
    selection: rgb(0x372C40),
    text: rgb(0xDBCEE2),
    muted: rgb(0x908693),
    border: rgb(0x342A3B),
    comment: rgb(0x817389),
    ..ANTHRACITE
};
