use gpui::{
    AnyView, App, AppContext, Context, IntoElement, ParentElement, Render, Rgba, Styled, Svg,
    Window, div, px, svg,
};

use crate::theme::ThemePalette;

/// Embedded Lucide-style monochrome 24x24 vector icons rendered via GPUI's native `svg().data(...)`
/// pipeline (cached in GPU texture atlas and tinted dynamically with `.text_color(...)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Polyline,
    Brush,
    Highlighter,
    Spotlight,
    StepNumber,
    Mosaic,
    Blur,
    Text,
    Eraser,
    Undo,
    Redo,
    Ocr,
    Save,
    SaveAs,
    Pin,
    Cancel,
    Check,
    Trash,
    Hollow,
    Filled,
    StrokeAndFill,
    AlignInside,
    AlignCenter,
    AlignOutside,
    StrokeSolid,
    StrokeDashed,
    ArrowDouble,
    ArrowTapered,
    Bold,
    Italic,
    TextBgNone,
    TextBgFilled,
    TextBgBordered,
    TextOutline,
    TextShadow,
    TextGlow,
    Text3d,
    Outline,
    Rotate,
    CornerRadius,
    Sliders,
    Crop,
    Folder,
    Keyboard,
    ChevronDown,
    ChevronsUpDown,
}

