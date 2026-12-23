//! Pure-Rust zero-dependency arithmetic expression evaluator and daily unit/base converter.

const MAX_INPUT_BYTES: usize = 512;
const MAX_PARSE_DEPTH: usize = 64;
const CSS_ROOT_PX: f64 = 16.0;
const MAX_EXACT_F64_INT: f64 = 9_007_199_254_740_992.0; // 2^53

/// Evaluated calculation or conversion result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalResult {
    /// Human-readable display value (e.g. `"42"`, `"0xFF"`, `"1.5 rem"`, `"86 °F"`).
    pub display: String,
    /// Clean copyable value without decorative labels (e.g. `"42"`, `"0xFF"`, `"1.5"`, `"86"`).
    pub raw_value: String,
    /// Concise normalized summary of the expression or conversion.
    pub summary: String,
}

/// Evaluate an arithmetic expression, radix literal, base conversion, or daily unit conversion.
///
/// Returns `None` for plain numbers, plain words, file paths, invalid syntax, or non-finite values.
pub fn evaluate(input: &str) -> Option<EvalResult> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_INPUT_BYTES {
        return None;
    }

    if let Some(res) = try_eval_conversion(trimmed) {
        return Some(res);
    }

    if let Some(res) = try_eval_standalone_radix(trimmed) {
        return Some(res);
    }

    try_eval_expression(trimmed)
}

// ---------------------------------------------------------------------------
// Conversion engine (base conversions & daily unit conversions)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitCategory {
    Css,
    Storage,
    Length,
    Weight,
    Time,
    Temperature,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    // CSS (16px root)
    Px,
    Rem,
    // Storage (1024 base)
    Byte,
    Kilobyte,
    Megabyte,
    Gigabyte,
    Terabyte,
    // Length (SI / international)
    Millimeter,
    Centimeter,
    Decimeter,
    Meter,
    Kilometer,
    Inch,
    Foot,
    Mile,
    // Weight (SI / Chinese / avoirdupois)
    Milligram,
    Gram,
    Kilogram,
    Jin,
    Liang,
    Ton,
    Ounce,
    Pound,
    // Time
    Millisecond,
    Second,
    Minute,
    Hour,
    Day,
    Week,
    // Temperature
    Celsius,
    Fahrenheit,
}

