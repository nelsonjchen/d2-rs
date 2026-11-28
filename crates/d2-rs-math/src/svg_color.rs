// SPDX-License-Identifier: MIT
// Copyright (c) 2020 Nor Khasyatillah.
// Translated from pinned csscolorparser v0.2.0 (parser.go, param.go, calc.go,
// utils.go, color.go, lab.go), the version D2 v0.10.0's go.mod requires; see
// THIRD_PARTY_NOTICES.md.
//
// Arithmetic follows the Go statement by statement: Go's math.Pow, Sin, Cos,
// Atan2 and Hypot come from the shared `gomath` port, Cbrt is ported below,
// and every product-sum that Go's arm64 compiler fuses (ARM64.rules
// FMADDD/FMSUBD/FNMSUBD) goes through d2-rs-core's go_fmadd/go_fmsub/
// go_fnmsub, which fuse only on aarch64 as Go does (amd64 Go keeps separate
// roundings). Which product of `a*x + b*y` Go fuses depends on its SSA
// argument order; each sum below follows the disassembled arm64 build of the
// pinned module. FMSUBD negates its variable operand, so go_fmsub takes the
// variable first, which also keeps the sign of a propagated NaN.
use crate::gomath;
use d2_rs_core::{go_fmadd, go_fmsub, go_fnmsub};
use std::{collections::BTreeMap, sync::OnceLock};

type Color = [f64; 4];

/// parser.go `ErrInvalid*` sentinels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ParseError {
    Hex,
    Rgb,
    Hsl,
    Hwb,
    Hsv,
    Lab,
    Lch,
    Oklab,
    Oklch,
    Color,
    Function,
    Unknown,
}

impl ParseError {
    fn message(self) -> &'static str {
        match self {
            Self::Hex => "invalid hex",
            Self::Rgb => "invalid rgb",
            Self::Hsl => "invalid hsl",
            Self::Hwb => "invalid hwb",
            Self::Hsv => "invalid hsv",
            Self::Lab => "invalid lab",
            Self::Lch => "invalid lch",
            Self::Oklab => "invalid oklab",
            Self::Oklch => "invalid oklch",
            Self::Color => "invalid color",
            Self::Function => "invalid function",
            Self::Unknown => "invalid unknown",
        }
    }
}

const MAX_REC_DEPTH: usize = 32;
/// Go constant `180 / math.Pi`, rounded once from the exact quotient.
const RAD_TO_DEG: f64 = 57.295_779_513_082_320_876_798_154_814_105_170_332_f64;
/// Go constant `math.Pi / 180`, rounded once from the exact quotient.
const DEG_TO_RAD: f64 = 0.017_453_292_519_943_295_769_236_907_684_886_127_f64;

// ------------------------------------------------------------------ utils.go

fn modulo(x: f64, y: f64) -> f64 {
    ((x % y) + y) % y
}

fn clamp(t: f64) -> f64 {
    if t < 0. {
        0.
    } else if t > 1. {
        1.
    } else {
        t
    }
}

/// `strconv.ParseFloat(strings.TrimSpace(s), 64)` with `err == nil`.
fn parse_float(s: &str) -> Option<f64> {
    d2_rs_core::parse_d2_float(s.trim())
}

/// Returns (result, ok, percentage).
fn parse_percent_or_float(s: &str) -> (f64, bool, bool) {
    if s == "none" {
        return (0., true, false);
    }
    if let Some(n) = s.strip_suffix('%') {
        return match parse_float(n) {
            Some(f) => (f / 100., true, true),
            None => (0., false, true),
        };
    }
    match parse_float(s) {
        Some(f) => (f, true, false),
        None => (0., false, false),
    }
}

/// Angle in degrees (not normalized).
fn parse_angle(s: &str) -> Option<f64> {
    if s == "none" {
        return Some(0.);
    }
    if let Some(n) = s.strip_suffix("deg") {
        return parse_float(n);
    }
    if let Some(n) = s.strip_suffix("grad") {
        return parse_float(n).map(|f| f / 400. * 360.);
    }
    if let Some(n) = s.strip_suffix("rad") {
        return parse_float(n).map(|f| f / std::f64::consts::PI * 180.);
    }
    if let Some(n) = s.strip_suffix("turn") {
        return parse_float(n).map(|f| f * 360.);
    }
    parse_float(s)
}

fn normalize_angle(t: f64) -> f64 {
    let t = t % 360.;
    if t < 0. { t + 360. } else { t }
}

/// Map t in [a, b] to [c, d]: `(t-a)*((d-c)/(b-a)) + c`.
fn remap(t: f64, a: f64, b: f64, c: f64, d: f64) -> f64 {
    go_fmadd(t - a, (d - c) / (b - a), c)
}

// ------------------------------------------------------------- Go math helpers

fn go_nan() -> f64 {
    f64::from_bits(0x7ff8_0000_0000_0001)
}

/// math.Max.
fn go_max(x: f64, y: f64) -> f64 {
    if x == f64::INFINITY || y == f64::INFINITY {
        f64::INFINITY
    } else if x.is_nan() || y.is_nan() {
        go_nan()
    } else if x == 0. && x == y {
        if x.is_sign_negative() { y } else { x }
    } else if x > y {
        x
    } else {
        y
    }
}

/// math.Min.
fn go_min(x: f64, y: f64) -> f64 {
    if x == f64::NEG_INFINITY || y == f64::NEG_INFINITY {
        f64::NEG_INFINITY
    } else if x.is_nan() || y.is_nan() {
        go_nan()
    } else if x == 0. && x == y {
        if x.is_sign_negative() { x } else { y }
    } else if x < y {
        x
    } else {
        y
    }
}

/// math.Cbrt (cbrt.go; pure Go on amd64 and arm64).
fn cbrt(mut x: f64) -> f64 {
    const B1: u64 = 715_094_163;
    const B2: u64 = 696_219_795;
    const C: f64 = 5.428_571_428_571_428_159_06e-01;
    const D: f64 = -7.053_061_224_489_796_110_50e-01;
    const E: f64 = 1.414_285_714_285_714_368_19e+00;
    const F: f64 = 1.607_142_857_142_857_206_30e+00;
    const G: f64 = 3.571_428_571_428_571_507_87e-01;
    const SMALLEST_NORMAL: f64 = 2.225_073_858_507_201_383_09e-308;
    if x == 0. || x.is_nan() || x.is_infinite() {
        return x;
    }
    let sign = x < 0.;
    if sign {
        x = -x;
    }
    let mut t = f64::from_bits(x.to_bits() / 3 + (B1 << 32));
    if x < SMALLEST_NORMAL {
        t = (1u64 << 54) as f64;
        t *= x;
        t = f64::from_bits(t.to_bits() / 3 + (B2 << 32));
    }
    let mut r = t * t / x;
    let mut s = go_fmadd(r, t, C);
    t *= G + F / (s + E + D / s);
    t = f64::from_bits((t.to_bits() & (0xF_FFFF_FFFC << 28)) + (1 << 30));
    s = t * t;
    r = x / s;
    let w = t + t;
    r = (r - t) / (w + r);
    t = go_fmadd(t, r, t);
    if sign { -t } else { t }
}

