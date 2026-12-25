//! Curva cúbica — port de libs/image/kis_cubic_curve.{h,cpp} e
//! libs/image/kis_cubic_curve_spline.h (Krita; autores originais:
//! C. Boemann, Cyrille Berger, Dmitry Kazakov, Deif Lou).
//! Original GPL-2.0-or-later; o projeto é GPL-3.0-or-later.
//!
//! Spline cúbica natural sobre pontos de controle ordenados em x, com
//! suporte a "corner" (quina: segunda derivada zera dos dois lados do
//! ponto). É a curva usada por todos os sensores dinâmicos; presets .kpp a
//! serializam como string "x,y[,is_corner];..." (ver `from_string` e a
//! impl de `Display`).
//!
//! Diferenças conscientes do original:
//! - o sistema linear 4n×4n (Eigen SparseLU no Krita) é resolvido por
//!   eliminação gaussiana densa com pivotamento parcial — a matriz e a
//!   matemática são as mesmas; n é pequeno (curvas de preset raramente
//!   passam de ~16 pontos) e a montagem acontece uma vez por curva;
//! - a curva é imutável após construída (a UI reconstrói ao editar); o
//!   cache de transfer table do Krita vira cálculo sob demanda.

use std::fmt;

/// Curva padrão (identidade) — DEFAULT_CURVE_STRING do Krita.
pub const DEFAULT_CURVE_STRING: &str = "0,0;1,1;";

/// Ponto de controle (Krita: KisCubicCurvePoint).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurvePoint {
    pub x: f64,
    pub y: f64,
    /// Quina: derivadas zeram dos dois lados (Krita: isSetAsCorner).
    pub is_corner: bool,
}

/// Curva cúbica (Krita: KisCubicCurve). Imutável após a construção; os
/// coeficientes da spline são pré-calculados no construtor.
#[derive(Clone, Debug, PartialEq)]
pub struct CubicCurve {
    points: Vec<CurvePoint>, // sempre não-vazio, ordenado por x
    coeffs: Vec<[f64; 4]>,   // s(x) = a·x³ + b·x² + c·x + d por intervalo
}

impl Default for CubicCurve {
    /// Identidade 0,0 → 1,1 (Krita: KisCubicCurve()).
    fn default() -> Self {
        CubicCurve::from_points(&[
            CurvePoint {
                x: 0.0,
                y: 0.0,
                is_corner: false,
            },
            CurvePoint {
                x: 1.0,
                y: 1.0,
                is_corner: false,
            },
        ])
    }
}

impl CubicCurve {
    /// Constrói a partir de pontos (reordenados por x). Vetor vazio cai
    /// na curva padrão, como o Krita faz ao falhar o parse.
    pub fn from_points(points: &[CurvePoint]) -> CubicCurve {
        if points.is_empty() {
            return CubicCurve::default();
        }
        let mut points = points.to_vec();
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        let coeffs = build_spline(&points);
        CubicCurve { points, coeffs }
    }

    /// Parse do formato de preset .kpp: "x,y[,is_corner];...". Entrada
    /// malformada cai na curva padrão (Krita: KIS_SAFE_ASSERT_RECOVER no
    /// construtor por string).
    pub fn from_string(s: &str) -> CubicCurve {
        let parse = || -> Option<Vec<CurvePoint>> {
            if s.is_empty() {
                return None;
            }
            let mut points = Vec::new();
            // `.kpp` blobs (CDATA) commonly carry spaces/newlines around the
            // entries and fields (" 0, 0; 0.1, 1; 1, 1; "); trimming keeps such a
            // curve from silently falling back to the identity.
            for entry in s.split(';').map(str::trim).filter(|e| !e.is_empty()) {
                let fields: Vec<&str> = entry
                    .split(',')
                    .map(str::trim)
                    .filter(|f| !f.is_empty())
                    .collect();
                if fields.len() < 2 {
                    return None;
                }
                let x: f64 = fields[0].parse().ok()?;
                let y: f64 = fields[1].parse().ok()?;
                let is_corner = fields[2..].contains(&"is_corner");
                points.push(CurvePoint { x, y, is_corner });
            }
            if points.is_empty() {
                return None;
            }
            Some(points)
        };
        match parse() {
            Some(points) => CubicCurve::from_points(&points),
            None => CubicCurve::default(),
        }
    }
}

/// Serializa no formato de preset .kpp (Krita: KisCubicCurve::toString).
impl fmt::Display for CubicCurve {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for p in &self.points {
            write!(f, "{},{}", p.x, p.y)?;
            if p.is_corner {
                f.write_str(",is_corner")?;
            }
            f.write_str(";")?;
        }
        Ok(())
    }
}

impl CubicCurve {
    /// Valor da curva em x. x é limitado ao intervalo dos pontos (a curva
    /// "estende" as pontas) e y a 0..1 (Krita: KisCubicCurve::Data::value).
    pub fn value(&self, x: f64) -> f64 {
        let x = x.clamp(self.points[0].x, self.points[self.points.len() - 1].x);
        let mut interval = self.coeffs.len() - 1;
        for i in 0..self.coeffs.len() - 1 {
            if x < self.points[i + 1].x {
                interval = i;
                break;
            }
        }
        let [a, b, c, d] = self.coeffs[interval];
        let y = a * x * x * x + b * x * x + c * x + d;
        y.clamp(0.0, 1.0)
    }