impl Unit {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "px" => Some(Self::Px),
            "rem" => Some(Self::Rem),
            "b" => Some(Self::Byte),
            "kb" => Some(Self::Kilobyte),
            "mb" => Some(Self::Megabyte),
            "gb" => Some(Self::Gigabyte),
            "tb" => Some(Self::Terabyte),
            "mm" | "毫米" => Some(Self::Millimeter),
            "cm" | "厘米" => Some(Self::Centimeter),
            "dm" | "分米" => Some(Self::Decimeter),
            "m" | "米" => Some(Self::Meter),
            "km" | "公里" | "千米" => Some(Self::Kilometer),
            "in" | "英寸" => Some(Self::Inch),
            "ft" | "英尺" => Some(Self::Foot),
            "mi" | "英里" => Some(Self::Mile),
            "mg" | "毫克" => Some(Self::Milligram),
            "g" | "克" => Some(Self::Gram),
            "kg" | "公斤" | "千克" => Some(Self::Kilogram),
            "斤" => Some(Self::Jin),
            "两" => Some(Self::Liang),
            "t" | "ton" | "tons" | "tonne" | "吨" => Some(Self::Ton),
            "oz" | "ounce" | "ounces" | "盎司" => Some(Self::Ounce),
            "lb" | "lbs" | "pound" | "pounds" | "磅" => Some(Self::Pound),
            "ms" | "millisecond" | "milliseconds" | "毫秒" => Some(Self::Millisecond),
            "s" | "sec" | "secs" | "second" | "seconds" | "秒" => Some(Self::Second),
            "min" | "mins" | "minute" | "minutes" | "分钟" | "分" => Some(Self::Minute),
            "h" | "hr" | "hrs" | "hour" | "hours" | "小时" | "时" => Some(Self::Hour),
            "d" | "day" | "days" | "天" | "日" => Some(Self::Day),
            "wk" | "wks" | "week" | "weeks" | "周" | "星期" => Some(Self::Week),
            "c" | "°c" | "celsius" | "摄氏度" => Some(Self::Celsius),
            "f" | "°f" | "fahrenheit" | "华氏度" => Some(Self::Fahrenheit),
            _ => None,
        }
    }

    fn category(self) -> UnitCategory {
        match self {
            Self::Px | Self::Rem => UnitCategory::Css,
            Self::Byte | Self::Kilobyte | Self::Megabyte | Self::Gigabyte | Self::Terabyte => {
                UnitCategory::Storage
            }
            Self::Millimeter
            | Self::Centimeter
            | Self::Decimeter
            | Self::Meter
            | Self::Kilometer
            | Self::Inch
            | Self::Foot
            | Self::Mile => UnitCategory::Length,
            Self::Milligram
            | Self::Gram
            | Self::Kilogram
            | Self::Jin
            | Self::Liang
            | Self::Ton
            | Self::Ounce
            | Self::Pound => UnitCategory::Weight,
            Self::Millisecond
            | Self::Second
            | Self::Minute
            | Self::Hour
            | Self::Day
            | Self::Week => UnitCategory::Time,
            Self::Celsius | Self::Fahrenheit => UnitCategory::Temperature,
        }
    }

    fn display_label(self) -> &'static str {
        match self {
            Self::Px => "px",
            Self::Rem => "rem",
            Self::Byte => "B",
            Self::Kilobyte => "KB",
            Self::Megabyte => "MB",
            Self::Gigabyte => "GB",
            Self::Terabyte => "TB",
            Self::Millimeter => "mm",
            Self::Centimeter => "cm",
            Self::Decimeter => "dm",
            Self::Meter => "m",
            Self::Kilometer => "km",
            Self::Inch => "in",
            Self::Foot => "ft",
            Self::Mile => "mi",
            Self::Milligram => "mg",
            Self::Gram => "g",
            Self::Kilogram => "kg",
            Self::Jin => "斤",
            Self::Liang => "两",
            Self::Ton => "t",
            Self::Ounce => "oz",
            Self::Pound => "lb",
            Self::Millisecond => "ms",
            Self::Second => "s",
            Self::Minute => "min",
            Self::Hour => "h",
            Self::Day => "d",
            Self::Week => "wk",
            Self::Celsius => "°C",
            Self::Fahrenheit => "°F",
        }
    }

    fn linear_factor(self) -> Option<f64> {
        match self {
            Self::Px => Some(1.0),
            Self::Rem => Some(CSS_ROOT_PX),
            Self::Byte => Some(1.0),
            Self::Kilobyte => Some(1024.0),
            Self::Megabyte => Some(1024.0 * 1024.0),
            Self::Gigabyte => Some(1024.0 * 1024.0 * 1024.0),
            Self::Terabyte => Some(1024.0 * 1024.0 * 1024.0 * 1024.0),
            Self::Millimeter => Some(0.001),
            Self::Centimeter => Some(0.01),
            Self::Decimeter => Some(0.1),
            Self::Meter => Some(1.0),
            Self::Kilometer => Some(1000.0),
            Self::Inch => Some(0.0254),
            Self::Foot => Some(0.3048),
            Self::Mile => Some(1609.344),
            Self::Milligram => Some(0.001),
            Self::Gram => Some(1.0),
            Self::Kilogram => Some(1000.0),
            Self::Jin => Some(500.0),
            Self::Liang => Some(50.0),
            Self::Ton => Some(1_000_000.0),
            Self::Ounce => Some(28.349_523_125),
            Self::Pound => Some(453.592_37),
            Self::Millisecond => Some(0.001),
            Self::Second => Some(1.0),
            Self::Minute => Some(60.0),
            Self::Hour => Some(3600.0),
            Self::Day => Some(86_400.0),
            Self::Week => Some(604_800.0),
            Self::Celsius | Self::Fahrenheit => None,
        }
    }
}

fn convert_unit(value: f64, from: Unit, to: Unit) -> Option<f64> {
    if !value.is_finite() || from.category() != to.category() {
        return None;
    }

    let converted = match (from, to) {
        (Unit::Celsius, Unit::Fahrenheit) => value * 9.0 / 5.0 + 32.0,
        (Unit::Fahrenheit, Unit::Celsius) => (value - 32.0) * 5.0 / 9.0,
        (Unit::Celsius, Unit::Celsius) | (Unit::Fahrenheit, Unit::Fahrenheit) => value,
        _ => {
            let from_factor = from.linear_factor()?;
            let to_factor = to.linear_factor()?;
            value * from_factor / to_factor
        }
    };

    converted.is_finite().then_some(converted)
}

fn try_eval_conversion(input: &str) -> Option<EvalResult> {
    for (lhs, rhs) in find_conversion_splits(input) {
        if let Some(res) = try_base_conversion(lhs, rhs) {
            return Some(res);
        }
        if let Some(res) = try_unit_conversion(lhs, rhs) {
            return Some(res);
        }
        if let Some(res) = crate::fx::try_convert_pair(lhs, rhs) {
            return Some(res);
        }
    }
    None
}

