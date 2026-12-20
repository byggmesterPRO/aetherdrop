use aetherdrop_infrastructure::AppTheme;
use aetherdrop_windows::SystemThemeInfo;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorRgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl ColorRgba {
    pub const fn from_hex(argb: u32) -> Self {
        let a = ((argb >> 24) & 0xFF) as f32 / 255.0;
        let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
        let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
        let b = (argb & 0xFF) as f32 / 255.0;
        Self { r, g, b, a }
    }

    pub const fn with_alpha(mut self, alpha: f32) -> Self {
        self.a = alpha;
        self
    }

    pub const fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }

    pub fn relative_luminance(self) -> f32 {
        fn lin(c: f32) -> f32 {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    pub fn contrast_ratio(self, other: Self) -> f32 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }
}

/// Complete visual palette matching AetherDrop's `Tokens.Light.xaml` and `Tokens.Dark.xaml`.
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub accent: ColorRgba,
    pub on_accent: ColorRgba,
    pub surface_base: ColorRgba,
    pub surface: ColorRgba,
    pub stroke: ColorRgba,
    pub text_primary: ColorRgba,
    pub text_secondary: ColorRgba,
    pub success: ColorRgba,
    pub warning: ColorRgba,
    pub danger: ColorRgba,
    pub wheel_base: ColorRgba,
    pub wheel_tint: ColorRgba,
    pub wheel_segment: ColorRgba,
    pub wheel_segment_opacity: f32,
    pub wheel_segment_text: ColorRgba,
    pub wheel_hub: ColorRgba,
    pub wheel_rim: ColorRgba,
    pub wheel_shadow_alpha: f32,
}

impl ThemePalette {
    pub fn light() -> Self {
        Self {
            is_dark: false,
            accent: ColorRgba::from_hex(0xFF111114),
            on_accent: ColorRgba::from_hex(0xFFFFFFFF),
            surface_base: ColorRgba::from_hex(0xFFF3F3F6),
            surface: ColorRgba::from_hex(0xFFFFFFFF),
            stroke: ColorRgba::from_hex(0xFFE4E4EB),
            text_primary: ColorRgba::from_hex(0xFF17171C),
            text_secondary: ColorRgba::from_hex(0xFF5D5D6B),
            success: ColorRgba::from_hex(0xFF1E8E5A),
            warning: ColorRgba::from_hex(0xFFB26B00),
            danger: ColorRgba::from_hex(0xFFC4314B),
            wheel_base: ColorRgba::from_hex(0xE8ECECF2),
            wheel_tint: ColorRgba::from_hex(0x94FFFFFF),
            wheel_segment: ColorRgba::from_hex(0xFFFFFFFF),
            wheel_segment_opacity: 0.84,
            wheel_segment_text: ColorRgba::from_hex(0xFF17171C),
            wheel_hub: ColorRgba::from_hex(0xF0FFFFFF),
            wheel_rim: ColorRgba::from_hex(0xCCFFFFFF),
            wheel_shadow_alpha: 0.20,
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            accent: ColorRgba::from_hex(0xFFF4F4F6),
            on_accent: ColorRgba::from_hex(0xFF111114),
            surface_base: ColorRgba::from_hex(0xFF1C1C21),
            surface: ColorRgba::from_hex(0xFF26262D),
            stroke: ColorRgba::from_hex(0xFF3A3A45),
            text_primary: ColorRgba::from_hex(0xFFF3F3F7),
            text_secondary: ColorRgba::from_hex(0xFFB7B7C3),
            success: ColorRgba::from_hex(0xFF4CC38A),
            warning: ColorRgba::from_hex(0xFFF5B04C),
            danger: ColorRgba::from_hex(0xFFFF7A8A),
            wheel_base: ColorRgba::from_hex(0xEB232329),
            wheel_tint: ColorRgba::from_hex(0x9E1D1D23),
            wheel_segment: ColorRgba::from_hex(0xFF2F2F38),
            wheel_segment_opacity: 0.86,
            wheel_segment_text: ColorRgba::from_hex(0xFFF3F3F7),
            wheel_hub: ColorRgba::from_hex(0xF52A2A32),
            wheel_rim: ColorRgba::from_hex(0x38FFFFFF),
            wheel_shadow_alpha: 0.50,
        }
    }

    /// Resolves palette from user theme preference, system theme, and optional Windows accent.
    pub fn resolve(theme: AppTheme, sys: SystemThemeInfo, use_windows_accent: bool) -> Self {
        let dark = match theme {
            AppTheme::System => sys.is_dark,
            AppTheme::Light => false,
            AppTheme::Dark => true,
        };
        let mut palette = if dark { Self::dark() } else { Self::light() };

        if use_windows_accent {
            if let Some((r, g, b)) = sys.accent_rgb {
                let candidate = ColorRgba {
                    r: r as f32 / 255.0,
                    g: g as f32 / 255.0,
                    b: b as f32 / 255.0,
                    a: 1.0,
                };
                if candidate.contrast_ratio(palette.wheel_segment) >= 3.0 {
                    palette.accent = candidate;
                    palette.on_accent = if candidate.relative_luminance() > 0.35 {
                        ColorRgba::from_hex(0xFF111114)
                    } else {
                        ColorRgba::from_hex(0xFFFFFFFF)
                    };
                }
            }
        }
        palette
    }
}