// ------------------------------------------------------------------ param.go

/// Cursor-based scanner over the inside of a color function.
struct ParamParser<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> ParamParser<'a> {
    fn new(s: &'a str) -> Self {
        Self { s, pos: 0 }
    }

    /// The text up to the next space, comma or slash outside parentheses.
    fn value(&mut self) -> Option<&'a str> {
        let bytes = self.s.as_bytes();
        let start = self.pos;
        let mut i = start;
        let mut depth = 0usize;
        while i < bytes.len() {
            let c = bytes[i];
            if c == b'(' {
                depth += 1;
            } else if c == b')' {
                depth = depth.saturating_sub(1);
            } else if depth == 0 && (is_space(c) || c == b',' || c == b'/') {
                break;
            }
            i += 1;
        }
        if i == start {
            return None;
        }
        self.pos = i;
        Some(&self.s[start..i])
    }

    fn space(&mut self) -> bool {
        let bytes = self.s.as_bytes();
        let start = self.pos;
        while self.pos < bytes.len() && is_space(bytes[self.pos]) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn separator(&mut self, chars: &[u8]) -> bool {
        let start = self.pos;
        self.space();
        if self.pos < self.s.len() && chars.contains(&self.s.as_bytes()[self.pos]) {
            self.pos += 1;
            self.space();
            return true;
        }
        self.pos = start;
        false
    }

    fn comma_or_space(&mut self) -> bool {
        let had_space = self.space();
        if self.pos < self.s.len() && self.s.as_bytes()[self.pos] == b',' {
            self.pos += 1;
            self.space();
            return true;
        }
        had_space
    }

    fn comma_or_slash(&mut self) -> bool {
        self.separator(b",/")
    }

    fn slash(&mut self) -> bool {
        self.separator(b"/")
    }

    fn is_end(&self) -> bool {
        self.pos >= self.s.len()
    }
}

// ------------------------------------------------------------------- calc.go

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    Eof,
    Num(f64),
    Ident(&'a str),
    Add,
    Sub,
    Mul,
    Div,
    LParen,
    RParen,
    Unknown,
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn scan(&mut self) -> Token<'a> {
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() && is_space(bytes[self.pos]) {
            self.pos += 1;
        }
        if self.pos >= bytes.len() {
            return Token::Eof;
        }
        let b = bytes[self.pos];
        self.pos += 1;
        match b {
            b'+' => return Token::Add,
            b'-' => return Token::Sub,
            b'*' => return Token::Mul,
            b'/' => return Token::Div,
            b'(' => return Token::LParen,
            b')' => return Token::RParen,
            _ => {}
        }
        if b.is_ascii_digit() || b == b'.' {
            return self.number(b);
        }
        if b.is_ascii_lowercase() {
            let start = self.pos - 1;
            while self.pos < bytes.len() && bytes[self.pos].is_ascii_lowercase() {
                self.pos += 1;
            }
            return Token::Ident(&self.src[start..self.pos]);
        }
        Token::Unknown
    }

    fn number(&mut self, first: u8) -> Token<'a> {
        let bytes = self.src.as_bytes();
        let start = self.pos - 1;
        let mut dot_seen = first == b'.';
        while self.pos < bytes.len() {
            let c = bytes[self.pos];
            if c.is_ascii_digit() {
                self.pos += 1;
            } else if c == b'.' && !dot_seen {
                dot_seen = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        // An over-long digit string is +Inf with ErrRange, which is accepted.
        match d2_rs_core::parse_d2_float_result(&self.src[start..self.pos]) {
            Ok(value) => Token::Num(value),
            Err("value out of range") => Token::Num(f64::INFINITY),
            Err(_) => Token::Unknown,
        }
    }
}

const MAX_DEPTH: usize = 64;
const PREFIX_BP: u8 = 5;

struct CalcParser<'a, 'l> {
    lex: Lexer<'a>,
    tok: Token<'a>,
    vars: &'l dyn Fn(&str) -> Option<f64>,
    depth: usize,
}

/// calc.go eval: numbers, variables, parentheses, unary + and -, and the
/// binary operators + - * / with IEEE 754 division.
fn eval(src: &str, vars: &dyn Fn(&str) -> Option<f64>) -> Option<f64> {
    let mut p = CalcParser {
        lex: Lexer { src, pos: 0 },
        tok: Token::Eof,
        vars,
        depth: 0,
    };
    p.next();
    let v = p.expr(0)?;
    (p.tok == Token::Eof).then_some(v)
}

fn infix_bp(token: Token<'_>) -> Option<(u8, u8)> {
    match token {
        Token::Add | Token::Sub => Some((1, 2)),
        Token::Mul | Token::Div => Some((3, 4)),
        _ => None,
    }
}

impl CalcParser<'_, '_> {
    fn next(&mut self) {
        self.tok = self.lex.scan();
    }

    fn expr(&mut self, min_bp: u8) -> Option<f64> {
        if self.depth > MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let value = self.expr_body(min_bp);
        self.depth -= 1;
        value
    }

    fn expr_body(&mut self, min_bp: u8) -> Option<f64> {
        let mut left = self.operand()?;
        loop {
            let Some((lbp, rbp)) = infix_bp(self.tok) else {
                return Some(left);
            };
            if lbp < min_bp {
                return Some(left);
            }
            let op = self.tok;
            self.next();
            let right = self.expr(rbp)?;
            match op {
                Token::Add => left += right,
                Token::Sub => left -= right,
                Token::Mul => left *= right,
                _ => left /= right,
            }
        }
    }

    fn operand(&mut self) -> Option<f64> {
        match self.tok {
            Token::Num(v) => {
                self.next();
                Some(v)
            }
            Token::Ident(name) => {
                let v = (self.vars)(name)?;
                self.next();
                Some(v)
            }
            Token::Add | Token::Sub => {
                let negate = self.tok == Token::Sub;
                self.next();
                let v = self.expr(PREFIX_BP)?;
                Some(if negate { -v } else { v })
            }
            Token::LParen => {
                self.next();
                let v = self.expr(0)?;
                if self.tok != Token::RParen {
                    return None;
                }
                self.next();
                Some(v)
            }
            _ => None,
        }
    }
}

