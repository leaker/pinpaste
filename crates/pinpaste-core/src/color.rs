use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba8 {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn to_hex(&self, include_alpha: bool) -> String {
        if include_alpha || self.a < 255 {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        } else {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        }
    }

    pub fn to_rgb_string(&self) -> String {
        if self.a < 255 {
            format!(
                "rgba({}, {}, {}, {:.2})",
                self.r,
                self.g,
                self.b,
                self.a as f32 / 255.0
            )
        } else {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        }
    }

    pub fn to_hsl_string(&self) -> String {
        let r = self.r as f32 / 255.0;
        let g = self.g as f32 / 255.0;
        let b = self.b as f32 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) / 2.0;
        let d = max - min;

        let (h, s) = if d.abs() < f32::EPSILON {
            (0.0, 0.0)
        } else {
            let s = d / (1.0 - (2.0 * l - 1.0).abs());
            let mut h = if (max - r).abs() < f32::EPSILON {
                ((g - b) / d) % 6.0
            } else if (max - g).abs() < f32::EPSILON {
                (b - r) / d + 2.0
            } else {
                (r - g) / d + 4.0
            };
            h *= 60.0;
            if h < 0.0 {
                h += 360.0;
            }
            (h, s)
        };

        format!(
            "hsl({}, {}%, {}%)",
            h.round() as u16 % 360,
            (s * 100.0).round() as u8,
            (l * 100.0).round() as u8
        )
    }

    pub fn format(&self, format: ColorFormat) -> String {
        match format {
            ColorFormat::Hex => self.to_hex(false),
            ColorFormat::Rgb => self.to_rgb_string(),
            ColorFormat::Hsl => self.to_hsl_string(),
        }
    }

    /// Parse common clipboard color notations (`#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`).
    pub fn parse_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if let Some(hex) = trimmed.strip_prefix('#') {
            return parse_hex(hex);
        }

        let lower = trimmed.to_ascii_lowercase();
        if let Some(inner) = lower.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
            let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
            if parts.len() == 3 {
                let r = parts[0].parse::<u8>().ok()?;
                let g = parts[1].parse::<u8>().ok()?;
                let b = parts[2].parse::<u8>().ok()?;
                return Some(Self::rgb(r, g, b));
            }
        }

        if let Some(inner) = lower
            .strip_prefix("rgba(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
            if parts.len() == 4 {
                let r = parts[0].parse::<u8>().ok()?;
                let g = parts[1].parse::<u8>().ok()?;
                let b = parts[2].parse::<u8>().ok()?;
                let a_val = parts[3].parse::<f32>().ok()?;
                let a = if (0.0..=1.0).contains(&a_val) {
                    (a_val * 255.0).round() as u8
                } else {
                    a_val.clamp(0.0, 255.0).round() as u8
                };
                return Some(Self::new(r, g, b, a));
            }
        }

        None
    }
}

fn parse_hex(hex: &str) -> Option<Rgba8> {
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(Rgba8::rgb(r, g, b))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Rgba8::rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(Rgba8::new(r, g, b, a))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

impl ColorFormat {
    pub const fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_rgb_notations() {
        assert_eq!(Rgba8::parse_str("#f80"), Some(Rgba8::rgb(255, 136, 0)));
        assert_eq!(
            Rgba8::parse_str(" #1A2b3C "),
            Some(Rgba8::rgb(0x1a, 0x2b, 0x3c))
        );
        assert_eq!(
            Rgba8::parse_str("rgba(10, 20, 30, 0.5)"),
            Some(Rgba8::new(10, 20, 30, 128))
        );
        assert_eq!(Rgba8::parse_str("not-a-color"), None);
    }

    #[test]
    fn formats_color_variants() {
        let c = Rgba8::rgb(255, 0, 0);
        assert_eq!(c.format(ColorFormat::Hex), "#FF0000");
        assert_eq!(c.format(ColorFormat::Rgb), "rgb(255, 0, 0)");
        assert_eq!(c.format(ColorFormat::Hsl), "hsl(0, 100%, 50%)");
    }
}