    /// A curva mapeia tudo para si mesma? (Krita: isIdentity — usada para
    /// pular a avaliação da curva nos sensores.)
    pub fn is_identity(&self) -> bool {
        let first = self.points[0];
        let last = self.points[self.points.len() - 1];
        if first.x != 0.0 || first.y != 0.0 || last.x != 1.0 || last.y != 1.0 {
            return false;
        }
        self.points[1..self.points.len() - 1]
            .iter()
            .all(|p| (p.x - p.y).abs() < 1e-9)
    }

    /// Todos os pontos têm y == c? (Krita: isConstant.)
    pub fn is_constant(&self, c: f64) -> bool {
        self.points.iter().all(|p| (p.y - c).abs() < 1e-9)
    }

    pub fn points(&self) -> &[CurvePoint] {
        &self.points
    }

    /// Tabela de transferência com `size` amostras (Krita: floatTransfer).
    /// O Krita cacheia; aqui é calculada sob demanda (256 avaliações de
    /// spline, custo desprezível por dab — se virar gargalo, cachear).
    pub fn float_transfer(&self, size: usize) -> Vec<f64> {
        assert!(size >= 2, "transfer table precisa de ao menos 2 amostras");
        let step = 1.0 / (size - 1) as f64;
        (0..size).map(|i| self.value(i as f64 * step)).collect()
    }
}

/// Interpolação linear sobre a transfer table (Krita:
/// KisCubicCurve::interpolateLinear, incluindo o copysign final).
pub fn interpolate_linear(normalized: f64, transfer: &[f64]) -> f64 {
    let max_value = (transfer.len() - 1) as f64;
    let bilinear_x = (max_value * normalized).clamp(0.0, max_value);
    let x_floored = bilinear_x.floor();
    let x_ceiled = bilinear_x.ceil();
    let t = bilinear_x - x_floored;

    const EPS: f64 = 1e-6;
    let new_value = if t < EPS {
        transfer[x_floored as usize]
    } else if t > 1.0 - EPS {
        transfer[x_ceiled as usize]
    } else {
        let a = transfer[x_floored as usize];
        let b = transfer[x_ceiled as usize];
        a + t * (b - a)
    };
    new_value.copysign(normalized)
}

/// Monta os coeficientes da spline cúbica natural (port de
/// KisCubicSpline::createSpline, variante Eigen do Krita — com tratamento
/// de corners). Casos especiais: 1 ponto = constante, 2 pontos = reta.
fn build_spline(points: &[CurvePoint]) -> Vec<[f64; 4]> {
    let n = points.len();
    if n == 1 {
        return vec![[0.0, 0.0, 0.0, points[0].y]];
    }
    if n == 2 {
        let c = (points[1].y - points[0].y) / (points[1].x - points[0].x);
        let d = points[0].y - c * points[0].x;
        return vec![[0.0, 0.0, c, d]];
    }

    let intervals = n - 1;
    let dim = intervals * 4;
    let mut a = vec![vec![0.0f64; dim]; dim];
    let mut b = vec![0.0f64; dim];
    let mut row = 0;

    // Equações de posição: cada intervalo passa pelos dois pontos.
    let (mut px, mut py) = (points[0].x, points[0].y);
    for i in 0..intervals {
        let col = i * 4;
        a[row][col] = px * px * px;
        a[row][col + 1] = px * px;
        a[row][col + 2] = px;
        a[row][col + 3] = 1.0;
        b[row] = py;
        row += 1;
        px = points[i + 1].x;
        py = points[i + 1].y;
        a[row][col] = px * px * px;
        a[row][col + 1] = px * px;
        a[row][col + 2] = px;
        a[row][col + 3] = 1.0;
        b[row] = py;
        row += 1;
    }

    // Segunda derivada nula nos extremos (spline natural).
    let x = points[0].x;
    a[row][0] = 6.0 * x;
    a[row][1] = 2.0;
    row += 1;
    let x = points[n - 1].x;
    a[row][dim - 4] = 6.0 * x;
    a[row][dim - 3] = 2.0;
    row += 1;

    // Nós internos: corner zera a segunda derivada dos dois lados; senão,
    // continuidade de primeira e segunda derivadas.
    for (i, point) in points.iter().enumerate().skip(1).take(n - 2) {
        let x = point.x;
        let col = i * 4;
        if point.is_corner {
            a[row][col - 4] = 6.0 * x;
            a[row][col - 3] = 2.0;
            row += 1;
            a[row][col] = 6.0 * x;
            a[row][col + 1] = 2.0;
            row += 1;
        } else {
            a[row][col - 4] = 3.0 * x * x;
            a[row][col - 3] = 2.0 * x;
            a[row][col - 2] = 1.0;
            a[row][col] = -3.0 * x * x;
            a[row][col + 1] = -2.0 * x;
            a[row][col + 2] = -1.0;
            row += 1;
            a[row][col - 4] = 6.0 * x;
            a[row][col - 3] = 2.0;
            a[row][col] = -6.0 * x;
            a[row][col + 1] = -2.0;
            row += 1;
        }
    }
    debug_assert_eq!(row, dim);

    let x = gauss_solve(a, b);
    (0..intervals)
        .map(|i| [x[i * 4], x[i * 4 + 1], x[i * 4 + 2], x[i * 4 + 3]])
        .collect()
}

