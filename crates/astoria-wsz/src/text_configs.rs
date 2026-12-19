//! Parsers for classic Winamp skin text configuration files:
//! `VISCOLOR.TXT`, `PLEDIT.TXT`, and `REGION.TXT`.

#[derive(Debug, Clone)]
pub struct VisColors {
    pub colors: [[u8; 4]; 24],
}

impl Default for VisColors {
    fn default() -> Self {
        Self {
            colors: [
                [8, 11, 13, 255],     // 0: background
                [24, 33, 38, 255],    // 1: grid dots
                [235, 76, 52, 255],   // 2: spectrum top
                [235, 96, 46, 255],   // 3
                [234, 122, 40, 255],  // 4
                [232, 146, 38, 255],  // 5
                [228, 170, 38, 255],  // 6
                [220, 192, 42, 255],  // 7
                [198, 206, 48, 255],  // 8
                [164, 214, 58, 255],  // 9
                [124, 218, 72, 255],  // 10
                [82, 218, 92, 255],   // 11
                [54, 212, 114, 255],  // 12
                [42, 198, 112, 255],  // 13
                [36, 180, 102, 255],  // 14
                [30, 158, 90, 255],   // 15
                [24, 136, 78, 255],   // 16
                [18, 112, 66, 255],   // 17: spectrum bottom
                [226, 245, 236, 255], // 18: oscilloscope 1
                [172, 224, 198, 255], // 19: osc 2
                [122, 196, 160, 255], // 20: osc 3
                [80, 164, 124, 255],  // 21: osc 4
                [52, 132, 94, 255],   // 22: osc 5
                [206, 216, 224, 255], // 23: peak dot
            ],
        }
    }
}

impl VisColors {
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        let mut idx = 0usize;
        for line in text.lines() {
            if idx >= 24 {
                break;
            }
            let stripped = line.split("//").next().unwrap_or("").trim();
            if stripped.is_empty() {
                continue;
            }
            let nums: Vec<u8> = stripped
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<u8>().ok())
                .collect();
            if nums.len() >= 3 {
                out.colors[idx] = [nums[0], nums[1], nums[2], 255];
                idx += 1;
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct PleditConfig {
    pub normal: [u8; 4],
    pub current: [u8; 4],
    pub normal_bg: [u8; 4],
    pub selected_bg: [u8; 4],
    pub font: String,
}

impl Default for PleditConfig {
    fn default() -> Self {
        Self {
            normal: [68, 224, 136, 255],
            current: [240, 246, 252, 255],
            normal_bg: [8, 11, 13, 255],
            selected_bg: [28, 66, 124, 255],
            font: "Arial".to_string(),
        }
    }
}

fn parse_hex_color(val: &str) -> Option<[u8; 4]> {
    let hex = val.trim().trim_start_matches('#');
    if hex.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b, 255])
}

impl PleditConfig {
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('[') || trimmed.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "normal" => {
                        if let Some(c) = parse_hex_color(val) {
                            out.normal = c;
                        }
                    }
                    "current" => {
                        if let Some(c) = parse_hex_color(val) {
                            out.current = c;
                        }
                    }
                    "normalbg" => {
                        if let Some(c) = parse_hex_color(val) {
                            out.normal_bg = c;
                        }
                    }
                    "selectedbg" => {
                        if let Some(c) = parse_hex_color(val) {
                            out.selected_bg = c;
                        }
                    }
                    "font" => {
                        if !val.is_empty() {
                            out.font = val.to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
        out.font.shrink_to_fit();
        out
    }

    pub fn shrink_to_fit(&mut self) {
        self.font.shrink_to_fit();
    }

    pub fn heap_bytes(&self) -> usize {
        self.font.capacity()
    }
}

#[derive(Debug, Clone, Default)]
pub struct RegionPolygonSet {
    pub polygons: Vec<Vec<(i32, i32)>>,
}

impl RegionPolygonSet {
    pub fn is_empty(&self) -> bool {
        self.polygons.is_empty()
    }

    pub fn shrink_to_fit(&mut self) {
        for poly in &mut self.polygons {
            poly.shrink_to_fit();
        }
        self.polygons.shrink_to_fit();
    }