impl Icon {
    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Select => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 3l14 9-6.8 1.6L9.5 20 5 3z"/></svg>"##,
            Self::Rect => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="5" width="17" height="14" rx="2"/></svg>"##,
            Self::Ellipse => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="12" cy="12" rx="8.5" ry="6.5"/></svg>"##,
            Self::Arrow => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="5" y1="19" x2="19" y2="5"/><polyline points="10 5 19 5 19 14"/></svg>"##,
            Self::Polyline => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 18 9.5 8 14.5 15 20 6"/><circle cx="4" cy="18" r="1.5" fill="#FFFFFF"/><circle cx="9.5" cy="8" r="1.5" fill="#FFFFFF"/><circle cx="14.5" cy="15" r="1.5" fill="#FFFFFF"/><circle cx="20" cy="6" r="1.5" fill="#FFFFFF"/></svg>"##,
            Self::Brush => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 3a2.83 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5L17 3z"/></svg>"##,
            Self::Highlighter => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 11l-6 6v3h9l3-3"/><path d="M21 12l-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L13 4l8 8z"/></svg>"##,
            Self::Spotlight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 8V5a2 2 0 0 1 2-2h3"/><path d="M16 3h3a2 2 0 0 1 2 2v3"/><path d="M21 16v3a2 2 0 0 1-2 2h-3"/><path d="M8 21H5a2 2 0 0 1-2-2v-3"/><rect x="7" y="7" width="10" height="10" rx="2" fill="#FFFFFF" fill-opacity="0.28"/></svg>"##,
            Self::StepNumber => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M10.4 9.2L12.3 7.6V16.4"/><line x1="10" y1="16.4" x2="14.6" y2="16.4"/></svg>"##,
            Self::Mosaic => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="3" y="3" width="5.2" height="5.2" rx="1"/><rect x="15.8" y="3" width="5.2" height="5.2" rx="1"/><rect x="9.4" y="9.4" width="5.2" height="5.2" rx="1"/><rect x="3" y="15.8" width="5.2" height="5.2" rx="1"/><rect x="15.8" y="15.8" width="5.2" height="5.2" rx="1"/><rect x="9.4" y="3" width="5.2" height="5.2" rx="1" opacity="0.35"/><rect x="3" y="9.4" width="5.2" height="5.2" rx="1" opacity="0.35"/><rect x="15.8" y="9.4" width="5.2" height="5.2" rx="1" opacity="0.35"/><rect x="9.4" y="15.8" width="5.2" height="5.2" rx="1" opacity="0.35"/></svg>"##,
            Self::Blur => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2.8C12 2.8 5.5 9.8 5.5 14.3a6.5 6.5 0 0 0 13 0C18.5 9.8 12 2.8 12 2.8z"/><path d="M9.5 14.5a2.5 2.5 0 0 0 2.5 2.5"/></svg>"##,
            Self::Text => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="5 7 5 5 19 5 19 7"/><line x1="12" y1="5" x2="12" y2="19"/><line x1="9" y1="19" x2="15" y2="19"/></svg>"##,
            Self::Eraser => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 21h13"/><path d="M20 11.5L12.5 4a2 2 0 0 0-2.83 0L3.5 10.17a2 2 0 0 0 0 2.83L9.5 19h4.67L20 13.17a2 2 0 0 0 0-1.67z"/><line x1="7.5" y1="7.5" x2="15.5" y2="15.5"/></svg>"##,
            Self::Undo => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 14 4 9 9 4"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/></svg>"##,
            Self::Redo => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 14 20 9 15 4"/><path d="M20 9H9.5a5.5 5.5 0 0 0 0 11H13"/></svg>"##,
            Self::Ocr => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8V5.5A1.5 1.5 0 0 1 5.5 4H8"/><path d="M16 4h2.5A1.5 1.5 0 0 1 20 5.5V8"/><path d="M20 16v2.5a1.5 1.5 0 0 1-1.5 1.5H16"/><path d="M8 20H5.5A1.5 1.5 0 0 1 4 18.5V16"/><line x1="8" y1="10" x2="16" y2="10"/><line x1="8" y1="14" x2="13.5" y2="14"/></svg>"##,
            Self::Save => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z"/><polyline points="17 21 17 13 7 13 7 21"/><polyline points="7 3 7 8 15 8"/></svg>"##,
            Self::SaveAs => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>"##,
            Self::Pin => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="17" x2="12" y2="22"/><path d="M5 17h14v-1.5a2 2 0 0 0-1.1-1.8l-1.9-.9V6h1a1.5 1.5 0 0 0 0-3H7a1.5 1.5 0 0 0 0 3h1v6.8l-1.9.9A2 2 0 0 0 5 15.5V17z"/></svg>"##,
            Self::Cancel => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>"##,
            Self::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>"##,
            Self::Trash => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"/><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/><path d="M10 11v6"/><path d="M14 11v6"/><path d="M9 6V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"/></svg>"##,
            Self::Hollow => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="2.5"/></svg>"##,
            Self::Filled => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="4" y="4" width="16" height="16" rx="2.5"/></svg>"##,
            Self::StrokeAndFill => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="2.5" fill="#FFFFFF" fill-opacity="0.38"/></svg>"##,
            Self::AlignInside => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="3.5" width="17" height="17" rx="2" stroke-width="1.3" stroke-opacity="0.38"/><rect x="7.2" y="7.2" width="9.6" height="9.6" rx="1.2" stroke-width="2.8"/></svg>"##,
            Self::AlignCenter => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-linecap="round" stroke-linejoin="round"><rect x="3.2" y="3.2" width="17.6" height="17.6" rx="2.2" stroke-width="2.1"/><rect x="8.2" y="8.2" width="7.6" height="7.6" rx="1" stroke-width="2.1"/></svg>"##,
            Self::AlignOutside => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="3.5" width="17" height="17" rx="2" stroke-width="2.8"/><rect x="8.2" y="8.2" width="7.6" height="7.6" rx="1" stroke-width="1.3" stroke-opacity="0.38"/></svg>"##,
            Self::StrokeSolid => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.6" stroke-linecap="round"><line x1="3.5" y1="12" x2="20.5" y2="12"/></svg>"##,
            Self::StrokeDashed => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.6" stroke-linecap="round"><line x1="3" y1="12" x2="7.5" y2="12"/><line x1="10.2" y1="12" x2="13.8" y2="12"/><line x1="16.5" y1="12" x2="21" y2="12"/></svg>"##,
            Self::ArrowDouble => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="5" y1="19" x2="19" y2="5"/><polyline points="12 5 19 5 19 12"/><polyline points="12 19 5 19 5 12"/></svg>"##,
            Self::ArrowTapered => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><polygon points="4,20 13.5,12.5 10.5,9.5 20,4 14.5,13.5 11.5,10.5"/></svg>"##,
            Self::Bold => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6 4h8a4 4 0 0 1 0 8H6z"/><path d="M6 12h9a4 4 0 0 1 0 8H6z"/></svg>"##,
            Self::Italic => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><line x1="10" y1="4" x2="18" y2="4"/><line x1="6" y1="20" x2="14" y2="20"/><line x1="14" y1="4" x2="10" y2="20"/></svg>"##,
            Self::TextBgNone => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 18L12 5l6 13"/><line x1="8.5" y1="14" x2="15.5" y2="14"/></svg>"##,
            Self::TextBgFilled => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="5" width="18" height="14" rx="3.5" fill="#FFFFFF" fill-opacity="0.35"/><path d="M8.5 15.5L12 8l3.5 7.5"/><line x1="9.8" y1="13.2" x2="14.2" y2="13.2"/></svg>"##,
            Self::TextBgBordered => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="5" width="18" height="14" rx="3.5"/><path d="M8.5 15.5L12 8l3.5 7.5"/><line x1="9.8" y1="13.2" x2="14.2" y2="13.2"/></svg>"##,
            Self::TextOutline => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 19L12 4.5 18.5 19" stroke-width="3.4" stroke-opacity="0.45"/><path d="M7.5 14.5h9" stroke-width="3.2" stroke-opacity="0.45"/><path d="M5.5 19L12 4.5 18.5 19" stroke-width="1.4"/><path d="M7.5 14.5h9" stroke-width="1.4"/></svg>"##,
            Self::TextShadow => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M8 20L14 6.5 20 20" stroke-opacity="0.38"/><path d="M5 18L11 4.5 17 18"/><line x1="7.3" y1="13.8" x2="14.7" y2="13.8"/></svg>"##,
            Self::TextGlow => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8.5" stroke-opacity="0.35" stroke-dasharray="2.5 2.5"/><path d="M8 17L12 7l4 10"/><line x1="9.4" y1="13.8" x2="14.6" y2="13.8"/></svg>"##,
            Self::Text3d => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8.5h4.2a2 2 0 0 1 0 3.5H6.2"/><path d="M8.2 12a2 2 0 0 1 0 4H4"/><path d="M13 8.5h2.5a3.75 3.75 0 0 1 0 7.5H13V8.5z"/></svg>"##,
            Self::Outline => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="18" rx="3.5" stroke-width="1.6" stroke-dasharray="3 2.5"/><rect x="7" y="7" width="10" height="10" rx="1.8" stroke-width="2.2"/></svg>"##,
            Self::Rotate => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><polyline points="21 3 21 9 15 9"/></svg>"##,
            Self::CornerRadius => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 19V11a6 6 0 0 1 6-6h8"/></svg>"##,
            Self::Sliders => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="6" x2="20" y2="6"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="18" x2="20" y2="18"/><circle cx="9" cy="6" r="2" fill="#FFFFFF"/><circle cx="15" cy="12" r="2" fill="#FFFFFF"/><circle cx="11" cy="18" r="2" fill="#FFFFFF"/></svg>"##,
            Self::Crop => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 2v14a2 2 0 0 0 2 2h14"/><path d="M18 22V8a2 2 0 0 0-2-2H2"/></svg>"##,
            Self::Folder => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z"/></svg>"##,
            Self::Keyboard => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="5" width="20" height="14" rx="2"/><line x1="6" y1="9" x2="6.01" y2="9"/><line x1="10" y1="9" x2="10.01" y2="9"/><line x1="14" y1="9" x2="14.01" y2="9"/><line x1="18" y1="9" x2="18.01" y2="9"/><line x1="7" y1="15" x2="17" y2="15"/></svg>"##,
            Self::ChevronDown => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>"##,
            Self::ChevronsUpDown => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="7 9 12 4 17 9"/><polyline points="7 15 12 20 17 15"/></svg>"##,
        }
    }

    pub fn render(self, size_px: f32, color: Rgba) -> Svg {
        svg()
            .data(self.svg_bytes())
            .size(px(size_px))
            .flex_shrink_0()
            .text_color(color)
    }
}