/// Find `(lhs, rhs)` pairs split by whitespace-delimited `"to"` / `"in"` or direct connectors (`->`, `→`, `换算`, `等于`, `转`, `换`, `=`).
pub(crate) fn find_conversion_splits(input: &str) -> Vec<(&str, &str)> {
    let mut words: Vec<(usize, usize, &str)> = Vec::new();
    let mut start: Option<usize> = None;

    for (idx, ch) in input.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                words.push((s, idx, &input[s..idx]));
            }
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(s) = start {
        words.push((s, input.len(), &input[s..]));
    }

    let mut splits = Vec::new();
    for keyword in ["to", "in"] {
        for &(s, e, word) in &words {
            if s > 0 && e < input.len() && word.eq_ignore_ascii_case(keyword) {
                let lhs = input[..s].trim();
                let rhs = input[e..].trim();
                if !lhs.is_empty() && !rhs.is_empty() {
                    splits.push((lhs, rhs));
                }
            }
        }
    }

    for connector in ["->", "→", "换算", "等于", "转", "换", "="] {
        for (idx, _) in input.match_indices(connector) {
            let lhs = input[..idx].trim();
            let rhs = input[idx + connector.len()..].trim();
            if !lhs.is_empty() && !rhs.is_empty() {
                splits.push((lhs, rhs));
            }
        }
    }
    splits
}

fn try_base_conversion(lhs: &str, rhs: &str) -> Option<EvalResult> {
    let target = rhs.to_ascii_lowercase();
    let target_label = match target.as_str() {
        "hex" => "hex",
        "bin" => "bin",
        "oct" => "oct",
        "dec" => "dec",
        _ => return None,
    };

    let int_val = parse_integer_or_expr(lhs)?;
    let formatted = match target_label {
        "hex" => {
            if int_val < 0 {
                format!("-0x{:X}", int_val.unsigned_abs())
            } else {
                format!("0x{:X}", int_val as u128)
            }
        }
        "bin" => {
            if int_val < 0 {
                format!("-0b{:b}", int_val.unsigned_abs())
            } else {
                format!("0b{:b}", int_val as u128)
            }
        }
        "oct" => {
            if int_val < 0 {
                format!("-0o{:o}", int_val.unsigned_abs())
            } else {
                format!("0o{:o}", int_val as u128)
            }
        }
        "dec" => int_val.to_string(),
        _ => return None,
    };

    Some(EvalResult {
        display: formatted.clone(),
        raw_value: formatted,
        summary: format!("{lhs} → {target_label}"),
    })
}

fn parse_integer_or_expr(raw: &str) -> Option<i128> {
    let trimmed = raw.trim();
    if let Some(v) = parse_signed_integer_literal(trimmed) {
        return Some(v);
    }

    let (val, _) = eval_math_raw(trimmed)?;
    if !val.is_finite() || val.abs() > MAX_EXACT_F64_INT {
        return None;
    }
    let rounded = val.round();
    if (val - rounded).abs() > 1e-10 {
        return None;
    }
    Some(rounded as i128)
}

fn parse_signed_integer_literal(raw: &str) -> Option<i128> {
    let (neg, rest) = if let Some(r) = raw.strip_prefix('-') {
        (true, r.trim_start())
    } else if let Some(r) = raw.strip_prefix('+') {
        (false, r.trim_start())
    } else {
        (false, raw)
    };

    let unsigned = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        parse_radix_digits(hex, 16)?
    } else if let Some(bin) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
        parse_radix_digits(bin, 2)?
    } else {
        parse_radix_digits(rest, 10)?
    };

    let signed = i128::try_from(unsigned).ok()?;
    if neg {
        signed.checked_neg()
    } else {
        Some(signed)
    }
}

fn try_unit_conversion(lhs: &str, rhs: &str) -> Option<EvalResult> {
    let target_unit = Unit::parse(rhs)?;
    let (value, source_unit) = parse_value_and_unit(lhs)?;
    let converted = convert_unit(value, source_unit, target_unit)?;

    let raw_value = format_number(converted)?;
    let source_formatted = format_number(value)?;
    let display = format!("{raw_value} {}", target_unit.display_label());
    let summary = format!(
        "{source_formatted} {} → {}",
        source_unit.display_label(),
        target_unit.display_label()
    );

    Some(EvalResult {
        display,
        raw_value,
        summary,
    })
}

