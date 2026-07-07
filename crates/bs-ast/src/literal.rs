//! Literal values — integers, floats, booleans, strings, chars.

use crate::expr::Expr;
use crate::span::Span;

/// Any literal expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    /// Integer literal — the value is pre-parsed; the suffix determines the
    /// target integer type.
    Int(IntLit),
    /// Floating-point literal.
    Float(FloatLit),
    /// `true` / `false`.
    Bool { value: bool, span: Span },
    /// `"..."` — already unescaped at AST construction time.
    Str { value: String, span: Span },
    /// `f"..."` — format string with interpolation.
    /// Segments alternate between literal text and interpolated expressions.
    FStr {
        segments: Vec<FStrSegment>,
        span: Span,
    },
    /// `'a'` — already unescaped.
    Char { value: char, span: Span },
}

/// One segment of an `f"..."` format string.
#[derive(Debug, Clone, PartialEq)]
pub enum FStrSegment {
    /// Literal text (with `{{`→`{` and `}}`→`}` already unescaped).
    Text(String),
    /// `{expr}` — an interpolated expression.
    Interp(Box<Expr>),
}

/// Integer literal with an explicit width/sign suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntLit {
    /// The raw value, parsed independent of suffix. Suffix determines the
    /// target type at the type-checking pass.
    pub value: u128,
    /// Base (decimal/hex/binary/octal) — kept for diagnostics.
    pub base: IntBase,
    /// Optional type suffix (`u8`, `i32`, `usize`, …). `None` means the
    /// type is inferred from context.
    pub suffix: Option<IntSuffix>,
    pub span: Span,
}

/// Numeric base of an integer literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntBase {
    /// `42`, `1_000`
    Decimal,
    /// `0xFF`
    Hex,
    /// `0b1010`
    Binary,
    /// `0o755`
    Octal,
}

/// Integer type suffix — all the widths BevyScript supports.
///
/// Kept as an enum (not a string) so that adding a new suffix is a breaking
/// change the compiler can catch at every match site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntSuffix {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
}

/// Floating-point type suffix — `f32` or `f64`, mirroring Rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatSuffix {
    F32,
    F64,
}

/// Floating-point literal with an optional `f32` / `f64` suffix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatLit {
    pub value: f64,
    /// The explicit type suffix, if any (e.g. `3.14f32`). `None` means the
    /// type is determined by context, defaulting to `f64`.
    pub suffix: Option<FloatSuffix>,
    pub span: Span,
}

impl Literal {
    /// Construct from a pest `literal` pair.
    pub fn from_pair(pair: pest::iterators::Pair<'_, crate::parser::Rule>) -> Self {
        use crate::parser::Rule;
        let span = crate::span::Span::from_pest(pair.as_span());
        let inner = pair.into_inner().next().expect("literal has one child");
        match inner.as_rule() {
            Rule::int_lit => Literal::Int(parse_int_lit(inner, span)),
            Rule::float_lit => Literal::Float(parse_float_lit(inner, span)),
            Rule::bool_lit => {
                let value = inner.as_str().starts_with("true");
                Literal::Bool { value, span }
            }
            Rule::string_lit => {
                let value = unescape_string(inner.as_str());
                Literal::Str { value, span }
            }
            Rule::raw_string_lit => {
                // The pair text is the full raw string including delimiters.
                let value = extract_raw_string(inner.as_str());
                Literal::Str { value, span }
            }
            Rule::f_string_lit => {
                let segments = parse_f_string_segments(inner, span);
                Literal::FStr { segments, span }
            }
            Rule::char_lit => {
                let value = unescape_char(inner.as_str());
                Literal::Char { value, span }
            }
            _ => unreachable!("literal inner is one of the known literal rules"),
        }
    }
}

fn parse_int_lit(pair: pest::iterators::Pair<'_, crate::parser::Rule>, span: Span) -> IntLit {
    let text = pair.as_str();
    let (base, digits) = if let Some(rest) = text.strip_prefix("0x") {
        (IntBase::Hex, rest)
    } else if let Some(rest) = text.strip_prefix("0b") {
        (IntBase::Binary, rest)
    } else if let Some(rest) = text.strip_prefix("0o") {
        (IntBase::Octal, rest)
    } else {
        (IntBase::Decimal, text)
    };

    let (digits, suffix) = split_int_suffix(digits);
    let cleaned: String = digits.chars().filter(|c| *c != '_').collect();
    let radix = match base {
        IntBase::Decimal => 10,
        IntBase::Hex => 16,
        IntBase::Binary => 2,
        IntBase::Octal => 8,
    };
    // parse to u128 — overflow is reported by the type checker, not here.
    let Ok(value) = u128::from_str_radix(&cleaned, radix) else {
        // pest already validated the digits match the base; reaching here is a bug.
        unreachable!("pest-validated integer literal failed to parse");
    };
    IntLit {
        value,
        base,
        suffix,
        span,
    }
}