/// Crisp themed floating hover tooltip displaying a localized action label and optional shortcut badge.
pub struct IconTooltipView {
    label: String,
    shortcut: Option<String>,
    palette: ThemePalette,
}

impl Render for IconTooltipView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut pill = div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(self.palette.toolbar_border)
            .bg(self.palette.toolbar_bg)
            .shadow_md()
            .flex()
            .items_center()
            .gap_1p5()
            .whitespace_nowrap()
            .text_xs()
            .text_color(self.palette.text_primary)
            .child(self.label.clone());

        if let Some(ref key) = self.shortcut {
            pill = pill.child(
                div()
                    .px_1()
                    .py_0p5()
                    .rounded_sm()
                    .bg(self.palette.surface)
                    .text_size(px(10.0))
                    .text_color(self.palette.text_muted)
                    .child(key.clone()),
            );
        }

        pill
    }
}

/// Build a GPUI tooltip closure suitable for `.tooltip(...)` on any `Stateful<Div>`.
pub fn build_tooltip(
    label: String,
    shortcut: Option<&'static str>,
    palette: ThemePalette,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let shortcut = shortcut.map(str::to_string);
    move |_window, cx| {
        let label = label.clone();
        let shortcut = shortcut.clone();
        cx.new(|_| IconTooltipView {
            label,
            shortcut,
            palette,
        })
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_svg_icons_are_well_formed() {
        let all = [
            Icon::Select,
            Icon::Rect,
            Icon::Ellipse,
            Icon::Arrow,
            Icon::Polyline,
            Icon::Brush,
            Icon::Highlighter,
            Icon::Spotlight,
            Icon::StepNumber,
            Icon::Mosaic,
            Icon::Blur,
            Icon::Text,
            Icon::Eraser,
            Icon::Undo,
            Icon::Redo,
            Icon::Ocr,
            Icon::Save,
            Icon::SaveAs,
            Icon::Pin,
            Icon::Cancel,
            Icon::Check,
            Icon::Trash,
            Icon::Hollow,
            Icon::Filled,
            Icon::StrokeAndFill,
            Icon::AlignInside,
            Icon::AlignCenter,
            Icon::AlignOutside,
            Icon::StrokeSolid,
            Icon::StrokeDashed,
            Icon::ArrowDouble,
            Icon::ArrowTapered,
            Icon::Bold,
            Icon::Italic,
            Icon::TextBgNone,
            Icon::TextBgFilled,
            Icon::TextBgBordered,
            Icon::TextOutline,
            Icon::TextShadow,
            Icon::TextGlow,
            Icon::Text3d,
            Icon::Outline,
            Icon::Rotate,
            Icon::CornerRadius,
            Icon::Sliders,
            Icon::Crop,
            Icon::Folder,
            Icon::Keyboard,
            Icon::ChevronDown,
            Icon::ChevronsUpDown,
        ];
        for icon in all {
            let s = std::str::from_utf8(icon.svg_bytes()).expect("valid utf-8 svg");
            assert!(s.starts_with("<svg "), "missing <svg> prefix for {icon:?}");
            assert!(s.ends_with("</svg>"), "missing </svg> suffix for {icon:?}");
            assert!(
                s.contains("viewBox=\"0 0 24 24\""),
                "missing 24x24 viewBox for {icon:?}"
            );
        }
    }
}
