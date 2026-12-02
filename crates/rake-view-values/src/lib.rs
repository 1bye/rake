//! Pure parsing for finite lengths, fractions, opacity, and literal colors.
//!
//! These parsers are shared by the compile-time utility validator and the
//! backend-neutral portable style interpreter. They intentionally have no
//! renderer dependencies.

/// A parsed length in logical pixels, root-relative units, or a fraction of
/// the containing block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// Logical pixels.
    Pixels(f32),
    /// Root-relative units.
    Rems(f32),
    /// A fraction of the containing block; `1.0` is 100%.
    Relative(f32),
}

/// Parses a finite decimal number using the utility grammar's digits-only form.
pub fn number(value: &str) -> Result<f32, &'static str> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());

    let decimal = value.split_once('.').map_or_else(
        || digits(value),
        |(whole, fraction)| digits(whole) && digits(fraction),
    );

    if !decimal {
        return Err("expected a finite number");
    }

    value
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or("expected a finite number")
}

/// Parses an arbitrary length requiring an explicit `px`, `rem`, or `%` unit.
pub fn length(value: &str) -> Result<Length, &'static str> {
    if let Some(value) = value.strip_suffix("px") {
        return number(value).map(Length::Pixels);
    }

    if let Some(value) = value.strip_suffix("rem") {
        return number(value).map(Length::Rems);
    }

    if let Some(value) = value.strip_suffix('%') {
        return number(value).map(|n| Length::Relative(n / 100.));
    }

    Err("arbitrary lengths require a unit; add px, rem or %")
}

/// Parses a spacing scale value in whole or half steps.
pub fn scale(value: &str) -> Result<Length, &'static str> {
    let n = number(value)?;

    if n < 0. || (n * 2.).fract() != 0. {
        return Err("spacing values are whole or half steps (`p-4`, `p-1.5`) or `[value]`");
    }

    Ok(Length::Rems(n / 4.))
}

/// Parses a width, height, or flex-basis fraction.
pub fn fraction(value: &str) -> Result<Length, &'static str> {
    let (numerator, denominator) = value.split_once('/').ok_or("expected a fraction")?;

    let numerator = numerator
        .parse::<u16>()
        .map_err(|_| "invalid fraction numerator")?;

    let denominator = denominator
        .parse::<u16>()
        .map_err(|_| "invalid fraction denominator")?;

    if denominator == 0 {
        return Err("fraction denominator cannot be zero");
    }

    if ![2, 3, 4, 5, 6, 12].contains(&denominator) || numerator > denominator {
        return Err(
            "fractions require a numerator from 0 to the denominator and denominator 2, 3, 4, 5, 6 or 12",
        );
    }

    Ok(Length::Relative(
        f32::from(numerator) / f32::from(denominator),
    ))
}

/// Parses `#rgb`, `#rrggbb`, or `#rrggbbaa` into packed red/green/blue(/alpha).
pub fn color(value: &str) -> Result<(u32, bool), &'static str> {
    let value = value
        .strip_prefix('#')
        .ok_or("colors require #rgb, #rrggbb or #rrggbbaa")?;

    if ![3, 6, 8].contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid hex color; expected #rgb, #rrggbb or #rrggbbaa");
    }

    let expanded = if value.len() == 3 {
        value.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        value.to_owned()
    };

    Ok((
        u32::from_str_radix(&expanded, 16).expect("validated hex"),
        value.len() == 8,
    ))
}

/// Parses `0–100` in steps of five or an arbitrary decimal in `0..=1`.
pub fn opacity(value: &str) -> Result<f32, &'static str> {
    let n = if let Some(value) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        number(value)?
    } else {
        let n = value
            .parse::<u16>()
            .map_err(|_| "opacity uses 0–100 in steps of 5 or [0..1]")?;

        if n > 100 || n % 5 != 0 {
            return Err("opacity uses 0–100 in steps of 5 or [0..1]");
        }

        f32::from(n) / 100.
    };

    if !(0.0..=1.0).contains(&n) {
        return Err("opacity must be in the range 0..=1");
    }

    Ok(n)
}