/// Eliminação gaussiana densa com pivotamento parcial (substitui o Eigen
/// SparseLU do Krita — mesma matriz, n pequeno).
fn gauss_solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for col in 0..n {
        let mut pivot = col;
        let mut max_abs = a[col][col].abs();
        for (i, row) in a.iter().enumerate().skip(col + 1) {
            let v = row[col].abs();
            if v > max_abs {
                max_abs = v;
                pivot = i;
            }
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        let d = a[col][col];
        if d.abs() < 1e-12 {
            continue;
        }
        for row in (col + 1)..n {
            let f = a[row][col] / d;
            if f == 0.0 {
                continue;
            }
            for k in col..n {
                a[row][k] -= f * a[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let mut s = b[row];
        for (k, xk) in x.iter().enumerate().skip(row + 1) {
            s -= a[row][k] * xk;
        }
        x[row] = if a[row][row].abs() < 1e-12 {
            0.0
        } else {
            s / a[row][row]
        };
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn default_is_identity() {
        let c = CubicCurve::default();
        assert!(c.is_identity());
        assert!(approx(c.value(0.3), 0.3));
        assert!(approx(c.value(1.0), 1.0));
    }

    #[test]
    fn two_points_are_linear() {
        let c = CubicCurve::from_string("0,0;1,0.5;");
        assert!(approx(c.value(0.5), 0.25));
    }

    #[test]
    fn x_is_clamped_to_point_range() {
        let c = CubicCurve::from_string("0.25,0.2;0.75,0.8;");
        assert!(approx(c.value(0.0), 0.2));
        assert!(approx(c.value(1.0), 0.8));
    }

    #[test]
    fn y_is_clamped_to_unit_range() {
        // spline natural com pico acima de 1: a saída é cortada em 1
        let c = CubicCurve::from_string("0,0;0.5,1;1,0;");
        assert!(c.value(0.5) <= 1.0);
    }

    #[test]
    fn spline_passes_through_all_knots() {
        let c = CubicCurve::from_string("0,0;0.25,0.7;0.5,0.3;0.75,0.9;1,1;");
        for p in c.points() {
            assert!(approx(c.value(p.x), p.y));
        }
    }

    #[test]
    fn corner_makes_sharp_turn() {
        // em V com quina no fundo: os lados são (quase) retas
        let c = CubicCurve::from_string("0,1;0.5,0,is_corner;1,1;");
        assert!(approx(c.value(0.5), 0.0));
        assert!(approx(c.value(0.25), 0.5));
        assert!(approx(c.value(0.75), 0.5));
    }

    #[test]
    fn parse_roundtrip() {
        let s = "0,0;0.3,0.6,is_corner;1,1;";
        let c = CubicCurve::from_string(s);
        let c2 = CubicCurve::from_string(&c.to_string());
        assert_eq!(c, c2);
    }

    #[test]
    fn whitespace_in_entries_is_tolerated() {
        // .kpp CDATA curves often carry spaces/newlines; they must parse, not
        // silently collapse to the identity.
        let spaced = CubicCurve::from_string(" 0, 0; 0.1, 1; 1, 1; ");
        let tight = CubicCurve::from_string("0,0;0.1,1;1,1;");
        assert_eq!(spaced, tight);
        assert!(approx(spaced.value(0.1), 1.0));
        assert!(approx(spaced.value(0.0), 0.0));
        assert!(!spaced.is_identity(), "não pode cair na identidade");

        // Corner flag with surrounding whitespace is still detected.
        let corner = CubicCurve::from_string("0,1; 0.5, 0, is_corner ; 1,1;");
        assert!(corner.points()[1].is_corner);
    }

    #[test]
    fn malformed_string_falls_back_to_default() {
        assert_eq!(CubicCurve::from_string(""), CubicCurve::default());
        assert_eq!(CubicCurve::from_string("banana"), CubicCurve::default());
    }

    #[test]
    fn transfer_table_matches_value() {
        let c = CubicCurve::from_string("0,0;0.5,1;1,1;");
        let t = c.float_transfer(256);
        assert_eq!(t.len(), 256);
        assert!(approx(t[0], 0.0));
        assert!(approx(t[255], 1.0));
        // a transfer table interpola linearmente entre amostras a 1/255:
        // perto do pico em x=0.5 (cortado pelo clamp de y) o erro em
        // relação à spline exata chega a ~2e-3
        assert!((interpolate_linear(0.5, &t) - c.value(0.5)).abs() < 1e-2);
    }
}
