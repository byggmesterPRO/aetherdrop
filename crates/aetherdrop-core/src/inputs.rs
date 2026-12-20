use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Media trim interval `[start, end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimRange {
    pub start: Duration,
    pub end: Duration,
}

impl TrimRange {
    pub fn new(start: Duration, end: Duration) -> Self {
        Self { start, end }
    }

    pub fn length(&self) -> Duration {
        self.end.saturating_sub(self.start)
    }

    pub fn is_valid(&self) -> bool {
        self.end > self.start
    }
}

/// Target dimensions and optional KB file-size bounds for `tool.image.resize.exact`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExactSize {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub crop: bool,
    pub min_kb: Option<u32>,
    pub max_kb: Option<u32>,
}

impl Default for ExactSize {
    fn default() -> Self {
        Self {
            width: None,
            height: None,
            crop: true,
            min_kb: None,
            max_kb: None,
        }
    }
}

impl ExactSize {
    pub const MIN_DIM: u32 = 1;
    pub const MAX_DIM: u32 = 16384;

    /// Resolves final `(width, height)` for an image of `(src_w, src_h)`.
    pub fn resolve_for(&self, src_w: u32, src_h: u32) -> (u32, u32) {
        let src_w = src_w.max(1);
        let src_h = src_h.max(1);
        match (self.width, self.height) {
            (Some(w), Some(h)) => (w.clamp(Self::MIN_DIM, Self::MAX_DIM), h.clamp(Self::MIN_DIM, Self::MAX_DIM)),
            (Some(w), None) => {
                let w = w.clamp(Self::MIN_DIM, Self::MAX_DIM);
                let h = ((src_h as f64 * w as f64) / src_w as f64).round().max(1.0) as u32;
                (w, h.min(Self::MAX_DIM))
            }
            (None, Some(h)) => {
                let h = h.clamp(Self::MIN_DIM, Self::MAX_DIM);
                let w = ((src_w as f64 * h as f64) / src_h as f64).round().max(1.0) as u32;
                (w.min(Self::MAX_DIM), h)
            }
            (None, None) => (src_w, src_h),
        }
    }

    pub fn problem(&self) -> Option<&'static str> {
        if self.width.is_none() && self.height.is_none() && self.min_kb.is_none() && self.max_kb.is_none() {
            return Some("Enter a width, height, or file size.");
        }
        if let Some(w) = self.width {
            if !(Self::MIN_DIM..=Self::MAX_DIM).contains(&w) {
                return Some("Width must be between 1 and 16384 pixels.");
            }
        }
        if let Some(h) = self.height {
            if !(Self::MIN_DIM..=Self::MAX_DIM).contains(&h) {
                return Some("Height must be between 1 and 16384 pixels.");
            }
        }
        if let (Some(min), Some(max)) = (self.min_kb, self.max_kb) {
            if min > max {
                return Some("Minimum size cannot be larger than maximum size.");
            }
        }
        None
    }

    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        match (self.width, self.height) {
            (Some(w), Some(h)) => parts.push(format!("{w}×{h}")),
            (Some(w), None) => parts.push(format!("{w}px wide")),
            (None, Some(h)) => parts.push(format!("{h}px tall")),
            (None, None) => {}
        }
        match (self.min_kb, self.max_kb) {
            (Some(lo), Some(hi)) => parts.push(format!("{lo}–{hi} KB")),
            (None, Some(hi)) => parts.push(format!("≤ {hi} KB")),
            (Some(lo), None) => parts.push(format!("≥ {lo} KB")),
            (None, None) => {}
        }
        parts.join(" · ")
    }

    /// Serializes to `"w|h|crop/stretch|min|max"`.
    pub fn save(&self) -> String {
        let opt = |v: Option<u32>| v.map(|n| n.to_string()).unwrap_or_default();
        format!(
            "{}|{}|{}|{}|{}",
            opt(self.width),
            opt(self.height),
            if self.crop { "crop" } else { "stretch" },
            opt(self.min_kb),
            opt(self.max_kb),
        )
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let parts: Vec<&str> = raw.split('|').collect();
        if parts.len() != 5 {
            return None;
        }
        let parse_opt = |s: &str| {
            if s.is_empty() {
                Ok(None)
            } else {
                s.parse::<u32>().map(Some)
            }
        };
        Some(Self {
            width: parse_opt(parts[0]).ok()?,
            height: parse_opt(parts[1]).ok()?,
            crop: parts[2] != "stretch",
            min_kb: parse_opt(parts[3]).ok()?,
            max_kb: parse_opt(parts[4]).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_exact_size() {
        let s = ExactSize {
            width: Some(1080),
            height: Some(1080),
            crop: true,
            min_kb: Some(50),
            max_kb: Some(300),
        };
        let encoded = s.save();
        assert_eq!(encoded, "1080|1080|crop|50|300");
        assert_eq!(ExactSize::parse(&encoded), Some(s));
    }
}
