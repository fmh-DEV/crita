//! Superfície de pixels e cor RGBA (straight alpha, 0..1).

/// Cor em RGBA com alfa "straight" (não premultiplicado), canais em 0..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    pub const BLACK: Rgba = Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    pub const WHITE: Rgba = Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };

    pub fn rgb(r: f32, g: f32, b: f32) -> Rgba {
        Rgba { r, g, b, a: 1.0 }
    }

    /// Constrói a partir de hex "#rrggbb" (formato do seletor de cor da UI).
    pub fn from_hex(hex: &str) -> Rgba {
        let h = hex.trim_start_matches('#');
        let v = |s: &str| u8::from_str_radix(s, 16).unwrap_or(0) as f32 / 255.0;
        if h.len() >= 6 {
            Rgba::rgb(v(&h[0..2]), v(&h[2..4]), v(&h[4..6]))
        } else {
            Rgba::BLACK
        }
    }
}

/// Abstração mínima de canvas. Substitui o KisPaintDevice do Krita.
pub trait Surface {
    fn width(&self) -> usize;
    fn height(&self) -> usize;

    fn get(&self, x: usize, y: usize) -> Rgba;

    /// Escreve o pixel diretamente (sem composição).
    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba);

    /// Immutable view of one row's pixels (`width` entries), if the surface is
    /// contiguous (a flat `Vec<Rgba>`). The default returns `None`, so custom
    /// surfaces keep working; hot paths use it to copy/paint whole rows in
    /// slices instead of per-pixel `get`/`set_pixel`.
    fn row(&self, _y: usize) -> Option<&[Rgba]> {
        None
    }

    /// Mutable view of one row's pixels (`width` entries). Default `None` (see
    /// [`Surface::row`]).
    fn row_mut(&mut self, _y: usize) -> Option<&mut [Rgba]> {
        None
    }

    /// A contiguous, immutable slice of rows `y0..y1` plus the row `stride` (in
    /// pixels), for bulk/parallel reads without requiring `Self: Sync`. Default
    /// `None`; `Image` returns its flat backing slice zero-copy.
    fn rows(&self, _y0: usize, _y1: usize) -> Option<(&[Rgba], usize)> {
        None
    }

    /// A contiguous, mutable slice of rows `y0..y1` plus the row `stride` (in
    /// pixels), for bulk/parallel painting. Default `None`; `Image` returns its
    /// flat backing slice zero-copy.
    fn rows_mut(&mut self, _y0: usize, _y1: usize) -> Option<(&mut [Rgba], usize)> {
        None
    }

    /// Compõe `src` sobre o pixel atual (src-over; ver `blend::src_over`).
    fn blend_pixel(&mut self, x: usize, y: usize, src: Rgba) {
        let dst = self.get(x, y);
        self.set_pixel(x, y, crate::blend::src_over(dst, src));
    }

    /// Média ponderada (pela máscara do brush) dos pixels sob o círculo.
    /// Usado pelo color smudge. Base: caixa delimitadora com pesos da máscara
    /// (o Krita amostra de forma mais elaborada; o modelo é o mesmo).
    fn average_color(&self, cx: f32, cy: f32, radius: f32) -> Rgba {
        let x0 = (cx - radius).floor().max(0.0) as usize;
        let y0 = (cy - radius).floor().max(0.0) as usize;
        let x1 = (cx + radius).ceil().min(self.width() as f32) as usize;
        let y1 = (cy + radius).ceil().min(self.height() as f32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return Rgba::TRANSPARENT;
        }
        let (mut r, mut g, mut b, mut ws) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for y in y0..y1 {
            for x in x0..x1 {
                // peso aproximado em disco: ignora cantos fora do círculo
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy > radius * radius {
                    continue;
                }
                let c = self.get(x, y);
                let a = c.a;
                r += c.r * a;
                g += c.g * a;
                b += c.b * a;
                ws += a + (1.0 - a) * 0.15;
            }
        }
        if ws <= 1e-6 {
            return Rgba::TRANSPARENT;
        }
        Rgba {
            r: r / ws,
            g: g / ws,
            b: b / ws,
            a: 1.0,
        }
    }

    /// Média da cor **depositada** sob o disco (peso = alfa), ignorando
    /// pixels transparentes. Retorna `None` quando não há tinta suficiente
    /// — o auto-mix não "suja" a brush em papel vazio (ADR-0005).
    fn sampled_color(&self, cx: f32, cy: f32, radius: f32) -> Option<Rgba> {
        let x0 = (cx - radius).floor().max(0.0) as usize;
        let y0 = (cy - radius).floor().max(0.0) as usize;
        let x1 = (cx + radius).ceil().min(self.width() as f32) as usize;
        let y1 = (cy + radius).ceil().min(self.height() as f32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let (mut r, mut g, mut b, mut w) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let mut area = 0u32;
        for y in y0..y1 {
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy > radius * radius {
                    continue;
                }
                area += 1;
                let c = self.get(x, y);
                if c.a <= 0.0 {
                    continue;
                }
                r += c.r * c.a;
                g += c.g * c.a;
                b += c.b * c.a;
                w += c.a;
            }
        }
        // exige cobertura mínima no disco: traços finos isolados não
        // "sujam" a brush de forma imprevisível
        if area == 0 || w < 0.05 * area as f32 {
            return None;
        }
        Some(Rgba {
            r: r / w,
            g: g / w,
            b: b / w,
            a: 1.0,
        })
    }

    /// Color sampled under the dab disc with a chosen [`SampleMode`].
    /// `RegionMean` is exactly [`Surface::sampled_color`] (the current
    /// auto-mix path); `Grid(n)` averages `n×n` sub-samples inside the disc
    /// (per-pixel-ish reading) for A/B comparison. No allocation: scalar
    /// accumulators only, so it stays O(radius²) per dab on large canvases.
    fn sampled_color_mode(&self, cx: f32, cy: f32, radius: f32, mode: SampleMode) -> Option<Rgba> {
        match mode {
            SampleMode::RegionMean => self.sampled_color(cx, cy, radius),
            SampleMode::Grid(n) => {
                let n = n.clamp(1, 16);
                let mut w_sum = 0.0f32;
                let mut acc = [0.0f32; 3];
                // Area of the disc, for the minimum-coverage gate (same 5%).
                let area = std::f32::consts::PI * radius * radius;
                let side = 2.0 * radius;
                let step = side / n as f32;
                for gy in 0..n {
                    for gx in 0..n {
                        let sx = cx - radius + (gx as f32 + 0.5) * step;
                        let sy = cy - radius + (gy as f32 + 0.5) * step;
                        // Keep the sample inside the disc.
                        if (sx - cx).powi(2) + (sy - cy).powi(2) > radius * radius {
                            continue;
                        }
                        let x = sx.floor() as i64;
                        let y = sy.floor() as i64;
                        if x < 0 || y < 0 || x >= self.width() as i64 || y >= self.height() as i64 {
                            continue;
                        }
                        let c = self.get(x as usize, y as usize);
                        if c.a <= 0.0 {
                            continue;
                        }
                        // Weight by alpha; each sub-sample stands for step² px.
                        w_sum += c.a;
                        acc[0] += c.r * c.a;
                        acc[1] += c.g * c.a;
                        acc[2] += c.b * c.a;
                    }
                }
                // Same coverage gate as the region mean: painted area (sum of
                // alpha over the n×n samples) below 5% of the disc → None.
                let painted_px = w_sum * step * step;
                if w_sum <= 0.0 || painted_px < 0.05 * area.max(1.0) {
                    return None;
                }
                Some(Rgba {
                    r: acc[0] / w_sum,
                    g: acc[1] / w_sum,
                    b: acc[2] / w_sum,
                    a: 1.0,
                })
            }
        }
    }
}