    pub fn heap_bytes(&self) -> usize {
        let outer = self.polygons.capacity() * std::mem::size_of::<Vec<(i32, i32)>>();
        let inner: usize = self
            .polygons
            .iter()
            .map(|p| p.capacity() * std::mem::size_of::<(i32, i32)>())
            .sum();
        outer + inner
    }

    /// Pre-rasterizes polygon containment onto a flat `w * h` lookup mask once at load time.
    pub fn rasterize(&self, width: u32, height: u32) -> Option<Vec<u8>> {
        if self.polygons.is_empty() {
            return None;
        }
        let mut mask = vec![0u8; (width as usize) * (height as usize)];
        for y in 0..height {
            let row = (y as usize) * (width as usize);
            for x in 0..width {
                if self.contains(x as i32, y as i32) {
                    mask[row + x as usize] = 1;
                }
            }
        }
        Some(mask)
    }

    /// Tests whether `(x, y)` lies inside any polygon in this region mask using even-odd ray casting.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        if self.polygons.is_empty() {
            return true;
        }
        let px = x as f32 + 0.5;
        let py = y as f32 + 0.5;
        for poly in &self.polygons {
            if poly.len() < 3 {
                continue;
            }
            let mut inside = false;
            let mut j = poly.len() - 1;
            for i in 0..poly.len() {
                let (xi, yi) = (poly[i].0 as f32, poly[i].1 as f32);
                let (xj, yj) = (poly[j].0 as f32, poly[j].1 as f32);
                let intersects = ((yi > py) != (yj > py))
                    && (px < (xj - xi) * (py - yi) / (yj - yi) + xi);
                if intersects {
                    inside = !inside;
                }
                j = i;
            }
            if inside {
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Clone, Default)]
pub struct RegionMasks {
    pub normal: RegionPolygonSet,
    pub window_shade: RegionPolygonSet,
    pub equalizer: RegionPolygonSet,
    pub equalizer_ws: RegionPolygonSet,
}

impl RegionMasks {
    pub fn parse(text: &str) -> Self {
        let mut masks = Self::default();
        let mut section = String::new();
        let mut num_points: Vec<usize> = Vec::new();
        let mut coords: Vec<i32> = Vec::new();

        let flush = |sec: &str, np: &mut Vec<usize>, pts: &mut Vec<i32>, masks: &mut RegionMasks| {
            if np.is_empty() || pts.len() < 6 {
                np.clear();
                pts.clear();
                return;
            }
            let mut polys = Vec::new();
            let mut cursor = 0usize;
            for &count in np.iter() {
                let mut poly = Vec::with_capacity(count);
                for _ in 0..count {
                    if cursor + 1 >= pts.len() {
                        break;
                    }
                    poly.push((pts[cursor], pts[cursor + 1]));
                    cursor += 2;
                }
                if poly.len() >= 3 {
                    poly.shrink_to_fit();
                    polys.push(poly);
                }
            }
            polys.shrink_to_fit();
            let set = RegionPolygonSet { polygons: polys };
            match sec {
                "normal" => masks.normal = set,
                "windowshade" => masks.window_shade = set,
                "equalizer" => masks.equalizer = set,
                "equalizerws" => masks.equalizer_ws = set,
                _ => {}
            }
            np.clear();
            pts.clear();
        };

        for raw_line in text.lines() {
            let line = raw_line.split(';').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                flush(&section, &mut num_points, &mut coords, &mut masks);
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let nums = v
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty());
                if key == "numpoints" {
                    for tok in nums {
                        if let Ok(n) = tok.parse::<usize>() {
                            num_points.push(n);
                        }
                    }
                } else if key == "pointlist" {
                    for tok in nums {
                        if let Ok(n) = tok.parse::<i32>() {
                            coords.push(n);
                        }
                    }
                }
            }
        }
        flush(&section, &mut num_points, &mut coords, &mut masks);
        masks.shrink_to_fit();
        masks
    }

    pub fn shrink_to_fit(&mut self) {
        self.normal.shrink_to_fit();
        self.window_shade.shrink_to_fit();
        self.equalizer.shrink_to_fit();
        self.equalizer_ws.shrink_to_fit();
    }

    pub fn heap_bytes(&self) -> usize {
        self.normal.heap_bytes()
            + self.window_shade.heap_bytes()
            + self.equalizer.heap_bytes()
            + self.equalizer_ws.heap_bytes()
    }
}