fn parse_value_and_unit(lhs: &str) -> Option<(f64, Unit)> {
    let trimmed = lhs.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Form 1: `<value> <unit>` (separated by whitespace)
    if let Some((idx, _)) = trimmed.rmatch_indices(char::is_whitespace).next() {
        let num_part = trimmed[..idx].trim();
        let unit_part = trimmed[idx..].trim();
        if !num_part.is_empty()
            && let Some(unit) = Unit::parse(unit_part)
            && let Some(val) = parse_strict_decimal(num_part)
        {
            return Some((val, unit));
        }
    }

    // Form 2: `<value><unit>` (attached, e.g. `24px`, `1.5rem`, `-40c`, `1gb`)
    let mut split_at = 0;
    let bytes = trimmed.as_bytes();
    if let Some(&b) = bytes.first()
        && (b == b'+' || b == b'-')
    {
        split_at = 1;
    }
    let mut seen_dot = false;
    while split_at < bytes.len() {
        match bytes[split_at] {
            b'0'..=b'9' => split_at += 1,
            b'.' if !seen_dot => {
                seen_dot = true;
                split_at += 1;
            }
            _ => break,
        }
    }

    if split_at == 0 || split_at >= trimmed.len() {
        return None;
    }

    let num_part = &trimmed[..split_at];
    let unit_part = trimmed[split_at..].trim();
    let val = parse_strict_decimal(num_part)?;
    let unit = Unit::parse(unit_part)?;
    Some((val, unit))
}

/// Strictly parse a finite decimal number (`+`/`-`, digits, optional single `.`).
/// Rejects `inf`, `nan`, scientific suffixes, and non-numeric strings.
pub(crate) fn parse_strict_decimal(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    let body = s
        .strip_prefix('+')
        .or_else(|| s.strip_prefix('-'))
        .unwrap_or(s);
    if body.is_empty() {
        return None;
    }

    let mut has_digit = false;
    let mut seen_dot = false;
    for b in body.bytes() {
        match b {
            b'0'..=b'9' => has_digit = true,
            b'.' if !seen_dot => seen_dot = true,
            _ => return None,
        }
    }
    if !has_digit {
        return None;
    }

    let val: f64 = s.parse().ok()?;
    val.is_finite().then_some(val)
}

// ---------------------------------------------------------------------------
// Standalone radix literal (`0xff`, `0b1010`) -> exact decimal
// ---------------------------------------------------------------------------

fn try_eval_standalone_radix(input: &str) -> Option<EvalResult> {
    let val = if let Some(hex) = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
    {
        parse_radix_digits(hex, 16)?
    } else {
        let bin = input
            .strip_prefix("0b")
            .or_else(|| input.strip_prefix("0B"))?;
        parse_radix_digits(bin, 2)?
    };

    let dec = val.to_string();
    Some(EvalResult {
        display: dec.clone(),
        raw_value: dec,
        summary: format!("{input} → dec"),
    })
}

fn parse_radix_digits(raw: &str, radix: u32) -> Option<u128> {
    if raw.is_empty() {
        return None;
    }
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '_' {
            continue;
        }
        if ch.is_digit(radix) {
            cleaned.push(ch);
        } else {
            return None;
        }
    }
    if cleaned.is_empty() {
        return None;
    }
    u128::from_str_radix(&cleaned, radix).ok()
}

// ---------------------------------------------------------------------------
// Arithmetic expression tokenizer & recursive-descent parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number { value: f64, is_radix: bool },
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Comma,
}

impl Token {
    fn starts_primary(&self) -> bool {
        matches!(
            self,
            Token::Number { .. } | Token::Ident(_) | Token::LParen
        )
    }
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        match b {
            b'+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            b'/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            b'%' => {
                tokens.push(Token::Percent);
                i += 1;
            }
            b'^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                let (tok, next_i) = lex_number(input, i)?;
                tokens.push(tok);
                i = next_i;
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                {
                    i += 1;
                }
                tokens.push(Token::Ident(input[start..i].to_ascii_lowercase()));
            }
            _ => return None,
        }
    }

    Some(tokens)
}

