use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Painter, Rect, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};
use lucide_icons::Icon as LucideIcon;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IosIcon {
    Home,
    AppSwitcher,
    Lock,
    Camera,
    Pin,
    ZoomOut,
    ZoomIn,
    Rotate,
    Disconnect,
    Phone,
    ShieldCheck,
    Sliders,
    Refresh,
    Wifi,
    Usb,
    Minimize,
    Expand,
    Collapse,
    Close,
    DeveloperMode,
    AirPlay,
    DiskImage,
    VolumeOn,
    VolumeOff,
    ExternalLink,
    RotateReset,
    Folder,
    FolderOpen,
    FolderPlus,
    FileText,
    Image,
    Film,
    Download,
    Upload,
    Trash,
    Star,
    ArrowLeft,
    Check,
}

impl IosIcon {
    /// Maps each Mirra semantic icon to its official Lucide Icons glyph.
    pub const fn to_lucide(self) -> LucideIcon {
        match self {
            Self::Home => LucideIcon::House,
            Self::AppSwitcher => LucideIcon::Layers,
            Self::Lock => LucideIcon::Lock,
            Self::Camera => LucideIcon::Camera,
            Self::Pin => LucideIcon::Pin,
            Self::ZoomOut => LucideIcon::ZoomOut,
            Self::ZoomIn => LucideIcon::ZoomIn,
            Self::Rotate => LucideIcon::RotateCw,
            Self::Disconnect => LucideIcon::Power,
            Self::Phone => LucideIcon::Smartphone,
            Self::ShieldCheck => LucideIcon::ShieldCheck,
            Self::Sliders => LucideIcon::SlidersHorizontal,
            Self::Refresh => LucideIcon::RefreshCw,
            Self::Wifi => LucideIcon::Wifi,
            Self::Usb => LucideIcon::Usb,
            Self::Minimize => LucideIcon::Minus,
            Self::Expand => LucideIcon::Maximize2,
            Self::Collapse => LucideIcon::Minimize2,
            Self::Close => LucideIcon::X,
            Self::DeveloperMode => LucideIcon::CodeXml,
            Self::AirPlay => LucideIcon::Airplay,
            Self::DiskImage => LucideIcon::HardDrive,
            Self::VolumeOn => LucideIcon::Volume2,
            Self::VolumeOff => LucideIcon::VolumeX,
            Self::ExternalLink => LucideIcon::ExternalLink,
            Self::RotateReset => LucideIcon::RotateCcw,
            Self::Folder => LucideIcon::Folder,
            Self::FolderOpen => LucideIcon::FolderOpen,
            Self::FolderPlus => LucideIcon::FolderPlus,
            Self::FileText => LucideIcon::FileText,
            Self::Image => LucideIcon::Image,
            Self::Film => LucideIcon::Film,
            Self::Download => LucideIcon::Download,
            Self::Upload => LucideIcon::Upload,
            Self::Trash => LucideIcon::Trash2,
            Self::Star => LucideIcon::Star,
            Self::ArrowLeft => LucideIcon::ArrowLeft,
            Self::Check => LucideIcon::Check,
        }
    }
}

/// Authentic iOS Settings 28×28 colored squircle icon badge with a crisp white Lucide glyph inside.
pub fn paint_ios_settings_icon(ui: &mut Ui, icon: IosIcon, bg: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42)),
        StrokeKind::Inside,
    );
    paint_icon(p, rect.shrink(6.0), icon, Color32::WHITE);
}

/// Official Lucide Icons v1.89 vector glyph renderer (bundled `lucide.ttf` font family).
pub fn paint_icon(p: &Painter, r: Rect, kind: IosIcon, color: Color32) {
    let glyph = char::from(kind.to_lucide()).to_string();
    let size = r.width().min(r.height()).max(10.0);
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        glyph,
        FontId::new(size, FontFamily::Name("lucide".into())),
        color,
    );
}