/// How the auto-mix collects the canvas colour under the dab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SampleMode {
    /// Average every pixel in the dab disc (current behaviour, `sampled_color`).
    #[default]
    RegionMean,
    /// Average `n×n` sub-samples spread over the disc (per-pixel style).
    Grid(u32),
}

/// Surface em memória contígua (linha-major). Equivalente simples de QImage.
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub data: Vec<Rgba>,
}

impl Image {
    pub fn new(width: usize, height: usize, fill: Rgba) -> Image {
        Image {
            width,
            height,
            data: vec![fill; width * height],
        }
    }

    fn idx(&self, x: usize, y: usize) -> usize {
        y * self.width + x
    }
}

impl Surface for Image {
    fn width(&self) -> usize {
        self.width
    }
    fn height(&self) -> usize {
        self.height
    }
    fn get(&self, x: usize, y: usize) -> Rgba {
        self.data[self.idx(x, y)]
    }
    fn set_pixel(&mut self, x: usize, y: usize, c: Rgba) {
        let i = self.idx(x, y);
        self.data[i] = c;
    }
    fn row(&self, y: usize) -> Option<&[Rgba]> {
        if y >= self.height {
            return None;
        }
        Some(&self.data[y * self.width..(y + 1) * self.width])
    }
    fn row_mut(&mut self, y: usize) -> Option<&mut [Rgba]> {
        if y >= self.height {
            return None;
        }
        let w = self.width;
        Some(&mut self.data[y * w..(y + 1) * w])
    }
    fn rows(&self, y0: usize, y1: usize) -> Option<(&[Rgba], usize)> {
        if y0 >= y1 || y1 > self.height {
            return None;
        }
        let w = self.width;
        Some((&self.data[y0 * w..y1 * w], w))
    }
    fn rows_mut(&mut self, y0: usize, y1: usize) -> Option<(&mut [Rgba], usize)> {
        if y0 >= y1 || y1 > self.height {
            return None;
        }
        let w = self.width;
        Some((&mut self.data[y0 * w..y1 * w], w))
    }
}