fn lex_number(input: &str, start: usize) -> Option<(Token, usize)> {
    let bytes = input.as_bytes();

    // Hex (`0x...`) or Binary (`0b...`) literal
    if bytes[start] == b'0' && start + 1 < bytes.len() {
        let prefix = bytes[start + 1];
        if prefix == b'x' || prefix == b'X' {
            let mut i = start + 2;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let val = parse_radix_digits(&input[start + 2..i], 16)?;
            let f = val as f64;
            if !f.is_finite() {
                return None;
            }
            return Some((
                Token::Number {
                    value: f,
                    is_radix: true,
                },
                i,
            ));
        }
        if prefix == b'b' || prefix == b'B' {
            let mut i = start + 2;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let val = parse_radix_digits(&input[start + 2..i], 2)?;
            let f = val as f64;
            if !f.is_finite() {
                return None;
            }
            return Some((
                Token::Number {
                    value: f,
                    is_radix: true,
                },
                i,
            ));
        }
    }

    // Decimal integer or float
    let mut i = start;
    let mut has_digit = false;
    let mut seen_dot = false;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => {
                has_digit = true;
                i += 1;
            }
            b'.' if !seen_dot => {
                seen_dot = true;
                i += 1;
            }
            _ => break,
        }
    }

    if !has_digit {
        return None;
    }
    // Reject trailing letters/dots like `4k`, `1080p`, `1.2.3`
    if i < bytes.len()
        && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' || bytes[i] == b'.')
    {
        return None;
    }

    let val: f64 = input[start..i].parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some((
        Token::Number {
            value: val,
            is_radix: false,
        },
        i,
    ))
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    meaningful: bool,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            meaningful: false,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn peek_next(&self) -> Option<&Token> {
        self.tokens.get(self.pos + 1)
    }

    fn advance(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn enter(&mut self) -> Option<()> {
        if self.depth >= MAX_PARSE_DEPTH {
            return None;
        }
        self.depth += 1;
        Some(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_expr(&mut self) -> Option<f64> {
        self.enter()?;
        let mut lhs = self.parse_mul_div()?;

        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.advance();
                    let rhs = self.parse_mul_div()?;
                    lhs += rhs;
                    self.meaningful = true;
                }
                Token::Minus => {
                    self.advance();
                    let rhs = self.parse_mul_div()?;
                    lhs -= rhs;
                    self.meaningful = true;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                self.leave();
                return None;
            }
        }

        self.leave();
        Some(lhs)
    }

    fn parse_mul_div(&mut self) -> Option<f64> {
        let mut lhs = self.parse_unary()?;

        while let Some(tok) = self.peek() {
            match tok {
                Token::Star => {
                    self.advance();
                    let rhs = self.parse_unary()?;
                    lhs *= rhs;
                    self.meaningful = true;
                }
                Token::Slash => {
                    self.advance();
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs /= rhs;
                    self.meaningful = true;
                }
                Token::Percent => {
                    self.advance();
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    lhs %= rhs;
                    self.meaningful = true;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                return None;
            }
        }

        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Token::Plus) => {
                self.advance();
                self.enter()?;
                let val = self.parse_unary();
                self.leave();
                val
            }
            Some(Token::Minus) => {
                self.advance();
                self.enter()?;
                let val = self.parse_unary().map(|v| -v);
                self.leave();
                val
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_postfix()?;

        if matches!(self.peek(), Some(Token::Caret)) {
            self.advance();
            self.enter()?;
            // Right-associative and allows unary sign in exponent (e.g. `2^-3`, `2^3^2`)
            let exp = self.parse_unary()?;
            self.leave();
            let result = base.powf(exp);
            if !result.is_finite() {
                return None;
            }
            self.meaningful = true;
            return Some(result);
        }

        Some(base)
    }

    fn parse_postfix(&mut self) -> Option<f64> {
        let mut val = self.parse_primary()?;

        // Disambiguate postfix percentage (`15%`, `200 * 15%`, `15% + 25%`) from binary modulo (`10 % 3`):
        // `%` is postfix whenever the token immediately following it does NOT start a primary expression.
        while matches!(self.peek(), Some(Token::Percent))
            && !self.peek_next().is_some_and(Token::starts_primary)
        {
            self.advance();
            val /= 100.0;
            self.meaningful = true;
        }

        Some(val)
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.advance()?.clone() {
            Token::Number { value, is_radix } => {
                if is_radix {
                    self.meaningful = true;
                }
                Some(value)
            }
            Token::Ident(name) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.parse_function_call(&name)
                } else {
                    resolve_constant(&name)
                }
            }
            Token::LParen => {
                let inner = self.parse_expr()?;
                if !matches!(self.advance(), Some(Token::RParen)) {
                    return None;
                }
                Some(inner)
            }
            _ => None,
        }
    }

    fn parse_function_call(&mut self, name: &str) -> Option<f64> {
        // Consume '('
        if !matches!(self.advance(), Some(Token::LParen)) {
            return None;
        }
        if matches!(self.peek(), Some(Token::RParen)) {
            return None;
        }

        let mut args = Vec::new();
        loop {
            let arg = self.parse_expr()?;
            args.push(arg);
            match self.peek() {
                Some(Token::Comma) => {
                    self.advance();
                }
                Some(Token::RParen) => {
                    self.advance();
                    break;
                }
                _ => return None,
            }
        }

        let val = eval_function(name, &args)?;
        if !val.is_finite() {
            return None;
        }
        self.meaningful = true;
        Some(val)
    }
}

fn resolve_constant(name: &str) -> Option<f64> {
    match name {
        "pi" => Some(std::f64::consts::PI),
        "e" => Some(std::f64::consts::E),
        _ => None,
    }
}