fn split_int_suffix(digits: &str) -> (&str, Option<IntSuffix>) {
    let suffixes = [
        ("u64", IntSuffix::U64),
        ("i64", IntSuffix::I64),
        ("u32", IntSuffix::U32),
        ("i32", IntSuffix::I32),
        ("u16", IntSuffix::U16),
        ("i16", IntSuffix::I16),
        ("u8", IntSuffix::U8),
        ("i8", IntSuffix::I8),
    ];
    for (suf, kind) in suffixes {
        if let Some(rest) = digits.strip_suffix(suf) {
            return (rest, Some(kind));
        }
    }
    (digits, None)
}

fn parse_float_lit(pair: pest::iterators::Pair<'_, crate::parser::Rule>, span: Span) -> FloatLit {
    let text = pair.as_str();
    let (digits, suffix) = if let Some(d) = text.strip_suffix("f32") {
        (d, Some(FloatSuffix::F32))
    } else if let Some(d) = text.strip_suffix("f64") {
        (d, Some(FloatSuffix::F64))
    } else {
        (text, None)
    };
    let cleaned: String = digits.chars().filter(|c| *c != '_').collect();
    // pest already validated the float syntax; parse failure here is a bug.
    let Ok(value) = cleaned.parse::<f64>() else {
        unreachable!("pest-validated float literal failed to parse");
    };
    FloatLit {
        value,
        suffix,
        span,
    }
}

/// Extract the literal content of a raw string.
///
/// `r"hello"` → `hello`
/// `r#"he"llo"#` → `he"llo`
///
/// No escape processing — the content is taken verbatim.
fn extract_raw_string(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("r#\"") {
        // r#"..."# form
        rest.strip_suffix("\"#").unwrap_or(rest).to_string()
    } else if let Some(rest) = raw.strip_prefix("r\"") {
        // r"..." form
        rest.strip_suffix('"').unwrap_or(rest).to_string()
    } else {
        // Shouldn't happen — pest validated the syntax
        raw.to_string()
    }
}

/// Parse `f_string_lit` pair into segments.
///
/// The grammar produces `f_string_segment` children, each being either
/// `f_string_text` or `f_string_interp`.
fn parse_f_string_segments(
    pair: pest::iterators::Pair<'_, crate::parser::Rule>,
    _span: Span,
) -> Vec<FStrSegment> {
    use crate::parser::Rule;
    let mut segments = Vec::new();
    // f_string_lit's children are f_string_segment pairs.
    // Each f_string_segment wraps either f_string_text or f_string_interp.
    for seg in pair.into_inner() {
        if seg.as_rule() != Rule::f_string_segment {
            continue;
        }
        // f_string_segment is non-atomic — its inner child is the
        // actual text or interp rule.
        let Some(inner) = seg.into_inner().next() else {
            continue;
        };
        match inner.as_rule() {
            Rule::f_string_text => {
                let raw = inner.as_str();
                let text = raw.replace("{{", "{").replace("}}", "}");
                segments.push(FStrSegment::Text(text));
            }
            Rule::f_string_interp => {
                let expr_pair = inner
                    .into_inner()
                    .next()
                    .expect("f_string_interp has an expression");
                let expr = Expr::from_pair(expr_pair);
                segments.push(FStrSegment::Interp(Box::new(expr)));
            }
            _ => {}
        }
    }
    segments
}

/// Unescape a double-quoted string literal, handling `\"`, `\\`, `\n`, etc.
fn unescape_string(raw: &str) -> String {
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(next) = chars.next() else {
            out.push('\\');
            break;
        };
        match next {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// Unescape a single-quoted char literal, e.g. `'\\n'` → `'\n'`.
fn unescape_char(raw: &str) -> char {
    let inner = &raw[1..raw.len() - 1];
    if !inner.starts_with('\\') {
        return inner.chars().next().unwrap_or('\0');
    }
    let mut chars = inner.chars();
    chars.next();
    match chars.next() {
        Some('"') => '"',
        Some('\\') => '\\',
        Some('n') => '\n',
        Some('r') => '\r',
        Some('t') => '\t',
        Some('0') => '\0',
        Some(other) => other,
        None => '\0',
    }
}