type Variables = [(&'static str, f64); 4];

/// calc.go parseComponent: `none`, a finite number or variable, a
/// percentage, or `calc(expr)`. Returns (value, percentage).
fn parse_component(s: &str, variables: &Variables) -> Option<(f64, bool)> {
    let lookup = |name: &str| -> Option<f64> {
        if let Some(v) = parse_number(name) {
            return v.is_finite().then_some(v);
        }
        variables
            .iter()
            .find(|(variable, _)| *variable == name)
            .map(|&(_, value)| value)
    };
    if s == "none" {
        return Some((0., false));
    }
    if let Some(v) = lookup(s) {
        return Some((v, false));
    }
    if let Some(rest) = s.strip_suffix('%') {
        let v = parse_number(rest).filter(|v| v.is_finite())?;
        return Some((v / 100., true));
    }
    let inner = s.strip_prefix("calc(")?.strip_suffix(')')?;
    let v = eval(inner, &lookup).filter(|v| v.is_finite())?;
    Some((v, false))
}

/// calc.go parseNumber: decimal only (no `_`, no hex); overflow is ±Inf.
fn parse_number(s: &str) -> Option<f64> {
    if s.contains('_') {
        return None;
    }
    let t = s.strip_prefix(['+', '-']).unwrap_or(s);
    if t.starts_with("0x") {
        return None;
    }
    match d2_rs_core::parse_d2_float_result(s) {
        Ok(v) => Some(v),
        Err("value out of range") => Some(if s.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }),
        Err(_) => None,
    }
}

// ------------------------------------------------------------------ color.go

fn hue_to_rgb(n1: f64, n2: f64, h: f64) -> f64 {
    let h = modulo(h, 6.);
    if h < 1. {
        go_fmadd(n2 - n1, h, n1)
    } else if h < 3. {
        n2
    } else if h < 4. {
        go_fmadd(n2 - n1, 4. - h, n1)
    } else {
        n1
    }
}

/// h in degrees, s and l in [0, 1].
fn hsl_to_rgb(h: f64, s: f64, l: f64) -> [f64; 3] {
    if s == 0. {
        return [l; 3];
    }
    let n2 = if l < 0.5 {
        l * (1. + s)
    } else {
        go_fmsub(l, s, l + s)
    };
    // `2*l - n2`: Go rewrites 2*l to l+l, which is exact either way.
    let n1 = 2. * l - n2;
    let h = h / 60.;
    [
        clamp(hue_to_rgb(n1, n2, h + 2.)),
        clamp(hue_to_rgb(n1, n2, h)),
        clamp(hue_to_rgb(n1, n2, h - 2.)),
    ]
}

fn hwb_to_rgb(hue: f64, white: f64, black: f64) -> [f64; 3] {
    if white + black >= 1. {
        return [white / (white + black); 3];
    }
    hsl_to_rgb(hue, 1., 0.5).map(|n| go_fmadd(n, 1. - white - black, white))
}

fn hsv_to_rgb(h: f64, big_s: f64, v: f64) -> [f64; 3] {
    let l = (2. - big_s) * v / 2.;
    let mut s = big_s;
    if l != 0. {
        if l == 1. {
            s = 0.;
        } else if l < 0.5 {
            s = big_s * v / (l * 2.);
        } else {
            s = big_s * v / (2. - l * 2.);
        }
    }
    hsl_to_rgb(h, s, l)
}

fn from_hsv(h: f64, s: f64, v: f64, a: f64) -> Color {
    let [r, g, b] = hsv_to_rgb(normalize_angle(h), clamp(s), clamp(v));
    [r, g, b, clamp(a)]
}

fn from_hsl(h: f64, s: f64, l: f64, a: f64) -> Color {
    let [r, g, b] = hsl_to_rgb(normalize_angle(h), clamp(s), clamp(l));
    [r, g, b, clamp(a)]
}

fn from_hwb(h: f64, w: f64, b: f64, a: f64) -> Color {
    let [r, g, b] = hwb_to_rgb(normalize_angle(h), clamp(w), clamp(b));
    [r, g, b, clamp(a)]
}

/// fromLinear: `1.055*math.Pow(x, 1.0/2.4) - 0.055`.
fn from_linear(x: f64) -> f64 {
    if x >= 0.0031308 {
        go_fnmsub(1.055, gomath::pow(x, 1.0 / 2.4), 0.055)
    } else {
        12.92 * x
    }
}

fn from_linear_rgb(r: f64, g: f64, b: f64, a: f64) -> Color {
    [from_linear(r), from_linear(g), from_linear(b), clamp(a)]
}

fn from_oklab(l: f64, a: f64, b: f64, alpha: f64) -> Color {
    let l_ = gomath::pow(go_fmadd(0.2158037573, b, go_fmadd(0.3963377774, a, l)), 3.);
    let m_ = gomath::pow(go_fmsub(b, 0.0638541728, go_fmsub(a, 0.1055613458, l)), 3.);
    let s_ = gomath::pow(go_fmsub(b, 1.2914855480, go_fmsub(a, 0.0894841775, l)), 3.);
    let r = go_fmadd(
        0.2309699292,
        s_,
        go_fmsub(m_, 3.3077115913, 4.0767416621 * l_),
    );
    let g = go_fmsub(
        s_,
        0.3413193965,
        go_fmadd(2.6097574011, m_, -1.2684380046 * l_),
    );
    let b = go_fmadd(
        1.7076147010,
        s_,
        go_fmsub(m_, 0.7034186147, -0.0041960863 * l_),
    );
    from_linear_rgb(r, g, b, alpha)
}

fn from_oklch(l: f64, c: f64, h: f64, alpha: f64) -> Color {
    from_oklab(l, c * gomath::cos(h), c * gomath::sin(h), alpha)
}

fn from_lab(l: f64, a: f64, b: f64, alpha: f64) -> Color {
    let [r, g, b] = lab_to_linear_rgb(l, a, b);
    from_linear_rgb(r, g, b, alpha)
}

fn from_lch(l: f64, c: f64, h: f64, alpha: f64) -> Color {
    let h = if h.is_nan() { 0. } else { h };
    from_lab(l, c * gomath::cos(h), c * gomath::sin(h), alpha)
}

fn from_xyz_d50(x: f64, y: f64, z: f64, alpha: f64) -> Color {
    let [r, g, b] = xyz_d50_to_linear_rgb(x, y, z);
    from_linear_rgb(r, g, b, alpha)
}

fn from_xyz_d65(x: f64, y: f64, z: f64, alpha: f64) -> Color {
    let [r, g, b] = xyz_d65_to_linear_rgb(x, y, z);
    from_linear_rgb(r, g, b, alpha)
}

/// Color.Clamp: `math.Max(math.Min(c, 1), 0)` per channel.
fn clamped(c: Color) -> Color {
    c.map(|v| go_max(go_min(v, 1.), 0.))
}

fn color_hsl(c: Color) -> [f64; 3] {
    let [r, g, b, _] = clamped(c);
    rgb_to_hsl(r, g, b)
}

fn color_hwb(c: Color) -> [f64; 3] {
    let [r, g, b, _] = clamped(c);
    rgb_to_hwb(r, g, b)
}

fn color_linear_rgb(c: Color) -> [f64; 3] {
    let to_linear = |x: f64| {
        if x >= 0.04045 {
            gomath::pow((x + 0.055) / 1.055, 2.4)
        } else {
            x / 12.92
        }
    };
    [to_linear(c[0]), to_linear(c[1]), to_linear(c[2])]
}

fn color_lab(c: Color) -> [f64; 3] {
    let [r, g, b] = color_linear_rgb(c);
    linear_rgb_to_lab(r, g, b)
}

fn color_lch(c: Color) -> [f64; 3] {
    let [l, a, b] = color_lab(c);
    let chroma = gomath::hypot(a, b);
    let mut h = gomath::atan2(b, a);
    if h < 0. {
        h += std::f64::consts::TAU;
    }
    [l, chroma, h]
}

fn color_oklab(c: Color) -> [f64; 3] {
    let [r, g, b] = color_linear_rgb(c);
    let l = cbrt(go_fmadd(
        0.0514575653,
        b,
        go_fmadd(0.4121656120, r, 0.5362752080 * g),
    ));
    let m = cbrt(go_fmadd(
        0.1074065790,
        b,
        go_fmadd(0.2118591070, r, 0.6807189584 * g),
    ));
    let s = cbrt(go_fmadd(
        0.6302613616,
        b,
        go_fmadd(0.0883097947, r, 0.2818474174 * g),
    ));
    [
        go_fmsub(s, 0.0040720468, go_fmadd(0.2104542553, l, 0.7936177850 * m)),
        go_fmadd(0.4505937099, s, go_fmsub(m, 2.4285922050, 1.9779984951 * l)),
        go_fmsub(s, 0.8086757660, go_fmadd(0.0259040371, l, 0.7827717662 * m)),
    ]
}

fn color_oklch(c: Color) -> [f64; 3] {
    let [l, a, b] = color_oklab(c);
    let chroma = go_fmadd(b, b, a * a).sqrt();
    [l, chroma, gomath::atan2(b, a)]
}

fn color_xyz_d50(c: Color) -> [f64; 3] {
    let [r, g, b] = color_linear_rgb(c);
    linear_rgb_to_xyz_d50(r, g, b)
}

fn color_xyz_d65(c: Color) -> [f64; 3] {
    let [r, g, b] = color_linear_rgb(c);
    [
        go_fmadd(
            0.1804807884018343,
            b,
            go_fmadd(0.4123907992659595, r, 0.357584339383878 * g),
        ),
        go_fmadd(
            0.07219231536073371,
            b,
            go_fmadd(0.21263900587151036, r, 0.715168678767756 * g),
        ),
        go_fmadd(
            0.9505321522496606,
            b,
            go_fmadd(0.01933081871559185, r, 0.11919477979462598 * g),
        ),
    ]
}

/// Hue in degrees [0, 360) from the precomputed channel max and min.
fn hue(r: f64, g: f64, b: f64, max: f64, min: f64) -> f64 {
    let delta = max - min;
    if delta == 0. {
        return 0.;
    }
    let mut h = if max == r {
        ((g - b) / delta) % 6.
    } else if max == g {
        (b - r) / delta + 2.
    } else {
        (r - g) / delta + 4.
    };
    h *= 60.;
    if h < 0. {
        h += 360.;
    }
    h
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> [f64; 3] {
    let max = go_max(r, go_max(g, b));
    let min = go_min(r, go_min(g, b));
    let delta = max - min;
    let l = (max + min) / 2.;
    if delta == 0. {
        return [0., 0., l];
    }
    let s = delta / (1. - (2. * l - 1.).abs());
    [hue(r, g, b, max, min), s, l]
}

fn rgb_to_hwb(r: f64, g: f64, b: f64) -> [f64; 3] {
    let max = go_max(r, go_max(g, b));
    let min = go_min(r, go_min(g, b));
    [hue(r, g, b, max, min), min, 1. - max]
}

/// xyzD65ToLinearRgb (unclamped).
fn xyz_d65_to_linear_rgb(x: f64, y: f64, z: f64) -> [f64; 3] {
    [
        go_fmsub(
            z,
            0.4986107602930034,
            go_fmsub(y, 1.537383177570094, 3.2409699419045226 * x),
        ),
        go_fmadd(
            0.04155505740717559,
            z,
            go_fmadd(1.8759675015077202, y, -0.9692436362808796 * x),
        ),
        go_fmadd(
            1.0569715142428786,
            z,
            go_fmsub(y, 0.20397695888897652, 0.05563007969699366 * x),
        ),
    ]
}

// -------------------------------------------------------------------- lab.go

/// D50 white `0.3457 / 0.3585`, an exact Go constant rounded once.
const D50_X: f64 = 3457. / 3585.;
const D50_Y: f64 = 1.0;
/// `(1.0 - 0.3457 - 0.3585) / 0.3585`, an exact Go constant rounded once.
const D50_Z: f64 = 2958. / 3585.;
const EPSILON: f64 = 216. / 24389.;
const KAPPA: f64 = 24389. / 27.;
/// The Go constant `kappa*epsilon`, exactly 8.
const KAPPA_EPSILON: f64 = 8.;

fn linear_rgb_to_xyz_d50(r: f64, g: f64, b: f64) -> [f64; 3] {
    [
        go_fmadd(0.1430804, b, go_fmadd(0.4360747, r, 0.3850649 * g)),
        go_fmadd(0.0606169, b, go_fmadd(0.2225045, r, 0.7168786 * g)),
        go_fmadd(0.7141733, b, go_fmadd(0.0139322, r, 0.0971045 * g)),
    ]
}

fn xyz_d50_to_linear_rgb(x: f64, y: f64, z: f64) -> [f64; 3] {
    [
        go_fmsub(z, 0.4906148, go_fmsub(y, 1.6168668, 3.1338564 * x)),
        go_fmadd(0.0334541, z, go_fmadd(1.9161416, y, -0.9787686 * x)),
        go_fmadd(1.4052427, z, go_fmsub(y, 0.2289913, 0.0719452 * x)),
    ]
}

fn lab_f(t: f64) -> f64 {
    if t > EPSILON {
        cbrt(t)
    } else {
        go_fmadd(KAPPA, t, 16.) / 116.
    }
}

fn xyz_d50_to_lab(x: f64, y: f64, z: f64) -> [f64; 3] {
    let fx = lab_f(x / D50_X);
    let fy = lab_f(y / D50_Y);
    let fz = lab_f(z / D50_Z);
    [go_fnmsub(116., fy, 16.), 500. * (fx - fy), 200. * (fy - fz)]
}

fn lab_to_xyz_d50(l: f64, a: f64, b: f64) -> [f64; 3] {
    let fy = (l + 16.) / 116.;
    let fx = a / 500. + fy;
    let fz = fy - b / 200.;
    let fx3 = fx * fx * fx;
    let fz3 = fz * fz * fz;
    let x = if fx3 > EPSILON {
        fx3
    } else {
        go_fnmsub(116., fx, 16.) / KAPPA
    };
    let y = if l > KAPPA_EPSILON {
        fy * fy * fy
    } else {
        l / KAPPA
    };
    let z = if fz3 > EPSILON {
        fz3
    } else {
        go_fnmsub(116., fz, 16.) / KAPPA
    };
    [x * D50_X, y * D50_Y, z * D50_Z]
}

fn linear_rgb_to_lab(r: f64, g: f64, b: f64) -> [f64; 3] {
    let [x, y, z] = linear_rgb_to_xyz_d50(r, g, b);
    xyz_d50_to_lab(x, y, z)
}

fn lab_to_linear_rgb(l: f64, a: f64, b: f64) -> [f64; 3] {
    let [x, y, z] = lab_to_xyz_d50(l, a, b);
    xyz_d50_to_linear_rgb(x, y, z)
}

// ----------------------------------------------------------------- parser.go

fn parse_hex(s: &str) -> Option<Color> {
    let bytes = s.as_bytes();
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut c = [0., 0., 0., 1.];
    match bytes.len() {
        6 | 8 => {
            for (i, channel) in c.iter_mut().enumerate().take(bytes.len() / 2) {
                *channel = f64::from((digit(bytes[2 * i])? << 4) + digit(bytes[2 * i + 1])?) / 255.;
            }
        }
        3 | 4 => {
            for (i, channel) in c.iter_mut().enumerate().take(bytes.len()) {
                *channel = f64::from(digit(bytes[i])? * 17) / 255.;
            }
        }
        _ => return None,
    }
    Some(c)
}

fn parse_abs(s: &str) -> Result<Color, ParseError> {
    use ParseError as E;
    if s == "transparent" {
        return Ok([0.; 4]);
    }
    if let Some(rgb) = css_named_rgb(s) {
        return Ok([
            f64::from(rgb[0]) / 255.,
            f64::from(rgb[1]) / 255.,
            f64::from(rgb[2]) / 255.,
            1.,
        ]);
    }
    if let Some(digits) = s.strip_prefix('#') {
        return parse_hex(digits).ok_or(E::Hex);
    }
    if let Some(c) = parse_hex(s) {
        return Ok(c);
    }
    let Some(op) = s.find('(').filter(|_| s.ends_with(')')) else {
        return Err(E::Unknown);
    };
    let fname = s[..op].trim();
    let err = match fname {
        "rgb" | "rgba" => E::Rgb,
        "hsl" | "hsla" => E::Hsl,
        "hwb" | "hwba" => E::Hwb,
        "hsv" => E::Hsv,
        "lab" => E::Lab,
        "lch" => E::Lch,
        "oklab" => E::Oklab,
        "oklch" => E::Oklch,
        "color" => E::Color,
        _ => return Err(E::Function),
    };
    let mut pp = ParamParser::new(&s[op + 1..s.len() - 1]);
    pp.space();
    let mut color_func = "";
    if err == E::Color {
        color_func = pp.value().ok_or(err)?;
        pp.space();
    }
    let v0 = pp.value();
    let sp0 = pp.comma_or_space();
    let v1 = pp.value();
    let sp1 = pp.comma_or_space();
    let v2 = pp.value();
    let (Some(v0), Some(v1), Some(v2), true, true) = (v0, v1, v2, sp0, sp1) else {
        return Err(err);
    };
    let sp2 = pp.space();
    let end = pp.is_end();
    let sp3 = pp.comma_or_slash();
    let v3 = pp.value();
    let alpha = if end {
        1.
    } else if let (true, Some(v3)) = (sp2 || sp3, v3) {
        if !pp.is_end() {
            return Err(err);
        }
        let (v, ok, _) = parse_percent_or_float(v3);
        if !ok {
            return Err(err);
        }
        clamp(v)
    } else {
        return Err(err);
    };

    let pf = parse_percent_or_float;
    let parsed = match err {
        E::Rgb => {
            let ((r, ok_r, pct_r), (g, ok_g, pct_g), (b, ok_b, pct_b)) = (pf(v0), pf(v1), pf(v2));
            (ok_r && ok_g && ok_b).then(|| {
                let scale = |v: f64, pct: bool| if pct { v } else { v / 255. };
                [
                    clamp(scale(r, pct_r)),
                    clamp(scale(g, pct_g)),
                    clamp(scale(b, pct_b)),
                    alpha,
                ]
            })
        }
        E::Hsl | E::Hwb => {
            let h = parse_angle(v0);
            let ((x, ok_x, pct_x), (y, ok_y, pct_y)) = (pf(v1), pf(v2));
            match (h, ok_x && ok_y) {
                (Some(h), true) => {
                    let x = if pct_x { x } else { x / 100. };
                    let y = if pct_y { y } else { y / 100. };
                    Some(if err == E::Hsl {
                        from_hsl(h, x, y, alpha)
                    } else {
                        from_hwb(h, x, y, alpha)
                    })
                }
                _ => None,
            }
        }
        E::Hsv => {
            let h = parse_angle(v0);
            let ((s, ok_s, _), (v, ok_v, _)) = (pf(v1), pf(v2));
            match (h, ok_s && ok_v) {
                (Some(h), true) => Some(from_hsv(h, s, v, alpha)),
                _ => None,
            }
        }
        E::Oklab => {
            let ((l, ok_l, _), (a, ok_a, fmt_a), (b, ok_b, fmt_b)) = (pf(v0), pf(v1), pf(v2));
            (ok_l && ok_a && ok_b).then(|| {
                let a = if fmt_a {
                    remap(a, -1., 1., -0.4, 0.4)
                } else {
                    a
                };
                let b = if fmt_b {
                    remap(b, -1., 1., -0.4, 0.4)
                } else {
                    b
                };
                from_oklab(go_max(l, 0.), a, b, alpha)
            })
        }
        E::Oklch => {
            let ((l, ok_l, _), (c, ok_c, fmt_c)) = (pf(v0), pf(v1));
            match (parse_angle(v2), ok_l && ok_c) {
                (Some(h), true) => {
                    let c = if fmt_c { c * 0.4 } else { c };
                    Some(from_oklch(
                        go_max(l, 0.),
                        go_max(c, 0.),
                        h * std::f64::consts::PI / 180.,
                        alpha,
                    ))
                }
                _ => None,
            }
        }
        E::Lab => {
            let ((l, ok_l, fmt_l), (a, ok_a, fmt_a), (b, ok_b, fmt_b)) = (pf(v0), pf(v1), pf(v2));
            (ok_l && ok_a && ok_b).then(|| {
                let l = if fmt_l { l * 100. } else { l };
                let a = if fmt_a {
                    remap(a, -1., 1., -125., 125.)
                } else {
                    a
                };
                let b = if fmt_b {
                    remap(b, -1., 1., -125., 125.)
                } else {
                    b
                };
                from_lab(go_max(l, 0.), a, b, alpha)
            })
        }
        E::Lch => {
            let ((l, ok_l, fmt_l), (c, ok_c, fmt_c)) = (pf(v0), pf(v1));
            match (parse_angle(v2), ok_l && ok_c) {
                (Some(h), true) => {
                    let l = if fmt_l { l * 100. } else { l };
                    let c = if fmt_c { c * 150. } else { c };
                    Some(from_lch(
                        go_max(l, 0.),
                        go_max(c, 0.),
                        h * std::f64::consts::PI / 180.,
                        alpha,
                    ))
                }
                _ => None,
            }
        }
        E::Color => {
            let ((x, ok_x, _), (y, ok_y, _), (z, ok_z, _)) = (pf(v0), pf(v1), pf(v2));
            if !(ok_x && ok_y && ok_z) {
                None
            } else {
                match color_func {
                    "srgb" => Some([clamp(x), clamp(y), clamp(z), alpha]),
                    "srgb-linear" => Some(from_linear_rgb(clamp(x), clamp(y), clamp(z), alpha)),
                    "xyz-d50" => Some(from_xyz_d50(x, y, z, alpha)),
                    "xyz-d65" | "xyz" => Some(from_xyz_d65(x, y, z, alpha)),
                    _ => None,
                }
            }
        }
        E::Hex | E::Function | E::Unknown => None,
    };
    parsed.ok_or(err)
}

fn parse_all(s: &str, depth: usize) -> Result<Color, ParseError> {
    use ParseError as E;
    if depth > MAX_REC_DEPTH {
        return Err(E::Unknown);
    }
    let err = match parse_abs(s) {
        Ok(c) => return Ok(c),
        Err(err @ (E::Hex | E::Function | E::Unknown)) => return Err(err),
        Err(err) => err,
    };
    let Some(op) = s.find('(').filter(|_| s.ends_with(')')) else {
        return Err(err);
    };
    let mut pp = ParamParser::new(&s[op + 1..s.len() - 1]);
    pp.space();
    let from = pp.value();
    let sp0 = pp.space();
    let scol = pp.value();
    let sp1 = pp.space();
    let (Some(from), Some(scol), true, true) = (from, scol, sp0, sp1) else {
        return Err(err);
    };
    if from != "from" {
        return Err(err);
    }
    let Ok(col) = parse_all(scol, depth + 1) else {
        return Err(err);
    };
    let mut color_func = "";
    if err == E::Color {
        color_func = pp.value().ok_or(err)?;
        pp.space();
    }
    let v0 = pp.value();
    let sp_a = pp.space();
    let v1 = pp.value();
    let sp_b = pp.space();
    let v2 = pp.value();
    let (Some(v0), Some(v1), Some(v2), true, true) = (v0, v1, v2, sp_a, sp_b) else {
        return Err(err);
    };
    pp.space();
    let end = pp.is_end();
    let slash = pp.slash();
    let v3 = pp.value();
    pp.space();
    let alpha = if end {
        "alpha"
    } else if let (true, Some(v3), true) = (slash, v3, pp.is_end()) {
        v3
    } else {
        return Err(err);
    };

    let a = col[3];
    let components = |variables: Variables| {
        let pc = |s| parse_component(s, &variables);
        Some((pc(v0)?, pc(v1)?, pc(v2)?, pc(alpha)?.0))
    };
    let parsed = match err {
        E::Rgb => components([
            ("r", col[0] * 255.),
            ("g", col[1] * 255.),
            ("b", col[2] * 255.),
            ("alpha", a),
        ])
        .map(|((r, pct_r), (g, pct_g), (b, pct_b), a)| {
            let scale = |v: f64, pct: bool| if pct { v } else { v / 255. };
            [scale(r, pct_r), scale(g, pct_g), scale(b, pct_b), a]
        }),
        E::Hsl => {
            let [h, s, l] = color_hsl(col);
            components([("h", h), ("s", s * 100.), ("l", l * 100.), ("alpha", a)])
                .filter(|(h, ..)| !h.1)
                .map(|((h, _), (s, pct_s), (l, pct_l), a)| {
                    let s = if pct_s { s } else { s / 100. };
                    let l = if pct_l { l } else { l / 100. };
                    from_hsl(h, clamp(s), clamp(l), a)
                })
        }
        E::Hwb => {
            let [h, w, b] = color_hwb(col);
            components([("h", h), ("w", w * 100.), ("b", b * 100.), ("alpha", a)])
                .filter(|(h, ..)| !h.1)
                .map(|((h, _), (w, pct_w), (b, pct_b), a)| {
                    let w = if pct_w { w } else { w / 100. };
                    let b = if pct_b { b } else { b / 100. };
                    from_hwb(h, w, b, a)
                })
        }
        E::Lab => {
            let [l, la, lb] = color_lab(col);
            components([("l", l), ("a", la), ("b", lb), ("alpha", a)]).map(
                |((l, pct_l), (a, pct_a), (b, pct_b), ap)| {
                    let l = if pct_l { l * 100. } else { l };
                    let a = if pct_a {
                        remap(a, -1., 1., -125., 125.)
                    } else {
                        a
                    };
                    let b = if pct_b {
                        remap(b, -1., 1., -125., 125.)
                    } else {
                        b
                    };
                    from_lab(go_max(l, 0.), a, b, ap)
                },
            )
        }
        E::Lch => {
            let [l, c, h] = color_lch(col);
            components([("l", l), ("c", c), ("h", h * RAD_TO_DEG), ("alpha", a)])
                .filter(|(_, _, h, _)| !h.1)
                .map(|((l, pct_l), (c, pct_c), (h, _), a)| {
                    let l = if pct_l { l * 100. } else { l };
                    let c = if pct_c { c * 150. } else { c };
                    from_lch(go_max(l, 0.), go_max(c, 0.), h * DEG_TO_RAD, a)
                })
        }
        E::Oklab => {
            let [l, la, lb] = color_oklab(col);
            components([("l", l), ("a", la), ("b", lb), ("alpha", a)]).map(
                |((l, _), (a, pct_a), (b, pct_b), ap)| {
                    let a = if pct_a {
                        remap(a, -1., 1., -0.4, 0.4)
                    } else {
                        a
                    };
                    let b = if pct_b {
                        remap(b, -1., 1., -0.4, 0.4)
                    } else {
                        b
                    };
                    from_oklab(go_max(l, 0.), a, b, ap)
                },
            )
        }
        E::Oklch => {
            let [l, c, h] = color_oklch(col);
            components([("l", l), ("c", c), ("h", h * RAD_TO_DEG), ("alpha", a)])
                .filter(|(_, _, h, _)| !h.1)
                .map(|((l, _), (c, pct_c), (h, _), a)| {
                    let c = if pct_c { c * 0.4 } else { c };
                    from_oklch(go_max(l, 0.), go_max(c, 0.), h * DEG_TO_RAD, a)
                })
        }
        E::Color => {
            let (names, values, convert): (_, _, fn(f64, f64, f64, f64) -> Color) = match color_func
            {
                "srgb" => (["r", "g", "b"], [col[0], col[1], col[2]], |r, g, b, a| {
                    [r, g, b, a]
                }),
                "srgb-linear" => (["r", "g", "b"], color_linear_rgb(col), from_linear_rgb),
                "xyz-d50" => (["x", "y", "z"], color_xyz_d50(col), from_xyz_d50),
                "xyz-d65" | "xyz" => (["x", "y", "z"], color_xyz_d65(col), from_xyz_d65),
                _ => return Err(err),
            };
            components([
                (names[0], values[0]),
                (names[1], values[1]),
                (names[2], values[2]),
                ("alpha", a),
            ])
            .map(|((x, _), (y, _), (z, _), a)| convert(x, y, z, a))
        }
        E::Hsv | E::Hex | E::Function | E::Unknown => None,
    };
    parsed.ok_or(err)
}

fn css_named_colors() -> &'static BTreeMap<String, [u8; 3]> {
    static NAMES: OnceLock<BTreeMap<String, [u8; 3]>> = OnceLock::new();
    NAMES.get_or_init(|| serde_json::from_str(include_str!("css_named_colors.json")).unwrap())
}

/// Looks up an already-lowercased CSS/SVG named color (the 148-entry W3C
/// table shared by csscolorparser and D2's `lib/color` `namedRgbMap`).
#[must_use]
pub fn css_named_rgb(lowercase_name: &str) -> Option<[u8; 3]> {
    css_named_colors().get(lowercase_name).copied()
}

/// csscolorparser v0.2.0 `Parse`: RGBA components, which relative, Lab and
/// Oklab colors may leave outside [0, 1] (`rgba255` clamps them).
pub fn parse(raw: &str) -> Option<[f64; 4]> {
    parse_result(raw).ok()
}

/// csscolorparser v0.2.0 `Parse` with its sentinel error text
/// (`invalid rgb`, `invalid unknown`, ...).
pub fn parse_result(raw: &str) -> Result<[f64; 4], String> {
    let lowered = String::from_utf8(d2_rs_core::ir::go_lowercase(raw.as_bytes())).unwrap();
    parse_all(lowered.trim(), 0).map_err(|err| err.message().to_owned())
}

/// csscolorparser v0.2.0 `Color.RGBA255`: `uint8(clamp(c)*255 + 0.5)`, fused
/// on arm64. Clamped values convert through a signed 32-bit register on
/// both Go architectures, where NaN becomes 0.
#[must_use]
pub fn rgba255(color: [f64; 4]) -> [u8; 4] {
    color.map(|v| go_fmadd(clamp(v), 255., 0.5) as i32 as u8)
}

/// lib/color `ParseRGBA`: `Parse` followed by `RGBA255`.
#[must_use]
pub fn parse_rgba(raw: &str) -> Option<[u8; 4]> {
    parse(raw).map(rgba255)
}

/// Original importer parseSolidColor boundary, returning straight NRGBA bytes.
pub fn solid(value: &str) -> Result<[u8; 4], String> {
    if value.len() > 4096 {
        return Err("solid color is too long".into());
    }
    parse_rgba(value.trim()).ok_or_else(|| "unsupported solid color".to_owned())
}

#[cfg(test)]
mod parse_errors {
    use super::parse_result;

    /// Expected values printed by csscolorparser v0.2.0 `Parse` (Go 1.27;
    /// linux/amd64 and linux/arm64 agree on every error).
    #[test]
    fn each_failing_branch_returns_the_go_parse_error() {
        for (input, error) in [
            ("", "invalid unknown"),
            ("nosuch", "invalid unknown"),
            ("#", "invalid hex"),
            ("#12G", "invalid hex"),
            ("rgb(1,2)", "invalid rgb"),
            ("rgb(1 2 3 4 5)", "invalid rgb"),
            ("rgb(1,,2,3)", "invalid rgb"),
            ("rgb(1 2 3 / bad)", "invalid rgb"),
            ("foo(1 2 3)", "invalid function"),
            ("rgb(1 2 3", "invalid unknown"),
            ("hsva(1 2 3)", "invalid function"),
            ("hsl(50% 50% 50%)", "invalid hsl"),
            ("lab(bad 1 1)", "invalid lab"),
            ("lch(1 1 1px)", "invalid lch"),
            ("oklab(1 2)", "invalid oklab"),
            ("color(display-p3 0.1 0.2 0.3)", "invalid color"),
            ("color(srgb 0.1 0.2)", "invalid color"),
            ("hwb(1 2 x)", "invalid hwb"),
            ("hsv(x 2 3)", "invalid hsv"),
            ("rgb(from red calc(r 1) g b)", "invalid rgb"),
            ("hsv(from red h s v)", "invalid hsv"),
            (
                "rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from rgb(from red r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b) r g b)",
                "invalid rgb",
            ),
        ] {
            assert_eq!(parse_result(input), Err(error.to_owned()), "{input:?}");
        }
        for input in [
            "oklch(1 2 3 4)",
            "rgb(from bad r g b)",
            " ABC ",
            "transparent",
            "Red",
            "rgb(1 2 3 / 50%)",
            "fff8",
            "rgb(1_0 0 0)",
            "rgb(0x1p4 0 0)",
            "hsl(1turn 50% 50%)",
            "rgb(from red calc(r / 2) g b)",
            "rgb(from #336699 calc(r * alpha) g b / calc(alpha / 2))",
        ] {
            assert!(parse_result(input).is_ok(), "{input:?}");
        }
    }
}

/// Bit-exact csscolorparser v0.2.0 `Parse` results printed by the pinned
/// module built with Go 1.27 for each architecture (`math.Float64bits` of R,
/// G, B, A). arm64 Go fuses multiply-adds and amd64 Go does not.
#[cfg(all(test, any(target_arch = "aarch64", target_arch = "x86_64")))]
mod go_values {
    use super::parse_result;

    #[cfg(target_arch = "aarch64")]
    const ROWS: &[(&str, [u64; 4])] = &[
        (
            "lab(1,2,3)",
            [
                0x3fa6a9b6598dc083,
                0x3f7e1c57af9cf74c,
                0xbf8cddbf46371e6d,
                0x3ff0000000000000,
            ],
        ),
        (
            "lab(50% 50% 50%)",
            [
                0x3feb6e067af9d4de,
                0x3fcb84287c454b47,
                0x3f7e0dda6b3b9383,
                0x3ff0000000000000,
            ],
        ),
        (
            "lch(17.3 19.8 32.2 / 0.56)",
            [
                0x3fd0cfdaff0f42e2,
                0x3fc028eee5190fe0,
                0x3fbc5e9b4230b90e,
                0x3fe1eb851eb851ec,
            ],
        ),
        (
            "oklab(0 0.1 0.25)",
            [
                0xbfb0a78fb785c027,
                0x3fbbc23ffdd13d9d,
                0xbfe9ca18ac83ace6,
                0x3ff0000000000000,
            ],
        ),
        (
            "oklch(0.1 100% 1e3)",
            [
                0x3fce332ed46d3ca7,
                0xbfed24c9750a555f,
                0x3fe49be8c369ae42,
                0x3ff0000000000000,
            ],
        ),
        (
            "hwb(-100 -100 -100)",
            [
                0x3fd5555555555550,
                0x0000000000000000,
                0x3ff0000000000000,
                0x3ff0000000000000,
            ],
        ),
        (
            "hsv(30 50% 50%)",
            [
                0x3fe0000000000000,
                0x3fd8000000000000,
                0x3fd0000000000000,
                0x3ff0000000000000,
            ],
        ),
        (
            "color(xyz-d50 0.1 0.2 0.3)",
            [
                0xc0003ecceda4a0c3,
                0x3fe28d124e6501d5,
                0x3fe4df3393e1f2e7,
                0x3ff0000000000000,
            ],
        ),
        (
            "color(srgb-linear 0.1 0.2 0.3)",
            [
                0x3fd65921e7d49881,
                0x3fdf0286c7cd2c48,
                0x3fe2aebf6085e152,
                0x3ff0000000000000,
            ],
        ),
        (
            "oklab(from #336699 l a b)",
            [
                0x3fc998473b9412e6,
                0x3fd9992b5d2204bf,
                0x3fe334773e5b483c,
                0x3ff0000000000000,
            ],
        ),
        (
            "oklch(from hsl(120 50% 50%) l c calc(h + 120))",
            [
                0x3fd7163e6b63e881,
                0x3fe3588b68f6c22c,
                0x3ff1deb40a6bde41,
                0x3ff0000000000000,
            ],
        ),
        (
            "lch(from #336699 l c h)",
            [
                0x3fc999996c28211e,
                0x3fd999999627398d,
                0x3fe3333336699026,
                0x3ff0000000000000,
            ],
        ),
        (
            "lab(from hsl(120 50% 50%) l a b)",
            [
                0x3fcfffffdd0dc055,
                0x3fe8000002ed3536,
                0x3fd00000020647c5,
                0x3ff0000000000000,
            ],
        ),
        (
            "color(from hsl(120 50% 50%) xyz-d65 x y z)",
            [
                0x3fd0000000000002,
                0x3fe8000000000000,
                0x3fd0000000000000,
                0x3ff0000000000000,
            ],
        ),
        (
            "hsl(from #336699 calc(h + 180) s l)",
            [
                0x3fe3333333333334,
                0x3fd999999999999a,
                0x3fc9999999999998,
                0x3ff0000000000000,
            ],
        ),
    ];
    #[cfg(target_arch = "x86_64")]
    const ROWS: &[(&str, [u64; 4])] = &[
        (
            "lab(1,2,3)",
            [
                0x3fa6a9b6598dc07d,
                0x3f7e1c57af9cf752,
                0xbf8cddbf46371e72,
                0x3ff0000000000000,
            ],
        ),
        (
            "lab(50% 50% 50%)",
            [
                0x3feb6e067af9d4de,
                0x3fcb84287c454b42,
                0x3f7e0dda6b3b9376,
                0x3ff0000000000000,
            ],
        ),
        (
            "lch(17.3 19.8 32.2 / 0.56)",
            [
                0x3fd0cfdaff0f42e2,
                0x3fc028eee5190fe1,
                0x3fbc5e9b4230b90e,
                0x3fe1eb851eb851ec,
            ],
        ),
        (
            "oklab(0 0.1 0.25)",
            [
                0xbfb0a78fb785c028,
                0x3fbbc23ffdd13d9e,
                0xbfe9ca18ac83ace6,
                0x3ff0000000000000,
            ],
        ),
        (
            "oklch(0.1 100% 1e3)",
            [
                0x3fce332ed46d3ca8,
                0xbfed24c9750a555f,
                0x3fe49be8c369ae42,
                0x3ff0000000000000,
            ],
        ),
        (
            "hwb(-100 -100 -100)",
            [
                0x3fd5555555555550,
                0x0000000000000000,
                0x3ff0000000000000,
                0x3ff0000000000000,
            ],
        ),
        (
            "hsv(30 50% 50%)",
            [
                0x3fe0000000000000,
                0x3fd8000000000000,
                0x3fd0000000000000,
                0x3ff0000000000000,
            ],
        ),
        (
            "color(xyz-d50 0.1 0.2 0.3)",
            [
                0xc0003ecceda4a0c3,
                0x3fe28d124e6501d5,
                0x3fe4df3393e1f2e6,
                0x3ff0000000000000,
            ],
        ),
        (
            "color(srgb-linear 0.1 0.2 0.3)",
            [
                0x3fd65921e7d49881,
                0x3fdf0286c7cd2c49,
                0x3fe2aebf6085e152,
                0x3ff0000000000000,
            ],
        ),
        (
            "oklab(from #336699 l a b)",
            [
                0x3fc998473b9412e8,
                0x3fd9992b5d2204bf,
                0x3fe334773e5b483c,
                0x3ff0000000000000,
            ],
        ),
        (
            "oklch(from hsl(120 50% 50%) l c calc(h + 120))",
            [
                0x3fd7163e6b63e86c,
                0x3fe3588b68f6c22f,
                0x3ff1deb40a6bde40,
                0x3ff0000000000000,
            ],
        ),
        (
            "lch(from #336699 l c h)",
            [
                0x3fc999996c282120,
                0x3fd999999627398d,
                0x3fe3333336699024,
                0x3ff0000000000000,
            ],
        ),
        (
            "lab(from hsl(120 50% 50%) l a b)",
            [
                0x3fcfffffdd0dc052,
                0x3fe8000002ed3536,
                0x3fd00000020647c5,
                0x3ff0000000000000,
            ],
        ),
        (
            "color(from hsl(120 50% 50%) xyz-d65 x y z)",
            [
                0x3fd0000000000002,
                0x3fe7ffffffffffff,
                0x3fd0000000000001,
                0x3ff0000000000000,
            ],
        ),
        (
            "hsl(from #336699 calc(h + 180) s l)",
            [
                0x3fe3333333333334,
                0x3fd999999999999a,
                0x3fc9999999999998,
                0x3ff0000000000000,
            ],
        ),
    ];

    #[test]
    fn lab_oklab_relative_and_xyz_match_go_bits() {
        for &(input, bits) in ROWS {
            let color = parse_result(input).unwrap();
            assert_eq!(color.map(f64::to_bits), bits, "{input}");
        }
    }
}
#[cfg(all(test, feature = "oracle-fixtures"))]
mod tests {
    use super::*;
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_solid_color_boundary() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-color-v090.json"
        ))
        .unwrap();
        for row in rows.as_array().unwrap() {
            let result = solid(row["value"].as_str().unwrap());
            assert_eq!(
                result.as_ref().err().map(String::as_str).unwrap_or(""),
                row["error"].as_str().unwrap(),
                "{row}"
            );
            if let Ok(color) = result {
                assert_eq!(serde_json::to_value(color).unwrap(), row["rgba"], "{row}");
            }
        }
    }
}