fn eval_function(name: &str, args: &[f64]) -> Option<f64> {
    match (name, args) {
        ("sqrt", [x]) => (*x >= 0.0).then(|| x.sqrt()),
        ("abs", [x]) => Some(x.abs()),
        ("round", [x]) => Some(x.round()),
        ("floor", [x]) => Some(x.floor()),
        ("ceil", [x]) => Some(x.ceil()),
        ("sin", [x]) => Some(x.sin()),
        ("cos", [x]) => Some(x.cos()),
        ("tan", [x]) => Some(x.tan()),
        ("ln", [x]) => (*x > 0.0).then(|| x.ln()),
        ("log", [x]) => (*x > 0.0).then(|| x.log10()),
        ("log2", [x]) => (*x > 0.0).then(|| x.log2()),
        ("min", [first, rest @ ..]) if !rest.is_empty() => {
            Some(rest.iter().copied().fold(*first, f64::min))
        }
        ("max", [first, rest @ ..]) if !rest.is_empty() => {
            Some(rest.iter().copied().fold(*first, f64::max))
        }
        _ => None,
    }
}

fn eval_math_raw(input: &str) -> Option<(f64, bool)> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return None;
    }

    let mut parser = Parser::new(&tokens);
    let value = parser.parse_expr()?;
    if parser.pos != tokens.len() || !value.is_finite() {
        return None;
    }
    Some((value, parser.meaningful))
}

fn try_eval_expression(input: &str) -> Option<EvalResult> {
    let (value, meaningful) = eval_math_raw(input)?;
    if !meaningful {
        return None;
    }
    let formatted = format_number(value)?;
    Some(EvalResult {
        display: formatted.clone(),
        raw_value: formatted,
        summary: input.to_string(),
    })
}

// ---------------------------------------------------------------------------
// Clean number formatting
// ---------------------------------------------------------------------------

/// Format a finite floating-point number cleanly:
/// - Rounds to 10 fractional digits to eliminate IEEE-754 noise (`0.1 + 0.2` -> `"0.3"`).
/// - Strips trailing zeros and trailing decimal point.
/// - Normalizes `"-0"` to `"0"`.
/// - Uses concise scientific notation for magnitudes `>= 1e15` beyond exact `f64` integers.
pub fn format_number(val: f64) -> Option<String> {
    if !val.is_finite() {
        return None;
    }

    if val.abs() > MAX_EXACT_F64_INT {
        let sci = format!("{val:.10e}");
        let (mantissa, exp) = sci.split_once('e')?;
        let clean_mantissa = strip_trailing_fraction_zeros(mantissa);
        return Some(format!("{clean_mantissa}e{exp}"));
    }

    if val.fract() == 0.0 && val.abs() >= 1e15 {
        let s = format!("{val:.0}");
        return Some(if s == "-0" { "0".into() } else { s });
    }

    let formatted = format!("{val:.10}");
    let clean = strip_trailing_fraction_zeros(&formatted);
    Some(if clean == "-0" {
        "0".into()
    } else {
        clean.to_string()
    })
}

fn strip_trailing_fraction_zeros(s: &str) -> &str {
    if !s.contains('.') {
        return s;
    }
    let trimmed = s.trim_end_matches('0');
    trimmed.strip_suffix('.').unwrap_or(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval_display(q: &str) -> Option<String> {
        evaluate(q).map(|r| r.display)
    }

    fn eval_raw(q: &str) -> Option<String> {
        evaluate(q).map(|r| r.raw_value)
    }

    #[test]
    fn arithmetic_precedence_associativity_and_unary() {
        assert_eq!(eval_display("1 + 2 * 3"), Some("7".into()));
        assert_eq!(eval_display("(1 + 2) * 3"), Some("9".into()));
        assert_eq!(eval_display("10 - 3 - 2"), Some("5".into()));
        assert_eq!(eval_display("10 / 2 / 5"), Some("1".into()));
        assert_eq!(eval_display("10 % 3"), Some("1".into()));
        assert_eq!(eval_display("2 ^ 3 ^ 2"), Some("512".into()));
        assert_eq!(eval_display("-2 ^ 2"), Some("-4".into()));
        assert_eq!(eval_display("(-2) ^ 2"), Some("4".into()));
        assert_eq!(eval_display("2 ^ -3"), Some("0.125".into()));
        assert_eq!(eval_display("--5 + 3"), Some("8".into()));
        assert_eq!(eval_display("+4 * -3"), Some("-12".into()));
    }

    #[test]
    fn percentages_and_floating_point_precision() {
        assert_eq!(eval_display("15%"), Some("0.15".into()));
        assert_eq!(eval_display("200 * 15%"), Some("30".into()));
        assert_eq!(eval_display("15% + 25%"), Some("0.4".into()));
        assert_eq!(eval_display("(10 + 5)%"), Some("0.15".into()));
        assert_eq!(eval_display("0.1 + 0.2"), Some("0.3".into()));
        assert_eq!(eval_display("1.500 + 2.500"), Some("4".into()));
        assert_eq!(eval_display("0.3 - 0.1 - 0.2"), Some("0".into()));
    }

    #[test]
    fn math_functions_and_constants() {
        assert_eq!(eval_display("sqrt(16)"), Some("4".into()));
        assert_eq!(eval_display("abs(-42.5)"), Some("42.5".into()));
        assert_eq!(eval_display("round(3.6)"), Some("4".into()));
        assert_eq!(eval_display("floor(3.9)"), Some("3".into()));
        assert_eq!(eval_display("ceil(3.1)"), Some("4".into()));
        assert_eq!(eval_display("sin(0)"), Some("0".into()));
        assert_eq!(eval_display("sin(pi)"), Some("0".into()));
        assert_eq!(eval_display("cos(0)"), Some("1".into()));
        assert_eq!(eval_display("cos(pi)"), Some("-1".into()));
        assert_eq!(eval_display("tan(0)"), Some("0".into()));
        assert_eq!(eval_display("ln(e)"), Some("1".into()));
        assert_eq!(eval_display("log(1000)"), Some("3".into()));
        assert_eq!(eval_display("log2(256)"), Some("8".into()));
        assert_eq!(eval_display("min(9, 4)"), Some("4".into()));
        assert_eq!(eval_display("max(9, 4)"), Some("9".into()));
        assert_eq!(eval_display("2 * pi"), Some("6.2831853072".into()));
    }

    #[test]
    fn rejects_div_by_zero_and_non_finite_safely() {
        assert_eq!(evaluate("1 / 0"), None);
        assert_eq!(evaluate("0 / 0"), None);
        assert_eq!(evaluate("10 % 0"), None);
        assert_eq!(evaluate("sqrt(-4)"), None);
        assert_eq!(evaluate("ln(0)"), None);
        assert_eq!(evaluate("ln(-2)"), None);
        assert_eq!(evaluate("log(0)"), None);
        assert_eq!(evaluate("log2(-1)"), None);
        assert_eq!(evaluate("10 ^ 1000"), None);
        assert_eq!(evaluate("(-2) ^ 0.5"), None);
    }

    #[test]
    fn base_conversions_work() {
        assert_eq!(eval_display("0xff"), Some("255".into()));
        assert_eq!(eval_display("0x1a"), Some("26".into()));
        assert_eq!(eval_display("0b1010"), Some("10".into()));
        assert_eq!(eval_display("0xff + 1"), Some("256".into()));
        assert_eq!(eval_display("255 to hex"), Some("0xFF".into()));
        assert_eq!(eval_display("255 in hex"), Some("0xFF".into()));
        assert_eq!(eval_display("255 to bin"), Some("0b11111111".into()));
        assert_eq!(eval_display("255 in bin"), Some("0b11111111".into()));
        assert_eq!(eval_display("0xff to bin"), Some("0b11111111".into()));
        assert_eq!(eval_display("0b1010 to hex"), Some("0xA".into()));
        assert_eq!(eval_display("128 + 127 to hex"), Some("0xFF".into()));
        assert_eq!(eval_display("0 to hex"), Some("0x0".into()));
        assert_eq!(eval_display("0 to bin"), Some("0b0".into()));
        assert_eq!(evaluate("3.5 to hex"), None);
        assert_eq!(evaluate("0x"), None);
        assert_eq!(evaluate("0b102"), None);
    }

    #[test]
    fn daily_unit_conversions_work() {
        // CSS
        assert_eq!(eval_display("24px to rem"), Some("1.5 rem".into()));
        assert_eq!(eval_raw("24px to rem"), Some("1.5".into()));
        assert_eq!(eval_display("1.5rem to px"), Some("24 px".into()));
        assert_eq!(eval_display("1.5 rem to px"), Some("24 px".into()));

        // Storage (1024 base)
        assert_eq!(eval_display("1gb to mb"), Some("1024 MB".into()));
        assert_eq!(eval_display("512 mb to gb"), Some("0.5 GB".into()));
        assert_eq!(eval_display("1 KB to b"), Some("1024 B".into()));
        assert_eq!(eval_display("2 tb in gb"), Some("2048 GB".into()));

        // Length
        assert_eq!(eval_display("1km to m"), Some("1000 m".into()));
        assert_eq!(eval_display("100 cm to m"), Some("1 m".into()));
        assert_eq!(eval_display("1000mm to m"), Some("1 m".into()));
        assert_eq!(eval_display("1 ft to in"), Some("12 in".into()));
        assert_eq!(eval_display("12 in to cm"), Some("30.48 cm".into()));
        assert_eq!(eval_display("12 in in cm"), Some("30.48 cm".into()));
        assert_eq!(eval_display("1 mi to ft"), Some("5280 ft".into()));

        // Temperature
        assert_eq!(eval_display("30c to f"), Some("86 °F".into()));
        assert_eq!(eval_raw("30c to f"), Some("86".into()));
        assert_eq!(eval_display("86f to c"), Some("30 °C".into()));
        assert_eq!(eval_display("-40 c to f"), Some("-40 °F".into()));

        // Mismatched categories rejected
        assert_eq!(evaluate("24px to mb"), None);
        assert_eq!(evaluate("30c to km"), None);
        assert_eq!(evaluate("1kg to h"), None);
    }

    #[test]
    fn weight_conversions_and_chinese_aliases_work() {
        assert_eq!(eval_display("1kg to 斤"), Some("2 斤".into()));
        assert_eq!(eval_raw("1kg to 斤"), Some("2".into()));
        assert_eq!(eval_display("1斤 to g"), Some("500 g".into()));
        assert_eq!(eval_display("1斤转两"), Some("10 两".into()));
        assert_eq!(eval_display("1两=克"), Some("50 g".into()));
        assert_eq!(eval_display("1000毫克换克"), Some("1 g".into()));
        assert_eq!(eval_display("1公斤换算千克"), Some("1 kg".into()));
        assert_eq!(eval_display("1吨 -> kg"), Some("1000 kg".into()));
        assert_eq!(eval_display("1t to kg"), Some("1000 kg".into()));
        assert_eq!(eval_display("2 ton to kg"), Some("2000 kg".into()));
        assert_eq!(eval_display("1lb to oz"), Some("16 oz".into()));
        assert_eq!(eval_display("1 lbs to g"), Some("453.59237 g".into()));
        assert_eq!(eval_display("1磅等于盎司"), Some("16 oz".into()));
    }

    #[test]
    fn time_conversions_and_chinese_aliases_work() {
        assert_eq!(eval_display("2h to min"), Some("120 min".into()));
        assert_eq!(eval_raw("2h to min"), Some("120".into()));
        assert_eq!(eval_display("1天转小时"), Some("24 h".into()));
        assert_eq!(eval_display("1500ms to s"), Some("1.5 s".into()));
        assert_eq!(eval_display("1000毫秒换秒"), Some("1 s".into()));
        assert_eq!(eval_display("120 seconds to minute"), Some("2 min".into()));
        assert_eq!(eval_display("2分钟=秒"), Some("120 s".into()));
        assert_eq!(eval_display("90分转小时"), Some("1.5 h".into()));
        assert_eq!(eval_display("1 hr to s"), Some("3600 s".into()));
        assert_eq!(eval_display("2 hours to min"), Some("120 min".into()));
        assert_eq!(eval_display("3时=分"), Some("180 min".into()));
        assert_eq!(eval_display("2日换算小时"), Some("48 h".into()));
        assert_eq!(eval_display("1wk to days"), Some("7 d".into()));
        assert_eq!(eval_display("2星期等于天"), Some("14 d".into()));
        assert_eq!(eval_display("1周->h"), Some("168 h".into()));
    }

    #[test]
    fn chinese_length_temperature_aliases_and_fx_integration_work() {
        assert_eq!(eval_display("1000毫米转米"), Some("1 m".into()));
        assert_eq!(eval_display("100厘米=米"), Some("1 m".into()));
        assert_eq!(eval_display("10分米换米"), Some("1 m".into()));
        assert_eq!(eval_display("1公里换算米"), Some("1000 m".into()));
        assert_eq!(eval_display("2千米->m"), Some("2000 m".into()));
        assert_eq!(eval_display("1英尺等于英寸"), Some("12 in".into()));
        assert_eq!(eval_display("1英里 to 英尺"), Some("5280 ft".into()));
        assert_eq!(eval_display("30摄氏度转华氏度"), Some("86 °F".into()));
        assert_eq!(eval_display("86华氏度=摄氏度"), Some("30 °C".into()));

        let fx_res = evaluate("100 usd to cny").unwrap();
        assert_eq!(fx_res.display, "720.00 CNY");
        assert!(fx_res.summary.contains("汇率 · 离线参考"));
        assert_eq!(eval_display("100美元换人民币"), Some("720.00 CNY".into()));
        assert_eq!(eval_display("$50 to cny"), Some("360.00 CNY".into()));
    }

    #[test]
    fn anti_false_positive_guards() {
        for input in [
            "",
            "   ",
            "42",
            "2026",
            "-42",
            "(42)",
            "3.14",
            "chrome",
            "jt",
            "e",
            "pi",
            "v2",
            "4k",
            "1080p",
            r"D:\project",
            r"D:\project\nookim",
            "https://github.com",
            "go to hex",
            "2 in 1",
            "foo(123)",
            "(((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((1+1)))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))",
        ] {
            assert_eq!(
                evaluate(input),
                None,
                "expected `{input}` to NOT trigger calculator"
            );
        }
    }
}
